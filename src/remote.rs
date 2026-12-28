use std::path::PathBuf;
use std::sync::mpsc::Receiver;

use opencode_kit::client::Server;
use opencode_ui::widgets::{BODY, LABEL};
use rune::{Cursor, El, KeyEvent, TextEdit, Tx, col, el, icon, row, text};
use rune_theme_opencode::icons as ic;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use session_view::palette::Pal;

use crate::app::App;
use crate::keymap::Scope;
use crate::ui;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Paired {
    pub name: String,
    pub url: String,
    pub token: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Store {
    #[serde(default)]
    pub current: Option<String>,
    #[serde(default, rename = "server")]
    pub servers: Vec<Paired>,
}

fn path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("state")))?;
    Some(base.join("cubby").join("servers.toml"))
}

impl Store {
    pub fn load() -> Store {
        path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let p = path().ok_or("no state directory")?;
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let body = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = p.with_extension("toml.tmp");
        std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
    }

    pub fn selected(&self) -> Option<&Paired> {
        let name = self.current.as_deref()?;
        self.servers.iter().find(|s| s.name == name)
    }
}

pub fn loopback(url: &str) -> bool {
    let host = url.split("://").nth(1).unwrap_or(url).split(['/', ':']).next().unwrap_or("");
    matches!(host, "localhost" | "127.0.0.1" | "[") || url.contains("://[::1]")
}

pub fn server_for(p: &Paired) -> Server {
    let server = Server::new(&p.url).with_password(&p.token);
    if loopback(&p.url) { server } else { server.with_remote_files() }
}

pub struct PairInfo {
    pub links: Vec<String>,
    pub local: Option<String>,
    pub expires_at: i64,
    pub loopback_only: bool,
    pub qr: Option<(usize, Vec<bool>)>,
}

pub struct PairDialog {
    pub rx: Option<Receiver<Result<PairInfo, String>>>,
    pub info: Option<PairInfo>,
    pub error: Option<String>,
}

pub struct ServersDialog {
    pub edit: TextEdit,
    pub active: usize,
    pub rx: Option<Receiver<Result<Paired, String>>>,
    pub error: Option<String>,
}

fn fetch_pair(server: Server, waker: Option<rune::Waker>) -> Receiver<Result<PairInfo, String>> {
    ui::background("cubby-pair", waker, async move {
            let info = server.get("/api/info").await.map_err(|e| format!("Couldn't read the server's addresses: {e}"))?;
            let info = ui::data(&info);
            let urls: Vec<String> = info["urls"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
            if urls.is_empty() {
                return Err("The server reported no addresses".to_owned());
            }
            let pair = server.write("POST", "/api/pair", None).await.map_err(|e| format!("The server refused to pair: {e}"))?;
            let pair = ui::data(&pair);
            let code = pair["code"].as_str().filter(|c| !c.is_empty()).ok_or("The server sent no pairing code")?.to_owned();
            let secs = pair["expires_in"].as_i64().or_else(|| pair["expiresIn"].as_i64()).unwrap_or(300);
            let link = |u: &str| format!("{}/auth/connect/{code}", u.trim_end_matches('/'));
            let mut remote: Vec<&String> = urls.iter().filter(|u| !loopback(u)).collect();
            let local_url = urls.iter().find(|u| loopback(u));
            remote.sort_by_key(|u| !u.starts_with("https://"));
            let links: Vec<String> = remote.iter().map(|u| link(u)).collect();
            let local = local_url.map(|u| {
                let port = u.rsplit_once(':').map(|(_, p)| p.trim_end_matches('/')).unwrap_or("");
                link(&format!("http://localhost:{port}"))
            });
            let qr = links.first().or(local.as_ref()).and_then(|l| opencode_plugin_runtime::qr::encode_matrix(l));
            Ok(PairInfo { loopback_only: links.is_empty(), links, local, expires_at: ui::now_ms() + secs * 1000, qr })
    })
}

fn redeem(link: String, waker: Option<rune::Waker>) -> Receiver<Result<Paired, String>> {
    ui::background("cubby-redeem", waker, async move {
            let parsed = opencode_kit::pairing::parse(&link).ok_or("That isn't a pairing link. It looks like https://host/auth/connect/<code>.")?;
            let token = opencode_kit::pairing::redeem(&parsed).await.map_err(|e| {
                if e.contains("expired") { "That link has expired or was already used. Make a new pairing link on the other machine.".to_owned() } else { e }
            })?;
            let server = Server::new(&parsed.server).with_password(&token);
            let info = server.get("/api/info").await.unwrap_or(Value::Null);
            let info = ui::data(&info);
            let host = parsed.server.split("://").nth(1).unwrap_or(&parsed.server).to_owned();
            let name = info["hostname"].as_str().filter(|h| !h.is_empty()).map_or(host, str::to_owned);
            Ok(Paired { name, url: parsed.server, token })
    })
}

impl App {
    pub fn open_pair(&mut self, tx: &mut Tx) {
        let Some(server) = self.link().map(|l| l.server.clone()) else {
            self.status = Some("Pairing needs a live opencode server".into());
            return;
        };
        self.nav = None;
        self.servers_dialog = None;
        self.pair = Some(PairDialog { rx: Some(fetch_pair(server, self.waker.clone())), info: None, error: None });
        tx.animated();
    }

    pub fn open_servers(&mut self, tx: &mut Tx) {
        self.nav = None;
        self.pair = None;
        let mut edit = TextEdit::new("");
        edit.focused = true;
        self.edit.focused = false;
        self.servers_dialog = Some(ServersDialog { edit, active: self.server_rows().iter().position(|r| r.current).unwrap_or(0), rx: None, error: None });
        tx.focus("pair-link", tx.focus_visible());
        tx.animated();
    }

    pub fn close_remote(&mut self, tx: &mut Tx) {
        self.pair = None;
        self.servers_dialog = None;
        self.edit.focused = true;
        tx.focus("prompt", tx.focus_visible());
        tx.animated();
    }

    pub fn server_rows(&self) -> Vec<Row> {
        let current = self.remote.current.as_deref();
        let mut rows = vec![Row { name: None, label: "This machine".into(), detail: "local opencode service".into(), current: current.is_none() }];
        rows.extend(self.remote.servers.iter().map(|p| Row {
            name: Some(p.name.clone()),
            label: p.name.clone(),
            detail: p.url.clone(),
            current: current == Some(p.name.as_str()),
        }));
        rows
    }

    fn switch_server(&mut self, name: Option<String>, tx: &mut Tx) {
        if self.remote.current == name {
            return self.close_remote(tx);
        }
        self.remote.current = name;
        if let Err(e) = self.remote.save() {
            if let Some(d) = &mut self.servers_dialog {
                d.error = Some(format!("Couldn't save the server list: {e}"));
            }
            return;
        }
        restart();
    }

    fn forget_server(&mut self, name: &str, tx: &mut Tx) {
        let was_current = self.remote.current.as_deref() == Some(name);
        self.remote.servers.retain(|p| p.name != name);
        if was_current {
            self.remote.current = None;
        }
        let _ = self.remote.save();
        if was_current {
            restart();
        }
        let n = self.server_rows().len();
        if let Some(d) = &mut self.servers_dialog {
            d.active = d.active.min(n.saturating_sub(1));
        }
        tx.animated();
    }

    pub fn servers_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let rows = self.server_rows();
        let n = rows.len();
        let waker = self.waker.clone();
        let Some(d) = &mut self.servers_dialog else { return false };
        match &ev.key {
            _ if ui::list_key(&self.keys, ev, &mut d.active, n) => {}
            _ if self.keys.hit(Scope::Dialog, "close", ev) => self.close_remote(tx),
            _ if self.keys.hit(Scope::Dialog, "forget-server", ev) => {
                if let Some(name) = rows.get(d.active).and_then(|r| r.name.clone()) {
                    self.forget_server(&name, tx);
                }
            }
            _ if self.keys.hit(Scope::Dialog, "confirm", ev) => {
                let typed = d.edit.text.trim().to_owned();
                if typed.is_empty() {
                    if let Some(r) = rows.get(d.active) {
                        let name = r.name.clone();
                        self.switch_server(name, tx);
                    }
                } else if d.rx.is_none() {
                    d.error = None;
                    d.rx = Some(redeem(typed, waker));
                }
            }
            _ => return false,
        }
        tx.animated();
        true
    }
}

pub struct Row {
    pub name: Option<String>,
    pub label: String,
    pub detail: String,
    pub current: bool,
}

fn restart() {
    let Ok(exe) = std::env::current_exe() else { return };
    let mut args = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if a == "--session" {
            it.next();
        } else if !a.starts_with("--session=") {
            args.push(a);
        }
    }
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let _ = cmd.exec();
    }
    #[cfg(not(unix))]
    {
        if cmd.spawn().is_ok() {
            std::process::exit(0);
        }
    }
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let mut changed = false;
    if let Some(d) = &mut s.pair {
        match ui::take(&mut d.rx) {
            Some(Ok(info)) => d.info = Some(info),
            Some(Err(e)) => d.error = Some(e),
            None => {}
        }
        if let Some(info) = &d.info {
            let left = info.expires_at - ui::now_ms();
            if left > 0 {
                tx.wake_after(std::time::Duration::from_millis((left % 1000).max(50) as u64));
            }
        }
        changed = true;
    }
    let mut paired = None;
    if let Some(d) = &mut s.servers_dialog {
        match ui::take(&mut d.rx) {
            Some(Ok(p)) => paired = Some(p),
            Some(Err(e)) => {
                d.error = Some(e);
                changed = true;
            }
            None => {}
        }
    }
    if let Some(mut p) = paired {
        let base = p.name.clone();
        let mut i = 2;
        while s.remote.servers.iter().any(|q| q.name == p.name && q.url != p.url) {
            p.name = format!("{base}-{i}");
            i += 1;
        }
        s.remote.servers.retain(|q| q.url != p.url);
        let name = p.name.clone();
        s.remote.servers.push(p);
        s.switch_server(Some(name), tx);
        changed = true;
    }
    changed
}

fn qr_el(p: &Pal, size: usize, modules: &[bool], px: f32) -> El {
    let quiet = 2usize;
    let total = size + quiet * 2;
    let rows: Vec<El> = (0..size)
        .map(|y| {
            let mut r = row().h(px);
            let mut x = 0;
            while x < size {
                let dark = modules[y * size + x];
                let start = x;
                while x < size && modules[y * size + x] == dark {
                    x += 1;
                }
                let w = (x - start) as f32 * px;
                r = r.child(if dark { el().w(w).h(px).fill(rune::Color::srgb_u8(0, 0, 0)) } else { el().w(w).h(px) });
            }
            r
        })
        .collect();
    let _ = p;
    col()
        .key("pair-qr")
        .size(total as f32 * px, total as f32 * px)
        .px(quiet as f32 * px)
        .py(quiet as f32 * px)
        .radius(8.0)
        .fill(rune::Color::srgb_u8(255, 255, 255))
        .children(rows)
}

fn link_row(p: &Pal, key: String, label: &str, url: &str) -> El {
    let copy = url.to_owned();
    col()
        .key(key.clone())
        .w_full()
        .gap(2.0)
        .child(text(label.to_owned()).font(LABEL).color(p.faint))
        .child(
            row()
                .key(format!("{key}-row"))
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text(url.to_owned()).font(opencode_ui::style::CODE).color(p.text).max_lines(2).shrink().min_w(0.0).selectable(true))
                .child(el().grow(1.0))
                .child(
                    row()
                        .key(format!("{key}-copy"))
                        .role("button")
                        .label("Copy link")
                        .px(8.0)
                        .h(24.0)
                        .center_y()
                        .gap(4.0)
                        .radius(6.0)
                        .hover_fill(p.hover)
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut App, tx: &mut Tx| {
                            tx.copy(copy.clone());
                            s.status = Some("Pairing link copied".into());
                        })
                        .child(icon(&ic::COPY, 13.0).color(p.icon))
                        .child(text("Copy").font(LABEL).color(p.muted)),
                ),
        )
}

fn card(p: &Pal, key: &str, width: f32, title: &str) -> El {
    col()
        .key(key.to_owned())
        .w(width)
        .px(16.0)
        .py(14.0)
        .gap(12.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(text(title.to_owned()).font(opencode_ui::dialog::TITLE).color(p.text))
                .child(el().grow(1.0))
                .child(
                    row()
                        .key(format!("{key}-close"))
                        .role("button")
                        .label("Close")
                        .size(24.0, 24.0)
                        .center()
                        .radius(6.0)
                        .hover_fill(p.hover)
                        .cursor(Cursor::Pointer)
                        .on_press(|s: &mut App, tx: &mut Tx| s.close_remote(tx))
                        .child(icon(&ic::CLOSE, 14.0).color(p.icon)),
                ),
        )
}

pub fn overlays(s: &App, p: &Pal) -> Vec<El> {
    let mut out = Vec::new();
    if let Some(d) = &s.pair {
        out.extend(ui::dialog("pair", p, pair_card(p, d), Some(96.0), App::close_remote));
    }
    if let Some(d) = &s.servers_dialog {
        out.extend(ui::dialog("servers", p, servers_card(s, p, d), Some(96.0), App::close_remote));
    }
    out
}

fn pair_card(p: &Pal, d: &PairDialog) -> El {
    let c = card(p, "pair-card", 720.0, "Pair a device");
    if let Some(e) = &d.error {
        return c
            .child(text("Couldn't make a pairing link").font(LABEL).color(p.danger))
            .child(text(e.clone()).font(BODY).color(p.muted).wrap())
            .child(again(p, "Try again"));
    }
    let Some(info) = &d.info else {
        return c.child(text("Asking the server for a pairing code…").font(BODY).color(p.muted));
    };
    let left = (info.expires_at - ui::now_ms()).max(0) / 1000;
    if left == 0 {
        return c.child(text("This code expired.").font(BODY).color(p.muted)).child(again(p, "New code"));
    }
    let mut links = col()
        .key("pair-links")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(12.0)
        .child(
            col()
                .gap(2.0)
                .child(text("Open a link on the other device, or scan the code.").font(BODY).color(p.muted))
                .child(text(format!("Each link works once · expires in {}:{:02}", left / 60, left % 60)).font(LABEL).color(p.faint)),
        );
    for (i, l) in info.links.iter().enumerate() {
        links = links.child(link_row(p, format!("pair-link-{i}"), if i == 0 { "Remote" } else { "Also" }, l));
    }
    if let Some(l) = &info.local {
        links = links.child(link_row(p, "pair-link-local".into(), "This device", l));
    }
    if info.loopback_only {
        links = links.child(
            text("The server only listens on this machine. Run `opencode service set hostname 0.0.0.0` (or set up a tunnel) to pair from elsewhere.")
                .font(LABEL)
                .color(p.warning),
        );
    }
    links = links.child(row().child(again(p, "New code")));
    let body = row().key("pair-body").w_full().gap(16.0).child(links).children(info.qr.as_ref().map(|(size, m)| qr_el(p, *size, m, 4.0)));
    c.child(body)
}

fn again(p: &Pal, label: &str) -> El {
    row()
        .key("pair-again")
        .role("button")
        .label(label.to_owned())
        .px(10.0)
        .h(28.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .fill(p.row_active)
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut App, tx: &mut Tx| s.open_pair(tx))
        .child(icon(&ic::REFRESH, 13.0).color(p.icon))
        .child(text(label.to_owned()).font(LABEL).color(p.text))
}

fn servers_card(s: &App, p: &Pal, d: &ServersDialog) -> El {
    let field = opencode_ui::popover::search_field(p, "pair-link", &d.edit, "Paste a pairing link to add a server")
        .on_edit(|s: &mut App| &mut s.servers_dialog.as_mut().expect("servers").edit)
        .on_input_key(|s: &mut App, ev, tx| s.servers_key(ev, tx));
    let rows: Vec<El> = s
        .server_rows()
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            let on = i == d.active;
            let name = r.name.clone();
            let mut line = row()
                .key(format!("server-{i}"))
                .role("option")
                .checked(r.current)
                .w_full()
                .h(40.0)
                .px(10.0)
                .gap(10.0)
                .center_y()
                .radius(6.0)
                .fill(if on { p.row_active } else { p.bg_base })
                .hover_fill(p.hover)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut App, tx: &mut Tx| s.switch_server(name.clone(), tx))
                .child(icon(if r.name.is_some() { &ic::GLOBE } else { &ic::MONITOR }, 15.0).color(p.icon))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text(r.label.clone()).font(LABEL).color(p.text).max_lines(1))
                        .child(text(r.detail.clone()).font(LABEL).color(p.faint).max_lines(1)),
                );
            if r.current {
                line = line.child(text("connected").font(LABEL).color(p.success));
            }
            line
        })
        .collect();
    let mut c = card(p, "servers-card", 560.0, "Servers")
        .child(col().key("server-list").w_full().gap(2.0).children(rows))
        .child(row().key("pair-link-field").w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(field));
    if d.rx.is_some() {
        c = c.child(text("Redeeming the link…").font(LABEL).color(p.muted));
    }
    if let Some(e) = &d.error {
        c = c.child(text(e.clone()).font(LABEL).color(p.danger).wrap());
    }
    c.child(text("Switching servers restarts cubby.").font(LABEL).color(p.faint).wrap())
}
