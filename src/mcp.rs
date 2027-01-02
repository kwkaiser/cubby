use std::collections::HashSet;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use opencode_feature_mcp::{self as mcp, Mcp, McpHost, McpJob, McpReply};
use opencode_kit::async_task::BoxFuture;
use opencode_kit::integration::McpStatus;
use opencode_kit::servers::ServerKey;
use opencode_pickers::PickerHost;
use opencode_ui::dialog::{COMPACT_EMPTY_H, compact_group_heading};
use opencode_ui::palette::{Pal, kit};
use opencode_ui::style::{UI, activity_ring};
use opencode_ui::widgets::LABEL;
use rune::{Cursor, Cx, El, Key, KeyEvent, Tx, el, row, text};
use rune_kit::Switch;

use crate::app::App;
use crate::keymap::Scope;

pub struct State {
    pub mcp: Mcp,
    replies: (Sender<McpReply>, Receiver<McpReply>),
    syncing: HashSet<(ServerKey, String)>,
}

impl Default for State {
    fn default() -> Self {
        Self { mcp: Mcp::default(), replies: channel(), syncing: HashSet::new() }
    }
}

impl App {
    pub fn mcp_profiles(&self) -> &[String] {
        self.mcp_json.profiles()
    }

    pub fn mcp_profile(&self) -> Option<String> {
        self.mcp_json.active_profile(self.cfg.mcp_profile.as_deref())
    }

    pub fn set_mcp_profile(&mut self, name: &str, tx: &mut Tx) -> bool {
        if !self.mcp_json.select_profile(name, self.clock) {
            tx.instant();
            return false;
        }
        if !self.headless {
            self.mcp_json.save();
        }
        tx.instant();
        true
    }

    pub fn cycle_mcp_profile(&mut self, tx: &mut Tx) -> bool {
        let profiles = self.mcp_profiles().to_vec();
        if profiles.is_empty() {
            return false;
        }
        let active = self.mcp_profile();
        let at = profiles.iter().position(|p| Some(p.as_str()) == active.as_deref()).unwrap_or(profiles.len().saturating_sub(1));
        let next = (at + 1) % profiles.len();
        self.set_mcp_profile(&profiles[next], tx)
    }

    pub fn mcp_modal_open(&self) -> bool {
        let m = &self.mcp.mcp;
        m.open.is_some() || m.sign_in.is_some() || m.sign_out.is_some()
    }

    pub fn toggle_mcp_dialog(&mut self, tx: &mut Tx) {
        if self.mcp.mcp.sign_in.is_some() || self.mcp.mcp.sign_out.is_some() {
            return;
        }
        if self.mcp.mcp.open.is_some() {
            mcp::close_dialog(self, tx);
            return;
        }
        if self.link().is_none() {
            self.warn("MCPs need a live opencode server", "");
            return;
        }
        if !matches!(self.providers.connect.modal, opencode_feature_connect::Modal::Closed) {
            return;
        }
        self.modal_vim.remove("mcp-search");
        self.nav = None;
        let dir = App::active_directory(self);
        opencode_feature_connect::sync_catalogs(self, Some(dir.clone()));
        self.mcp.syncing.insert((ServerKey::sidecar(), dir.clone()));
        mcp::open_dialog(self, dir, None, tx);
    }
}

impl McpHost for App {
    fn mcp(&self) -> &Mcp {
        &self.mcp.mcp
    }
    fn mcp_mut(&mut self) -> &mut Mcp {
        &mut self.mcp.mcp
    }
    fn active_server(&self) -> ServerKey {
        ServerKey::sidecar()
    }
    fn active_directory(&self) -> String {
        App::active_directory(self)
    }
    fn can_write(&self) -> bool {
        self.link().is_some()
    }
    fn before_dialog_open(&mut self) {
        self.close_picker(false);
        self.edit.focused = false;
    }
    fn auto_focus_composer(&mut self, tx: &mut Tx) {
        self.focus_prompt(tx);
    }
    fn integration_on(&self, server: &ServerKey, dir: &str, id: &str) -> Option<opencode_kit::integration::Integration> {
        self.providers.catalogs.integration_of(server, Some(dir), id).cloned()
    }
    fn open_external(&mut self, url: &str, tx: &mut Tx) {
        let _ = tx.open_url_redacted(url);
    }
    fn spawn_job(&mut self, job: McpJob) {
        let (delay, work): (Duration, BoxFuture<'static, McpReply>) = match job {
            McpJob::Server { delay, request } => {
                let Some(server) = self.server() else { return };
                (delay, Box::pin(async move { mcp::execute_request(&server, request).await }))
            }
            McpJob::Timer { delay, reply } => (delay, Box::pin(async { reply })),
            McpJob::Defer { reply } => (Duration::ZERO, Box::pin(async { reply })),
        };
        crate::ui::deliver("cubby-mcp", self.waker.clone(), self.mcp.replies.0.clone(), delay, work);
    }
}

pub fn key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !s.mcp_modal_open() {
        return false;
    }
    let m = &s.mcp.mcp;
    if m.sign_in.is_some() || m.sign_out.is_some() {
        return ev.key == Key::Escape && mcp::key(s, ev, tx);
    }
    if !s.mcp_profiles().is_empty() && s.keys.hit(Scope::Dialog, "mcp-profile", ev) {
        s.cycle_mcp_profile(tx);
        return true;
    }
    if list_key(s, ev, tx) {
        return true;
    }
    mcp::key(s, ev, tx)
}

fn dialog_order(s: &App) -> Vec<String> {
    let mut global = Vec::new();
    let mut local = Vec::new();
    for server in mcp::view::rows(s) {
        if s.mcp_json.is_local(&server.name) {
            local.push(server.name);
        } else {
            global.push(server.name);
        }
    }
    global.extend(local);
    global
}

fn list_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let ready = s
        .mcp
        .mcp
        .open
        .as_ref()
        .is_some_and(|open| matches!(open.detail, mcp::Detail::Closed) && !open.search.is_composing());
    if !ready {
        return false;
    }
    if let Some(step) = opencode_ui::popover::nav_step_tx(ev, false, tx) {
        let names = dialog_order(s);
        if names.is_empty() {
            return false;
        }
        let active = s.mcp.mcp.open.as_ref().and_then(|open| open.active.as_deref());
        let at = active.and_then(|name| names.iter().position(|candidate| candidate == name));
        let next = names[opencode_ui::popover::cycle(names.len(), at, step)].clone();
        if let Some(open) = s.mcp.mcp.open.as_mut() {
            open.active = Some(next);
        }
        tx.instant();
        return true;
    }
    if ev.key == Key::Enter {
        let name = s
            .mcp
            .mcp
            .open
            .as_ref()
            .and_then(|open| open.active.clone())
            .or_else(|| dialog_order(s).into_iter().next());
        let Some(name) = name else { return false };
        mcp::view::select(s, &name, tx);
        return true;
    }
    false
}

fn sync_active(s: &mut App) -> bool {
    let ready = s.mcp.mcp.open.as_ref().is_some_and(|open| {
        matches!(open.detail, mcp::Detail::Closed) && !open.search.is_composing() && open.active.is_none()
    });
    if !ready {
        return false;
    }
    let first = dialog_order(s).into_iter().next();
    if first.is_none() {
        return false;
    }
    if let Some(open) = s.mcp.mcp.open.as_mut() {
        open.active = first;
    }
    true
}

fn failed_connect(reply: &McpReply) -> bool {
    use opencode_feature_mcp::ToggleOutcome;
    let McpReply::ToggleSettled { toggle, outcome: ToggleOutcome::Listed { list, .. } } = reply else { return false };
    !toggle.sign_out
        && list
            .iter()
            .any(|server| server.name == toggle.name && matches!(server.status, McpStatus::Failed(_)))
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let mut changed = false;
    let mut refresh_catalogs = false;
    while let Ok(reply) = s.mcp.replies.1.try_recv() {
        refresh_catalogs |= matches!(&reply, McpReply::ToggleSettled { .. } | McpReply::SignInSynced { .. });
        if let McpReply::ServersListed { dir, .. } | McpReply::SignInSynced { dir, .. } = &reply {
            s.mcp.syncing.remove(&(ServerKey::sidecar(), dir.clone()));
        }
        crate::mcp_json::observe_reply(s, &reply);
        let suppress = failed_connect(&reply);
        if suppress {
            s.toasts.suppress_fail = true;
        }
        mcp::apply_reply_on(s, &ServerKey::sidecar(), reply, tx);
        if suppress {
            s.toasts.suppress_fail = false;
        }
        changed = true;
    }
    if s.link().is_none() {
        s.mcp.syncing.clear();
    }
    if refresh_catalogs {
        let dir = App::active_directory(s);
        opencode_feature_connect::sync_catalogs(s, Some(dir));
    }
    changed |= sync_active(s);
    changed
}

pub fn resync(s: &mut App, dir: &str) {
    let server = ServerKey::sidecar();
    s.mcp.syncing.insert((server.clone(), dir.to_owned()));
    mcp::sync_on(s, &server, dir);
}

pub fn resync_loaded(s: &mut App, loc: Option<&str>) {
    let server = ServerKey::sidecar();
    let dirs: Vec<String> = s
        .mcp
        .mcp
        .iter_servers()
        .filter(|(srv, dir, _)| **srv == server && (dir.is_empty() || loc.is_none_or(|l| l == *dir)))
        .map(|(_, dir, _)| dir.to_owned())
        .collect();
    for dir in dirs {
        s.mcp.syncing.insert((server.clone(), dir.clone()));
        mcp::sync_on(s, &server, &dir);
    }
}

fn profile_bar(s: &App, p: &Pal, width: f32) -> Option<El> {
    let profiles = s.mcp_profiles();
    if profiles.is_empty() {
        return None;
    }
    let active = s.mcp_profile();
    let mut chips = Vec::new();
    for name in profiles {
        let selected = active.as_deref() == Some(name.as_str());
        let pick = name.clone();
        chips.push(
            row()
                .key(format!("mcp-profile-{name}"))
                .role("button")
                .label(format!("MCP profile {name}"))
                .checked(selected)
                .px(8.0)
                .h(24.0)
                .center()
                .radius(6.0)
                .fill(if selected { p.row_active } else { p.bg_base })
                .hover_fill(p.hover)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    s.set_mcp_profile(&pick, tx);
                })
                .child(text(name.clone()).font(LABEL).color(if selected { p.text } else { p.muted })),
        );
    }
    let hint = s.keys.label(Scope::Dialog, "mcp-profile");
    Some(
        row()
            .key("mcp-profile-bar")
            .w(width)
            .mt(6.0)
            .px(10.0)
            .h(34.0)
            .gap(6.0)
            .center_y()
            .radius(9.0)
            .fill(p.bg_base)
            .border(1.0, p.border)
            .child(text("MCP profile").font(LABEL).color(p.muted))
            .children(chips)
            .child(el().grow(1.0))
            .child(text(format!("{hint} cycle")).font(LABEL).color(p.faint)),
    )
}

fn key_path(el: &El, key: &str) -> Option<Vec<usize>> {
    if el.key_ref() == Some(key) {
        return Some(Vec::new());
    }
    for (i, child) in el.children.iter().enumerate() {
        if let Some(mut path) = key_path(child, key) {
            path.insert(0, i);
            return Some(path);
        }
    }
    None
}

fn find_key_mut<'a>(mut el: &'a mut El, key: &str) -> Option<&'a mut El> {
    let path = key_path(el, key)?;
    for i in path {
        el = &mut el.children[i];
    }
    Some(el)
}

fn dialog_loading(s: &App, server: &ServerKey, dir: &str) -> bool {
    s.mcp.mcp.servers_on(server, dir).is_none()
        || s.mcp.syncing.contains(&(server.clone(), dir.to_owned()))
        || s.mcp_json.discovering(dir)
}

fn decorate_row(s: &App, p: &Pal, mut row: El, name: &str) -> El {
    let Some(open) = s.mcp.mcp.open.as_ref() else { return row };
    let Some(server) = s
        .mcp
        .mcp
        .servers_on(&open.server, &open.dir)
        .and_then(|list| list.iter().find(|server| server.name == name))
    else {
        return row;
    };
    let failed = match &server.status {
        McpStatus::Failed(error) => Some(error.clone()),
        _ => None,
    };
    let needs_auth = matches!(server.status, McpStatus::NeedsAuth(_)) && server.integration.is_some();
    if let Some(error) = failed {
        if let Some(status) = find_key_mut(&mut row, "mcp-status") {
            status.set_help(format!("{name}: {error}"));
        }
        if let Some(button) = find_key_mut(&mut row, "mcp-view-error") {
            button.set_help(error);
        }
    }
    if needs_auth {
        let busy = s.mcp.mcp.is_busy_on(&open.server, &open.dir, name);
        if let Some(trailing) = find_key_mut(&mut row, "mcp-trailing") {
            let (server, dir, owned) = (open.server.clone(), open.dir.clone(), name.to_owned());
            let switch = Switch::new(true)
                .web()
                .label(name.to_owned())
                .hide_label()
                .disabled(busy)
                .on_toggle_tx(move |s: &mut App, tx: &mut Tx| {
                    mcp::view::toggle_from_ui(s, &server, &dir, &owned, false, tx);
                })
                .build(&kit(p))
                .key("mcp-disable-switch");
            trailing.push_child(switch);
        }
    }
    row
}

fn loading_empty(p: &Pal) -> El {
    row()
        .key("mcp-empty")
        .role("status")
        .w_full()
        .min_h(COMPACT_EMPTY_H)
        .gap(8.0)
        .center()
        .child(activity_ring(p).key("mcp-loading-ring"))
        .child(text("Discovering MCPs…").font(UI).color(p.muted))
}

fn decorate_dialog(s: &App, p: &Pal, modal: &mut El) {
    let Some(open) = s.mcp.mcp.open.as_ref() else { return };
    let loading = dialog_loading(s, &open.server, &open.dir);
    if loading {
        if let Some(empty) = find_key_mut(modal, "mcp-empty") {
            *empty = loading_empty(p);
        } else if let Some(search) = find_key_mut(modal, "mcp-search-field") {
            search.push_child(activity_ring(p).key("mcp-loading-ring"));
        }
    }
    let Some(results) = find_key_mut(modal, "mcp-results") else { return };
    let rows = std::mem::take(&mut results.children);
    let mut global = Vec::new();
    let mut local = Vec::new();
    for row in rows {
        let Some(name) = row.key_ref().and_then(|key| key.strip_prefix("mcp-row-")).map(str::to_owned) else {
            global.push(row);
            continue;
        };
        let row = decorate_row(s, p, row, &name);
        if s.mcp_json.is_local(&name) {
            local.push(row);
        } else {
            global.push(row);
        }
    }
    let mut children = Vec::new();
    if local.is_empty() {
        children.extend(global);
    } else {
        if !global.is_empty() {
            children.push(compact_group_heading(p, "mcp-group-global", "Global MCPs"));
            children.extend(global);
        }
        children.push(compact_group_heading(p, "mcp-group-local", "Local MCPs"));
        children.extend(local);
    }
    results.children = children;
}

pub fn overlays(s: &App, p: &Pal, cx: &Cx<App>) -> Vec<El> {
    let mut out = mcp::view::layer(s, p, cx);
    if s.mcp.mcp.open.is_some()
        && let Some(modal) = out.get_mut(1)
    {
        decorate_dialog(s, p, modal);
        let win = opencode_ui::widgets::dialog_window(cx, s.cfg.zoom);
        let width = opencode_ui::widgets::DialogSize::Large.width(win[0]);
        if let Some(bar) = profile_bar(s, p, width) {
            modal.push_child(bar);
        }
    }
    out.extend(mcp::sign_in::layer(s, p, cx));
    out.extend(mcp::view::sign_out_layer(s, p, cx));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, app, wake_channel};
    use crate::keymap::Scope;
    use opencode_feature_composer_input::slash::SlashHost;
    use opencode_feature_mcp::{Detail, McpRequest};
    use opencode_kit::client::Server;
    use opencode_kit::integration::{McpServer, McpStatus};
    use rune::{Key, KeyEvent, Mods};
    use std::sync::Arc;

    const WAIT: Duration = Duration::from_secs(5);

    fn press(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
        crate::on_key_capture(s, ev, tx) || crate::on_key(s, ev, tx)
    }

    fn key(key: Key) -> KeyEvent {
        KeyEvent { key, mods: Mods::NONE }
    }

    #[test]
    fn dialog_opens_on_error_and_closes_stepwise() {
        let mut s = app();
        let mut tx = Tx::default();
        let dir = s.directory.clone();
        let server = ServerKey::sidecar();
        opencode_feature_mcp::open_dialog(&mut s, dir.clone(), None, &mut tx);
        assert!(s.mcp_modal_open());
        s.mcp.mcp.insert_list(
            &server,
            dir,
            vec![
                McpServer { name: "broken".into(), status: McpStatus::Failed("boom".into()), integration: None },
                McpServer { name: "ok".into(), status: McpStatus::Connected, integration: None },
            ],
            &mut tx,
        );
        assert!(press(&mut s, &key(Key::Enter), &mut tx));
        assert!(matches!(s.mcp.mcp.open.as_ref().unwrap().detail, Detail::Open { .. }));
        assert!(press(&mut s, &key(Key::Escape), &mut tx));
        assert_eq!(s.mcp.mcp.open.as_ref().unwrap().detail, Detail::Closed);
        assert!(press(&mut s, &key(Key::Escape), &mut tx));
        assert!(s.mcp.mcp.open.is_none());
        assert!(s.edit.focused);
    }

    #[test]
    fn options_menu_and_sign_out_prompt_take_escape() {
        let mut s = app();
        let mut tx = Tx::default();
        let server = ServerKey::sidecar();
        let dir = s.directory.clone();
        opencode_feature_mcp::view::open_options(&mut s, &server, &dir, "linear", &mut tx);
        assert!(s.popup.is_open());
        assert!(crate::on_key_capture(&mut s, &key(Key::Escape), &mut tx));
        assert!(!s.popup.is_open());

        opencode_feature_mcp::prompt_sign_out(&mut s, server, &dir, "linear", &mut tx);
        assert!(s.mcp.mcp.sign_out.is_some());
        assert!(press(&mut s, &key(Key::Escape), &mut tx));
        assert!(s.mcp.mcp.sign_out.is_none());
    }

    #[test]
    fn sign_in_dialog_keys_do_not_reach_the_list() {
        let mut s = app();
        let mut tx = Tx::default();
        let dir = s.directory.clone();
        let server = ServerKey::sidecar();
        opencode_feature_mcp::open_dialog(&mut s, dir.clone(), None, &mut tx);
        s.mcp.mcp.insert_list(
            &server,
            dir.clone(),
            vec![McpServer { name: "ok".into(), status: McpStatus::Connected, integration: None }],
            &mut tx,
        );
        s.mcp.mcp.sign_in = Some(opencode_feature_mcp::sign_in::SignIn::failed_auth_preview(
            dir.clone(),
            "ok".into(),
            "ok".into(),
            "attempt".into(),
            "https://auth.example.com".into(),
            "denied".into(),
        ));
        assert!(!press(&mut s, &key(Key::Enter), &mut tx));
        assert!(!s.mcp.mcp.is_busy_on(&server, &dir, "ok"));
        assert!(press(&mut s, &key(Key::Escape), &mut tx));
        assert!(s.mcp.mcp.sign_in.is_none());
        assert!(s.mcp.mcp.open.is_some());
    }

    #[test]
    fn ctrl_tab_cycles_mcp_profiles_inside_the_dialog() {
        let mut s = app();
        let mut tx = Tx::default();
        s.cfg.mcp_profile = Some("work".into());
        s.mcp_json = crate::mcp_json::State::default();
        s.mcp_json.set_profiles(vec!["work".into(), "personal".into()]);
        let dir = s.directory.clone();
        opencode_feature_mcp::open_dialog(&mut s, dir, None, &mut tx);
        assert_eq!(s.mcp_profile().as_deref(), Some("work"));
        let cycle = KeyEvent { key: Key::Tab, mods: Mods { ctrl: true, ..Mods::NONE } };
        assert!(press(&mut s, &cycle, &mut tx));
        assert_eq!(s.mcp_profile().as_deref(), Some("personal"));
        assert!(press(&mut s, &cycle, &mut tx));
        assert_eq!(s.mcp_profile().as_deref(), Some("work"));
    }

    #[test]
    fn unknown_profile_is_rejected() {
        let mut s = app();
        let mut tx = Tx::default();
        s.mcp_json.set_profiles(vec!["work".into()]);
        assert!(!s.set_mcp_profile("missing", &mut tx));
    }

    #[test]
    fn dialog_needs_a_live_server() {
        let mut s = app();
        let mut tx = Tx::default();
        s.toggle_mcp_dialog(&mut tx);
        assert!(!s.mcp_modal_open());
        assert_eq!(s.toasts.shown(), ["MCPs need a live opencode server"]);
    }

    #[test]
    fn shortcut_and_slash_command_are_registered() {
        let s = app();
        assert_eq!(s.keys.label(Scope::Leader, "mcp"), "N");
        assert!(!s.keys.label(Scope::Global, "mcp").is_empty());
        assert!(s.builtin_slash_commands().iter().any(|c| c.id == "cubby.mcp" && c.name == "mcp"));
    }

    #[test]
    fn leader_shift_n_opens_mcp_dialog() {
        let mut s = app();
        let mut tx = Tx::default();
        testing::connect(&mut s, Server::new("http://127.0.0.1:1"));
        let leader = KeyEvent { key: Key::Text("a".into()),
            mods: Mods { ctrl: true, cmd: rune::KeyPlatform::current() != rune::KeyPlatform::Mac, ..Mods::NONE } };
        let shift_n = KeyEvent { key: Key::Text("N".into()), mods: Mods { shift: true, ..Mods::NONE } };
        assert!(press(&mut s, &leader, &mut tx));
        assert!(press(&mut s, &shift_n, &mut tx));
        assert!(s.mcp_modal_open());
    }

    #[test]
    fn server_jobs_are_dropped_without_a_server() {
        let mut s = app();
        let (waker, _woken) = wake_channel();
        s.waker = Some(waker.clone());
        let request = McpRequest::ListServers { dir: "/work".into() };
        McpHost::spawn_job(&mut s, McpJob::Server { delay: Duration::from_secs(1), request });
        assert_eq!(Arc::strong_count(&waker), 2);
        assert!(s.mcp.replies.1.try_recv().is_err());
    }

    #[test]
    fn server_jobs_deliver_the_request_result() {
        let mut s = app();
        testing::connect(&mut s, Server::new("http://127.0.0.1:1"));
        let request = McpRequest::ListServers { dir: "/work".into() };
        McpHost::spawn_job(&mut s, McpJob::Server { delay: Duration::ZERO, request });
        assert!(matches!(s.mcp.replies.1.recv_timeout(WAIT), Ok(McpReply::ServersListed { result: Err(_), .. })));
    }

    fn find_key<'a>(mut el: &'a El, key: &str) -> Option<&'a El> {
        let path = key_path(el, key)?;
        for i in path {
            el = &el.children[i];
        }
        Some(el)
    }

    fn mock_row(name: &str) -> El {
        row()
            .key(format!("mcp-row-{name}"))
            .child(row().key("mcp-trailing").child(row().key("mcp-sign-in")))
    }

    #[test]
    fn needs_auth_rows_get_a_disable_switch() {
        let mut s = app();
        let mut tx = Tx::default();
        let dir = s.directory.clone();
        let server = ServerKey::sidecar();
        opencode_feature_mcp::open_dialog(&mut s, dir.clone(), None, &mut tx);
        s.mcp.mcp.insert_list(
            &server,
            dir,
            vec![
                McpServer { name: "jira".into(), status: McpStatus::NeedsAuth("Sign in".into()), integration: Some("jira".into()) },
                McpServer { name: "ok".into(), status: McpStatus::Connected, integration: None },
            ],
            &mut tx,
        );
        let p = s.pal(true);
        let mut modal = rune::col().key("mcp-modal").child(rune::col().key("mcp-results").children([mock_row("jira"), mock_row("ok")]));
        decorate_dialog(&s, &p, &mut modal);
        let results = find_key(&modal, "mcp-results").unwrap();
        let jira = find_key(&results.children[0], "mcp-row-jira").unwrap();
        let ok = find_key(&results.children[1], "mcp-row-ok").unwrap();
        assert!(find_key(jira, "mcp-disable-switch").is_some());
        assert!(find_key(ok, "mcp-disable-switch").is_none());
        assert_eq!(results.children.iter().map(|row| row.key_ref()).collect::<Vec<_>>(), vec![Some("mcp-row-jira"), Some("mcp-row-ok")]);
    }

    #[test]
    fn loading_shows_a_spinner_while_discovering_and_syncing() {
        let mut s = app();
        let mut tx = Tx::default();
        let dir = s.directory.clone();
        let server = ServerKey::sidecar();
        opencode_feature_mcp::open_dialog(&mut s, dir.clone(), None, &mut tx);
        let p = s.pal(true);
        let mut modal = rune::col().key("mcp-modal").child(rune::col().key("mcp-list").child(row().key("mcp-search-row").child(row().key("mcp-search-field")))).child(row().key("mcp-empty").child(text("No MCP servers")));
        decorate_dialog(&s, &p, &mut modal);
        let empty = find_key(&modal, "mcp-empty").unwrap();
        assert!(find_key(empty, "mcp-loading-ring").is_some());

        s.mcp.mcp.insert_list(&server, dir.clone(), vec![McpServer { name: "docs".into(), status: McpStatus::Connected, integration: None }], &mut tx);
        s.mcp.syncing.insert((server, dir.clone()));
        let mut modal = rune::col()
            .key("mcp-modal")
            .child(rune::col().key("mcp-list").child(row().key("mcp-search-row").child(row().key("mcp-search-field"))))
            .child(rune::col().key("mcp-results").child(mock_row("docs")));
        decorate_dialog(&s, &p, &mut modal);
        let search = find_key(&modal, "mcp-search-field").unwrap();
        assert!(find_key(search, "mcp-loading-ring").is_some());
        assert!(find_key(&modal, "mcp-results").is_some());
    }

    #[test]
    fn failed_connect_updates_the_row_without_a_toast() {
        use opencode_feature_mcp::ToggleOutcome;
        let mut s = app();
        let mut tx = Tx::default();
        let dir = s.directory.clone();
        let server = ServerKey::sidecar();
        opencode_feature_mcp::open_dialog(&mut s, dir.clone(), None, &mut tx);
        let toggle = s.mcp.mcp.reserve_toggle(server.clone(), &dir, "broken").unwrap();
        let reply = McpReply::ToggleSettled {
            toggle,
            outcome: ToggleOutcome::Listed {
                list: vec![McpServer { name: "broken".into(), status: McpStatus::Failed("spawn ENOENT".into()), integration: None }],
                started: None,
            },
        };
        s.mcp.replies.0.send(reply).unwrap();
        assert!(poll(&mut s, &mut tx));
        assert!(s.toasts.shown().is_empty());
        let list = s.mcp.mcp.servers_on(&server, &dir).unwrap();
        assert!(matches!(list[0].status, McpStatus::Failed(_)));
    }

    #[test]
    fn request_failures_still_show_a_toast() {
        use opencode_feature_mcp::ToggleOutcome;
        let mut s = app();
        let mut tx = Tx::default();
        let dir = s.directory.clone();
        let server = ServerKey::sidecar();
        let toggle = s.mcp.mcp.reserve_toggle(server, &dir, "broken").unwrap();
        let reply = McpReply::ToggleSettled { toggle, outcome: ToggleOutcome::Threw("network down".into()) };
        s.mcp.replies.0.send(reply).unwrap();
        assert!(poll(&mut s, &mut tx));
        assert!(!s.toasts.shown().is_empty());
    }

    #[test]
    fn dialog_groups_global_and_local_servers() {
        let mut s = app();
        let mut tx = Tx::default();
        s.mcp_json.set_local(["local-a".into(), "local-b".into()]);
        let dir = s.directory.clone();
        let server = ServerKey::sidecar();
        opencode_feature_mcp::open_dialog(&mut s, dir.clone(), None, &mut tx);
        s.mcp.mcp.insert_list(
            &server,
            dir,
            vec![
                McpServer { name: "global-a".into(), status: McpStatus::Connected, integration: None },
                McpServer { name: "local-a".into(), status: McpStatus::Connected, integration: None },
                McpServer { name: "global-b".into(), status: McpStatus::Connected, integration: None },
                McpServer { name: "local-b".into(), status: McpStatus::Connected, integration: None },
            ],
            &mut tx,
        );
        assert_eq!(dialog_order(&s), ["global-a", "global-b", "local-a", "local-b"]);
        let p = s.pal(true);
        let mut modal = rune::col()
            .key("mcp-modal")
            .child(rune::col().key("mcp-results").children([mock_row("global-a"), mock_row("local-a"), mock_row("global-b"), mock_row("local-b")]));
        decorate_dialog(&s, &p, &mut modal);
        let results = find_key(&modal, "mcp-results").unwrap();
        assert_eq!(
            results.children.iter().map(|row| row.key_ref()).collect::<Vec<_>>(),
            vec![
                Some("mcp-group-global"),
                Some("mcp-row-global-a"),
                Some("mcp-row-global-b"),
                Some("mcp-group-local"),
                Some("mcp-row-local-a"),
                Some("mcp-row-local-b"),
            ]
        );
        assert!(sync_active(&mut s));
        assert_eq!(s.mcp.mcp.open.as_ref().unwrap().active.as_deref(), Some("global-a"));
        let down = key(Key::Down);
        assert!(list_key(&mut s, &down, &mut tx));
        assert_eq!(s.mcp.mcp.open.as_ref().unwrap().active.as_deref(), Some("global-b"));
        assert!(list_key(&mut s, &down, &mut tx));
        assert_eq!(s.mcp.mcp.open.as_ref().unwrap().active.as_deref(), Some("local-a"));
    }

    #[test]
    fn timer_and_deferred_replies_need_no_server() {
        let mut s = app();
        let (waker, woken) = wake_channel();
        s.waker = Some(waker);
        let timer = McpJob::Timer { delay: Duration::from_millis(1), reply: McpReply::None };
        for job in [timer, McpJob::Defer { reply: McpReply::None }] {
            McpHost::spawn_job(&mut s, job);
            woken.recv_timeout(WAIT).unwrap();
            assert!(matches!(s.mcp.replies.1.try_recv(), Ok(McpReply::None)));
        }
    }
}
