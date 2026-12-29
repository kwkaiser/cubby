use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, TryRecvError};

use opencode_kit::async_task::AsyncQueue;
use opencode_kit::client::{Incoming, Prompt, Request, Server, Write};
use opencode_kit::model::{Message, NoticeKind, Part, SessionInfo, SharedStr, Transcript, intern_agent_opt, intern_directory, intern_parent};
use opencode_pickers::{DRAFT, Effort, PickerHost, Pickers, Selection};
use rune::{KeyEvent, TextEdit, Tx, Waker};
use rune_knobs::Knobs;
use session_view::arrivals::Arrivals;
use session_view::composer::ComposerHost;
use opencode_feature_composer_input::prompt_history::PromptHistory;
use session_view::composer::history::Entry;
use session_view::palette::Pal;
use session_view::{TimelineHost, ViewState};

use crate::config::{self, Config};

pub struct Link {
    pub server: Server,
    pub reads: AsyncQueue<Request>,
    pub writes: AsyncQueue<Write>,
    pub inbox: Receiver<Incoming>,
}

pub enum Conn {
    Connecting(Receiver<Result<Server, String>>),
    Failed(String),
    Live(Link),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentState {
    Done,
    Working,
    Attention,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Steps,
    Plugin(u16, u16),
}

pub struct Catalog {
    pub providers: Option<String>,
    pub models: Option<String>,
    pub agents: Option<String>,
    pub config: Option<String>,
}

type PrefetchResult = (String, Result<Vec<Message>, String>);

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
    pub prefetches: Vec<Receiver<PrefetchResult>>,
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
    pub suggest: opencode_feature_composer_input::suggestions::Suggest,
    pub slash: opencode_feature_composer_input::slash::Slash,
    pub mentions: crate::suggest::Mentions,
    pub pickers: Pickers,
    pub confirm_delete: Option<String>,
    pub confirm_remove: Option<String>,
    pub status: Option<String>,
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
    pub plugin_field: TextEdit,
    pub plugin_field_normal: bool,
    pub plugin_field_parked: Option<(Panel, bool)>,
    pub plugin_task: std::cell::RefCell<Option<(String, serde_json::Value)>>,
    pub dictation: opencode_feature_dictation::Dictation,
    pub leader_dictate: bool,
    pub blurred: bool,
    pub dark: bool,
    pub dark_seen: std::cell::Cell<bool>,
    pub scheme: Option<rune::ColorScheme>,
    pub drawer: std::cell::Cell<Option<(Panel, Option<f64>)>>,
    pub sidebar_open: bool,
    pub sidebar_live: rune::Live<f32>,
    pub sidebar_dragging: bool,
    pub panel_live: rune::Live<f32>,
    pub panel_dragging: bool,
    pub window_w: f32,
    pub steps: Option<(String, Option<String>)>,
    pub steps_open: HashSet<String>,
    pub steps_closing: HashMap<String, f64>,
    pub steps_cache: std::cell::RefCell<Option<crate::steps::StepsCache>>,
    pub steps_stamp: u64,
    pub detail_preset: Option<usize>,
    pub remote: crate::remote::Store,
    pub pair: Option<crate::remote::PairDialog>,
    pub servers_dialog: Option<crate::remote::ServersDialog>,
    pub tags: crate::tags::Tags,
    pub auto_tags: crate::autotag::State,
    pub children: HashMap<String, Vec<SessionInfo>>,
    pub children_asked: HashSet<String>,
    pub nav: Option<String>,
    pub leader: Option<f64>,
    pub archive: crate::archive::Archive,
    pub providers: crate::connect::State,
    pub mcp: crate::mcp::State,
    pub mcp_json: crate::mcp_json::State,
    pub popup: opencode_ui::popup::Popup<App>,
    pub dir_prompt: Option<crate::workspace::Prompt>,
    pub terms: crate::term::Terminals,
    pub tag_picker: Option<crate::tags::Picker>,
    pub task_picker: Option<crate::tasks::TaskPicker>,
    pub filter: Vec<String>,
    pub filter_ui: Option<crate::filter::FilterUi>,
    pub strokes: Vec<KeyEvent>,
    pub keys: crate::keymap::Keymap,
    pub help: bool,
    pub rename: Option<crate::keys::Rename>,
    pub costs: crate::costs::Costs,
}

impl opencode_kernel::AppEnv for App {
    fn clock(&self) -> f64 {
        self.clock
    }
    fn now_ms(&self) -> i64 {
        App::now_ms(self)
    }
    fn is_live(&self) -> bool {
        self.link().is_some()
    }
    fn reduced_motion(&self) -> bool {
        self.cfg.reduced_motion
    }
    fn waker(&self) -> Option<rune::Waker> {
        self.waker.clone()
    }
    fn active_session_id(&self) -> Option<&str> {
        self.active.as_deref()
    }
}

impl opencode_ui::popup::PopupHost for App {
    fn popup(&self) -> &opencode_ui::popup::Popup<Self> {
        &self.popup
    }
    fn popup_mut(&mut self) -> &mut opencode_ui::popup::Popup<Self> {
        &mut self.popup
    }
    fn knobs(&self) -> &Knobs {
        &self.knobs
    }
    fn clock(&self) -> f64 {
        self.clock
    }
    fn native_menus(&self) -> bool {
        false
    }
    fn on_focus_taken(&mut self) {
        self.edit.focused = false;
    }
    fn over_modal(&self) -> bool {
        self.mcp_modal_open()
    }
}

impl App {
    pub fn init() -> Self {
        let (mut cfg, err) = config::load();
        let (keys, key_errors) = crate::keymap::Keymap::new(&cfg.keys);
        let err = err.or_else(|| (!key_errors.is_empty()).then(|| key_errors.join("; ")));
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
        Self {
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
            suggest: Default::default(),
            slash: Default::default(),
            mentions: Default::default(),
            pickers: Pickers::default(),
            confirm_delete: None,
            confirm_remove: None,
            status: err,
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
            plugin_field: TextEdit::new(""),
            plugin_field_normal: false,
            plugin_field_parked: None,
            plugin_task: std::cell::RefCell::new(None),
            dictation: Default::default(),
            leader_dictate: false,
            blurred: false,
            dark: true,
            dark_seen: std::cell::Cell::new(true),
            scheme: None,
            drawer: std::cell::Cell::new(None),
            sidebar_open: true,
            sidebar_live,
            sidebar_dragging: false,
            panel_live,
            panel_dragging: false,
            window_w: 0.0,
            steps: None,
            steps_open: HashSet::new(),
            steps_closing: HashMap::new(),
            steps_cache: std::cell::RefCell::new(None),
            steps_stamp: 0,
            detail_preset: None,
            remote: crate::remote::Store::load(),
            pair: None,
            servers_dialog: None,
            tags,
            auto_tags: Default::default(),
            children: HashMap::new(),
            children_asked: HashSet::new(),
            nav: None,
            leader: None,
            archive: Default::default(),
            providers,
            mcp: Default::default(),
            mcp_json: crate::mcp_json::State::load(),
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
            costs: Default::default(),
            cfg,
        }
    }

    pub fn setup(&mut self, waker: Waker) {
        self.headless = std::env::args().any(|a| a == "--snap" || a == "--tree" || a == "--trace" || a == "--frames");
        self.waker = Some(waker.clone());
        self.view.setup(waker.clone(), self.headless);
        opencode_feature_find::setup(self, waker.clone());
        self.plugins.boot(&self.cfg.disabled_plugins, self.cfg.plugins.clone(), Some(waker.clone()));
        if let Some(want) = arg("--panel") {
            let want = if want == "review" { "task-review:task".to_owned() } else { want };
            let (plugin, panel) = want.split_once(':').unwrap_or((want.as_str(), ""));
            if let Some(pi) = self.plugins.find(plugin) {
                let panels = &self.plugins.list[pi].panels;
                let si = panels.iter().position(|p| p.id == panel).unwrap_or(0);
                if si < panels.len() {
                    self.panel = Some(Panel::Plugin(pi as u16, si as u16));
                    self.edit.focused = false;
                }
            }
        }
        if self.headless && !std::env::args().any(|a| a == "--live") {
            return;
        }
        if !self.headless {
            self.auto_tags = crate::autotag::State::load();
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

    pub fn link(&self) -> Option<&Link> {
        match &self.conn {
            Conn::Live(link) => Some(link),
            _ => None,
        }
    }

    pub fn read(&self, r: Request) {
        if let Some(link) = self.link() {
            let _ = link.reads.send(r);
        }
    }

    pub fn set_media_fetch(&mut self, server: Server) {
        let media = server.clone();
        self.view.media.set_fetch(std::sync::Arc::new(move |hash: &str| {
            let (media, hash) = (media.clone(), hash.to_owned());
            Box::pin(async move { media.media(&hash).await.map_err(|e| e.to_string()) })
        }));
        let files = server;
        self.view.media.markdown.set_fetch(
            std::sync::Arc::new(move |directory: &str, path: &str| {
                let (files, directory, path) = (files.clone(), directory.to_owned(), path.to_owned());
                Box::pin(async move {
                    if let Some(item) = browser_policy::preview::artifact_address(&path) {
                        return files.get_bytes(&browser_policy::preview::artifact_view_path(&item)).await.map_err(|e| e.kind.to_string());
                    }
                    if opencode_kit::machine_path::is_machine_path(&path) {
                        return files.machine_file(&path).await.map_err(|e| e.kind.to_string());
                    }
                    if files.is_local() {
                        let abs = opencode_kit::path::absolute(&directory, &path);
                        if !browser_policy::verify_local_path(&abs).is_ok_and(|v| v.is_file) {
                            return Err("refused non-local or unsafe image path".to_owned());
                        }
                    }
                    let encoded = opencode_search::query::encode_fs_path(&path);
                    let dir = opencode_search::query::percent_encode(&directory);
                    files.get_bytes(&format!("/api/fs/read/{encoded}?location%5Bdirectory%5D={dir}")).await.map_err(|e| e.kind.to_string())
                })
            }),
            std::sync::Arc::new(|url: &str| {
                let url = url.to_owned();
                Box::pin(async move { opencode_platform::web_fetch::get(&url).await })
            }),
        );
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

    pub fn prefetch_session(&mut self, id: &str) {
        if self.transcripts.contains_key(id) || self.pending_sessions.contains(id) || self.prefetches.len() >= PREFETCH_PARALLEL {
            return;
        }
        let Some(server) = self.link().map(|l| l.server.clone()) else { return };
        let Some(waker) = self.waker.clone() else { return };
        self.pending_sessions.insert(id.to_owned());
        let (tx, rx) = std::sync::mpsc::channel();
        self.prefetches.push(rx);
        let session = id.to_owned();
        let _ = opencode_kit::async_task::spawn_async("cubby-session-prefetch", async move {
            let path = format!("/api/session/{session}/message?limit=80&order=desc");
            let result = server.read_message_page(&path, false, false).await.map(|(page, _)| page.messages).map_err(|e| e.to_string());
            let _ = tx.send((session, result));
            waker();
        });
    }

    pub fn hover_prefetch_session(&mut self, id: &str, inside: bool, tx: &mut Tx) {
        if inside {
            if self.transcripts.contains_key(id) || self.pending_sessions.contains(id) {
                self.cancel_hover_prefetch(tx);
                return;
            }
            let due = self.clock + HOVER_PREFETCH_DELAY;
            self.hover_prefetch = Some((id.to_owned(), due));
            tx.wake_at_key(HOVER_PREFETCH_WAKE_KEY, due);
        } else if self.hover_prefetch.as_ref().is_some_and(|(pending, _)| pending == id) {
            self.cancel_hover_prefetch(tx);
        }
    }

    fn cancel_hover_prefetch(&mut self, tx: &mut Tx) {
        if self.hover_prefetch.take().is_some() {
            tx.cancel_wake(HOVER_PREFETCH_WAKE_KEY);
        }
    }

    pub fn write(&self, w: Write) {
        if let Some(link) = self.link() {
            let _ = link.writes.send(w);
        }
    }

    pub fn now_ms(&self) -> i64 {
        crate::ui::now_ms()
    }

    pub fn reload_catalog(&mut self) {
        if let Some(server) = self.link().map(|l| l.server.clone()) {
            self.catalog = Some(fetch_catalog(server, self.waker.clone()));
        }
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
        self.read(Request::Sessions { epoch: self.sessions_epoch });
    }

    fn draft_key(&self) -> String {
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
        self.active = Some(id.to_owned());
        self.edit = self.drafts.remove(id).unwrap_or_default();
        opencode_feature_composer_input::suggestions::suggest_drop(self);
        self.unseen_since = None;
        self.confirm_delete = None;
        self.prefetched.retain(|s| s != id);
        self.view.expanded.clear();
        if let Some(t) = self.transcripts.get(id) {
            self.view.media.transcript_ready(t);
            self.refresh_stale(id);
        } else {
            self.request_session(id);
        }
        self.load_pending(id);
        self.edit.focused = !self.terms.shown.contains_key(id) && !matches!(self.panel, Some(Panel::Plugin(_, _)));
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

    pub fn sidebar_width(&self) -> f32 {
        self.cfg.sidebar_width.clamp(SIDEBAR_MIN, SIDEBAR_MAX)
    }

    pub fn set_sidebar_width(&mut self, width: f32) {
        let width = width.clamp(SIDEBAR_MIN, SIDEBAR_MAX);
        if (self.cfg.sidebar_width - width).abs() < f32::EPSILON {
            return;
        }
        self.cfg.sidebar_width = width;
        self.tags.sidebar_width = Some(width);
        self.save_tags();
    }

    pub fn panel_max_width(&self) -> f32 {
        if self.window_w > 0.0 {
            (self.window_w - self.sidebar_width() - 360.0).clamp(PANEL_MIN, PANEL_MAX)
        } else {
            PANEL_MAX
        }
    }

    pub fn panel_width(&self) -> f32 {
        self.cfg.panel_width.clamp(PANEL_MIN, self.panel_max_width())
    }

    pub fn set_panel_width(&mut self, width: f32) {
        let width = width.clamp(PANEL_MIN, self.panel_max_width());
        if (self.cfg.panel_width - width).abs() < f32::EPSILON {
            return;
        }
        self.cfg.panel_width = width;
        self.tags.panel_width = Some(width);
        self.save_tags();
    }

    fn plugin_panel_id(&self, plugin: &str, panel: &str) -> Option<Panel> {
        let pi = self.plugins.find(plugin)?;
        let si = self.plugins.list[pi].panels.iter().position(|p| p.id == panel)?;
        Some(Panel::Plugin(pi as u16, si as u16))
    }

    pub fn review_panel(&self) -> Option<Panel> {
        self.plugin_panel_id("task-review", "task")
    }

    pub fn panel_fullscreen(&self) -> bool {
        self.panel.is_some() && (self.panel_fullscreen || self.panel == self.review_panel())
    }

    pub fn toggle_panel_fullscreen(&mut self, tx: &mut Tx) {
        if self.panel.is_none() {
            return;
        }
        self.panel_fullscreen = !self.panel_fullscreen;
        if self.panel_fullscreen {
            self.edit.focused = false;
        }
        tx.instant();
    }

    pub fn toggle_review(&mut self, tx: &mut Tx) {
        match self.review_panel() {
            Some(panel) => {
                self.nav = None;
                self.toggle_panel(panel, tx);
            }
            None => self.status = Some("The task review plugin is disabled".into()),
        }
    }

    pub fn toggle_context(&mut self, tx: &mut Tx) {
        match self.plugin_panel_id("context", "main") {
            Some(panel) => self.toggle_panel(panel, tx),
            None => self.status = Some("The context plugin is disabled".into()),
        }
    }

    pub fn agent_state(&self, id: &str) -> Option<crate::app::AgentState> {
        if self.pending.iter().any(|p| p.session() == id) {
            return Some(AgentState::Attention);
        }
        if self.busy.contains(id) {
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
        self.status = Some(format!("Zoom {:.0}%", self.cfg.zoom * 100.0));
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

    pub fn toggle_panel(&mut self, panel: Panel, tx: &mut Tx) {
        if panel == Panel::Steps || self.panel == Some(Panel::Steps) {
            self.steps_stamp = self.steps_stamp.wrapping_add(1);
        }
        if self.panel == Some(panel) {
            self.close_panel(tx);
            return;
        }
        self.leave_plugin_field();
        self.panel = Some(panel);
        self.panel_fullscreen = false;
        if matches!(panel, Panel::Plugin(_, _)) {
            self.edit.focused = false;
        }
        if let Some((_, normal)) = self.plugin_field_parked.take_if(|(parked, _)| *parked == panel) {
            self.plugin_field.focused = true;
            self.plugin_field_normal = normal;
        }
        tx.animated();
    }

    pub fn leave_plugin_field(&mut self) {
        if self.plugin_field.focused {
            self.plugin_field_parked = self.panel.map(|panel| (panel, self.plugin_field_normal));
        }
        self.plugin_field.focused = false;
        self.plugin_field_normal = false;
    }

    pub fn close_panel(&mut self, tx: &mut Tx) -> bool {
        self.leave_plugin_field();
        let open = self.panel.take().is_some();
        self.panel_fullscreen = false;
        self.panel_dragging = false;
        if !open {
            return false;
        }
        if crate::term::shown(self).is_some() {
            tx.focus(opencode_feature_terminal_surface::grid::SCREEN_KEY, tx.focus_visible());
        } else {
            self.edit.focused = true;
            tx.focus("prompt", tx.focus_visible());
        }
        tx.animated();
        true
    }

    pub fn new_session(&mut self, tx: &mut Tx) {
        crate::dictation::cancel(self);
        self.park_draft();
        self.drafts.remove(DRAFT_KEY);
        self.active = None;
        self.unseen_since = None;
        self.confirm_delete = None;
        self.edit = TextEdit::new("");
        self.edit.focused = true;
        opencode_feature_composer_input::suggestions::suggest_drop(self);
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
        self.save_tags();
        self.transcripts.remove(id);
        self.drafts.remove(id);
        self.busy.remove(id);
        self.view.ends.forget(id);
        self.confirm_delete = None;
        if self.active.as_deref() == Some(id) {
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
        if opencode_feature_composer_input::slash::run_slash(self, &raw, tx) {
            return;
        }
        let Some((mid, mut prompt)) = self.compose() else { return };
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
        opencode_feature_composer_input::suggestions::suggest_drop(self);
        session_view::composer::land(self, &session, &mid, from, tx);
    }
}

impl App {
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

pub const DRAFT_KEY: &str = "\0draft";
pub const SIDEBAR_MIN: f32 = 136.0;
pub const SIDEBAR_MAX: f32 = 640.0;
pub const PANEL_MIN: f32 = 360.0;
pub const PANEL_MAX: f32 = 1200.0;
const UNSEEN_DWELL: f64 = 1.0;
const HOVER_PREFETCH_DELAY: f64 = 0.12;
const PREFETCH_PARALLEL: usize = 2;
const PREFETCHED_MAX: usize = 6;
const HOVER_PREFETCH_WAKE_KEY: rune::WakeKey = rune::WakeKey::new(0x6375_6262_7970_6674);

pub fn arg(flag: &str) -> Option<String> {
    let mut args = std::env::args();
    while let Some(a) = args.next() {
        if a == flag {
            return args.next();
        }
    }
    None
}

pub fn poll_conn(s: &mut App, tx: &mut Tx) -> bool {
    let next = match &s.conn {
        Conn::Connecting(rx) => match rx.try_recv() {
            Ok(Ok(server)) => return go_live(s, server, tx),
            Ok(Err(e)) => Some(Conn::Failed(e)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Conn::Failed("connection thread died".into())),
        },
        _ => None,
    };
    let Some(next) = next else { return false };
    s.conn = next;
    tx.instant();
    true
}

pub fn go_live(s: &mut App, server: Server, tx: &mut Tx) -> bool {
    let Some(waker) = s.waker.clone() else { return false };
    let (reads, writes, inbox) = opencode_kit::client::connect(server.clone(), waker);
    s.conn = Conn::Live(Link { server: server.clone(), reads, writes, inbox });
    s.set_media_fetch(server);
    s.reload_catalog();
    opencode_feature_connect::sync_catalogs(s, None);
    s.refresh_sessions();
    s.request_active();
    tx.instant();
    true
}

pub fn poll_prefetches(s: &mut App, tx: &mut Tx) -> bool {
    let mut done = Vec::new();
    let mut i = 0;
    while i < s.prefetches.len() {
        match s.prefetches[i].try_recv() {
            Ok(v) => {
                s.prefetches.swap_remove(i);
                done.push(v);
            }
            Err(TryRecvError::Empty) => i += 1,
            Err(TryRecvError::Disconnected) => {
                s.prefetches.swap_remove(i);
            }
        }
    }
    let mut changed = false;
    for (session, result) in done {
        match result {
            Ok(messages) => {
                let known = s.transcripts.contains_key(&session);
                s.page_landed(&session, messages);
                if known {
                    changed = true;
                    continue;
                }
                if s.active.as_deref() == Some(session.as_str()) {
                    s.land_place(&session, tx);
                } else {
                    s.prefetched.push(session.clone());
                    while s.prefetched.len() > PREFETCHED_MAX {
                        let old = s.prefetched.remove(0);
                        if s.active.as_deref() != Some(old.as_str()) {
                            s.transcripts.remove(&old);
                        }
                    }
                }
                changed = true;
            }
            Err(_) => {
                s.page_failed(&session);
                if s.active.as_deref() == Some(session.as_str()) {
                    s.request_session(&session);
                }
            }
        }
    }
    changed
}

pub fn poll_hover_prefetch(s: &mut App, now: f64, tx: &mut Tx) -> bool {
    let Some((id, due)) = s.hover_prefetch.clone() else { return false };
    if now + 1e-6 < due {
        tx.wake_at_key(HOVER_PREFETCH_WAKE_KEY, due);
        return false;
    }
    s.hover_prefetch = None;
    s.prefetch_session(&id);
    false
}

fn fetch_catalog(server: Server, waker: Option<Waker>) -> Receiver<Catalog> {
    crate::ui::background("cubby-catalog", waker, async move {
        let get = |path: &'static str| {
            let server = server.clone();
            async move { server.get_text_ready(path).await.ok() }
        };
        Catalog {
            providers: get("/api/provider").await,
            models: get("/api/model").await,
            agents: get("/api/agent").await,
            config: get("/api/config").await,
        }
    })
}

fn data_slice(raw: &str) -> &str {
    #[derive(serde::Deserialize)]
    struct Envelope<'a> {
        #[serde(borrow)]
        data: &'a serde_json::value::RawValue,
    }
    match serde_json::from_str::<Envelope<'_>>(raw) {
        Ok(env) => env.data.get(),
        Err(_) => raw,
    }
}

pub fn poll_catalog(s: &mut App) -> bool {
    let Some(rx) = &s.catalog else { return false };
    let Ok(c) = rx.try_recv() else { return false };
    s.catalog = None;
    if let Some(raw) = &c.providers {
        s.pickers.load_providers_str(data_slice(raw));
    }
    if let Some(raw) = &c.config {
        s.pickers.load_config_str(data_slice(raw));
    }
    if let Some(raw) = &c.models {
        s.pickers.load_models_str(data_slice(raw));
    }
    if let Some(raw) = &c.agents {
        s.pickers.load_agents_str(data_slice(raw));
    }
    true
}

impl TimelineHost for App {
    fn knobs(&self) -> &Knobs {
        &self.knobs
    }
    fn clock(&self) -> f64 {
        self.clock
    }
    fn now_ms(&self) -> i64 {
        App::now_ms(self)
    }
    fn active_session_id(&self) -> Option<&str> {
        self.active.as_deref()
    }
    fn transcript(&self, session: &str) -> Option<&Transcript> {
        self.transcripts.get(session)
    }
    fn message_footer(&self, p: &session_view::palette::Pal, info: &session_view::timeline::MessageFooterInfo<'_>) -> Vec<rune::El> {
        crate::steps::footer(self, p, info)
    }
    fn message_footer_version(&self) -> u64 {
        1 + self.steps_stamp
    }
    fn timeline_detail(&self) -> session_view::detail::Detail {
        self.cfg.detail_with(self.detail_preset)
    }
    fn with_transcript<R>(&self, session: &str, f: impl FnOnce(&Transcript) -> R) -> Option<R> {
        self.transcripts.get(session).map(f)
    }
    fn is_session_live(&self, session: &str) -> bool {
        self.busy.contains(session)
    }
    fn fold_user_messages(&self) -> bool {
        true
    }
    fn reduced_motion(&self) -> bool {
        self.cfg.reduced_motion
    }
    fn user_glow_at(&self, id: &str) -> Option<f64> {
        self.arrivals.glow_at(id)
    }
    fn can_open_subagent(&self) -> bool {
        true
    }
    fn resolve_subagent<'a>(
        &'a self,
        parent: &str,
        target: session_view::activity::events::SubagentTarget<'a>,
    ) -> Option<&'a str> {
        use session_view::activity::events::SubagentTarget;
        match target {
            SubagentTarget::Confirmed(id) => Some(id),
            SubagentTarget::Unconfirmed(id) => self.is_known_child(parent, id).then_some(id),
            SubagentTarget::ByTitle(description) => self.newest_child(parent, description),
            SubagentTarget::None => None,
        }
    }
    fn subagent_waiting(&self, child: &str) -> bool {
        self.pending.iter().any(|p| {
            let session = p.session();
            session == child || self.descends(session, child)
        })
    }
    fn open_subagent(&mut self, parent: &str, child: &str, title: &str, agent: &str, tx: &mut Tx) {
        self.ensure_child_session(parent, child, title, agent);
        self.open_session(child, tx);
    }
    fn open_link(&mut self, url: &str, tx: &mut Tx) {
        let _ = tx.open_url_redacted(url);
    }
    fn find_row_version(&self, row_key: &str) -> u64 {
        self.find.row_version(row_key)
    }
    fn find_text_highlights(&self, p: &Pal, row_key: &str) -> Vec<rune::TextHighlight> {
        self.find.text_highlights(p, row_key)
    }
    fn find_markdown_highlights(&self, p: &Pal, row_key: &str) -> Vec<(&[std::ops::Range<usize>], rune_kit::Highlight)> {
        self.find.markdown_highlights(p, row_key)
    }
    fn find_row_hits(&self, row_key: &str) -> Option<(&[Vec<std::ops::Range<usize>>], Option<usize>)> {
        self.find.row_hits(row_key)
    }
    session_view::delegate_view_state!(view);
}

impl App {
    fn is_known_child(&self, parent: &str, child: &str) -> bool {
        if self.subagent_children(parent).iter().any(|i| &*i.id == child) {
            return true;
        }
        if self.session(child).is_some_and(|i| i.parent.as_deref() == Some(parent)) {
            return true;
        }
        let Some(transcript) = self.transcripts.get(parent) else { return false };
        transcript.messages.iter().any(|m| match m {
            Message::Assistant(a) => a.parts.iter().any(|p| {
                matches!(p, Part::Tool(tool)
                    if matches!(tool.name.as_str(), "task" | "subagent")
                        && tool.payload.summary().meta_session_id() == Some(child))
            }),
            Message::Note { step, .. } => step.parts.iter().any(|p| {
                matches!(p, Part::Tool(tool)
                    if matches!(tool.name.as_str(), "task" | "subagent")
                        && tool.payload.summary().meta_session_id() == Some(child))
            }),
            Message::Notice(n) => matches!(&n.kind, NoticeKind::Finished(f)
                if f.subagent && f.child.as_deref() == Some(child)),
            _ => false,
        })
    }

    fn newest_child<'a>(&'a self, parent: &str, description: &str) -> Option<&'a str> {
        let matches = |i: &SessionInfo| description.is_empty() || i.title.starts_with(description);
        if let Some(info) = self
            .subagent_children(parent)
            .iter()
            .filter(|i| matches(i))
            .max_by_key(|i| i.created)
        {
            return Some(info.id.as_str());
        }
        if let Some(info) = self
            .sessions
            .iter()
            .chain(self.archive.sessions.iter())
            .filter(|i| i.parent.as_deref() == Some(parent) && matches(i))
            .max_by_key(|i| i.created)
        {
            return Some(info.id.as_str());
        }
        self.children
            .values()
            .flatten()
            .filter(|i| i.parent.as_deref() == Some(parent) && matches(i))
            .max_by_key(|i| i.created)
            .map(|i| i.id.as_str())
    }

    fn ensure_child_session(&mut self, parent: &str, child: &str, title: &str, agent: &str) {
        if self.session(child).is_none() {
            let from = self.session(parent).cloned();
            let title = if !title.trim().is_empty() {
                title.trim().to_owned()
            } else if !agent.trim().is_empty() {
                agent.trim().to_owned()
            } else {
                "Subagent".to_owned()
            };
            let info = SessionInfo {
                id: SharedStr::new(child),
                parent: intern_parent(parent),
                project: from.as_ref().map(|i| i.project.clone()).unwrap_or_default(),
                title: title.into_boxed_str(),
                directory: from.as_ref().map(|i| i.directory.share()).unwrap_or_else(|| intern_directory(&self.directory)),
                agent: intern_agent_opt(agent),
                created: self.now_ms(),
                ..Default::default()
            };
            self.children.entry(parent.to_owned()).or_default().push(info);
            self.read(Request::Info(child.to_owned()));
        } else if !title.trim().is_empty() {
            let want: Box<str> = title.trim().into();
            if let Some(info) = self
                .sessions
                .iter_mut()
                .chain(self.archive.sessions.iter_mut())
                .chain(self.children.values_mut().flatten())
                .find(|i| &*i.id == child && i.title.trim().is_empty())
            {
                info.title = want;
            }
        }
    }
}

impl ComposerHost for App {
    fn composer_edit(&self) -> &TextEdit {
        &self.edit
    }
    fn composer_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.edit
    }
    fn composer_busy(&self) -> bool {
        self.active.as_ref().is_some_and(|id| self.busy.contains(id))
    }
    fn composer_send(&mut self, tx: &mut Tx) {
        if self.suggest.state.is_open() {
            return;
        }
        if crate::dictation::submit(self, tx) {
            return;
        }
        self.send_from("prompt", tx);
    }
    fn composer_stop(&mut self, tx: &mut Tx) {
        if let Some(id) = self.active.clone() {
            self.write(Write::Interrupt(id));
        }
        tx.instant();
    }
    fn composer_on_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if !self.suggest.state.is_open() && crate::dictation::escape(self, ev, tx) {
            return true;
        }
        if self.plugin_key(ev, tx) {
            return true;
        }
        if self.composer_busy() && session_view::composer::is_stop_shortcut_tx(ev, tx) {
            self.composer_stop(tx);
            return true;
        }
        if opencode_feature_composer_input::suggestions::suggest_key(self, ev, tx) {
            return true;
        }
        opencode_feature_composer_input::suggestions::history_key(self, ev, tx)
    }
    fn composer_dictating(&self) -> bool {
        self.dictation.active()
    }
    fn composer_before_editor(&self, p: &Pal) -> Option<rune::El> {
        crate::dictation::preview(self, p)
    }
    fn composer_on_change(&mut self, tx: &mut Tx) {
        crate::dictation::dismiss_error(self);
        self.plugins.text_changed(&self.edit.text);
        opencode_feature_composer_input::suggestions::suggest_input(self, tx);
    }
    fn composer_active_popup(&self) -> Option<&'static str> {
        let state = &self.suggest.state;
        if state.context().is_some() {
            Some("mentions")
        } else if state.commands().is_some() {
            Some("commands")
        } else {
            None
        }
    }
    fn composer_active_option(&self) -> Option<String> {
        let state = &self.suggest.state;
        let id = state.active()?;
        if state.context().is_some() {
            Some(format!("mention-{id}"))
        } else {
            Some(format!("command-{id}"))
        }
    }
    fn composer_placeholder(&self) -> String {
        if self.active.is_some() {
            return "Ask anything…".into();
        }
        format!("New session in {}", short_dir(&self.directory))
    }
    fn composer_face(&self, p: &Pal) -> Option<Vec<rune::El>> {
        session_view::dock::face(self, p)
    }
    fn composer_face_bare(&self) -> bool {
        session_view::dock::bare(self)
    }
    fn composer_toolbar_items(&self, p: &Pal, _scope: &str, _queues: bool) -> Vec<rune::El> {
        vec![rune::row().key("toolbar-items").grow(1.0).shrink().min_w(0.0).h(28.0).gap(2.0).center_y().children(opencode_pickers::view::triggers(self, p))]
    }
    fn composer_toolbar_trailing(&self, p: &Pal, _scope: &str) -> Vec<rune::El> {
        let mic = crate::dictation::toolbar(self, p).map(|mic| mic.mr(6.0));
        crate::bridge::mode_badge(self, p).into_iter().chain(mic).collect()
    }
}

impl PickerHost for App {
    fn knobs(&self) -> &Knobs {
        &self.knobs
    }
    fn composer_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.edit
    }
    fn pickers(&self) -> &Pickers {
        &self.pickers
    }
    fn pickers_mut(&mut self) -> &mut Pickers {
        &mut self.pickers
    }
    fn picker_agent_enabled(&self) -> bool {
        false
    }
    fn picker_zoom(&self) -> f32 {
        self.cfg.zoom
    }
    fn picker_scope(&self) -> String {
        self.active.clone().unwrap_or_else(|| DRAFT.to_owned())
    }
    fn picker_draft(&self) -> bool {
        self.active.is_none()
    }
    fn picker_running(&self) -> Option<Selection> {
        let info = self.session(self.active.as_deref()?)?;
        Some(Selection {
            model: info.model.as_deref().cloned().unwrap_or_default(),
            agent: info.agent.as_str().to_owned(),
            effort: Effort::Chosen,
        })
    }
    fn picker_fallback_model(&self) -> Option<opencode_kit::model::ModelRef> {
        self.pickers.fallback_model()
    }
    fn picker_model_actions(&self) -> Vec<opencode_pickers::ModelAction> {
        crate::connect::picker_actions()
    }
    fn picker_model_action(&mut self, _action: opencode_pickers::ModelAction, tx: &mut Tx) {
        self.open_connect(None, tx);
    }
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

    fn app(ids: &[&str]) -> App {
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        let dir = s.directory.clone();
        for (i, id) in ids.iter().enumerate() {
            let info = opencode_kit::model::parse_session(&serde_json::json!({
                "id": id,
                "title": id,
                "location": { "directory": dir },
                "time": { "created": 1, "updated": 100 - i as i64 },
            }));
            s.sessions.push(info);
        }
        s
    }

    fn type_text(s: &mut App, text: &str) {
        s.edit = TextEdit::new(text);
        s.edit.focused = true;
    }

    fn live_link(s: &mut App) {
        use std::ops::ControlFlow;
        let reads = opencode_kit::async_task::async_queue("test-reads", |_: Request| async { ControlFlow::Continue(()) });
        let writes = opencode_kit::async_task::async_queue("test-writes", |_: Write| async { ControlFlow::Continue(()) });
        let (_tx, inbox) = std::sync::mpsc::channel();
        s.conn = Conn::Live(Link { server: Server::anonymous("http://127.0.0.1:1"), reads, writes, inbox });
    }

    fn enable_auto_tags(s: &mut App) {
        s.tags.define("cubby");
        s.cfg.auto_tags.enabled = true;
        s.cfg.auto_tags.model = Some("invalid".into());
    }

    #[test]
    fn auto_tags_first_message_in_preexisting_session() {
        let mut s = app(&["ses_a"]);
        live_link(&mut s);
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
        let mut s = app(&["ses_a", "ses_b"]);
        live_link(&mut s);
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
        let mut s = app(&["ses_a"]);
        live_link(&mut s);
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
        let mut s = app(&[]);
        live_link(&mut s);
        enable_auto_tags(&mut s);
        type_text(&mut s, "Fix the flaky deploy");
        let mut tx = Tx::default();
        s.send_from("prompt", &mut tx);
        assert_eq!(s.auto_tags.pending.len(), 1);
        assert!(s.auto_tags.pending.contains_key(s.active.as_deref().expect("active session")));
    }

    #[test]
    fn auto_tags_does_not_rerun_on_later_messages() {
        let mut s = app(&["ses_a"]);
        live_link(&mut s);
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
        let mut s = app(&["ses_a", "ses_b"]);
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
        let mut s = app(&["ses_a", "ses_b"]);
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
        let mut s = app(&["ses_a"]);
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
        let mut s = app(&["ses_a"]);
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
        let mut s = app(&["ses_a", "ses_b"]);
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
        let mut s = app(&["ses_root", "ses_other"]);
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
        let mut s = app(&["ses_root"]);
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
        let mut s = app(&["ses_a", "ses_b"]);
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
        let mut s = app(&["ses_a", "ses_b"]);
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
        let mut s = app(&["ses_a", "ses_b"]);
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
        let mut s = app(&[]);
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
        let mut s = app(&[]);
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
        let mut s = app(&[]);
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
        let mut s = app(&["ses_a", "ses_b"]);
        let mut tx = Tx::default();
        s.clock = 1.0;
        s.hover_prefetch_session("ses_b", true, &mut tx);
        assert_eq!(s.hover_prefetch.as_ref().map(|(id, _)| id.as_str()), Some("ses_b"));
        let due = s.hover_prefetch.as_ref().expect("pending").1;
        assert!(!poll_hover_prefetch(&mut s, 1.05, &mut tx));
        assert!(s.hover_prefetch.is_some());
        s.hover_prefetch_session("ses_b", false, &mut tx);
        assert!(s.hover_prefetch.is_none());
        s.hover_prefetch_session("ses_b", true, &mut tx);
        assert!(!poll_hover_prefetch(&mut s, due - 2e-6, &mut tx));
        assert!(s.hover_prefetch.is_some());
        assert!(!poll_hover_prefetch(&mut s, due, &mut tx));
        assert!(s.hover_prefetch.is_none());
    }

    #[test]
    fn request_session_deduplicates_pending_reads() {
        let mut s = app(&["ses_a"]);
        s.request_session("ses_a");
        assert!(s.pending_sessions.contains("ses_a"));
        s.pending_sessions.clear();
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
        s.request_session("ses_a");
        assert!(!s.pending_sessions.contains("ses_a"));
    }

    #[test]
    fn prefetched_pages_are_bounded() {
        let mut s = app(&[]);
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
            assert!(poll_prefetches(&mut s, &mut tx));
        }
        assert_eq!(s.transcripts.len(), PREFETCHED_MAX);
        assert_eq!(s.prefetched.len(), PREFETCHED_MAX);
        assert!(!s.transcripts.contains_key("ses_0"));
        assert!(s.transcripts.contains_key("ses_6"));
        assert!(s.pending_sessions.is_empty());
    }
}
