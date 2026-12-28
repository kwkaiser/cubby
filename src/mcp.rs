use std::sync::mpsc::{Receiver, Sender, channel};

use opencode_feature_mcp::{self as mcp, Mcp, McpHost, McpJob, McpReply};
use opencode_kit::servers::ServerKey;
use opencode_pickers::PickerHost;
use rune::{Cx, El, Key, KeyEvent, Tx};
use session_view::palette::Pal;

use crate::app::App;

pub struct State {
    pub mcp: Mcp,
    replies: (Sender<McpReply>, Receiver<McpReply>),
}

impl Default for State {
    fn default() -> Self {
        Self { mcp: Mcp::default(), replies: channel() }
    }
}

fn active_directory(s: &App) -> String {
    s.active.as_deref().and_then(|id| s.session_dir(id)).unwrap_or_else(|| s.directory.clone())
}

impl App {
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
            self.status = Some("MCPs need a live opencode server".into());
            return;
        }
        if !matches!(self.providers.connect.modal, opencode_feature_connect::Modal::Closed) {
            return;
        }
        self.nav = None;
        let dir = active_directory(self);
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
        active_directory(self)
    }
    fn can_write(&self) -> bool {
        self.link().is_some()
    }
    fn before_dialog_open(&mut self) {
        self.close_picker(false);
        self.edit.focused = false;
    }
    fn auto_focus_composer(&mut self, tx: &mut Tx) {
        self.edit.focused = true;
        tx.focus("prompt", tx.focus_visible());
    }
    fn integration_on(&self, server: &ServerKey, dir: &str, id: &str) -> Option<opencode_kit::integration::Integration> {
        self.providers.catalogs.integration_of(server, Some(dir), id).cloned()
    }
    fn open_external(&mut self, url: &str, tx: &mut Tx) {
        let _ = tx.open_url_redacted(url);
    }
    fn spawn_job(&mut self, job: McpJob) {
        let send = self.mcp.replies.0.clone();
        let waker = self.waker.clone();
        let (delay, request, reply) = match job {
            McpJob::Server { delay, request } => (delay, Some(request), None),
            McpJob::Timer { delay, reply } => (delay, None, Some(reply)),
            McpJob::Defer { reply } => (std::time::Duration::ZERO, None, Some(reply)),
        };
        let server = self.link().map(|l| l.server.clone());
        if request.is_some() && server.is_none() {
            return;
        }
        let _ = opencode_kit::async_task::spawn_async("cubby-mcp", async move {
            if !delay.is_zero() {
                opencode_kit::async_task::sleep_async(delay).await;
            }
            let reply = match (request, server) {
                (Some(request), Some(srv)) => mcp::execute_request(&srv, request).await,
                _ => reply.unwrap_or(McpReply::None),
            };
            let _ = send.send(reply);
            if let Some(w) = waker {
                w();
            }
        });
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
        let dir = active_directory(s);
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

pub fn overlays(s: &App, p: &Pal, cx: &Cx<App>) -> Vec<El> {
    let mut out = mcp::view::layer(s, p, cx);
    out.extend(mcp::sign_in::layer(s, p, cx));
    out.extend(mcp::view::sign_out_layer(s, p, cx));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Scope;
    use opencode_feature_composer_input::slash::SlashHost;
    use opencode_feature_mcp::Detail;
    use opencode_kit::integration::{McpServer, McpStatus};
    use rune::{Key, KeyEvent, Mods};

    fn app() -> App {
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        s.keys = crate::keymap::Keymap::new(&Default::default()).0;
        s
    }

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
    fn dialog_needs_a_live_server() {
        let mut s = app();
        let mut tx = Tx::default();
        s.toggle_mcp_dialog(&mut tx);
        assert!(!s.mcp_modal_open());
        assert_eq!(s.status.as_deref(), Some("MCPs need a live opencode server"));
    }

    #[test]
    fn shortcut_and_slash_command_are_registered() {
        let s = app();
        assert_eq!(s.keys.label(Scope::Leader, "mcp"), "m");
        assert!(!s.keys.label(Scope::Global, "mcp").is_empty());
        assert!(s.builtin_slash_commands().iter().any(|c| c.id == "cubby.mcp" && c.name == "mcp"));
    }
}
