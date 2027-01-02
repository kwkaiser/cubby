mod hosts;
pub mod link;
pub mod panels;
pub mod prefetch;
mod subagents;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Receiver;

use opencode_feature_composer_input::prompt_history::PromptHistory;
use opencode_feature_composer_input::{slash, suggestions};
use opencode_kit::client::{Prompt, Request, Write};
use opencode_kit::model::{Message, SessionInfo, Transcript};
use opencode_pickers::{PickerHost, Pickers};
use rune::{KeyEvent, TextEdit, Tx, Waker};
use rune_knobs::Knobs;
use session_view::ViewState;
use session_view::arrivals::Arrivals;
use session_view::composer::history::Entry;
use session_view::palette::Pal;

use crate::config::{self, Config};
use link::{Catalog, Conn};
use panels::{PANEL_MAX, PANEL_MIN, SIDEBAR_MAX, SIDEBAR_MIN};

pub const DRAFT_KEY: &str = "\0draft";
const UNSEEN_DWELL: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentState {
    Done,
    Working,
    Attention,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Steps,
    Voice,
    Review,
    Plugin(u16, u16),
}

pub struct App {
    pub cfg: Config,
    pub directory: String,
    pub knobs: Knobs,
    pub clock: f64,
    pub waker: Option<Waker>,
    pub headless: bool,
    pub view: ViewState,
    pub arrivals: Arrivals,
    pub conn: Conn,
    pub catalog: Option<Receiver<Catalog>>,
    pub sessions: Vec<SessionInfo>,
    pub sessions_epoch: u64,
    pub session_poll: crate::session_poll::State,
    pub active: Option<String>,
    pub transcripts: HashMap<String, Transcript>,
    pub transcript_revs: HashMap<String, u64>,
    pub pending_sessions: HashSet<String>,
    pub prefetches: Vec<Receiver<prefetch::PrefetchResult>>,
    pub prefetched: Vec<String>,
    pub hover_prefetch: Option<(String, f64)>,
    pub busy: HashSet<String>,
    pub sync: crate::sync::State,
    pub recovery: crate::recovery::State,
    pub unseen: HashSet<String>,
    pub unseen_since: Option<(String, f64)>,
    pub edit: TextEdit,
    pub drafts: HashMap<String, TextEdit>,
    pub history: PromptHistory,
    pub shell: crate::shell::State,
    pub suggest: suggestions::Suggest,
    pub slash: slash::Slash,
    pub mentions: crate::suggest::Mentions,
    pub pickers: Pickers,
    pub confirm: Option<crate::archive::Confirm>,
    pub pending_open: Option<String>,
    pub sessions_loaded: bool,
    pub dock: session_view::dock::Dock,
    pub pending: Vec<opencode_kit::model::Pending>,
    pub replying: HashSet<String>,
    pub perm_menu: Option<String>,
    pub panel: Option<Panel>,
    pub panel_fullscreen: bool,
    pub find: opencode_feature_find::Find,
    pub find_was_open: bool,
    pub search: crate::search::SessionSearch,
    pub themes: crate::theme::Themes,
    pub plugins: crate::plugins::Plugins,
    pub plugin_dialog: Option<(String, serde_json::Value)>,
    pub composer_mode: Option<String>,
    pub composer_vim: Option<crate::vim::Composer>,
    pub modal_vim: HashMap<String, crate::vim::Vim>,
    pub review: crate::review::Review,
    pub review_field_parked: bool,
    pub task_cache: RefCell<Option<(String, Option<crate::tmt::TaskContext>)>>,
    pub dictation: opencode_feature_dictation::Dictation,
    pub voice_call: crate::voice_call::State,
    pub settings: crate::settings::State,
    pub leader_dictate: bool,
    pub blurred: bool,
    pub dark: bool,
    pub dark_seen: Cell<bool>,
    pub scheme: Option<rune::ColorScheme>,
    pub drawer: Cell<Option<(Panel, Option<f64>)>>,
    pub sidebar_open: bool,
    pub sidebar_live: rune::Live<f32>,
    pub sidebar_dragging: bool,
    pub panel_live: rune::Live<f32>,
    pub panel_dragging: bool,
    pub window_w: f32,
    pub session_content_w: f32,
    pub steps: Option<(String, Option<String>)>,
    pub steps_open: HashSet<String>,
    pub steps_closing: HashMap<String, f64>,
    pub steps_cache: RefCell<Option<crate::steps::StepsCache>>,
    pub steps_stamp: u64,
    pub detail_preset: Option<usize>,
    pub remote: crate::remote::Store,
    pub pair: Option<crate::remote::PairDialog>,
    pub servers_dialog: Option<crate::remote::ServersDialog>,
    pub tags: crate::tags::Tags,
    pub auto_tags: crate::autotag::State,
    pub default_model: crate::default_model::State,
    pub tag_sync: crate::tag_sync::State,
    pub children: HashMap<String, Vec<SessionInfo>>,
    pub children_asked: HashSet<String>,
    pub nav: Option<String>,
    pub leader: Option<f64>,
    pub archive: crate::archive::Archive,
    pub providers: crate::connect::State,
    pub mcp: crate::mcp::State,
    pub mcp_json: crate::mcp_json::State,
    pub skills: crate::skills::State,
    pub popup: opencode_ui::popup::Popup<App>,
    pub dir_prompt: Option<crate::workspace::Prompt>,
    pub terms: crate::term::Terminals,
    pub tag_picker: Option<crate::tags::Picker>,
    pub task_picker: Option<crate::tasks::TaskPicker>,
    pub filter: Vec<String>,
    pub filter_ui: Option<crate::picker::FuzzyList<String>>,
    pub strokes: Vec<KeyEvent>,
    pub keys: crate::keymap::Keymap,
    pub help: bool,
    pub rename: Option<crate::keys::Rename>,
    pub toasts: crate::toasts::State,
}

impl App {
    pub fn init() -> Self {
        let (mut cfg, config_error) = config::load();
        let (keys, key_errors) = crate::keymap::Keymap::new(&cfg.keys);
        let providers = crate::connect::State::new(&cfg.providers);
        let tags = crate::tags::Tags::load();
        if let Some(width) = tags.sidebar_width {
            cfg.sidebar_width = width;
        }
        cfg.sidebar_width = cfg.sidebar_width.clamp(SIDEBAR_MIN, SIDEBAR_MAX);
        if let Some(width) = tags.panel_width {
            cfg.panel_width = width;
        }
        cfg.panel_width = cfg.panel_width.clamp(PANEL_MIN, PANEL_MAX);
        let sidebar_live = rune::Live::new(cfg.sidebar_width);
        let panel_live = rune::Live::new(cfg.panel_width);
        let directory = arg("--dir")
            .or(tags.current.clone().filter(|d| std::path::Path::new(d).is_dir()))
            .or_else(|| cfg.directory.clone())
            .or_else(|| std::env::current_dir().ok().map(|d| d.display().to_string()))
            .unwrap_or_default();
        let mut edit = TextEdit::new("");
        edit.focused = true;
        let mut app = Self {
            directory,
            knobs: Knobs::default(),
            clock: 0.0,
            waker: None,
            headless: false,
            view: ViewState::default(),
            arrivals: Arrivals::default(),
            conn: Conn::Failed("not started".into()),
            catalog: None,
            sessions: Vec::new(),
            sessions_epoch: 0,
            session_poll: Default::default(),
            active: None,
            transcripts: HashMap::new(),
            transcript_revs: HashMap::new(),
            pending_sessions: HashSet::new(),
            prefetches: Vec::new(),
            prefetched: Vec::new(),
            hover_prefetch: None,
            busy: HashSet::new(),
            sync: Default::default(),
            recovery: Default::default(),
            unseen: HashSet::new(),
            unseen_since: None,
            edit,
            drafts: HashMap::new(),
            history: PromptHistory::default(),
            shell: Default::default(),
            suggest: Default::default(),
            slash: Default::default(),
            mentions: Default::default(),
            pickers: Pickers::default(),
            confirm: None,
            pending_open: arg("--session"),
            sessions_loaded: false,
            dock: Default::default(),
            pending: Vec::new(),
            replying: HashSet::new(),
            perm_menu: None,
            panel: None,
            panel_fullscreen: false,
            find: Default::default(),
            find_was_open: false,
            search: Default::default(),
            themes: Default::default(),
            plugins: Default::default(),
            plugin_dialog: None,
            composer_mode: None,
            composer_vim: None,
            modal_vim: HashMap::new(),
            review: Default::default(),
            review_field_parked: false,
            task_cache: RefCell::new(None),
            dictation: Default::default(),
            voice_call: crate::voice_call::State::load(),
            settings: Default::default(),
            leader_dictate: false,
            blurred: false,
            dark: true,
            dark_seen: Cell::new(true),
            scheme: None,
            drawer: Cell::new(None),
            sidebar_open: true,
            sidebar_live,
            sidebar_dragging: false,
            panel_live,
            panel_dragging: false,
            window_w: 0.0,
            session_content_w: session_view::style::CONTENT_W,
            steps: None,
            steps_open: HashSet::new(),
            steps_closing: HashMap::new(),
            steps_cache: RefCell::new(None),
            steps_stamp: 0,
            detail_preset: None,
            remote: crate::remote::Store::load(),
            pair: None,
            servers_dialog: None,
            tags,
            auto_tags: Default::default(),
            default_model: Default::default(),
            tag_sync: Default::default(),
            children: HashMap::new(),
            children_asked: HashSet::new(),
            nav: None,
            leader: None,
            archive: Default::default(),
            providers,
            mcp: Default::default(),
            mcp_json: crate::mcp_json::State::load(),
            skills: crate::skills::State::load(),
            popup: Default::default(),
            dir_prompt: None,
            terms: Default::default(),
            tag_picker: None,
            task_picker: None,
            filter: Vec::new(),
            filter_ui: None,
            strokes: Vec::new(),
            keys,
            help: false,
            rename: None,
            toasts: Default::default(),
            cfg,
        };
        app.startup_errors(config_error, &key_errors);
        app
    }

    pub fn setup(&mut self, waker: Waker) {
        self.headless = std::env::args().any(|a| a == "--snap" || a == "--tree" || a == "--trace" || a == "--frames");
        self.waker = Some(waker.clone());
        self.view.setup(waker.clone(), self.headless);
        opencode_feature_find::setup(self, waker.clone());
        self.start_plugins(Some(waker.clone()));
        if let Some(want) = arg("--panel") {
            let panel = match want.as_str() {
                "voice" => Some(Panel::Voice),
                "steps" => Some(Panel::Steps),
                "review" => self.review_panel(),
                want => {
                    let (plugin, panel) = want.split_once(':').unwrap_or((want, ""));
                    self.plugin_panel_id(plugin, panel).or_else(|| self.first_plugin_panel(plugin))
                }
            };
            if panel.is_some() {
                self.panel = panel;
                self.edit.focused = false;
            }
        }
        if self.headless && !std::env::args().any(|a| a == "--live") {
            return;
        }
        if !self.headless {
            self.auto_tags = crate::autotag::State::load();
            self.auto_tags.apply_saved_model(&mut self.cfg.auto_tags);
        }
        self.default_model = crate::default_model::State::load();
        if self.headless {
            self.default_model = std::mem::take(&mut self.default_model).read_only();
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let cfg = self.cfg.clone();
        let paired = self.remote.selected().cloned();
        std::thread::spawn(move || {
            let _ = tx.send(crate::service::ensure(&cfg, paired.as_ref()));
            waker();
        });
        self.conn = Conn::Connecting(rx);
    }

    pub fn start_plugins(&mut self, waker: Option<Waker>) {
        self.plugins.boot(&self.cfg.disabled_plugins, self.cfg.plugins.clone(), waker);
        self.review.enabled = !self.cfg.disabled_plugins.iter().any(|id| id == crate::review::PLUGIN);
        self.start_vim();
    }

    pub fn request_session(&mut self, id: &str) {
        if self.transcripts.contains_key(id) || self.pending_sessions.contains(id) {
            return;
        }
        self.pending_sessions.insert(id.to_owned());
        self.read(Request::Session(id.to_owned()));
    }

    pub fn refresh_session(&mut self, id: &str) {
        self.pending_sessions.insert(id.to_owned());
        self.read(Request::Session(id.to_owned()));
    }

    pub fn now_ms(&self) -> i64 {
        crate::ui::now_ms()
    }

    pub fn session(&self, id: &str) -> Option<&SessionInfo> {
        self.sessions
            .iter()
            .find(|s| &*s.id == id)
            .or_else(|| self.archived_session(id))
            .or_else(|| self.children.values().flatten().find(|s| &*s.id == id))
    }

    pub fn refresh_sessions(&mut self) {
        self.sessions_epoch += 1;
        self.session_poll.hurry();
        self.read(Request::Sessions { epoch: self.sessions_epoch });
    }

    pub(crate) fn draft_key(&self) -> String {
        self.active.clone().unwrap_or_else(|| DRAFT_KEY.to_owned())
    }

    pub(crate) fn park_draft(&mut self) {
        let key = self.draft_key();
        if self.edit.text.is_empty() {
            self.drafts.remove(&key);
        } else {
            self.drafts.insert(key, self.edit.clone());
        }
    }

    pub fn land_place(&mut self, id: &str, tx: &mut Tx) -> bool {
        if !self.view.ends.due(id) || self.terms.shown.contains_key(id) || !self.transcripts.contains_key(id) {
            return false;
        }
        self.view.ends.land(id, tx);
        true
    }

    pub(crate) fn enter_session(&mut self, id: &str, tx: &mut Tx) {
        crate::voice_call::close_on_session_switch(self, tx);
        self.active = Some(id.to_owned());
        self.edit = self.drafts.remove(id).unwrap_or_default();
        suggestions::suggest_drop(self);
        self.unseen_since = None;
        self.confirm = None;
        self.prefetched.retain(|s| s != id);
        self.view.expanded.clear();
        self.shell.refold();
        if let Some(t) = self.transcripts.get(id) {
            self.view.media.transcript_ready(t);
            self.refresh_stale(id);
        } else {
            self.request_session(id);
        }
        self.load_pending(id);
        self.edit.focused = !self.terms.shown.contains_key(id) && !self.panel_owns_focus();
        if !self.view.ends.try_reopen_at_end(id) {
            self.view.ends.reopen(id);
        }
        self.land_place(id, tx);
        self.want_children();
        tx.instant();
    }

    pub fn open_session(&mut self, id: &str, tx: &mut Tx) {
        if self.nav.is_some() && self.nav_items().iter().any(|item| item == id) {
            self.nav = Some(id.to_owned());
        }
        if self.active.as_deref() == Some(id) {
            return;
        }
        self.park_draft();
        self.enter_session(id, tx);
    }

    pub fn agent_state(&self, id: &str) -> Option<AgentState> {
        if self.pending.iter().any(|p| p.session() == id) {
            return Some(AgentState::Attention);
        }
        if self.busy.contains(id) || self.shell_running(id) {
            return Some(AgentState::Working);
        }
        self.unseen.contains(id).then_some(AgentState::Done)
    }

    pub fn poll_unseen(&mut self, tx: &mut Tx) -> bool {
        let id = self
            .active
            .clone()
            .filter(|id| !self.blurred && !self.terms.shown.contains_key(id) && self.unseen.contains(id));
        let Some(id) = id else {
            self.unseen_since = None;
            return false;
        };
        let since = match &self.unseen_since {
            Some((at, since)) if at == &id => *since,
            _ => {
                self.unseen_since = Some((id, self.clock));
                tx.wake_after(std::time::Duration::from_secs_f64(UNSEEN_DWELL));
                return false;
            }
        };
        let left = since + UNSEEN_DWELL - self.clock;
        if left <= 0.0 {
            self.unseen.remove(&id);
            self.unseen_since = None;
            return true;
        }
        tx.wake_after(std::time::Duration::from_secs_f64(left));
        false
    }

    pub fn zoom(&mut self, id: &str) {
        let z = match id {
            "zoom-in" => self.cfg.zoom + 0.1,
            "zoom-out" => self.cfg.zoom - 0.1,
            _ => 1.0,
        };
        self.cfg.zoom = (z * 10.0).round().clamp(5.0, 30.0) / 10.0;
    }

    pub fn note_dark(&self, dark: bool) {
        self.dark_seen.set(dark);
    }

    pub fn note_transcript_changed(&mut self, session: &str) {
        let rev = self.transcript_revs.entry(session.to_owned()).or_default();
        *rev = rev.wrapping_add(1);
    }

    pub fn transcript_rev(&self, session: &str) -> u64 {
        self.transcript_revs.get(session).copied().unwrap_or(0)
    }

    pub fn new_session(&mut self, tx: &mut Tx) {
        crate::dictation::cancel(self);
        crate::voice_call::close_on_session_switch(self, tx);
        self.park_draft();
        self.drafts.remove(DRAFT_KEY);
        self.active = None;
        self.unseen_since = None;
        self.confirm = None;
        self.edit = TextEdit::new("");
        self.edit.focused = true;
        suggestions::suggest_drop(self);
        tx.instant();
    }

    pub fn delete_session(&mut self, id: &str, tx: &mut Tx) {
        let next = (self.active.as_deref() == Some(id)).then(|| self.neighbor(id).into_iter().next()).flatten();
        self.write(Write::Delete(id.to_owned()));
        self.sessions.retain(|s| &*s.id != id);
        self.archive.sessions.retain(|s| &*s.id != id);
        for list in self.children.values_mut() {
            list.retain(|s| &*s.id != id);
        }
        self.tags.forget(id);
        self.auto_tags.forget(id);
        self.tag_sync.forget(id);
        self.save_tags();
        crate::voice_call::forget_session(self, id);
        self.transcripts.remove(id);
        self.drafts.remove(id);
        self.busy.remove(id);
        self.view.ends.forget(id);
        self.confirm = None;
        if self.active.as_deref() == Some(id) {
            crate::voice_call::close_on_session_switch(self, tx);
            self.active = None;
            self.edit = TextEdit::new("");
            self.edit.focused = true;
            if let Some(next) = next {
                self.enter_session(&next, tx);
            }
        }
        tx.instant();
    }

    pub fn forced_dark(&self) -> Option<bool> {
        match self.cfg.appearance {
            config::Appearance::Theme => self.themes.polarity,
            config::Appearance::System => None,
            config::Appearance::Dark => Some(true),
            config::Appearance::Light => Some(false),
        }
    }

    pub fn pal(&self, system_dark: bool) -> Pal {
        *session_view::palette::pal(self.forced_dark().unwrap_or(system_dark))
    }

    fn compose(&mut self) -> Option<(String, Prompt)> {
        let text = self.edit.text.trim().to_owned();
        if text.is_empty() {
            return None;
        }
        let mid = opencode_kit::client::message_id();
        let sel = self.selection();
        let variant = self
            .pickers
            .resolve_variant_ref(&sel.agent, &sel.model.provider, &sel.model.id, &sel.model.variant, sel.effort, || false)
            .to_owned();
        let mut prompt = Prompt { id: Some(mid.clone()), text, ..Prompt::default() };
        if !sel.agent.is_empty() {
            prompt.agent = Some(sel.agent.clone());
        }
        if !sel.model.id.is_empty() {
            let mut model = sel.model.clone();
            model.variant = variant;
            prompt.model = Some(model);
        }
        Some((mid, prompt))
    }

    pub fn send_from(&mut self, from: &str, tx: &mut Tx) {
        let raw = self.edit.text.clone();
        let skill = self.slash_skill(raw.trim());
        if skill.is_none() && slash::run_slash(self, &raw, tx) {
            return;
        }
        if self.active.as_ref().is_some_and(|id| self.shell_starting(id)) {
            self.warn("This session is still starting", "Send it again in a moment.");
            return;
        }
        let Some((mid, mut prompt)) = self.compose() else { return };
        if let Some(command) = crate::shell::command(&raw) {
            self.run_shell(command, mid, prompt, tx);
            return;
        }
        prompt.skills.extend(skill);
        crate::suggest::command(self, &mut prompt);
        crate::suggest::wire(self, &mut prompt);
        let entry = Entry::of(&self.edit);
        let draft_key = self.active.is_none().then(|| self.draft_key());
        let message = raw.trim().to_owned();
        let preferred_provider = prompt.model.as_ref().map(|model| model.provider.clone());
        let session = match self.active.clone() {
            Some(session) => {
                if self.is_archived(&session) {
                    self.restore_session(&session, tx);
                }
                self.write(Write::Send { session: session.clone(), prompt: prompt.clone() });
                session
            }
            None => {
                let session = opencode_kit::client::session_id();
                self.write(Write::StartAs { session: session.clone(), directory: self.directory.clone(), prompt: prompt.clone() });
                self.transcripts.insert(session.clone(), Transcript::new(session.clone(), Vec::new()));
                self.note_transcript_changed(&session);
                self.active = Some(session.clone());
                session
            }
        };
        crate::autotag::sent(self, &session, &message, preferred_provider.as_deref());
        if let Some(t) = self.transcripts.get_mut(&session) {
            t.messages.push(Message::User { id: mid.clone(), text: prompt.text.clone().into() });
            self.note_transcript_changed(&session);
        }
        self.set_busy(&session, true);
        self.drafts.remove(&session);
        if let Some(key) = draft_key {
            self.drafts.remove(&key);
        }
        let focused = self.edit.focused;
        self.edit = TextEdit::new("");
        self.edit.focused = focused;
        self.history.add(entry, false);
        suggestions::suggest_drop(self);
        session_view::composer::land(self, &session, &mid, from, tx);
    }

    pub fn settled(&self) -> bool {
        if matches!(self.conn, Conn::Failed(_)) {
            return true;
        }
        self.sessions_loaded
            && self.catalog.is_none()
            && self.pending_open.is_none()
            && !self.mentions.searching()
            && self.active.as_ref().is_none_or(|id| self.transcripts.contains_key(id))
    }
}

pub fn arg(flag: &str) -> Option<String> {
    let mut args = std::env::args();
    while let Some(a) = args.next() {
        if a == flag {
            return args.next();
        }
    }
    None
}

pub fn short_dir(dir: &str) -> String {
    if let Some(home) = std::env::var_os("HOME").and_then(|h| h.into_string().ok())
        && let Some(rest) = dir.strip_prefix(&home)
    {
        return format!("~{rest}");
    }
    dir.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_kit::client::Server;
    use session_view::TimelineHost;
    use prefetch::PREFETCHED_MAX;
    use crate::testing::{app_with, connect};

    fn type_text(s: &mut App, text: &str) {
        s.edit = TextEdit::new(text);
        s.edit.focused = true;
    }

    fn enable_auto_tags(s: &mut App) {
        s.tags.define("cubby");
        s.cfg.auto_tags.enabled = true;
        s.cfg.auto_tags.model = Some("invalid".into());
    }

    #[test]
    fn auto_tags_first_message_in_preexisting_session() {
        let mut s = app_with(&["ses_a"]);
        connect(&mut s, Server::anonymous("http://127.0.0.1:1"));
        enable_auto_tags(&mut s);
        s.active = Some("ses_a".into());
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
        type_text(&mut s, "Fix the flaky deploy");
        let mut tx = Tx::default();
        s.send_from("prompt", &mut tx);
        assert!(s.auto_tags.pending.contains_key("ses_a"));
    }

    fn archive_session(s: &mut App, id: &str) {
        let at = s.sessions.iter().position(|i| &*i.id == id).expect("session");
        let mut info = s.sessions.remove(at);
        info.set_archived(opencode_kit::model::OptTimestamp::some(10));
        s.archive.sessions.push(info);
    }

    #[test]
    fn submitting_a_message_restores_archived_session() {
        let mut s = app_with(&["ses_a", "ses_b"]);
        connect(&mut s, Server::anonymous("http://127.0.0.1:1"));
        archive_session(&mut s, "ses_a");
        s.active = Some("ses_a".into());
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
        type_text(&mut s, "Follow up");
        let mut tx = Tx::default();
        s.send_from("prompt", &mut tx);
        assert!(!s.is_archived("ses_a"));
        assert!(s.sessions.iter().any(|i| &*i.id == "ses_a"));
        assert!(s.archived_session("ses_a").is_none());
    }

    #[test]
    fn empty_submit_leaves_archived_session_archived() {
        let mut s = app_with(&["ses_a"]);
        connect(&mut s, Server::anonymous("http://127.0.0.1:1"));
        archive_session(&mut s, "ses_a");
        s.active = Some("ses_a".into());
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
        type_text(&mut s, "   ");
        let mut tx = Tx::default();
        s.send_from("prompt", &mut tx);
        assert!(s.is_archived("ses_a"));
    }

    #[test]
    fn auto_tags_new_session() {
        let mut s = app_with(&[]);
        connect(&mut s, Server::anonymous("http://127.0.0.1:1"));
        enable_auto_tags(&mut s);
        type_text(&mut s, "Fix the flaky deploy");
        let mut tx = Tx::default();
        s.send_from("prompt", &mut tx);
        assert_eq!(s.auto_tags.pending.len(), 1);
        assert!(s.auto_tags.pending.contains_key(s.active.as_deref().expect("active session")));
    }

    #[test]
    fn auto_tags_does_not_rerun_on_later_messages() {
        let mut s = app_with(&["ses_a"]);
        connect(&mut s, Server::anonymous("http://127.0.0.1:1"));
        enable_auto_tags(&mut s);
        s.active = Some("ses_a".into());
        let messages = opencode_kit::model::parse_messages(&serde_json::json!({ "data": [
            { "id": "msg_1", "type": "user", "time": { "created": 1 }, "text": "hello" },
        ] }));
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), messages));
        type_text(&mut s, "Follow up");
        let mut tx = Tx::default();
        s.send_from("prompt", &mut tx);
        assert!(!s.auto_tags.pending.contains_key("ses_a"));
    }

    #[test]
    fn drafts_stay_with_their_session() {
        let mut s = app_with(&["ses_a", "ses_b"]);
        s.active = Some("ses_a".into());
        type_text(&mut s, "draft for a");
        let mut tx = Tx::default();
        s.open_session("ses_b", &mut tx);
        assert_eq!(s.edit.text, "");
        type_text(&mut s, "draft for b");
        s.open_session("ses_a", &mut tx);
        assert_eq!(s.edit.text, "draft for a");
        s.open_session("ses_b", &mut tx);
        assert_eq!(s.edit.text, "draft for b");
    }

    #[test]
    fn new_session_clears_the_draft_after_parking_the_session() {
        let mut s = app_with(&["ses_a", "ses_b"]);
        s.active = Some("ses_a".into());
        type_text(&mut s, "draft for a");
        let mut tx = Tx::default();
        s.new_session(&mut tx);
        assert_eq!(s.active, None);
        assert_eq!(s.edit.text, "");
        s.open_session("ses_a", &mut tx);
        assert_eq!(s.edit.text, "draft for a");
    }

    #[test]
    fn new_session_in_directory_keeps_the_active_session_draft() {
        let mut s = app_with(&["ses_a"]);
        s.active = Some("ses_a".into());
        type_text(&mut s, "draft for a");
        let mut tx = Tx::default();
        s.new_session_in(Some("/tmp".into()), &mut tx);
        assert_eq!(s.active, None);
        assert_eq!(s.edit.text, "");
        assert_eq!(s.directory, "/tmp");
        assert_eq!(s.tags.current.as_deref(), Some("/tmp"));
        s.open_session("ses_a", &mut tx);
        assert_eq!(s.edit.text, "draft for a");
    }

    #[test]
    fn opening_sessions_keeps_the_selected_new_session_directory() {
        let mut s = app_with(&["ses_a"]);
        s.sessions.push(opencode_kit::model::parse_session(&serde_json::json!({
            "id": "ses_other",
            "title": "ses_other",
            "location": { "directory": "/tmp/other" },
            "time": { "created": 2, "updated": 2 },
        })));
        let mut tx = Tx::default();
        s.new_session_in(Some("/tmp/picked".into()), &mut tx);
        s.open_session("ses_other", &mut tx);
        assert_eq!(s.active.as_deref(), Some("ses_other"));
        assert_eq!(s.directory, "/tmp/picked");
        assert_eq!(s.tags.current.as_deref(), Some("/tmp/picked"));
    }

    #[test]
    fn deleting_active_session_focuses_next_and_drops_its_draft() {
        let mut s = app_with(&["ses_a", "ses_b"]);
        s.active = Some("ses_a".into());
        type_text(&mut s, "draft for a");
        let mut tx = Tx::default();
        s.delete_session("ses_a", &mut tx);
        assert_eq!(s.active.as_deref(), Some("ses_b"));
        assert_eq!(s.edit.text, "");
        assert!(!s.drafts.contains_key("ses_a"));
    }

    fn child(id: &str, title: &str, parent: &str, created: i64) -> SessionInfo {
        opencode_kit::model::parse_session(&serde_json::json!({
            "id": id,
            "title": title,
            "parentID": parent,
            "location": { "directory": "/tmp" },
            "time": { "created": created, "updated": created },
        }))
    }

    #[test]
    fn resolves_subagent_targets_against_known_children() {
        use session_view::activity::events::SubagentTarget;
        let mut s = app_with(&["ses_root", "ses_other"]);
        let first = child("ses_first", "Inspect callbacks", "ses_root", 10);
        let newest = child("ses_newest", "Inspect diff", "ses_root", 30);
        let sibling = child("ses_sibling", "Inspect sibling", "ses_other", 20);
        s.children.insert(
            "ses_root".into(),
            vec![first.clone(), child("ses_tail", "Summarize diff", "ses_root", 25), newest.clone()],
        );
        s.children.insert("ses_other".into(), vec![sibling.clone()]);

        assert_eq!(s.resolve_subagent("ses_root", SubagentTarget::Confirmed("ses_unknown")), Some("ses_unknown"));
        assert_eq!(s.resolve_subagent("ses_root", SubagentTarget::Unconfirmed("ses_first")), Some("ses_first"));
        assert_eq!(s.resolve_subagent("ses_root", SubagentTarget::Unconfirmed("ses_sibling")), None);
        assert_eq!(s.resolve_subagent("ses_root", SubagentTarget::Unconfirmed("ses_missing")), None);
        assert_eq!(s.resolve_subagent("ses_root", SubagentTarget::ByTitle("Inspect")), Some("ses_newest"));
        assert_eq!(s.resolve_subagent("ses_root", SubagentTarget::ByTitle("Summarize")), Some("ses_tail"));
        assert_eq!(s.resolve_subagent("ses_root", SubagentTarget::ByTitle("")), Some("ses_newest"));
        assert_eq!(s.resolve_subagent("ses_root", SubagentTarget::ByTitle("Missing")), None);
        assert_eq!(s.resolve_subagent("ses_root", SubagentTarget::None), None);

        s.children.remove("ses_root");
        s.sessions.push(first);
        assert_eq!(s.resolve_subagent("ses_root", SubagentTarget::Unconfirmed("ses_first")), Some("ses_first"));
        assert_eq!(s.resolve_subagent("ses_root", SubagentTarget::ByTitle("Inspect")), Some("ses_first"));
    }

    #[test]
    fn open_subagent_opens_child_and_builds_lineage_breadcrumb() {
        let mut s = app_with(&["ses_root"]);
        let mut tx = Tx::default();
        s.open_subagent("ses_root", "ses_child", "Inspect callbacks", "explore", &mut tx);
        assert_eq!(s.active.as_deref(), Some("ses_child"));
        let info = s.session("ses_child").expect("child session info");
        assert_eq!(info.parent.as_deref(), Some("ses_root"));
        assert_eq!(&*info.title, "Inspect callbacks");
        let chain = s.lineage("ses_child");
        assert_eq!(chain.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), vec!["ses_root", "ses_child"]);
        s.open_session("ses_root", &mut tx);
        assert_eq!(s.active.as_deref(), Some("ses_root"));
    }

    #[test]
    fn unseen_clears_only_after_one_second_on_active_session() {
        let mut s = app_with(&["ses_a", "ses_b"]);
        let mut tx = Tx::default();
        s.unseen.insert("ses_b".into());
        s.clock = 10.0;
        s.open_session("ses_b", &mut tx);
        assert!(s.unseen.contains("ses_b"));
        assert!(!s.poll_unseen(&mut tx));
        s.clock = 10.9;
        assert!(!s.poll_unseen(&mut tx));
        assert!(s.unseen.contains("ses_b"));
        s.clock = 11.0;
        assert!(s.poll_unseen(&mut tx));
        assert!(!s.unseen.contains("ses_b"));
        assert!(s.unseen_since.is_none());
    }

    #[test]
    fn unseen_dwell_resets_when_switching_sessions() {
        let mut s = app_with(&["ses_a", "ses_b"]);
        let mut tx = Tx::default();
        s.unseen.insert("ses_b".into());
        s.clock = 1.0;
        s.open_session("ses_b", &mut tx);
        assert!(!s.poll_unseen(&mut tx));
        s.clock = 1.8;
        assert!(!s.poll_unseen(&mut tx));
        s.open_session("ses_a", &mut tx);
        assert!(!s.poll_unseen(&mut tx));
        s.open_session("ses_b", &mut tx);
        s.clock = 2.0;
        assert!(!s.poll_unseen(&mut tx));
        s.clock = 2.9;
        assert!(!s.poll_unseen(&mut tx));
        assert!(s.unseen.contains("ses_b"));
        s.clock = 3.0;
        assert!(s.poll_unseen(&mut tx));
        assert!(!s.unseen.contains("ses_b"));
    }

    #[test]
    fn unseen_dwell_pauses_for_terminal_and_blur() {
        let mut s = app_with(&["ses_a", "ses_b"]);
        let mut tx = Tx::default();
        s.unseen.insert("ses_b".into());
        s.terms.shown.insert("ses_b".into(), "term".into());
        s.clock = 1.0;
        s.open_session("ses_b", &mut tx);
        assert!(!s.poll_unseen(&mut tx));
        s.clock = 5.0;
        assert!(!s.poll_unseen(&mut tx));
        assert!(s.unseen.contains("ses_b"));
        crate::term::show_chat(&mut s, &mut tx);
        s.clock = 6.0;
        assert!(!s.poll_unseen(&mut tx));
        s.blurred = true;
        s.clock = 7.5;
        assert!(!s.poll_unseen(&mut tx));
        assert!(s.unseen.contains("ses_b"));
        s.blurred = false;
        s.clock = 8.0;
        assert!(!s.poll_unseen(&mut tx));
        s.clock = 9.0;
        assert!(s.poll_unseen(&mut tx));
        assert!(!s.unseen.contains("ses_b"));
    }

    #[test]
    fn sidebar_width_clamps_and_persists_in_state() {
        let mut s = app_with(&[]);
        s.set_sidebar_width(1000.0);
        assert_eq!(s.sidebar_width(), SIDEBAR_MAX);
        assert_eq!(s.tags.sidebar_width, Some(SIDEBAR_MAX));
        s.set_sidebar_width(32.0);
        assert_eq!(s.sidebar_width(), SIDEBAR_MIN);
        assert_eq!(s.tags.sidebar_width, Some(SIDEBAR_MIN));
        s.set_sidebar_width(312.0);
        assert_eq!(s.sidebar_width(), 312.0);
        assert_eq!(s.tags.sidebar_width, Some(312.0));
    }

    #[test]
    fn panel_width_clamps_and_persists_in_state() {
        let mut s = app_with(&[]);
        s.cfg.sidebar_width = 260.0;
        s.window_w = 1440.0;
        s.set_panel_width(2000.0);
        assert_eq!(s.panel_width(), 820.0);
        assert_eq!(s.tags.panel_width, Some(820.0));
        s.set_panel_width(100.0);
        assert_eq!(s.panel_width(), PANEL_MIN);
        assert_eq!(s.tags.panel_width, Some(PANEL_MIN));
        s.set_panel_width(700.0);
        assert_eq!(s.panel_width(), 700.0);
        assert_eq!(s.tags.panel_width, Some(700.0));
    }

    #[test]
    fn panel_fullscreen_follows_panel_lifecycle() {
        let mut s = app_with(&[]);
        let mut tx = Tx::default();
        let panel = Panel::Plugin(0, 0);
        assert!(!s.panel_fullscreen());
        s.toggle_panel_fullscreen(&mut tx);
        assert!(!s.panel_fullscreen());
        s.toggle_panel(panel, &mut tx);
        assert_eq!(s.panel, Some(panel));
        assert!(!s.panel_fullscreen());
        s.edit.focused = true;
        s.toggle_panel_fullscreen(&mut tx);
        assert!(s.panel_fullscreen());
        assert!(!s.edit.focused);
        s.toggle_panel_fullscreen(&mut tx);
        assert!(!s.panel_fullscreen());
        s.toggle_panel_fullscreen(&mut tx);
        s.toggle_panel(panel, &mut tx);
        assert_eq!(s.panel, None);
        assert!(!s.panel_fullscreen());
        s.panel = Some(panel);
        s.panel_fullscreen = true;
        s.toggle_panel(Panel::Steps, &mut tx);
        assert_eq!(s.panel, Some(Panel::Steps));
        assert!(!s.panel_fullscreen());
        s.panel = None;
        s.panel_fullscreen = true;
        assert!(!s.panel_fullscreen());
    }

    #[test]
    fn hover_prefetch_debounces_and_cancels() {
        let mut s = app_with(&["ses_a", "ses_b"]);
        let mut tx = Tx::default();
        s.clock = 1.0;
        s.hover_prefetch_session("ses_b", true, &mut tx);
        assert_eq!(s.hover_prefetch.as_ref().map(|(id, _)| id.as_str()), Some("ses_b"));
        let due = s.hover_prefetch.as_ref().expect("pending").1;
        prefetch::poll_hover(&mut s, 1.05, &mut tx);
        assert!(s.hover_prefetch.is_some());
        s.hover_prefetch_session("ses_b", false, &mut tx);
        assert!(s.hover_prefetch.is_none());
        s.hover_prefetch_session("ses_b", true, &mut tx);
        prefetch::poll_hover(&mut s, due - 2e-6, &mut tx);
        assert!(s.hover_prefetch.is_some());
        prefetch::poll_hover(&mut s, due, &mut tx);
        assert!(s.hover_prefetch.is_none());
    }

    #[test]
    fn request_session_deduplicates_pending_reads() {
        let mut s = app_with(&["ses_a"]);
        s.request_session("ses_a");
        assert!(s.pending_sessions.contains("ses_a"));
        s.pending_sessions.clear();
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
        s.request_session("ses_a");
        assert!(!s.pending_sessions.contains("ses_a"));
    }

    #[test]
    fn prefetched_pages_are_bounded() {
        let mut s = app_with(&[]);
        let mut tx = Tx::default();
        for i in 0..PREFETCHED_MAX + 1 {
            let id = format!("ses_{i}");
            let page = serde_json::json!({ "data": [
                { "id": format!("msg_{i}"), "type": "user", "time": { "created": 1 }, "text": "hello" },
            ] });
            let messages = opencode_kit::model::parse_messages(&page);
            let (txp, rx) = std::sync::mpsc::channel();
            txp.send((id.clone(), Ok(messages))).expect("send");
            s.pending_sessions.insert(id);
            s.prefetches.push(rx);
            assert!(prefetch::poll(&mut s, &mut tx));
        }
        assert_eq!(s.transcripts.len(), PREFETCHED_MAX);
        assert_eq!(s.prefetched.len(), PREFETCHED_MAX);
        assert!(!s.transcripts.contains_key("ses_0"));
        assert!(s.transcripts.contains_key("ses_6"));
        assert!(s.pending_sessions.is_empty());
    }
}
