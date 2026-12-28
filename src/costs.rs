use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opencode_kit::async_task::spawn_async;
use opencode_kit::client::Server;
use opencode_kit::model::SessionInfo;
use opencode_ui::style::{H1, UI_SMALL};
use opencode_ui::widgets::{BODY_MED, LABEL};
use rune::{Cursor, El, Key, KeyEvent, LocalTime, Mods, ScrollSpec, TextStyle, Tx, col, el, icon, row, text};
use rune_theme_opencode::icons::{CHEVRON_LEFT, CHEVRON_RIGHT, CLOSE, GLOBE, WINDOW_ANALYTICS};
use serde::Deserialize;
use session_view::palette::Pal;

use crate::app::{App, short_dir};
use crate::keymap::Scope;

const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;
const CHART_H: f32 = 168.0;
const MAX_GROUPS: usize = 80;
const WORKERS: usize = 4;
const REFRESH_EVERY_MS: i64 = 3_000;
const VALUE: TextStyle = TextStyle::new(22.0, 600.0).lh(28.0);

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONTHS_LONG: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangePreset {
    Day,
    Week,
    Month,
    Quarter,
    All,
}

impl RangePreset {
    pub const ALL: [Self; 5] = [Self::Day, Self::Week, Self::Month, Self::Quarter, Self::All];

    fn id(self) -> &'static str {
        match self {
            Self::Day => "24h",
            Self::Week => "7d",
            Self::Month => "30d",
            Self::Quarter => "90d",
            Self::All => "All",
        }
    }

    fn duration(self) -> i64 {
        match self {
            Self::Day => DAY_MS,
            Self::Week => 7 * DAY_MS,
            Self::Month => 30 * DAY_MS,
            Self::Quarter => 90 * DAY_MS,
            Self::All => 30 * DAY_MS,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BucketChoice {
    Auto,
    Hour,
    SixHour,
    Day,
    Week,
    Month,
}

impl BucketChoice {
    const ALL: [Self; 6] = [Self::Auto, Self::Hour, Self::SixHour, Self::Day, Self::Week, Self::Month];

    fn id(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Hour => "1h",
            Self::SixHour => "6h",
            Self::Day => "1d",
            Self::Week => "1w",
            Self::Month => "1mo",
        }
    }

    fn unit(self) -> Option<BucketUnit> {
        match self {
            Self::Auto => None,
            Self::Hour => Some(BucketUnit::Hour),
            Self::SixHour => Some(BucketUnit::SixHour),
            Self::Day => Some(BucketUnit::Day),
            Self::Week => Some(BucketUnit::Week),
            Self::Month => Some(BucketUnit::Month),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BucketUnit {
    Hour,
    SixHour,
    Day,
    Week,
    Month,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupBy {
    Tag,
    Model,
    Provider,
    Session,
    Directory,
}

impl GroupBy {
    pub const ALL: [Self; 5] = [Self::Tag, Self::Model, Self::Provider, Self::Session, Self::Directory];

    fn id(self) -> &'static str {
        match self {
            Self::Tag => "tags",
            Self::Model => "models",
            Self::Provider => "providers",
            Self::Session => "sessions",
            Self::Directory => "directories",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Tag => "Tags",
            Self::Model => "Models",
            Self::Provider => "Providers",
            Self::Session => "Sessions",
            Self::Directory => "Directories",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    pub dim: GroupBy,
    pub key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub from: i64,
    pub to: i64,
}

#[derive(Clone, Debug)]
pub struct CostEvent {
    pub at: i64,
    pub cost: f64,
    pub tokens: u64,
    pub provider: String,
    pub model: String,
}

#[derive(Clone, Debug)]
pub struct Bucket {
    pub start: i64,
    pub end: i64,
    pub cost: f64,
    pub tokens: u64,
    pub steps: usize,
}

#[derive(Clone, Debug)]
pub struct GroupRow {
    pub key: String,
    pub cost: f64,
    pub tokens: u64,
    pub steps: usize,
    pub sessions: usize,
}

#[derive(Clone, Debug)]
pub struct Analysis {
    pub from: i64,
    pub to: i64,
    pub unit: BucketUnit,
    pub buckets: Vec<Bucket>,
    pub total: f64,
    pub tokens: u64,
    pub steps: usize,
    pub sessions: usize,
    pub groups: Vec<GroupRow>,
    pub max_bucket: f64,
    pub max_group: f64,
    pub overlap: bool,
}

#[derive(Clone, Debug, Default)]
pub struct OpenRouterUsage {
    pub daily: f64,
    pub weekly: f64,
    pub monthly: f64,
    pub lifetime: f64,
}

impl OpenRouterUsage {
    fn for_view(&self, preset: RangePreset, window: Option<Window>, filter: Option<&Filter>) -> Option<(&'static str, f64)> {
        if window.is_some() || filter.is_some() {
            return None;
        }
        match preset {
            RangePreset::Day => Some(("today (UTC)", self.daily)),
            RangePreset::Week => Some(("this week (UTC)", self.weekly)),
            RangePreset::Month => Some(("this month (UTC)", self.monthly)),
            RangePreset::Quarter => None,
            RangePreset::All => Some(("all time", self.lifetime)),
        }
    }
}

enum CostsMsg {
    Sessions {
        generation: u64,
        sessions: Vec<SessionInfo>,
    },
    Events {
        generation: u64,
        items: Vec<(String, Option<Vec<CostEvent>>)>,
    },
    OpenRouter {
        generation: u64,
        usage: Option<OpenRouterUsage>,
    },
    Finished {
        generation: u64,
    },
    Error {
        generation: u64,
        message: String,
    },
}

struct FetchJob {
    id: String,
    session: SessionInfo,
}

pub struct Costs {
    pub open: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub sessions: HashMap<String, SessionInfo>,
    pub events: HashMap<String, Vec<CostEvent>>,
    pub requested: usize,
    pub loaded: usize,
    pub revision: u64,
    pub anchor_now: i64,
    pub loaded_at: i64,
    pub last_attempt: i64,
    pub preset: RangePreset,
    pub window: Option<Window>,
    pub bucket: BucketChoice,
    pub group: GroupBy,
    pub filter: Option<Filter>,
    pub openrouter: Option<OpenRouterUsage>,
    pub demo: bool,
    rx: Option<Receiver<CostsMsg>>,
    generation: u64,
    cache: RefCell<Option<(u64, Analysis)>>,
}

impl Default for Costs {
    fn default() -> Self {
        Self {
            open: false,
            loading: false,
            error: None,
            sessions: HashMap::new(),
            events: HashMap::new(),
            requested: 0,
            loaded: 0,
            revision: 0,
            anchor_now: 0,
            loaded_at: 0,
            last_attempt: 0,
            preset: RangePreset::Month,
            window: None,
            bucket: BucketChoice::Auto,
            group: GroupBy::Tag,
            filter: None,
            openrouter: None,
            demo: false,
            rx: None,
            generation: 0,
            cache: RefCell::new(None),
        }
    }
}

impl Costs {
    fn touch(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn bounds(&self, anchor: i64) -> (i64, i64) {
        if let Some(w) = self.window {
            let from = w.from.min(w.to);
            let to = w.to.max(w.from);
            return (from, if to > from { to } else { from + DAY_MS });
        }
        match self.preset {
            RangePreset::All => {
                let mut min_at = i64::MAX;
                let mut max_at = i64::MIN;
                for event in self.events.values().flatten() {
                    min_at = min_at.min(event.at);
                    max_at = max_at.max(event.at);
                }
                if min_at == i64::MAX {
                    return (anchor - RangePreset::All.duration(), anchor);
                }
                let to = anchor.max(max_at);
                let from = min_at.min(to - HOUR_MS);
                (from, to.max(from + 1))
            }
            preset => {
                let to = anchor;
                (to - preset.duration(), to)
            }
        }
    }
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let mut changed = false;
    let mut disconnected = false;
    let mut msgs = Vec::new();
    if let Some(rx) = &s.costs.rx {
        loop {
            match rx.try_recv() {
                Ok(m) => msgs.push(m),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
    }
    for msg in msgs {
        changed |= handle_msg(s, msg, tx);
    }
    if disconnected {
        s.costs.rx = None;
        if s.costs.loading {
            s.costs.loading = false;
            s.costs.error = Some("Cost loading stopped".into());
            s.costs.touch();
            changed = true;
        }
    }
    if s.costs.open && !s.costs.demo && !s.costs.loading && s.costs.rx.is_none() && s.link().is_some() {
        let now = App::now_ms(s);
        let due = s.costs.last_attempt.saturating_add(REFRESH_EVERY_MS);
        if now >= due {
            s.start_cost_load(tx);
            changed = true;
        } else {
            tx.wake_after(Duration::from_millis((due - now).max(1) as u64));
        }
    }
    changed
}

fn session_job_needed(known: Option<(f64, i64)>, info: &SessionInfo) -> bool {
    if !(info.cost.is_finite() && info.cost > 0.0) {
        return false;
    }
    match known {
        Some((cost, updated)) => (cost - info.cost).abs() > 1e-9 || updated != info.updated.max(info.created),
        None => true,
    }
}

fn provisional_event(info: &SessionInfo, anchor: i64) -> CostEvent {
    let model = info.model.as_deref();
    let at = info.updated.max(info.created);
    let at = if at > 0 { at } else { anchor };
    CostEvent {
        at,
        cost: info.cost,
        tokens: 0,
        provider: model.map(|m| m.provider.clone()).unwrap_or_default(),
        model: model.map(|m| m.id.clone()).unwrap_or_default(),
    }
}

fn handle_msg(s: &mut App, msg: CostsMsg, tx: &mut Tx) -> bool {
    match msg {
        CostsMsg::Sessions { generation, sessions } => {
            if generation != s.costs.generation {
                return false;
            }
            let anchor = s.costs.anchor_now;
            let old_ids: HashSet<String> = s.costs.sessions.keys().cloned().collect();
            let mut next = HashMap::with_capacity(sessions.len());
            let mut updates: Vec<(String, Option<CostEvent>)> = Vec::new();
            let mut jobs = 0usize;
            let mut changed = s.costs.error.take().is_some();
            for info in sessions {
                let id = info.id.to_string();
                let old = s.costs.sessions.get(&id);
                let known = old.map(|i| (if i.cost.is_finite() { i.cost } else { 0.0 }, i.updated.max(i.created)));
                let needed = session_job_needed(known, &info);
                let positive = info.cost.is_finite() && info.cost > 0.0;
                if old.is_none()
                    || old.is_some_and(|i| {
                        i.updated != info.updated
                            || i.created != info.created
                            || (i.cost - info.cost).abs() > 1e-9
                            || i.title != info.title
                    })
                {
                    changed = true;
                }
                if needed {
                    jobs += 1;
                    updates.push((id.clone(), Some(provisional_event(&info, anchor))));
                } else if !positive && old.is_some_and(|i| i.cost.is_finite() && i.cost > 0.0) {
                    updates.push((id.clone(), None));
                    changed = true;
                }
                next.insert(id, info);
            }
            let removed: Vec<String> = old_ids.into_iter().filter(|id| !next.contains_key(id)).collect();
            if !removed.is_empty() {
                changed = true;
            }
            s.costs.sessions = next;
            for id in removed {
                s.costs.events.remove(&id);
            }
            for (id, event) in updates {
                match event {
                    Some(event) => {
                        s.costs.events.insert(id, vec![event]);
                    }
                    None => {
                        s.costs.events.remove(&id);
                    }
                }
            }
            s.costs.requested = jobs;
            s.costs.loaded = 0;
            s.costs.loading = jobs > 0;
            if changed || jobs > 0 {
                s.costs.touch();
                tx.instant();
            }
            changed || jobs > 0
        }
        CostsMsg::Events { generation, items } => {
            if generation != s.costs.generation {
                return false;
            }
            let mut changed = false;
            for (id, events) in items {
                s.costs.loaded += 1;
                if let Some(events) = events {
                    s.costs.events.insert(id, events);
                }
                changed = true;
            }
            if changed {
                s.costs.touch();
                tx.instant();
            }
            changed
        }
        CostsMsg::OpenRouter { generation, usage } => {
            if generation != s.costs.generation {
                return false;
            }
            let changed = match (&s.costs.openrouter, &usage) {
                (Some(a), Some(b)) => {
                    (a.daily - b.daily).abs() > 1e-9
                        || (a.weekly - b.weekly).abs() > 1e-9
                        || (a.monthly - b.monthly).abs() > 1e-9
                        || (a.lifetime - b.lifetime).abs() > 1e-9
                }
                (None, None) => false,
                _ => true,
            };
            s.costs.openrouter = usage;
            if changed {
                s.costs.touch();
                tx.instant();
            }
            changed
        }
        CostsMsg::Finished { generation } => {
            if generation != s.costs.generation {
                return false;
            }
            let initial = s.costs.loaded_at == 0;
            s.costs.loading = false;
            s.costs.loaded = s.costs.requested;
            s.costs.loaded_at = App::now_ms(s);
            if initial {
                s.costs.touch();
                tx.instant();
            }
            initial
        }
        CostsMsg::Error { generation, message } => {
            if generation != s.costs.generation {
                return false;
            }
            s.costs.loading = false;
            s.costs.error = Some(message);
            s.costs.touch();
            tx.instant();
            true
        }
    }
}

impl App {
    pub fn open_costs(&mut self, tx: &mut Tx) {
        self.costs.open = true;
        self.costs.demo = false;
        self.costs.anchor_now = self.now_ms();
        self.costs.touch();
        self.nav = None;
        self.filter_ui = None;
        self.tag_picker = None;
        self.task_picker = None;
        self.dir_prompt = None;
        self.plugin_dialog = None;
        self.pair = None;
        self.servers_dialog = None;
        self.help = false;
        self.rename = None;
        self.perm_menu = None;
        self.edit.focused = false;
        if self.find.is_open() {
            crate::find::close(self, tx);
        }
        if !self.costs.loading
            && self.costs.rx.is_none()
            && (self.costs.last_attempt == 0 || self.now_ms() - self.costs.last_attempt >= REFRESH_EVERY_MS)
        {
            self.start_cost_load(tx);
        }
        tx.instant();
    }

    pub fn close_costs(&mut self, tx: &mut Tx) {
        if !self.costs.open {
            return;
        }
        self.costs.open = false;
        if crate::term::shown(self).is_some() {
            tx.focus(opencode_feature_terminal_surface::grid::SCREEN_KEY, tx.focus_visible());
        } else if !self.panel_is_plugin() {
            self.edit.focused = true;
            tx.focus("prompt", tx.focus_visible());
        } else {
            self.edit.focused = false;
        }
        tx.instant();
    }

    fn start_cost_load(&mut self, tx: &mut Tx) {
        let Some(server) = self.link().map(|l| l.server.clone()) else {
            self.costs.loading = false;
            self.costs.error = Some("Connect to opencode to load costs".into());
            self.costs.touch();
            tx.instant();
            return;
        };
        self.costs.generation = self.costs.generation.wrapping_add(1);
        let generation = self.costs.generation;
        let now = self.now_ms();
        let initial = self.costs.loaded_at == 0;
        let had_error = self.costs.error.take().is_some();
        self.costs.loading = true;
        self.costs.anchor_now = now;
        self.costs.last_attempt = now;
        self.costs.demo = false;
        if initial || had_error {
            self.costs.touch();
        }
        let known: HashMap<String, (f64, i64)> = self
            .costs
            .sessions
            .iter()
            .map(|(id, info)| (id.clone(), (if info.cost.is_finite() { info.cost } else { 0.0 }, info.updated.max(info.created))))
            .collect();
        let (tx_msg, rx) = std::sync::mpsc::channel();
        self.costs.rx = Some(rx);
        let waker = self.waker.clone();
        {
            let server = server.clone();
            let tx_or = tx_msg.clone();
            let waker = waker.clone();
            let _ = spawn_async("cubby-costs-openrouter", async move {
                let usage = fetch_openrouter_usage(&server).await;
                let _ = tx_or.send(CostsMsg::OpenRouter { generation, usage });
                if let Some(w) = &waker {
                    w();
                }
            });
        }
        let _ = spawn_async("cubby-costs", async move {
            let sessions = match fetch_all_sessions(&server).await {
                Ok(sessions) => sessions,
                Err(e) => {
                    let _ = tx_msg.send(CostsMsg::Error { generation, message: e });
                    if let Some(w) = &waker {
                        w();
                    }
                    return;
                }
            };
            let jobs: Vec<FetchJob> = sessions
                .iter()
                .filter(|i| session_job_needed(known.get(i.id.as_str()).copied(), i))
                .map(|i| FetchJob { id: i.id.to_string(), session: i.clone() })
                .collect();
            let _ = tx_msg.send(CostsMsg::Sessions { generation, sessions });
            if let Some(w) = &waker {
                w();
            }
            if jobs.is_empty() {
                let _ = tx_msg.send(CostsMsg::Finished { generation });
                if let Some(w) = &waker {
                    w();
                }
                return;
            }
            let queue = Arc::new(Mutex::new(VecDeque::from(jobs)));
            let workers = WORKERS.min(queue.lock().map(|q| q.len()).unwrap_or(0)).max(1);
            let remaining = Arc::new(AtomicUsize::new(workers));
            for _ in 0..workers {
                let server = server.clone();
                let queue = Arc::clone(&queue);
                let tx_msg = tx_msg.clone();
                let waker = waker.clone();
                let remaining = Arc::clone(&remaining);
                let _ = spawn_async("cubby-costs", async move {
                    let mut batch = Vec::new();
                    loop {
                        let job = queue.lock().ok().and_then(|mut q| q.pop_front());
                        let Some(job) = job else { break };
                        let events = fetch_session_events(&server, &job).await.ok();
                        batch.push((job.id, events));
                        if batch.len() >= 16 {
                            let _ = tx_msg.send(CostsMsg::Events { generation, items: std::mem::take(&mut batch) });
                            if let Some(w) = &waker {
                                w();
                            }
                        }
                    }
                    if !batch.is_empty() {
                        let _ = tx_msg.send(CostsMsg::Events { generation, items: batch });
                        if let Some(w) = &waker {
                            w();
                        }
                    }
                    if remaining.fetch_sub(1, Ordering::SeqCst) == 1 {
                        let _ = tx_msg.send(CostsMsg::Finished { generation });
                        if let Some(w) = &waker {
                            w();
                        }
                    }
                });
            }
        });
        if initial || had_error {
            tx.instant();
        }
    }

    pub fn costs_set_preset(&mut self, preset: RangePreset, tx: &mut Tx) {
        self.costs.preset = preset;
        self.costs.window = None;
        self.costs.touch();
        tx.instant();
    }

    pub fn costs_set_bucket(&mut self, bucket: BucketChoice, tx: &mut Tx) {
        self.costs.bucket = bucket;
        self.costs.touch();
        tx.instant();
    }

    pub fn costs_set_group(&mut self, group: GroupBy, tx: &mut Tx) {
        self.costs.group = group;
        self.costs.touch();
        tx.instant();
    }

    pub fn costs_cycle_group(&mut self, tx: &mut Tx) {
        let at = GroupBy::ALL.iter().position(|g| *g == self.costs.group).unwrap_or(0);
        self.costs_set_group(GroupBy::ALL[(at + 1) % GroupBy::ALL.len()], tx);
    }

    pub fn costs_cycle_bucket(&mut self, tx: &mut Tx) {
        let at = BucketChoice::ALL.iter().position(|b| *b == self.costs.bucket).unwrap_or(0);
        self.costs_set_bucket(BucketChoice::ALL[(at + 1) % BucketChoice::ALL.len()], tx);
    }

    pub fn costs_toggle_filter(&mut self, dim: GroupBy, key: String, tx: &mut Tx) {
        let same = self.costs.filter.as_ref().is_some_and(|f| f.dim == dim && f.key == key);
        self.costs.filter = if same { None } else { Some(Filter { dim, key }) };
        self.costs.touch();
        tx.instant();
    }

    pub fn costs_clear_filter(&mut self, tx: &mut Tx) {
        if self.costs.filter.take().is_some() {
            self.costs.touch();
            tx.instant();
        }
    }

    pub fn costs_reset_window(&mut self, tx: &mut Tx) {
        if self.costs.window.take().is_some() {
            self.costs.touch();
            tx.instant();
        }
    }

    pub fn costs_zoom_window(&mut self, from: i64, to: i64, tx: &mut Tx) {
        let anchor = self.costs.anchor_now;
        let from = from.min(to);
        let to = to.max(from + 60_000).min(anchor.max(from + 60_000));
        self.costs.window = Some(Window { from, to });
        self.costs.touch();
        tx.instant();
    }

    pub fn costs_shift_window(&mut self, dir: isize, tx: &mut Tx) {
        let anchor = self.costs.anchor_now;
        let (from, to) = self.costs.bounds(anchor);
        let span = (to - from).max(60_000);
        let step = span.saturating_mul(dir as i64);
        let (new_from, new_to) = if dir > 0 {
            let new_to = to.saturating_add(step).min(anchor);
            if new_to <= to {
                return;
            }
            (new_to - span, new_to)
        } else {
            (from.saturating_add(step), from.saturating_add(step + span))
        };
        self.costs.window = Some(Window { from: new_from, to: new_to });
        self.costs.touch();
        tx.instant();
    }

    pub fn costs_clear_context(&mut self, tx: &mut Tx) {
        if self.costs.filter.take().is_some() {
            self.costs.touch();
            tx.instant();
        } else {
            self.costs_reset_window(tx);
        }
    }

    pub fn costs_analysis(&self) -> std::cell::Ref<'_, Analysis> {
        let key = self.costs_analysis_key();
        if self.costs.cache.borrow().as_ref().map(|(k, _)| *k) != Some(key) {
            let analysis = self.compute_costs_analysis();
            *self.costs.cache.borrow_mut() = Some((key, analysis));
        }
        std::cell::Ref::map(self.costs.cache.borrow(), |c| &c.as_ref().expect("cost analysis").1)
    }

    fn costs_analysis_key(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.costs.revision.hash(&mut h);
        self.tags.rev.hash(&mut h);
        self.costs.anchor_now.hash(&mut h);
        self.costs.preset.id().hash(&mut h);
        self.costs.window.map(|w| (w.from, w.to)).hash(&mut h);
        self.costs.bucket.id().hash(&mut h);
        self.costs.group.id().hash(&mut h);
        self.costs.filter.as_ref().map(|f| (f.dim.id(), f.key.as_str())).hash(&mut h);
        h.finish()
    }

    fn compute_costs_analysis(&self) -> Analysis {
        let anchor = self.costs.anchor_now;
        let (from, to) = self.costs.bounds(anchor);
        let span = (to - from).max(1);
        let auto = auto_unit(span);
        let unit = match self.costs.bucket.unit() {
            Some(chosen) if bucket_count(chosen, from, to) <= 500 => chosen,
            _ => auto,
        };
        let mut buckets = make_buckets(unit, from, to);
        if buckets.is_empty() {
            buckets.push(Bucket { start: from, end: to, cost: 0.0, tokens: 0, steps: 0 });
        }
        let mut total = 0.0;
        let mut tokens = 0u64;
        let mut steps = 0usize;
        let mut root_sessions: HashSet<String> = HashSet::new();
        let mut groups: HashMap<String, (f64, u64, usize, HashSet<String>)> = HashMap::new();
        let mut overlap = false;
        let mut derived: HashMap<String, Derived> = HashMap::new();
        for sid in self.costs.events.keys() {
            derived.insert(sid.clone(), self.costs_derive(sid));
        }
        for (sid, events) in &self.costs.events {
            let Some(d) = derived.get(sid) else { continue };
            for e in events {
                if e.at < from || e.at > to {
                    continue;
                }
                if let Some(filter) = &self.costs.filter
                    && !matches_filter(filter, d, e)
                {
                    continue;
                }
                total += e.cost;
                tokens = tokens.saturating_add(e.tokens);
                steps += 1;
                root_sessions.insert(d.root.clone());
                let idx = buckets.partition_point(|b| b.end <= e.at).min(buckets.len() - 1);
                let bucket = &mut buckets[idx];
                bucket.cost += e.cost;
                bucket.tokens = bucket.tokens.saturating_add(e.tokens);
                bucket.steps += 1;
                let keys: Vec<String> = match self.costs.group {
                    GroupBy::Tag => {
                        if d.tags.is_empty() {
                            vec![String::new()]
                        } else {
                            if d.tags.len() > 1 {
                                overlap = true;
                            }
                            d.tags.clone()
                        }
                    }
                    GroupBy::Model => vec![model_key(e)],
                    GroupBy::Provider => vec![provider_key(e)],
                    GroupBy::Session => vec![d.root.clone()],
                    GroupBy::Directory => vec![d.dir.clone()],
                };
                for key in keys {
                    let entry = groups.entry(key).or_insert_with(|| (0.0, 0, 0, HashSet::new()));
                    entry.0 += e.cost;
                    entry.1 = entry.1.saturating_add(e.tokens);
                    entry.2 += 1;
                    entry.3.insert(d.root.clone());
                }
            }
        }
        let mut group_rows: Vec<GroupRow> = groups
            .into_iter()
            .map(|(key, (cost, tokens, steps, sessions))| GroupRow {
                key,
                cost,
                tokens,
                steps,
                sessions: sessions.len(),
            })
            .collect();
        group_rows.sort_by(|a, b| {
            b.cost
                .partial_cmp(&a.cost)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.key.cmp(&b.key))
        });
        let max_bucket = buckets.iter().map(|b| b.cost).fold(0.0, f64::max);
        let max_group = group_rows.first().map(|g| g.cost).unwrap_or(0.0);
        Analysis {
            from,
            to,
            unit,
            buckets,
            total,
            tokens,
            steps,
            sessions: root_sessions.len(),
            groups: group_rows,
            max_bucket,
            max_group,
            overlap,
        }
    }

    fn costs_derive(&self, sid: &str) -> Derived {
        let mut tags: Vec<String> = Vec::new();
        let mut root = sid.to_owned();
        let mut dir = self
            .costs
            .sessions
            .get(sid)
            .map(|i| i.directory.to_string())
            .unwrap_or_default();
        let mut cur = Some(sid.to_owned());
        let mut seen: HashSet<String> = HashSet::new();
        for _ in 0..64 {
            let Some(id) = cur else { break };
            if !seen.insert(id.clone()) {
                break;
            }
            if let Some(info) = self.costs.sessions.get(&id)
                && dir.is_empty()
            {
                dir = info.directory.to_string();
            }
            if let Some(list) = self.tags.sessions.get(&id) {
                for tag in list {
                    if cost_tag(tag) && !tags.contains(tag) {
                        tags.push(tag.clone());
                    }
                }
            }
            let parent = self.costs.sessions.get(&id).and_then(|i| i.parent.as_deref()).map(str::to_owned);
            match parent {
                Some(p) if p != id => {
                    root = p.clone();
                    cur = Some(p);
                }
                _ => {
                    root = id;
                    break;
                }
            }
        }
        tags.sort();
        Derived { root, tags, dir }
    }
}

struct Derived {
    root: String,
    tags: Vec<String>,
    dir: String,
}

fn cost_tag(tag: &str) -> bool {
    !crate::tags::structural(tag) && crate::tags::key(tag) != crate::tags::ARCHIVED
}

fn model_key(e: &CostEvent) -> String {
    if e.provider.is_empty() && e.model.is_empty() {
        "unknown".into()
    } else if e.provider.is_empty() {
        e.model.clone()
    } else if e.model.is_empty() {
        e.provider.clone()
    } else {
        format!("{}/{}", e.provider, e.model)
    }
}

fn provider_key(e: &CostEvent) -> String {
    if e.provider.is_empty() { "unknown".into() } else { e.provider.clone() }
}

fn matches_filter(filter: &Filter, d: &Derived, e: &CostEvent) -> bool {
    match filter.dim {
        GroupBy::Tag => {
            if filter.key.is_empty() {
                d.tags.is_empty()
            } else {
                d.tags.contains(&filter.key)
            }
        }
        GroupBy::Model => model_key(e) == filter.key,
        GroupBy::Provider => provider_key(e) == filter.key,
        GroupBy::Session => d.root == filter.key,
        GroupBy::Directory => d.dir == filter.key,
    }
}

fn auto_unit(span: i64) -> BucketUnit {
    if span <= 2 * DAY_MS {
        BucketUnit::Hour
    } else if span <= 10 * DAY_MS {
        BucketUnit::SixHour
    } else if span <= 35 * DAY_MS {
        BucketUnit::Day
    } else if span <= 140 * DAY_MS {
        BucketUnit::Week
    } else {
        BucketUnit::Month
    }
}

fn bucket_count(unit: BucketUnit, from: i64, to: i64) -> usize {
    let mut count = 0usize;
    let mut cur = bucket_floor(unit, from);
    while cur < to && count <= 600 {
        let next = bucket_next(unit, cur);
        if next <= cur {
            break;
        }
        cur = next;
        count += 1;
    }
    count
}

fn make_buckets(unit: BucketUnit, from: i64, to: i64) -> Vec<Bucket> {
    let mut out = Vec::new();
    let mut start = bucket_floor(unit, from);
    for _ in 0..600 {
        if start >= to && !out.is_empty() {
            break;
        }
        let end = bucket_next(unit, start);
        out.push(Bucket { start, end, cost: 0.0, tokens: 0, steps: 0 });
        if end <= start {
            break;
        }
        start = end;
    }
    out
}

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = i64::from(m) + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    ((y + i64::from(m <= 2)) as i32, m as u32, d as u32)
}

fn local_ms(y: i32, m: u32, d: u32, h: u32, min: u32) -> i64 {
    let naive = days_from_civil(y, m, d) * DAY_MS + i64::from(h) * HOUR_MS + i64::from(min) * 60_000;
    let off = LocalTime::at(naive).offset;
    let utc = naive - i64::from(off) * 1000;
    let off2 = LocalTime::at(utc).offset;
    naive - i64::from(off2) * 1000
}

fn bucket_floor(unit: BucketUnit, ms: i64) -> i64 {
    let lt = LocalTime::at(ms);
    match unit {
        BucketUnit::Hour => local_ms(lt.year, lt.month, lt.day, lt.hour, 0),
        BucketUnit::SixHour => local_ms(lt.year, lt.month, lt.day, (lt.hour / 6) * 6, 0),
        BucketUnit::Day => local_ms(lt.year, lt.month, lt.day, 0, 0),
        BucketUnit::Week => {
            let days = days_from_civil(lt.year, lt.month, lt.day);
            let weekday = (days + 3).rem_euclid(7);
            let (y, m, d) = civil_from_days(days - weekday);
            local_ms(y, m, d, 0, 0)
        }
        BucketUnit::Month => local_ms(lt.year, lt.month, 1, 0, 0),
    }
}

fn bucket_next(unit: BucketUnit, start: i64) -> i64 {
    match unit {
        BucketUnit::Hour => start + HOUR_MS,
        BucketUnit::SixHour => start + 6 * HOUR_MS,
        BucketUnit::Day | BucketUnit::Week | BucketUnit::Month => {
            let lt = LocalTime::at(start);
            match unit {
                BucketUnit::Day => {
                    let (y, m, d) = civil_from_days(days_from_civil(lt.year, lt.month, lt.day) + 1);
                    local_ms(y, m, d, 0, 0)
                }
                BucketUnit::Week => {
                    let (y, m, d) = civil_from_days(days_from_civil(lt.year, lt.month, lt.day) + 7);
                    local_ms(y, m, d, 0, 0)
                }
                BucketUnit::Month => {
                    let (y, m) = if lt.month == 12 { (lt.year + 1, 1) } else { (lt.year, lt.month + 1) };
                    local_ms(y, m, 1, 0, 0)
                }
                _ => start + HOUR_MS,
            }
        }
    }
}

fn money(cost: f64) -> String {
    if !cost.is_finite() || cost <= 0.0 {
        return "$0.00".into();
    }
    if cost < 0.0001 {
        return "<$0.0001".into();
    }
    if cost < 0.01 {
        let raw = format!("{cost:.4}");
        let raw = raw.trim_end_matches('0');
        let raw = if raw.ends_with('.') {
            format!("{raw}00")
        } else if raw.split_once('.').is_some_and(|(_, frac)| frac.len() < 2) {
            format!("{raw}0")
        } else {
            raw.to_owned()
        };
        return format!("${raw}");
    }
    if cost < 1000.0 {
        return format!("${cost:.2}");
    }
    let raw = format!("{cost:.2}");
    let (whole, frac) = raw.split_once('.').unwrap_or((&raw, "00"));
    let mut grouped = String::with_capacity(whole.len() + whole.len() / 3);
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("${grouped}.{frac}")
}

fn plural(n: usize, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 { one } else { many }
}

fn percent(cost: f64, total: f64) -> String {
    if total <= 0.0 || cost <= 0.0 {
        return "0%".into();
    }
    let p = cost / total * 100.0;
    if p >= 10.0 {
        format!("{p:.0}%")
    } else if p >= 1.0 {
        format!("{p:.1}%")
    } else {
        format!("{p:.2}%")
    }
}

fn token_label(tokens: u64) -> String {
    if tokens >= 1_000_000_000 {
        format!("{:.2}B", tokens as f64 / 1_000_000_000.0)
    } else if tokens >= 1_000_000 {
        format!("{:.2}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

fn date_label(ms: i64, year: bool) -> String {
    let t = LocalTime::at(ms);
    if year {
        format!("{} {}, {}", MONTHS[t.month.saturating_sub(1) as usize], t.day, t.year)
    } else {
        format!("{} {}", MONTHS[t.month.saturating_sub(1) as usize], t.day)
    }
}

fn range_label(from: i64, to: i64) -> String {
    let a = LocalTime::at(from);
    let b = LocalTime::at(to);
    if (a.year, a.month, a.day) == (b.year, b.month, b.day) {
        format!(
            "{} {}, {} · {:02}:{:02} – {:02}:{:02}",
            MONTHS[a.month.saturating_sub(1) as usize], a.day, a.year, a.hour, a.minute, b.hour, b.minute
        )
    } else if a.year == b.year {
        format!(
            "{} {} – {} {}, {}",
            MONTHS[a.month.saturating_sub(1) as usize],
            a.day,
            MONTHS[b.month.saturating_sub(1) as usize],
            b.day,
            a.year
        )
    } else {
        format!("{} – {}", date_label(from, true), date_label(to, true))
    }
}

fn bucket_label(unit: BucketUnit, b: &Bucket) -> String {
    let t = LocalTime::at(b.start);
    match unit {
        BucketUnit::Hour | BucketUnit::SixHour => {
            format!("{} {}, {:02}:{:02}", MONTHS[t.month.saturating_sub(1) as usize], t.day, t.hour, t.minute)
        }
        BucketUnit::Day => date_label(b.start, true),
        BucketUnit::Week => format!("{} – {}", date_label(b.start, false), date_label(b.end - 1, false)),
        BucketUnit::Month => format!("{} {}", MONTHS_LONG[t.month.saturating_sub(1) as usize], t.year),
    }
}

fn bucket_axis_label(unit: BucketUnit, b: &Bucket, span: i64) -> String {
    let t = LocalTime::at(b.start);
    match unit {
        BucketUnit::Hour | BucketUnit::SixHour => {
            if span <= 2 * DAY_MS {
                format!("{:02}:{:02}", t.hour, t.minute)
            } else {
                format!("{} {} {:02}:00", MONTHS[t.month.saturating_sub(1) as usize], t.day, t.hour)
            }
        }
        BucketUnit::Day | BucketUnit::Week => date_label(b.start, false),
        BucketUnit::Month => format!("{} {}", MONTHS[t.month.saturating_sub(1) as usize], t.year),
    }
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

async fn fetch_openrouter_usage(server: &Server) -> Option<OpenRouterUsage> {
    let creds = server.get("/api/credential").await.ok()?;
    let key = creds.get("data")?.as_array()?.iter().find_map(|entry| {
        let matches = entry.get("integrationID").and_then(|v| v.as_str()) == Some("openrouter")
            && entry.get("active").and_then(|v| v.as_bool()) == Some(true)
            && entry.pointer("/value/type").and_then(|v| v.as_str()) == Some("key");
        matches.then(|| entry.pointer("/value/key").and_then(|v| v.as_str()).map(str::to_owned)).flatten()
    })?;
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut resp = agent
        .get("https://openrouter.ai/api/v1/key")
        .header("Authorization", &format!("Bearer {key}"))
        .header("Accept", "application/json")
        .call()
        .ok()?;
    if resp.status().as_u16() != 200 {
        return None;
    }
    let body = resp.body_mut().read_to_string().ok()?;
    let value: serde_json::Value = serde_json::from_str(&body).ok()?;
    let data = value.get("data")?;
    Some(OpenRouterUsage {
        daily: data.get("usage_daily").and_then(|v| v.as_f64()).unwrap_or(0.0),
        weekly: data.get("usage_weekly").and_then(|v| v.as_f64()).unwrap_or(0.0),
        monthly: data.get("usage_monthly").and_then(|v| v.as_f64()).unwrap_or(0.0),
        lifetime: data.get("usage").and_then(|v| v.as_f64()).unwrap_or(0.0),
    })
}

async fn fetch_all_sessions(server: &Server) -> Result<Vec<SessionInfo>, String> {
    const LIMIT: usize = 500;
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut cursor: Option<String> = None;
    for _ in 0..200 {
        let path = match &cursor {
            None => format!("/api/session?order=desc&limit={LIMIT}"),
            Some(c) => format!("/api/session?cursor={}&limit={LIMIT}", encode(c)),
        };
        let bytes = server.get_bytes(&path).await.map_err(|e| format!("{e:?}"))?;
        let (page, next) = SessionInfo::parse_sessions_page_bytes(&bytes)?;
        let count = page.len();
        for info in page {
            if seen.insert(info.id.to_string()) {
                out.push(info);
            }
        }
        match next {
            Some(c) if count >= LIMIT && cursor.as_deref() != Some(c.as_str()) => cursor = Some(c),
            _ => break,
        }
    }
    Ok(out)
}

#[derive(Deserialize, Default)]
struct WireMessagePage {
    #[serde(default)]
    data: Vec<WireAssistant>,
    #[serde(default)]
    cursor: WireCursor,
}

#[derive(Deserialize, Default)]
struct WireCursor {
    #[serde(default)]
    next: Option<String>,
}

#[derive(Deserialize, Default)]
struct WireAssistant {
    #[serde(default)]
    cost: Option<f64>,
    #[serde(default)]
    model: Option<WireModel>,
    #[serde(default)]
    time: Option<WireTime>,
    #[serde(default)]
    tokens: Option<WireTokens>,
}

#[derive(Deserialize, Default)]
struct WireModel {
    #[serde(default)]
    id: String,
    #[serde(default, rename = "providerID")]
    provider_id: String,
}

#[derive(Deserialize, Default)]
struct WireTime {
    #[serde(default)]
    created: Option<i64>,
}

#[derive(Deserialize, Default)]
struct WireTokens {
    #[serde(default)]
    input: f64,
    #[serde(default)]
    output: f64,
    #[serde(default)]
    reasoning: f64,
    #[serde(default)]
    cache: WireCache,
}

#[derive(Deserialize, Default)]
struct WireCache {
    #[serde(default)]
    read: f64,
    #[serde(default)]
    write: f64,
}

async fn fetch_session_events(server: &Server, job: &FetchJob) -> Result<Vec<CostEvent>, String> {
    const LIMIT: usize = 50;
    let sid = encode(&job.id);
    let mut events: Vec<CostEvent> = Vec::new();
    let mut cursor: Option<String> = None;
    let fallback = &job.session;
    let fallback_at = fallback.updated.max(fallback.created).max(1);
    for _ in 0..4000 {
        let path = match &cursor {
            None => format!("/api/session/{sid}/message?type=assistant&order=asc&limit={LIMIT}"),
            Some(c) => format!("/api/session/{sid}/message?type=assistant&limit={LIMIT}&cursor={}", encode(c)),
        };
        let bytes = server.get_bytes(&path).await.map_err(|e| format!("{e:?}"))?;
        let page: WireMessagePage = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let count = page.data.len();
        for m in page.data {
            let cost = m.cost.unwrap_or(0.0);
            if !cost.is_finite() || cost <= 0.0 {
                continue;
            }
            let model = m.model.unwrap_or_default();
            let at = m.time.and_then(|t| t.created).unwrap_or(fallback_at).max(1);
            let tokens = m.tokens.map(|t| {
                let total = t.input + t.output + t.reasoning + t.cache.read + t.cache.write;
                if total.is_finite() && total > 0.0 { total as u64 } else { 0 }
            }).unwrap_or(0);
            events.push(CostEvent { at, cost, tokens, provider: model.provider_id, model: model.id });
        }
        match page.cursor.next {
            Some(c) if count >= LIMIT && cursor.as_deref() != Some(c.as_str()) => cursor = Some(c),
            _ => break,
        }
    }
    let expected = fallback.cost.max(0.0);
    let sum = events.iter().map(|e| e.cost).sum::<f64>();
    if expected > 0.0 && sum > 0.0 && sum > expected + 0.000001 {
        let factor = expected / sum;
        for e in &mut events {
            e.cost *= factor;
        }
    } else {
        let diff = expected - sum;
        if diff.abs() > 0.000001 {
            let model = fallback.model.as_deref();
            events.push(CostEvent {
                at: fallback_at,
                cost: diff.max(0.0),
                tokens: 0,
                provider: model.map(|m| m.provider.clone()).unwrap_or_default(),
                model: model.map(|m| m.id.clone()).unwrap_or_default(),
            });
        }
    }
    Ok(events)
}

pub fn capture(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !s.costs.open {
        return false;
    }
    if matches!(ev.key, Key::Modifier { .. }) {
        return false;
    }
    let close = s.keys.hit(Scope::Dialog, "close", ev) || (ev.mods == Mods::NONE && matches!(&ev.key, Key::Text(t) if t == "q"));
    if close {
        s.close_costs(tx);
        return true;
    }
    let plain = |name: &str| ev.mods == Mods::NONE && matches!(&ev.key, Key::Text(t) if t == name);
    if ev.mods == Mods::NONE {
        match &ev.key {
            Key::Left => {
                s.costs_shift_window(-1, tx);
                return true;
            }
            Key::Right => {
                s.costs_shift_window(1, tx);
                return true;
            }
            _ => {}
        }
        for (i, preset) in RangePreset::ALL.iter().enumerate() {
            if plain(&(i + 1).to_string()) {
                s.costs_set_preset(*preset, tx);
                return true;
            }
        }
    }
    if plain("h") {
        s.costs_shift_window(-1, tx);
    } else if plain("l") {
        s.costs_shift_window(1, tx);
    } else if plain("g") {
        s.costs_cycle_group(tx);
    } else if plain("b") {
        s.costs_cycle_bucket(tx);
    } else if plain("x") {
        s.costs_clear_context(tx);
    }
    true
}

fn group_label(s: &App, dim: GroupBy, key: &str) -> String {
    match dim {
        GroupBy::Tag => {
            if key.is_empty() {
                "Untagged".into()
            } else {
                format!("#{key}")
            }
        }
        GroupBy::Model => model_label(s, key),
        GroupBy::Provider => {
            if key == "unknown" { "Unknown provider".into() } else { key.to_owned() }
        }
        GroupBy::Session => s
            .costs
            .sessions
            .get(key)
            .map(|i| {
                let title = i.title.trim();
                if title.is_empty() { "Untitled".into() } else { title.to_owned() }
            })
            .unwrap_or_else(|| "Unknown session".into()),
        GroupBy::Directory => {
            if key.is_empty() {
                "No directory".into()
            } else {
                short_dir(key)
            }
        }
    }
}

fn model_label(s: &App, key: &str) -> String {
    if key == "unknown" {
        return "Unknown model".into();
    }
    let Some((provider, id)) = key.split_once('/') else {
        return key.to_owned();
    };
    if let Some(m) = s.pickers.catalog.models.find_first_ref(provider, id) {
        return format!("{} ({})", m.name, provider);
    }
    let model = opencode_kit::model::ModelRef { id: id.to_owned(), provider: provider.to_owned(), variant: String::new() };
    format!("{} ({})", model.display(), provider)
}

fn filter_label(s: &App, filter: &Filter) -> String {
    format!("{}: {}", filter.dim.title(), group_label(s, filter.dim, &filter.key))
}

fn chip(label: String, active: bool, p: &Pal) -> El {
    row()
        .role("button")
        .label(label.clone())
        .checked(active)
        .focusable(true)
        .px(8.0)
        .h(24.0)
        .center_y()
        .radius(6.0)
        .fill(if active { p.row_active } else { p.bg_base })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .child(text(label).font(LABEL).color(if active { p.text } else { p.muted }).max_lines(1))
}

fn header(s: &App, p: &Pal, titlebar_inset: f32) -> El {
    let status = if s.costs.loading && s.costs.loaded_at == 0 {
        let text = if s.costs.requested > 0 {
            format!("Loading {}/{} sessions…", s.costs.loaded, s.costs.requested)
        } else {
            "Loading sessions…".to_owned()
        };
        Some(text)
    } else {
        s.costs.error.clone()
    };
    let close = row()
        .key("costs-close")
        .role("button")
        .label("Close costs")
        .px(8.0)
        .h(26.0)
        .gap(5.0)
        .center_y()
        .radius(6.0)
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut App, tx: &mut Tx| s.close_costs(tx))
        .child(icon(&CLOSE, 14.0).color(p.icon))
        .child(text("Close").font(LABEL).color(p.muted));
    row()
        .key("costs-header")
        .w_full()
        .h(56.0)
        .pl(24.0 + titlebar_inset)
        .pr(24.0)
        .gap(10.0)
        .center_y()
        .fill(p.bg_deep)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.border)
        .child(icon(&WINDOW_ANALYTICS, 18.0).color(p.icon))
        .child(text("Costs").font(H1).color(p.text))
        .children(s.costs.demo.then(|| {
            row()
                .key("costs-demo-badge")
                .px(8.0)
                .h(22.0)
                .center_y()
                .radius(5.0)
                .fill(p.row_active)
                .child(text("Sample data").font(LABEL).color(p.warning))
        }))
        .children(status.map(|status| {
            text(status)
                .font(LABEL)
                .color(if s.costs.error.is_some() { p.danger } else { p.muted })
                .max_lines(1)
                .shrink()
                .min_w(0.0)
        }))
        .child(el().grow(1.0))
        .child(close)
}

fn range_bar(s: &App, a: &Analysis, p: &Pal) -> El {
    let mut items: Vec<El> = RangePreset::ALL
        .iter()
        .enumerate()
        .map(|(i, preset)| {
            let on = s.costs.window.is_none() && s.costs.preset == *preset;
            let preset = *preset;
            chip(format!("{} {}", i + 1, preset.id()), on, p)
                .key(format!("costs-preset-{}", preset.id()))
                .on_press(move |s: &mut App, tx: &mut Tx| s.costs_set_preset(preset, tx))
        })
        .collect();
    items.push(el().grow(1.0).min_w(8.0));
    if let Some(filter) = &s.costs.filter {
        let label = format!("Filter: {} ×", filter_label(s, filter));
        items.push(
            row()
                .key("costs-filter-chip")
                .role("button")
                .label("Clear filter")
                .px(8.0)
                .h(24.0)
                .center_y()
                .radius(6.0)
                .fill(p.row_active)
                .hover_fill(p.hover)
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut App, tx: &mut Tx| s.costs_clear_filter(tx))
                .child(text(label).font(LABEL).color(p.text).max_lines(1)),
        );
    }
    items.push(text(range_label(a.from, a.to)).key("costs-range-label").font(LABEL).color(p.muted).max_lines(1));
    if s.costs.window.is_some() {
        let nav = row()
            .key("costs-window-nav")
            .gap(2.0)
            .center_y()
            .child(
                el().key("costs-prev-window")
                    .role("button")
                    .label("Previous window")
                    .size(24.0, 24.0)
                    .center()
                    .radius(6.0)
                    .fill(p.bg_base)
                    .hover_fill(p.hover)
                    .cursor(Cursor::Pointer)
                    .on_press(|s: &mut App, tx: &mut Tx| s.costs_shift_window(-1, tx))
                    .child(icon(&CHEVRON_LEFT, 14.0).color(p.icon)),
            )
            .child(
                el().key("costs-next-window")
                    .role("button")
                    .label("Next window")
                    .size(24.0, 24.0)
                    .center()
                    .radius(6.0)
                    .fill(p.bg_base)
                    .hover_fill(p.hover)
                    .cursor(Cursor::Pointer)
                    .on_press(|s: &mut App, tx: &mut Tx| s.costs_shift_window(1, tx))
                    .child(icon(&CHEVRON_RIGHT, 14.0).color(p.icon)),
            )
            .child(
                el().key("costs-reset-window")
                    .role("button")
                    .label("Reset window")
                    .size(24.0, 24.0)
                    .center()
                    .radius(6.0)
                    .fill(p.bg_base)
                    .hover_fill(p.hover)
                    .cursor(Cursor::Pointer)
                    .on_press(|s: &mut App, tx: &mut Tx| s.costs_reset_window(tx))
                    .child(icon(&CLOSE, 13.0).color(p.icon)),
            );
        items.push(nav);
    }
    row()
        .key("costs-range-bar")
        .w_full()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .children(items)
}

fn card(label: String, value: String, caption: String, p: &Pal) -> El {
    col()
        .w_fit()
        .grow(1.0)
        .shrink()
        .min_w(150.0)
        .px(14.0)
        .py(12.0)
        .gap(3.0)
        .radius(10.0)
        .fill(p.bg_base)
        .border(1.0, p.border)
        .child(text(label).font(UI_SMALL).color(p.faint).max_lines(1))
        .child(text(value).font(VALUE).color(p.text).max_lines(1))
        .child(text(caption).font(UI_SMALL).color(p.muted).max_lines(1))
}

fn summary(s: &App, a: &Analysis, p: &Pal) -> El {
    let peak = a
        .buckets
        .iter()
        .max_by(|x, y| x.cost.partial_cmp(&y.cost).unwrap_or(std::cmp::Ordering::Equal))
        .filter(|b| b.cost > 0.0);
    let peak_caption = peak.map(|b| bucket_label(a.unit, b)).unwrap_or_else(|| "no spend".into());
    let peak_value = peak.map(|b| money(b.cost)).unwrap_or_else(|| "$0.00".into());
    let caption = if s.costs.filter.is_some() {
        format!("filtered · {}", range_label(a.from, a.to))
    } else {
        range_label(a.from, a.to)
    };
    row()
        .key("costs-summary")
        .w_full()
        .gap(10.0)
        .children([
            card("Total spend".into(), money(a.total), caption, p),
            card(
                "Sessions".into(),
                a.sessions.to_string(),
                format!("{} {}", a.steps, plural(a.steps, "step", "steps")),
                p,
            ),
            card("Tokens".into(), token_label(a.tokens), "input, output and cache".into(), p),
            card("Peak bucket".into(), peak_value, peak_caption, p),
        ])
}

fn openrouter_bar(s: &App, a: &Analysis, p: &Pal) -> Option<El> {
    let usage = s.costs.openrouter.as_ref()?;
    let (period, reported) = usage.for_view(s.costs.preset, s.costs.window, s.costs.filter.as_ref())?;
    if reported <= 0.0 {
        return None;
    }
    let diff = reported - a.total;
    let note = if diff.abs() < 0.02 {
        format!("Matches the {} recorded by OpenCode sessions", money(a.total))
    } else if diff > 0.0 {
        format!(
            "{} is not attributable to sessions in this server (other clients on the same key or history missing from the session database)",
            money(diff)
        )
    } else {
        format!("{} less than the {} recorded by OpenCode sessions", money(-diff), money(a.total))
    };
    Some(
        col()
            .key("costs-openrouter")
            .w_full()
            .px(14.0)
            .py(10.0)
            .gap(4.0)
            .radius(10.0)
            .fill(p.bg_base)
            .border(1.0, p.border)
            .child(
                row()
                    .key("costs-openrouter-top")
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(icon(&GLOBE, 14.0).color(p.icon_faint))
                    .child(
                        text(format!("OpenRouter reports {} {} on this key", money(reported), period))
                            .font(LABEL)
                            .color(p.text)
                            .max_lines(1)
                            .shrink()
                            .min_w(0.0),
                    )
                    .child(el().grow(1.0))
                    .child(text(format!("session spend {}", money(a.total))).font(UI_SMALL).color(p.muted)),
            )
            .child(text(note).key("costs-openrouter-note").font(UI_SMALL).color(p.faint).max_lines(2)),
    )
}

fn timeline(s: &App, a: &Analysis, p: &Pal) -> El {
    let bucket_chips: Vec<El> = BucketChoice::ALL
        .iter()
        .map(|choice| {
            let on = s.costs.bucket == *choice;
            let choice = *choice;
            chip(choice.id().to_owned(), on, p)
                .key(format!("costs-bucket-{}", choice.id()))
                .on_press(move |s: &mut App, tx: &mut Tx| s.costs_set_bucket(choice, tx))
        })
        .collect();
    let title_row = row()
        .key("costs-timeline-head")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(text("Spend over time").font(BODY_MED).color(p.text))
        .child(text("click a bar to zoom").font(UI_SMALL).color(p.faint))
        .child(el().grow(1.0))
        .children(bucket_chips);
    let chart = if a.total <= 0.0 {
        col()
            .key("costs-timeline-empty")
            .w_full()
            .h(CHART_H)
            .center()
            .child(text("No spend in this window").font(LABEL).color(p.faint))
    } else {
        let max = a.max_bucket.max(1e-9);
        let bars: Vec<El> = a
            .buckets
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let frac = if b.cost > 0.0 { (b.cost / max).clamp(0.0, 1.0) } else { 0.0 };
                let height = if b.cost > 0.0 { ((frac * f64::from(CHART_H - 6.0)) as f32).max(3.0) } else { 2.0 };
                let selected = s.costs.window.is_some_and(|w| w.from == b.start && w.to == b.end);
                let (start, end) = (b.start, b.end);
                let tip = format!("{} · {} · {} steps", bucket_label(a.unit, b), money(b.cost), b.steps);
                col()
                    .key(format!("costs-bar-{i}"))
                    .role("button")
                    .label(tip)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .h_full()
                    .justify_end()
                    .items_center()
                    .cursor(Cursor::Pointer)
                    .hover_fill(p.hover)
                    .on_press(move |s: &mut App, tx: &mut Tx| s.costs_zoom_window(start, end, tx))
                    .child(
                        el().w_full()
                            .h(height)
                            .radius(2.0)
                            .fill(if selected { p.text } else if b.cost > 0.0 { p.accent } else { p.border }),
                    )
            })
            .collect();
        col()
            .key("costs-chart-wrap")
            .w_full()
            .gap(4.0)
            .child(row().key("costs-chart").w_full().h(CHART_H).gap(2.0).children(bars))
    };
    let axis = if a.total > 0.0 && !a.buckets.is_empty() {
        let n = a.buckets.len();
        let mut indexes: Vec<usize> = Vec::new();
        for i in [0, n / 4, n / 2, (3 * n) / 4, n - 1] {
            if !indexes.contains(&i) {
                indexes.push(i);
            }
        }
        indexes.sort_unstable();
        let labels: Vec<El> = indexes
            .iter()
            .map(|&i| {
                text(bucket_axis_label(a.unit, &a.buckets[i], a.to - a.from))
                    .font(UI_SMALL)
                    .color(p.faint)
                    .max_lines(1)
            })
            .collect();
        row()
            .key("costs-axis")
            .w_full()
            .justify_between()
            .gap(8.0)
            .children(labels)
    } else {
        el()
    };
    col()
        .key("costs-timeline")
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .radius(10.0)
        .fill(p.bg_base)
        .border(1.0, p.border)
        .child(title_row)
        .child(chart)
        .child(axis)
}

fn group_row(s: &App, a: &Analysis, dim: GroupBy, g: &GroupRow, p: &Pal) -> El {
    let active = s.costs.filter.as_ref().is_some_and(|f| f.dim == dim && f.key == g.key);
    let label = group_label(s, dim, &g.key);
    let frac = if a.max_group > 0.0 { ((g.cost / a.max_group).clamp(0.0, 1.0)) as f32 } else { 0.0 };
    let key = g.key.clone();
    let meta = format!(
        "{} {} · {} {} · {} tokens",
        g.sessions,
        plural(g.sessions, "session", "sessions"),
        g.steps,
        plural(g.steps, "step", "steps"),
        token_label(g.tokens)
    );
    col()
        .key(format!("costs-group-{}-{}", dim.id(), g.key))
        .role("button")
        .label(format!("{label} {}", money(g.cost)))
        .checked(active)
        .focusable(true)
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(5.0)
        .radius(7.0)
        .fill(if active { p.row_active } else { p.bg_base })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut App, tx: &mut Tx| s.costs_toggle_filter(dim, key.clone(), tx))
        .child(
            row()
                .key("costs-group-top")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text(label).font(LABEL).color(p.text).max_lines(1).shrink().min_w(0.0))
                .child(el().grow(1.0))
                .child(
                    text(format!("{}  {}", money(g.cost), percent(g.cost, a.total)))
                        .font(LABEL)
                        .color(p.muted)
                        .max_lines(1),
                ),
        )
        .child(
            row()
                .key("costs-group-bottom")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    row()
                        .w_fit()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .h(6.0)
                        .radius(3.0)
                        .fill(p.bg_deep)
                        .clip_x()
                        .child(el().h_full().w_frac(frac).radius(3.0).fill(p.accent)),
                )
                .child(text(meta).font(UI_SMALL).color(p.faint).max_lines(1).shrink()),
        )
}

fn breakdown(s: &App, a: &Analysis, p: &Pal) -> El {
    let tabs: Vec<El> = GroupBy::ALL
        .iter()
        .map(|group| {
            let on = s.costs.group == *group;
            let group = *group;
            chip(group.title().to_owned(), on, p)
                .key(format!("costs-group-tab-{}", group.id()))
                .on_press(move |s: &mut App, tx: &mut Tx| s.costs_set_group(group, tx))
        })
        .collect();
    let head = row()
        .key("costs-breakdown-head")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(text("Breakdown").font(BODY_MED).color(p.text))
        .child(el().grow(1.0))
        .children(tabs);
    let mut body: Vec<El> = Vec::new();
    if a.groups.is_empty() {
        body.push(
            col()
                .key("costs-breakdown-empty")
                .w_full()
                .py(24.0)
                .center()
                .child(text("No costs in this window").font(LABEL).color(p.faint)),
        );
    } else {
        if s.costs.group == GroupBy::Tag && a.overlap {
            body.push(
                text("Sessions with multiple tags count toward each tag; total spend is unique.")
                    .key("costs-overlap-hint")
                    .font(UI_SMALL)
                    .color(p.faint)
                    .px(8.0),
            );
        }
        let total = a.groups.len();
        for g in a.groups.iter().take(MAX_GROUPS) {
            body.push(group_row(s, a, s.costs.group, g, p));
        }
        if total > MAX_GROUPS {
            body.push(
                text(format!("and {} more…", total - MAX_GROUPS))
                    .key("costs-groups-more")
                    .font(UI_SMALL)
                    .color(p.faint)
                    .px(8.0),
            );
        }
    }
    col()
        .key("costs-breakdown")
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(8.0)
        .radius(10.0)
        .fill(p.bg_base)
        .border(1.0, p.border)
        .child(head)
        .child(col().key("costs-groups").w_full().gap(6.0).children(body))
}

fn hints(p: &Pal) -> El {
    row()
        .key("costs-hints")
        .w_full()
        .gap(12.0)
        .center_y()
        .flex_wrap()
        .children(
            [
                ("1–5", "range"),
                ("h / l", "previous / next window"),
                ("g", "group"),
                ("b", "bucket"),
                ("x", "clear filter / zoom"),
                ("esc", "close"),
            ]
            .into_iter()
            .map(|(key, what)| {
                row()
                    .gap(4.0)
                    .center_y()
                    .child(text(key).font(UI_SMALL).color(p.accent))
                    .child(text(what).font(UI_SMALL).color(p.faint))
            }),
        )
}

pub fn page(s: &App, p: &Pal, titlebar_inset: f32) -> Option<El> {
    if !s.costs.open {
        return None;
    }
    let analysis = s.costs_analysis();
    let content = col()
        .key("costs-content")
        .w_full()
        .max_w(1280.0)
        .px(24.0)
        .py(18.0)
        .gap(16.0)
        .child(range_bar(s, &analysis, p))
        .child(summary(s, &analysis, p))
        .children(openrouter_bar(s, &analysis, p))
        .child(timeline(s, &analysis, p))
        .child(breakdown(s, &analysis, p))
        .child(hints(p));
    let body = col()
        .key("costs-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_center()
        .scroll(ScrollSpec { stick_bottom: false })
        .child(content);
    Some(
        col()
            .key("costs-page")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(p.bg_deep)
            .child(header(s, p, titlebar_inset))
            .child(body),
    )
}

pub fn sidebar_button(s: &App, p: &Pal) -> El {
    row()
        .key("costs-open")
        .role("button")
        .label("Costs")
        .focusable(true)
        .w_full()
        .h(28.0)
        .pl(10.0)
        .pr(6.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .fill(if s.costs.open { p.row_active } else { p.bg_deep })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut App, tx: &mut Tx| s.open_costs(tx))
        .child(icon(&WINDOW_ANALYTICS, 14.0).color(p.icon_faint))
        .child(text("Costs").font(LABEL).color(p.muted))
}

pub fn scene(s: &mut App) {
    let now = s.now_ms();
    let dir = s.directory.clone();
    s.tags = crate::tags::Tags::default();
    for tag in ["work", "personal", "research", "cubby", "docs"] {
        s.tags.define(tag);
    }
    let specs = [
        ("ses_root_1", None, "Refactor costs pipeline", "cubby", 26.4),
        ("ses_sub_1", Some("ses_root_1"), "Inspect server endpoints", "", 3.2),
        ("ses_root_2", None, "Portfolio review", "personal", 8.7),
        ("ses_root_3", None, "Paper notes", "research", 14.1),
        ("ses_root_4", None, "Cleanup scripts", "", 2.3),
    ];
    let mut sessions = HashMap::new();
    let mut events = HashMap::new();
    let models = [
        ("openrouter", "anthropic/claude-sonnet-4.5", 0.72),
        ("openrouter", "openai/gpt-5.2-codex", 0.58),
        ("anthropic", "claude-opus-4.5", 1.25),
    ];
    for (idx, (id, parent, title, tag, cost)) in specs.into_iter().enumerate() {
        let mut value = serde_json::json!({
            "id": id,
            "title": title,
            "cost": cost,
            "location": { "directory": dir },
            "time": { "created": now - 20 * DAY_MS, "updated": now - 2 * HOUR_MS },
        });
        if let Some(parent) = parent {
            value["parentID"] = serde_json::json!(parent);
        }
        let info = opencode_kit::model::parse_session(&value);
        if !tag.is_empty() {
            s.tags.put(id, tag.into());
        }
        sessions.insert(id.to_owned(), info);
        let count = 16 + idx * 4;
        let mut list = Vec::new();
        for i in 0..count {
            let (provider, model, base) = models[(i + idx) % models.len()];
            let day = ((i * 27 + idx * 3) % 30) as i64;
            let hour = (8 + (i * 5) % 12) as u32;
            let t = LocalTime::at(now - day * DAY_MS);
            let at = local_ms(t.year, t.month, t.day, hour, ((i * 13) % 60) as u32) + idx as i64 * 17 * 60_000;
            let at = at.min(now - 60_000);
            list.push(CostEvent {
                at,
                cost: base * (0.35 + ((i * 37 + idx * 11) % 100) as f64 / 120.0),
                tokens: 14_000 + ((i * 9_731 + idx * 1_337) % 90_000) as u64,
                provider: provider.into(),
                model: model.into(),
            });
        }
        events.insert(id.to_owned(), list);
    }
    s.costs.sessions = sessions;
    s.costs.events = events;
    s.costs.open = true;
    s.costs.loading = false;
    s.costs.error = None;
    s.costs.requested = 0;
    s.costs.loaded = 0;
    s.costs.anchor_now = now;
    s.costs.loaded_at = now;
    s.costs.preset = RangePreset::Month;
    s.costs.window = None;
    s.costs.bucket = BucketChoice::Auto;
    s.costs.group = GroupBy::Tag;
    s.costs.filter = None;
    s.costs.openrouter = None;
    s.costs.demo = true;
    s.costs.touch();
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_kit::model::parse_session;

    fn app() -> App {
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        s.costs = Costs::default();
        s
    }

    fn add_session(s: &mut App, id: &str, parent: Option<&str>, cost: f64) {
        let mut value = serde_json::json!({
            "id": id,
            "title": id,
            "cost": cost,
            "location": { "directory": "/tmp" },
            "time": { "created": 1000, "updated": 2000 },
        });
        if let Some(parent) = parent {
            value["parentID"] = serde_json::json!(parent);
        }
        s.costs.sessions.insert(id.to_owned(), parse_session(&value));
    }

    fn add_event(s: &mut App, sid: &str, at: i64, cost: f64, provider: &str, model: &str) {
        s.costs.events.entry(sid.to_owned()).or_default().push(CostEvent {
            at,
            cost,
            tokens: 1000,
            provider: provider.into(),
            model: model.into(),
        });
    }

    #[test]
    fn incremental_refresh_keeps_unchanged_events_and_refetches_changed_sessions() {
        let mut s = app();
        let mut tx = Tx::default();
        s.costs.generation = 1;
        let mut info = parse_session(&serde_json::json!({
            "id": "ses_a",
            "title": "ses_a",
            "cost": 1.0,
            "location": { "directory": "/tmp" },
            "time": { "created": 1000, "updated": 2000 },
        }));
        s.costs.sessions.insert("ses_a".into(), info.clone());
        s.costs.events.insert(
            "ses_a".into(),
            vec![CostEvent { at: 1500, cost: 1.0, tokens: 123, provider: "p".into(), model: "m".into() }],
        );
        s.costs.loaded_at = 100;
        let rev = s.costs.revision;
        assert!(!handle_msg(&mut s, CostsMsg::Sessions { generation: 1, sessions: vec![info.clone()] }, &mut tx));
        assert_eq!(s.costs.revision, rev);
        assert_eq!(s.costs.events["ses_a"][0].tokens, 123);
        assert_eq!(s.costs.requested, 0);
        info.cost = 2.0;
        assert!(handle_msg(&mut s, CostsMsg::Sessions { generation: 1, sessions: vec![info] }, &mut tx));
        assert_eq!(s.costs.requested, 1);
        assert_eq!(s.costs.events["ses_a"].len(), 1);
        assert_eq!(s.costs.events["ses_a"][0].tokens, 0);
        assert_eq!(s.costs.events["ses_a"][0].cost, 2.0);
    }

    #[test]
    fn openrouter_reference_matches_presets() {
        let usage = OpenRouterUsage { daily: 1.0, weekly: 2.0, monthly: 3.0, lifetime: 4.0 };
        assert_eq!(usage.for_view(RangePreset::Day, None, None), Some(("today (UTC)", 1.0)));
        assert_eq!(usage.for_view(RangePreset::Week, None, None), Some(("this week (UTC)", 2.0)));
        assert_eq!(usage.for_view(RangePreset::Month, None, None), Some(("this month (UTC)", 3.0)));
        assert_eq!(usage.for_view(RangePreset::All, None, None), Some(("all time", 4.0)));
        assert_eq!(usage.for_view(RangePreset::Quarter, None, None), None);
        assert_eq!(usage.for_view(RangePreset::Month, Some(Window { from: 1, to: 2 }), None), None);
        let filter = Filter { dim: GroupBy::Tag, key: "work".into() };
        assert_eq!(usage.for_view(RangePreset::Month, None, Some(&filter)), None);
    }

    #[test]
    fn message_page_wire_extracts_cost_model_and_time() {
        let raw = br#"{"data":[{"id":"msg_1","type":"assistant","cost":0.0125,"model":{"id":"claude","providerID":"openrouter"},"time":{"created":1234},"tokens":{"input":10,"output":5,"reasoning":2,"cache":{"read":3,"write":1}},"content":[{"type":"text","text":"ignored"}]}],"cursor":{"next":"abc"}}"#;
        let page: WireMessagePage = serde_json::from_slice(raw).expect("page");
        assert_eq!(page.data.len(), 1);
        let m = &page.data[0];
        assert_eq!(m.cost, Some(0.0125));
        let model = m.model.as_ref().expect("model");
        assert_eq!(model.id, "claude");
        assert_eq!(model.provider_id, "openrouter");
        assert_eq!(m.time.as_ref().and_then(|t| t.created), Some(1234));
        let tokens = m.tokens.as_ref().expect("tokens");
        assert_eq!(tokens.input + tokens.output + tokens.reasoning + tokens.cache.read + tokens.cache.write, 21.0);
        assert_eq!(page.cursor.next.as_deref(), Some("abc"));
    }

    #[test]
    fn money_formats_small_and_large_values() {
        assert_eq!(money(0.0), "$0.00");
        assert_eq!(money(0.00001), "<$0.0001");
        assert_eq!(money(0.0042), "$0.0042");
        assert_eq!(money(0.004), "$0.004");
        assert_eq!(money(0.01), "$0.01");
        assert_eq!(money(12.345), "$12.35");
        assert_eq!(money(1234.5), "$1,234.50");
    }

    #[test]
    fn subagent_costs_inherit_parent_tags() {
        let mut s = app();
        s.costs.anchor_now = 10_000;
        add_session(&mut s, "ses_root", None, 1.0);
        add_session(&mut s, "ses_child", Some("ses_root"), 0.5);
        s.tags.put("ses_root", "cubby".into());
        s.tags.put("ses_root", "work".into());
        add_event(&mut s, "ses_root", 8_000, 1.0, "openrouter", "model-a");
        add_event(&mut s, "ses_child", 9_000, 0.5, "openrouter", "model-b");
        s.costs.window = Some(Window { from: 7_000, to: 10_000 });
        s.costs.group = GroupBy::Tag;
        let a = s.costs_analysis();
        assert!((a.total - 1.5).abs() < 1e-9);
        assert_eq!(a.sessions, 1);
        assert!(a.overlap);
        let tags: HashMap<_, _> = a.groups.iter().map(|g| (g.key.as_str(), g.cost)).collect();
        assert!((tags["cubby"] - 1.5).abs() < 1e-9);
        assert!((tags["work"] - 1.5).abs() < 1e-9);
    }

    #[test]
    fn analysis_filters_by_tag_and_time_window() {
        let mut s = app();
        s.costs.anchor_now = 100_000;
        add_session(&mut s, "ses_a", None, 1.0);
        add_session(&mut s, "ses_b", None, 1.0);
        s.tags.put("ses_a", "spike".into());
        add_event(&mut s, "ses_a", 40_000, 0.4, "openrouter", "m1");
        add_event(&mut s, "ses_b", 80_000, 0.8, "openrouter", "m2");
        s.costs.window = Some(Window { from: 20_000, to: 60_000 });
        s.costs.group = GroupBy::Model;
        let a = s.costs_analysis();
        assert!((a.total - 0.4).abs() < 1e-9);
        assert_eq!(a.groups.len(), 1);
        assert_eq!(a.groups[0].key, "openrouter/m1");
        drop(a);
        s.costs.window = None;
        s.costs.filter = Some(Filter { dim: GroupBy::Tag, key: "spike".into() });
        s.costs.touch();
        let a = s.costs_analysis();
        assert!((a.total - 0.4).abs() < 1e-9);
        drop(a);
        costs_filter_none(&mut s);
        let a = s.costs_analysis();
        assert!((a.total - 1.2).abs() < 1e-9);
        let models: HashMap<_, _> = a.groups.iter().map(|g| (g.key.as_str(), g.cost)).collect();
        assert!((models["openrouter/m1"] - 0.4).abs() < 1e-9);
        assert!((models["openrouter/m2"] - 0.8).abs() < 1e-9);
    }

    fn costs_filter_none(s: &mut App) {
        s.costs.filter = None;
        s.costs.touch();
    }

    #[test]
    fn untagged_sessions_group_separately() {
        let mut s = app();
        s.costs.anchor_now = 10_000;
        add_session(&mut s, "ses_a", None, 1.0);
        add_session(&mut s, "ses_b", None, 1.0);
        s.tags.put("ses_a", "docs".into());
        add_event(&mut s, "ses_a", 8_000, 0.25, "p", "m");
        add_event(&mut s, "ses_b", 8_000, 0.75, "p", "m");
        s.costs.window = Some(Window { from: 7_000, to: 10_000 });
        s.costs.group = GroupBy::Tag;
        let a = s.costs_analysis();
        let tags: HashMap<_, _> = a.groups.iter().map(|g| (g.key.as_str(), g.cost)).collect();
        assert!((tags["docs"] - 0.25).abs() < 1e-9);
        assert!((tags[""] - 0.75).abs() < 1e-9);
        assert!(!a.overlap);
    }

    #[test]
    fn bucket_units_split_timeline_costs() {
        let mut s = app();
        let now = local_ms(2026, 12, 28, 15, 0);
        s.costs.anchor_now = now;
        add_session(&mut s, "ses_a", None, 3.0);
        add_event(&mut s, "ses_a", local_ms(2026, 12, 27, 10, 0), 1.0, "p", "m");
        add_event(&mut s, "ses_a", local_ms(2026, 12, 28, 10, 0), 2.0, "p", "m");
        s.costs.window = Some(Window { from: local_ms(2026, 12, 27, 0, 0), to: now });
        s.costs.bucket = BucketChoice::Day;
        let a = s.costs_analysis();
        assert_eq!(a.unit, BucketUnit::Day);
        assert!((a.total - 3.0).abs() < 1e-9);
        assert_eq!(a.buckets.len(), 2);
        assert!((a.buckets[0].cost - 1.0).abs() < 1e-9);
        assert!((a.buckets[1].cost - 2.0).abs() < 1e-9);
        assert!((a.max_bucket - 2.0).abs() < 1e-9);
    }

    #[test]
    fn capture_handles_page_keys() {
        let mut s = app();
        s.costs.open = true;
        let mut tx = Tx::default();
        let key = |name: &str| KeyEvent { key: Key::Text(name.into()), mods: Mods::NONE };
        assert!(capture(&mut s, &key("g"), &mut tx));
        assert_eq!(s.costs.group, GroupBy::Model);
        assert!(capture(&mut s, &key("3"), &mut tx));
        assert_eq!(s.costs.preset, RangePreset::Month);
        assert!(capture(&mut s, &key("x"), &mut tx));
        assert!(capture(&mut s, &KeyEvent { key: Key::Escape, mods: Mods::NONE }, &mut tx));
        assert!(!s.costs.open);
    }
}
