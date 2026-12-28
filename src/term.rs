use std::sync::mpsc::{Receiver, Sender, channel};

use opencode_feature_terminal_surface as ts;
use opencode_kit::client::Server;
use opencode_kit::model::SessionInfo;
use opencode_kit::persistent_pty::TerminalCreate;
use rune::{Cx, El, Ime, KeyEvent, Tx, col};
use rune_knobs::Knobs;
use session_view::palette::Pal;
use ts::{TerminalJob, TerminalPane, TerminalReply, TerminalSurfaceHost, TerminalWorkspace};

use crate::app::App;

#[derive(Clone, Copy)]
pub struct Goto {
    pub n: u8,
    pub worktree: bool,
}

pub struct Terminals {
    pub pane: TerminalPane,
    pub shown: std::collections::HashMap<String, String>,
    pub pending: Option<(String, Goto)>,
    pub queued: Option<Goto>,
    pub naming: std::collections::HashMap<String, (u8, Vec<String>)>,
    pub creating: Option<(Goto, Receiver<Result<SessionInfo, String>>)>,
    pub area: (f32, f32),
    replies: (Sender<TerminalReply>, Receiver<TerminalReply>),
}

impl Default for Terminals {
    fn default() -> Self {
        Self {
            pane: TerminalPane::default(),
            shown: Default::default(),
            pending: None,
            queued: None,
            naming: Default::default(),
            creating: None,
            area: (900.0, 700.0),
            replies: channel(),
        }
    }
}

pub struct Tab {
    pub number: u8,
    pub id: String,
    pub title: String,
}

fn tab_number(title: &str) -> Option<u8> {
    let digits: String = title.chars().take_while(|c| c.is_ascii_digit()).collect();
    let rest = &title[digits.len()..];
    if digits.is_empty() || !(rest.is_empty() || rest.starts_with(':')) {
        return None;
    }
    digits.parse().ok().filter(|n| (2..=10).contains(n))
}

pub fn tabs(s: &App, sid: &str) -> Vec<Tab> {
    let wk = ts::terminal_workspace_key_for_session(s, sid);
    let Some(ws) = s.terms.pane.workspaces.get(&wk) else { return Vec::new() };
    let mut out: Vec<Tab> = Vec::new();
    let mut loose = Vec::new();
    for t in &ws.tabs {
        match tab_number(&t.title) {
            Some(n) if !out.iter().any(|o| o.number == n) => out.push(Tab { number: n, id: t.id.clone(), title: t.title.clone() }),
            _ => loose.push(t),
        }
    }
    for t in loose {
        let Some(n) = (2..=10u8).find(|n| !out.iter().any(|o| o.number == *n)) else { break };
        out.push(Tab { number: n, id: t.id.clone(), title: t.title.clone() });
    }
    out.sort_by_key(|t| t.number);
    out
}

pub fn label(t: &Tab) -> String {
    match t.title.split_once(':') {
        Some((_, name)) if tab_number(&t.title).is_some() && !name.is_empty() => format!("{} {name}", t.number),
        _ if tab_number(&t.title).is_some() => format!("{} terminal", t.number),
        _ => format!("{} {}", t.number, t.title),
    }
}

pub fn shown(s: &App) -> Option<(&str, &str)> {
    let sid = s.active.as_deref()?;
    let id = s.terms.shown.get(sid)?;
    Some((sid, id.as_str()))
}

pub fn active_number(s: &App) -> u8 {
    match shown(s) {
        Some((sid, id)) => tabs(s, sid).iter().find(|t| t.id == id).map_or(1, |t| t.number),
        None => 1,
    }
}

fn show(s: &mut App, sid: &str, id: &str, tx: &mut Tx) {
    let wk = ts::terminal_workspace_key_for_session(s, sid);
    ts::select_terminal_tab(s, &wk, id);
    s.terms.shown.insert(sid.to_owned(), id.to_owned());
    s.unseen_since = None;
    s.edit.focused = false;
    ts::focus_terminal_surface(s);
    tx.focus(ts::grid::SCREEN_KEY, tx.focus_visible());
    tx.instant();
}

pub fn show_chat(s: &mut App, tx: &mut Tx) {
    if let Some(sid) = s.active.clone() {
        s.terms.shown.remove(&sid);
        s.unseen_since = None;
        s.land_place(&sid, tx);
    }
    s.edit.focused = true;
    tx.focus("prompt", tx.focus_visible());
    tx.instant();
}

pub fn goto_tab(s: &mut App, n: u8, tx: &mut Tx) {
    goto_tab_in(s, n, false, tx);
}

pub fn goto_tmt_tab(s: &mut App, n: u8, tx: &mut Tx) {
    goto_tab_in(s, n, true, tx);
}

fn goto_tab_in(s: &mut App, n: u8, worktree: bool, tx: &mut Tx) {
    s.nav = None;
    if n <= 1 {
        return show_chat(s, tx);
    }
    let go = Goto { n, worktree };
    if !s.sessions_loaded || s.pending_open.is_some() || s.terms.creating.is_some() {
        s.terms.queued = Some(go);
        tx.instant();
        return;
    }
    let Some(sid) = s.active.clone().filter(|id| s.session(id).is_some()) else {
        return create_session_for(s, go, tx);
    };
    if let Some(t) = tabs(s, &sid).into_iter().find(|t| t.number == n) {
        return show(s, &sid, &t.id, tx);
    }
    let Some(srv) = s.link().map(|l| l.server.clone()) else {
        s.status = Some("Terminals need a live opencode server".into());
        return;
    };
    let wk = ts::terminal_workspace_key_for_session(s, &sid);
    ts::ensure_terminal_workspace_hydrated(s, &wk);
    if ts::calls::listing(s, &wk) {
        s.terms.pending = Some((sid, go));
        return;
    }
    let session_dir = s.session(&sid).map(|i| i.directory.to_string()).unwrap_or_else(|| s.directory.clone());
    let directory = if worktree {
        let Some(dir) = crate::tmt::recent_worktree(s) else {
            s.status = Some("No TMT task worktree found".into());
            tx.instant();
            return;
        };
        dir
    } else {
        session_dir.clone()
    };
    s.terms.pane.workspaces.entry(wk.clone()).or_insert_with(|| {
        let mut w = TerminalWorkspace::default();
        w.directory = session_dir.clone();
        w
    });
    let create = TerminalCreate::new(n.to_string()).cwd(Some(directory));
    let known = s.terms.pane.workspaces.get(&wk).map(|w| w.tabs.iter().map(|t| t.id.clone()).collect()).unwrap_or_default();
    s.terms.naming.insert(sid.clone(), (n, known));
    ts::calls::create(s, &srv, &wk, sid.clone(), create, ts::calls::After::Pane { session: sid, pane: None });
    tx.instant();
}

fn create_session_for(s: &mut App, go: Goto, tx: &mut Tx) {
    let Some(srv) = s.link().map(|l| l.server.clone()) else {
        s.status = Some("Terminals need a live opencode server".into());
        return;
    };
    let dir = s.directory.clone();
    let recv = crate::ui::background("cubby-session", s.waker.clone(), async move { srv.create_session(&dir).await.map_err(|e| e.to_string()) });
    s.terms.creating = Some((go, recv));
    tx.instant();
}

pub fn close_current(s: &mut App, tx: &mut Tx) {
    let Some((sid, id)) = shown(s).map(|(a, b)| (a.to_owned(), b.to_owned())) else { return };
    let wk = ts::terminal_workspace_key_for_session(s, &sid);
    s.terms.shown.remove(&sid);
    ts::close_terminal_tab(s, &wk, &id, tx);
    show_chat(s, tx);
}

pub fn send_leader(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if tx.focused() == Some(ts::grid::SCREEN_KEY) {
        return ts::key_terminal(s, ev, tx);
    }
    false
}

pub fn key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if shown(s).is_none() || !ts::key_terminal(s, ev, tx) {
        return false;
    }
    if ev.key == rune::Key::Enter {
        s.terms.pane.clear_held_keys();
    }
    true
}

pub fn ime(s: &mut App, ime: &Ime) -> bool {
    shown(s).is_some() && ts::ime_terminal(s, ime)
}

pub fn event(s: &mut App, ty: &str, data: &serde_json::Value) -> bool {
    (ty.starts_with("pty.") || ty.starts_with("persistent-pty.")) && ts::apply_pty_event(s, ty, data)
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let mut changed = false;
    while let Ok(reply) = s.terms.replies.1.try_recv() {
        ts::apply_reply(s, reply, tx);
        changed = true;
    }
    if let Some((go, rx)) = &s.terms.creating
        && let Ok(result) = rx.try_recv()
    {
        let go = *go;
        s.terms.creating = None;
        match result {
            Ok(info) => {
                let id = info.id.to_string();
                s.sessions.insert(0, info);
                s.open_session(&id, tx);
                goto_tab_in(s, go.n, go.worktree, tx);
            }
            Err(e) => s.status = Some(format!("Couldn't start a session: {e}")),
        }
        changed = true;
    }
    if let Some(go) = s.terms.queued
        && s.sessions_loaded
        && s.pending_open.is_none()
        && s.terms.creating.is_none()
    {
        s.terms.queued = None;
        goto_tab_in(s, go.n, go.worktree, tx);
        changed = true;
    }
    if let Some((sid, go)) = s.terms.pending.clone() {
        let wk = ts::terminal_workspace_key_for_session(s, &sid);
        if !ts::calls::listing(s, &wk) {
            s.terms.pending = None;
            if s.active.as_deref() == Some(sid.as_str()) {
                goto_tab_in(s, go.n, go.worktree, tx);
            }
            changed = true;
        }
    }
    if let Some(sid) = s.active.clone()
        && s.link().is_some()
        && s.session(&sid).is_some()
    {
        let wk = ts::terminal_workspace_key_for_session(s, &sid);
        if !s.terms.pane.workspaces.contains_key(&wk) && !ts::calls::listing(s, &wk) {
            changed |= ts::ensure_terminal_workspace_hydrated(s, &wk);
        }
    }
    changed |= ts::poll_panel(s, tx);
    pin_names(s);
    if let Some(sid) = s.active.clone()
        && let Some(id) = s.terms.shown.get(&sid).cloned()
        && !tabs(s, &sid).iter().any(|t| t.id == id)
        && !ts::calls::listing(s, &ts::terminal_workspace_key_for_session(s, &sid))
    {
        s.terms.shown.remove(&sid);
        s.unseen_since = None;
        s.edit.focused = true;
        tx.focus("prompt", tx.focus_visible());
        changed = true;
    }
    changed
}

pub fn surface(s: &App, p: &Pal, cx: &Cx<App>, sid: &str, id: &str) -> El {
    let scale = cx.env().scale;
    col()
        .key(format!("terminal-{id}"))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(ts::surface(s, p, sid, id, s.terms.area, scale, true))
}

impl opencode_kernel::AppFeedback for App {
    fn toast_say(&mut self, title: String, _description: String) {
        self.status = Some(title);
    }
    fn toast_fail(&mut self, title: String, description: String) {
        self.status = Some(if description.is_empty() { title } else { format!("{title}: {description}") });
    }
}

impl opencode_kernel::AppOverlays for App {}

impl TerminalSurfaceHost for App {
    fn terminal(&self) -> &TerminalPane {
        &self.terms.pane
    }
    fn terminal_mut(&mut self) -> &mut TerminalPane {
        &mut self.terms.pane
    }
    fn session_directory(&self, sid: &str) -> Option<&str> {
        self.session(sid).map(|i| i.directory.as_str()).filter(|d| !d.is_empty())
    }
    fn draft_directory(&self) -> &str {
        &self.directory
    }
    fn live_server(&self) -> Option<&Server> {
        self.link().map(|l| &l.server)
    }
    fn is_composer_focused(&self) -> bool {
        self.edit.focused
    }
    fn knobs(&self) -> &Knobs {
        &self.knobs
    }
    fn terminal_dark_default(&self) -> bool {
        self.dark
    }
    fn terminal_pane_estimate(&self, _session_id: Option<&str>) -> (f32, f32) {
        self.terms.area
    }
    fn focus_side_pane(&mut self, _tab: Option<(&str, &str)>) {
        self.edit.focused = false;
    }
    fn read_clipboard_for_paste(&mut self, ws_key: String, tab_id: String, tx: &mut Tx) {
        ts::input::read_clipboard_into_terminal::<App>(ws_key, tab_id, tx);
    }
    fn keeping_keyboard(&mut self, f: &mut dyn FnMut(&mut dyn TerminalSurfaceHost)) {
        f(self);
    }
    fn is_side_focused(&self) -> bool {
        shown(self).is_some() && !self.edit.focused && self.nav.is_none() && self.dir_prompt.is_none() && self.rename.is_none() && !self.help && self.tag_picker.is_none() && self.task_picker.is_none()
    }
    fn focused_pane_shown_tab(&self) -> Option<String> {
        shown(self).map(|(_, id)| ts::panel_key(id))
    }
    fn side_tab_visible(&self, key: &str) -> bool {
        shown(self).is_some_and(|(_, id)| ts::panel_key(id) == key)
    }
    fn session_has_terminal_tabs(&self, sid: &str) -> bool {
        !tabs(self, sid).is_empty()
    }
    fn show_side_tab(&mut self, sid: &str, key: &str, _target: Option<ts::PaneTarget>) {
        let Some(id) = key.strip_prefix("terminal:") else { return };
        self.terms.shown.insert(sid.to_owned(), id.to_owned());
        self.unseen_since = None;
    }
    fn show_pane_tab(&mut self, sid: &str, key: &str, target: Option<ts::PaneTarget>, tx: &mut Tx) {
        self.show_side_tab(sid, key, target);
        if self.active.as_deref() == Some(sid) {
            self.edit.focused = false;
            tx.focus(ts::grid::SCREEN_KEY, tx.focus_visible());
        }
        tx.instant();
    }
    fn hide_side_tab(&mut self, key: &str, tx: &mut Tx) {
        if self.side_tab_visible(key) {
            show_chat(self, tx);
        }
    }
    fn close_side_tab(&mut self, key: &str, tx: &mut Tx) {
        if let Some(sid) = self.active.clone()
            && let Some(id) = key.strip_prefix("terminal:")
        {
            let wk = ts::terminal_workspace_key_for_session(self, &sid);
            ts::close_terminal_tab(self, &wk, id, tx);
        }
        self.hide_side_tab(key, tx);
    }
    fn spawn_job(&mut self, job: TerminalJob) {
        let Some(srv) = self.link().map(|l| l.server.clone()) else { return };
        let send = self.terms.replies.0.clone();
        let waker = self.waker.clone();
        let _ = opencode_kit::async_task::spawn_async("cubby-terminal", async move {
            let reply = ts::execute_job(&srv, job).await;
            let _ = send.send(reply);
            if let Some(w) = waker {
                w();
            }
        });
    }
}

fn pin_names(s: &mut App) {
    if s.terms.naming.is_empty() {
        return;
    }
    let Some(srv) = s.link().map(|l| l.server.clone()) else { return };
    let pending: Vec<(String, (u8, Vec<String>))> = s.terms.naming.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    for (sid, (n, known)) in pending {
        let wk = ts::terminal_workspace_key_for_session(s, &sid);
        let name = n.to_string();
        let Some(ws) = s.terms.pane.workspaces.get_mut(&wk) else { continue };
        let Some(tab) = ws.tabs.iter_mut().find(|t| !t.custom_title && !known.contains(&t.id)) else { continue };
        tab.custom_title = true;
        tab.title = name.clone();
        let id = tab.id.clone();
        s.terms.naming.remove(&sid);
        let srv = srv.clone();
        let _ = opencode_kit::async_task::spawn_async("cubby-terminal-name", async move {
            let _ = srv.terminal_rename(&id, Some(&name)).await;
        });
    }
}
