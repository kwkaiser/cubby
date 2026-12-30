use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use opencode_feature_mcp::{self as mcp, Mcp, McpHost, McpJob, McpReply};
use opencode_kit::async_task::BoxFuture;
use opencode_kit::servers::ServerKey;
use opencode_pickers::PickerHost;
use opencode_ui::widgets::LABEL;
use rune::{Cursor, Cx, El, Key, KeyEvent, Tx, el, row, text};
use session_view::palette::Pal;

use crate::app::App;
use crate::keymap::Scope;

pub struct State {
    pub mcp: Mcp,
    replies: (Sender<McpReply>, Receiver<McpReply>),
}

impl Default for State {
    fn default() -> Self {
        Self { mcp: Mcp::default(), replies: channel() }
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
        self.nav = None;
        let dir = App::active_directory(self);
        opencode_feature_connect::sync_catalogs(self, Some(dir.clone()));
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
    mcp::key(s, ev, tx)
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let mut changed = false;
    let mut refresh_catalogs = false;
    while let Ok(reply) = s.mcp.replies.1.try_recv() {
        refresh_catalogs |= matches!(&reply, McpReply::ToggleSettled { .. } | McpReply::SignInSynced { .. });
        crate::mcp_json::observe_reply(s, &reply);
        mcp::apply_reply_on(s, &ServerKey::sidecar(), reply, tx);
        changed = true;
    }
    if refresh_catalogs {
        let dir = App::active_directory(s);
        opencode_feature_connect::sync_catalogs(s, Some(dir));
    }
    changed
}

pub fn resync(s: &mut App, dir: &str) {
    mcp::sync_on(s, &ServerKey::sidecar(), dir);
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

pub fn overlays(s: &App, p: &Pal, cx: &Cx<App>) -> Vec<El> {
    let mut out = mcp::view::layer(s, p, cx);
    if s.mcp.mcp.open.is_some()
        && let Some(modal) = out.get_mut(1)
    {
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
        assert_eq!(s.keys.label(Scope::Leader, "mcp"), "m");
        assert!(!s.keys.label(Scope::Global, "mcp").is_empty());
        assert!(s.builtin_slash_commands().iter().any(|c| c.id == "cubby.mcp" && c.name == "mcp"));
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
