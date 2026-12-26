use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};

use opencode_search::SearchArena;
use opencode_ui::style::CODE;
use opencode_ui::widgets::LABEL;
use rune::{Color, ColorSpan, Cursor, Cx, El, Key, KeyEvent, TextEdit, Tx, Waker, col, el, icon, row, text};
use rune_theme_opencode::icons::{FOLDER, NEW_SESSION, TERMINAL};
use serde::Deserialize;
use session_view::palette::Pal;

use crate::app::{App, short_dir};
use crate::ui;

const ROOT: &str = "root";
const ROW_H: f32 = 28.0;

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Task {
    pub topic: String,
    pub base: String,
    pub dir: String,
    #[serde(default)]
    pub session_up: bool,
    #[serde(default)]
    pub repos: Vec<Repo>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Repo {
    pub name: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub dirty: u32,
    #[serde(default)]
    pub unpushed: u32,
    #[serde(default)]
    pub orphaned: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Intent {
    Browse,
    Here,
    Close,
}

#[derive(Clone)]
pub enum Stage {
    Tasks,
    Repos(Task),
    Bases,
    Topic { base: String },
    NewRepos { base: String, topic: String },
    Close(Task),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Plain,
    Good,
    Warn,
    Dim,
}

#[derive(Clone, Copy)]
enum Glyph {
    Task,
    Worktree,
    Link,
    Base,
}

#[derive(Clone)]
pub struct Row {
    key: String,
    title: String,
    detail: String,
    tag: String,
    tone: Tone,
    glyph: Glyph,
}

struct Loaded {
    tasks: Vec<Task>,
    rows: Vec<Row>,
}

enum Done {
    Open(String),
    Removed(Vec<String>),
}

pub struct Finder {
    pub stage: Stage,
    pub edit: TextEdit,
    rows: Vec<Row>,
    arena: SearchArena,
    cache: RefCell<Option<(String, Vec<usize>)>>,
    seen_query: String,
    active: usize,
    marked: Vec<String>,
    tasks: Vec<Task>,
    loading: Option<Receiver<Result<Loaded, String>>>,
    busy: Option<(String, Receiver<Result<Done, String>>)>,
    error: Option<String>,
    armed: bool,
    intent: Intent,
    previews: HashMap<String, Option<String>>,
    preview_tx: Sender<(String, String)>,
    preview_rx: Receiver<(String, String)>,
}

fn spawn<T: Send + 'static>(waker: Option<Waker>, f: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = channel();
    let _ = rune::task::spawn_background("tmt", move || {
        let _ = tx.send(f());
        if let Some(w) = waker {
            w();
        }
    });
    rx
}

fn run(bin: &str, cwd: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new(bin);
    cmd.args(args).env("CLICOLOR_FORCE", "1");
    if Path::new(cwd).is_dir() {
        cmd.current_dir(cwd);
    }
    let out = cmd.output().map_err(|e| format!("{bin}: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    Err(if err.is_empty() { format!("{bin} {} failed", args.join(" ")) } else { err })
}

fn list_tasks(bin: &str, cwd: &str) -> Result<Vec<Task>, String> {
    let raw = run(bin, cwd, &["ls", "--json"])?;
    serde_json::from_str(&raw).map_err(|e| format!("tmt ls: {e}"))
}

fn lines(raw: &str) -> Vec<String> {
    raw.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect()
}

fn base_name(dir: &str) -> String {
    Path::new(dir).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| dir.to_owned())
}

fn task_rows(tasks: &[Task]) -> Vec<Row> {
    tasks
        .iter()
        .map(|t| {
            let dirty: u32 = t.repos.iter().map(|r| r.dirty).sum();
            let unpushed: u32 = t.repos.iter().map(|r| r.unpushed).sum();
            let mut tag = if t.session_up { "running".to_owned() } else { "closed".to_owned() };
            if dirty > 0 {
                tag.push_str(&format!(" ±{dirty}"));
            }
            if unpushed > 0 {
                tag.push_str(&format!(" ↑{unpushed}"));
            }
            let tone = match (t.session_up, dirty + unpushed) {
                (_, n) if n > 0 => Tone::Warn,
                (true, _) => Tone::Good,
                (false, _) => Tone::Dim,
            };
            Row { key: t.dir.clone(), title: t.topic.clone(), detail: base_name(&t.base), tag, tone, glyph: Glyph::Task }
        })
        .collect()
}

fn repo_rows(t: &Task, links: Vec<String>) -> Vec<Row> {
    let mut rows = vec![Row { key: ROOT.into(), title: ROOT.into(), detail: "task root".into(), tag: String::new(), tone: Tone::Dim, glyph: Glyph::Task }];
    for r in &t.repos {
        let (tag, tone) = if r.orphaned { ("orphaned".to_owned(), Tone::Dim) } else { (r.branch.clone(), Tone::Good) };
        rows.push(Row { key: r.name.clone(), title: r.name.clone(), detail: String::new(), tag, tone, glyph: Glyph::Worktree });
    }
    for l in links {
        if !t.repos.iter().any(|r| r.name == l) {
            rows.push(Row { key: l.clone(), title: l, detail: "main checkout".into(), tag: String::new(), tone: Tone::Dim, glyph: Glyph::Link });
        }
    }
    rows
}

fn has_repos(dir: &Path) -> bool {
    std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| e.path().join(".git").exists())
}

fn bases(bin: &str, cwd: &str) -> Result<Loaded, String> {
    let tasks = list_tasks(bin, cwd).unwrap_or_default();
    let mut dirs: Vec<String> = tasks.iter().filter(|t| Path::new(cwd).starts_with(&t.dir)).map(|t| t.base.clone()).collect();
    if Path::new(cwd).join(".git").exists()
        && let Some(parent) = Path::new(cwd).parent()
    {
        dirs.push(parent.display().to_string());
    }
    dirs.extend(tasks.iter().map(|t| t.base.clone()));
    if let Ok(z) = run("zoxide", cwd, &["query", "--list"]) {
        dirs.extend(lines(&z));
    }
    let mut seen = Vec::new();
    let rows = dirs
        .into_iter()
        .filter(|d| {
            let fresh = !seen.contains(d);
            seen.push(d.clone());
            fresh && has_repos(Path::new(d))
        })
        .map(|d| Row { title: base_name(&d), detail: short_dir(&d), key: d, tag: String::new(), tone: Tone::Plain, glyph: Glyph::Base })
        .collect();
    Ok(Loaded { tasks, rows })
}

impl Finder {
    fn new(stage: Stage, tasks: Vec<Task>) -> Self {
        let (preview_tx, preview_rx) = channel();
        let mut edit = TextEdit::new("");
        edit.focused = true;
        Self {
            stage,
            edit,
            rows: Vec::new(),
            arena: SearchArena::default(),
            cache: RefCell::new(None),
            seen_query: String::new(),
            active: 0,
            marked: Vec::new(),
            tasks,
            loading: None,
            busy: None,
            error: None,
            armed: false,
            intent: Intent::Browse,
            previews: HashMap::new(),
            preview_tx,
            preview_rx,
        }
    }

    fn set_rows(&mut self, rows: Vec<Row>) {
        let mut arena = SearchArena::default();
        for r in &rows {
            arena.push(&format!("{} {}", r.title, r.detail));
        }
        self.arena = arena;
        self.rows = rows;
        self.cache.replace(None);
        self.active = 0;
        self.marked.clear();
    }

    fn shown(&self) -> Vec<usize> {
        let q = self.edit.text.trim().to_owned();
        if let Some((k, v)) = &*self.cache.borrow()
            && *k == q
        {
            return v.clone();
        }
        let v = if q.is_empty() { (0..self.rows.len()).collect() } else { self.arena.query(&q, self.rows.len()) };
        self.cache.replace(Some((q, v.clone())));
        v
    }

    fn current(&self) -> Option<&Row> {
        self.shown().get(self.active).and_then(|&i| self.rows.get(i))
    }

    fn multi(&self) -> bool {
        matches!(self.stage, Stage::Tasks | Stage::NewRepos { .. })
    }

    fn label(&self) -> String {
        match &self.stage {
            Stage::Tasks => "Tasks".into(),
            Stage::Repos(t) | Stage::Close(t) => t.topic.clone(),
            Stage::Bases => "Base".into(),
            Stage::Topic { base } => format!("New task in {}", base_name(base)),
            Stage::NewRepos { topic, .. } => topic.clone(),
        }
    }

    fn preview_args(&self, key: &str) -> Option<Vec<String>> {
        let v = |a: &[&str]| Some(a.iter().map(|s| (*s).to_owned()).collect());
        match &self.stage {
            Stage::Tasks => v(&["__preview", "task", key, ""]),
            Stage::Close(t) => v(&["__preview", "task", &t.dir, ""]),
            Stage::Repos(t) => v(&["__preview", "entry", &t.dir, key]),
            Stage::Bases => v(&["__candidates", "base-repos", key]),
            Stage::NewRepos { base, .. } => v(&["__preview", "repo", base, key]),
            Stage::Topic { .. } => None,
        }
    }
}

impl App {
    fn current_task<'a>(&self, tasks: &'a [Task]) -> Option<&'a Task> {
        let here = Path::new(&self.directory);
        tasks.iter().filter(|t| here.starts_with(&t.dir)).max_by_key(|t| t.dir.len())
    }

    fn finder_load(&mut self, stage: Stage) {
        let bin = self.cfg.tmt.clone();
        let cwd = self.directory.clone();
        let waker = self.waker.clone();
        let rx = match stage.clone() {
            Stage::Tasks => spawn(waker, move || list_tasks(&bin, &cwd).map(|tasks| Loaded { rows: task_rows(&tasks), tasks })),
            Stage::Repos(t) => spawn(waker, move || {
                let tasks = Vec::new();
                let links = run(&bin, &cwd, &["__candidates", "task-repos", &t.topic]).map(|r| lines(&r)).unwrap_or_default();
                Ok(Loaded { rows: repo_rows(&t, links), tasks })
            }),
            Stage::Close(t) => {
                let rows = task_rows(std::slice::from_ref(&t));
                spawn(waker, move || Ok(Loaded { tasks: Vec::new(), rows }))
            }
            Stage::Bases => spawn(waker, move || bases(&bin, &cwd)),
            Stage::NewRepos { base, .. } => spawn(waker, move || {
                let repos = lines(&run(&bin, &cwd, &["__candidates", "base-repos", &base])?);
                let rows = repos
                    .into_iter()
                    .map(|r| Row { key: r.clone(), title: r, detail: String::new(), tag: String::new(), tone: Tone::Plain, glyph: Glyph::Worktree })
                    .collect();
                Ok(Loaded { tasks: Vec::new(), rows })
            }),
            Stage::Topic { .. } => {
                if let Some(f) = &mut self.finder {
                    f.stage = stage;
                    f.set_rows(Vec::new());
                    f.edit = TextEdit::new("");
                    f.edit.focused = true;
                }
                return;
            }
        };
        let tasks = self.finder.as_ref().map(|f| f.tasks.clone()).unwrap_or_default();
        let mut f = Finder::new(stage, tasks);
        f.loading = Some(rx);
        self.finder = Some(f);
    }

    fn open_finder(&mut self, intent: Intent, tx: &mut Tx) {
        self.nav = None;
        self.edit.focused = false;
        let mut f = Finder::new(Stage::Tasks, Vec::new());
        f.intent = intent;
        self.finder = Some(f);
        self.finder_load(Stage::Tasks);
        if let Some(f) = &mut self.finder {
            f.intent = intent;
        }
        tx.focus("finder-query", tx.focus_visible());
        tx.animated();
    }

    pub fn open_tasks(&mut self, tx: &mut Tx) {
        self.open_finder(Intent::Here, tx);
    }

    pub fn open_task_create(&mut self, tx: &mut Tx) {
        self.nav = None;
        self.edit.focused = false;
        self.finder = Some(Finder::new(Stage::Bases, Vec::new()));
        self.finder_load(Stage::Bases);
        tx.focus("finder-query", tx.focus_visible());
        tx.animated();
    }

    pub fn open_task_close(&mut self, tx: &mut Tx) {
        self.open_finder(Intent::Close, tx);
    }

    pub fn close_finder(&mut self, tx: &mut Tx) {
        self.finder = None;
        self.edit.focused = true;
        tx.focus("prompt", tx.focus_visible());
        tx.animated();
    }

    pub fn goto_dir(&mut self, dir: &str, tx: &mut Tx) {
        if self.archived_workspaces.iter().any(|d| d == dir) {
            self.restore_workspace(dir, tx);
        }
        let latest = self.workspace_sessions(dir).next().map(|s| s.id.to_string());
        match latest {
            Some(id) => self.open_session(&id, tx),
            None => self.enter_workspace(dir, tx),
        }
    }

    fn finder_busy(&mut self, label: String, work: impl FnOnce(&str, &str) -> Result<Done, String> + Send + 'static) {
        let bin = self.cfg.tmt.clone();
        let cwd = self.directory.clone();
        let rx = spawn(self.waker.clone(), move || work(&bin, &cwd));
        if let Some(f) = &mut self.finder {
            f.busy = Some((label, rx));
            f.error = None;
        }
    }

    fn finder_done(&mut self, topics: Vec<(String, String)>) {
        let label = match topics.as_slice() {
            [(t, _)] => format!("Removing {t}…"),
            _ => format!("Removing {} tasks…", topics.len()),
        };
        self.finder_busy(label, move |bin, cwd| {
            let mut removed = Vec::new();
            for (topic, dir) in topics {
                run(bin, cwd, &["done", "-y", &topic])?;
                removed.push(dir);
            }
            Ok(Done::Removed(removed))
        });
    }

    pub fn finder_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let in_task = self.finder.as_ref().is_some_and(|f| self.current_task(&f.tasks).is_some());
        let Some(f) = &mut self.finder else { return false };
        let n = f.shown().len();
        let ctrl = |k: &str| matches!(&ev.key, Key::Text(t) if ev.mods.ctrl && t == k);
        if f.busy.is_some() && ev.key != Key::Escape {
            return true;
        }
        if !matches!(f.stage, Stage::Topic { .. }) && ui::list_key(ev, &mut f.active, n) {
            f.armed = false;
            tx.instant();
            return true;
        }
        if ev.key == Key::Escape {
            self.close_finder(tx);
            return true;
        }
        if ev.key == Key::Tab && f.multi() {
            if let Some(key) = f.current().map(|r| r.key.clone()) {
                if let Some(at) = f.marked.iter().position(|k| *k == key) {
                    f.marked.remove(at);
                } else {
                    f.marked.push(key);
                }
                f.active = (f.active + 1).min(n.saturating_sub(1));
            }
            tx.instant();
            return true;
        }
        let stage = f.stage.clone();
        if ctrl("t") {
            match stage {
                Stage::Repos(_) => self.finder_load(Stage::Tasks),
                Stage::Tasks if in_task => {
                    let t = self.finder.as_ref().and_then(|f| self.current_task(&f.tasks).cloned());
                    if let Some(t) = t {
                        self.finder_load(Stage::Repos(t));
                    }
                }
                _ => return true,
            }
            tx.animated();
            return true;
        }
        if ctrl("x") && matches!(stage, Stage::Tasks) {
            let picked = selected(f);
            if picked.is_empty() {
                return true;
            }
            if !f.armed {
                f.armed = true;
                f.error = Some(format!("Press ctrl-x again to run tmt done on {} task{}", picked.len(), if picked.len() == 1 { "" } else { "s" }));
            } else {
                let topics = picked.iter().filter_map(|k| f.tasks.iter().find(|t| t.dir == *k)).map(|t| (t.topic.clone(), t.dir.clone())).collect();
                self.finder_done(topics);
            }
            tx.instant();
            return true;
        }
        if ctrl("w")
            && let Stage::Repos(t) = &stage
        {
            let Some(row) = f.current().cloned() else { return true };
            if !matches!(row.glyph, Glyph::Link) {
                f.error = Some(format!("{} is already a worktree", row.title));
                tx.instant();
                return true;
            }
            let (topic, dir) = (t.topic.clone(), format!("{}/{}", t.dir, row.key));
            self.finder_busy(format!("Making a worktree for {}…", row.title), move |bin, cwd| {
                run(bin, cwd, &["add", "-t", &topic, &row.key])?;
                Ok(Done::Open(dir))
            });
            tx.instant();
            return true;
        }
        if ev.key != Key::Enter {
            return false;
        }
        f.armed = false;
        match stage {
            Stage::Topic { base } => {
                let topic = f.edit.text.trim().to_owned();
                if topic.is_empty() || !topic.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                    f.error = Some("Topic must match [A-Za-z0-9_-]+".into());
                    tx.instant();
                    return true;
                }
                self.finder_load(Stage::NewRepos { base, topic });
            }
            Stage::Close(t) => self.finder_done(vec![(t.topic.clone(), t.dir.clone())]),
            Stage::NewRepos { base, topic } => {
                let repos = selected(f);
                if repos.is_empty() {
                    return true;
                }
                self.finder_busy(format!("Creating {topic}…"), move |bin, cwd| {
                    let mut args = vec!["new", "-d", &base, &topic];
                    args.extend(repos.iter().map(String::as_str));
                    run(bin, cwd, &args)?;
                    let tasks = list_tasks(bin, cwd)?;
                    let suffix = format!("-{topic}");
                    tasks
                        .into_iter()
                        .find(|t| t.base == base && t.topic.ends_with(&suffix))
                        .map(|t| Done::Open(t.dir))
                        .ok_or_else(|| format!("tmt created {topic} but it isn't listed"))
                });
            }
            Stage::Bases => {
                let Some(base) = f.current().map(|r| r.key.clone()) else { return true };
                self.finder_load(Stage::Topic { base });
                tx.focus("finder-query", tx.focus_visible());
            }
            Stage::Tasks => {
                let Some(dir) = f.current().map(|r| r.key.clone()) else { return true };
                self.finder = None;
                self.goto_dir(&dir, tx);
                tx.focus("prompt", tx.focus_visible());
            }
            Stage::Repos(t) => {
                let Some(key) = f.current().map(|r| r.key.clone()) else { return true };
                let dir = if key == ROOT { t.dir.clone() } else { format!("{}/{key}", t.dir) };
                self.finder = None;
                self.goto_dir(&dir, tx);
                tx.focus("prompt", tx.focus_visible());
            }
        }
        tx.animated();
        true
    }
}

fn selected(f: &Finder) -> Vec<String> {
    if f.marked.is_empty() { f.current().map(|r| vec![r.key.clone()]).unwrap_or_default() } else { f.marked.clone() }
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let Some(f) = &mut s.finder else { return false };
    let mut changed = false;
    match ui::take(&mut f.loading) {
        Some(Ok(l)) => {
            if !l.tasks.is_empty() {
                f.tasks = l.tasks;
            }
            f.set_rows(l.rows);
            let intent = std::mem::replace(&mut f.intent, Intent::Browse);
            let tasks = f.tasks.clone();
            match (intent, s.current_task(&tasks).cloned()) {
                (Intent::Here, Some(t)) => s.finder_load(Stage::Repos(t)),
                (Intent::Close, Some(t)) => s.finder_load(Stage::Close(t)),
                (Intent::Close, None) => {
                    s.status = Some(format!("{} is not inside a tmt task", short_dir(&s.directory)));
                    s.close_finder(tx);
                    return true;
                }
                _ => {}
            }
            changed = true;
        }
        Some(Err(e)) => {
            f.error = Some(e);
            changed = true;
        }
        None => {}
    }
    let Some(f) = &mut s.finder else { return changed };
    while let Ok((key, out)) = f.preview_rx.try_recv() {
        f.previews.insert(key, Some(out));
        changed = true;
    }
    if f.edit.text != f.seen_query {
        f.seen_query = f.edit.text.clone();
        f.active = 0;
        f.armed = false;
        changed = true;
    }
    if let Some(key) = f.current().map(|r| r.key.clone())
        && !f.previews.contains_key(&key)
        && let Some(args) = f.preview_args(&key)
    {
        f.previews.insert(key.clone(), None);
        let (bin, cwd, send, waker) = (s.cfg.tmt.clone(), s.directory.clone(), f.preview_tx.clone(), s.waker.clone());
        let _ = rune::task::spawn_background("tmt-preview", move || {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let out = run(&bin, &cwd, &args).unwrap_or_else(|e| e);
            let _ = send.send((key, out));
            if let Some(w) = waker {
                w();
            }
        });
    }
    let done = f.busy.as_mut().and_then(|(_, rx)| match rx.try_recv() {
        Ok(r) => Some(r),
        Err(std::sync::mpsc::TryRecvError::Empty) => None,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("tmt stopped".into())),
    });
    if let Some(result) = done {
        f.busy = None;
        match result {
            Ok(Done::Open(dir)) => {
                s.finder = None;
                s.goto_dir(&dir, tx);
                tx.focus("prompt", tx.focus_visible());
            }
            Ok(Done::Removed(dirs)) => {
                let here = s.workspaces.iter().map(|w| w.dir.clone()).filter(|w| dirs.iter().any(|d| Path::new(w).starts_with(d))).collect::<Vec<_>>();
                for w in here {
                    s.archive_workspace(&w, tx);
                }
                s.status = Some(format!("tmt done: removed {}", dirs.iter().map(|d| base_name(d)).collect::<Vec<_>>().join(", ")));
                let closing = matches!(s.finder.as_ref().map(|f| &f.stage), Some(Stage::Close(_)));
                if closing {
                    s.close_finder(tx);
                } else {
                    s.finder_load(Stage::Tasks);
                }
            }
            Err(e) => {
                if let Some(f) = &mut s.finder {
                    f.error = Some(e);
                }
            }
        }
        changed = true;
    }
    changed
}

fn ansi(p: &Pal, raw: &str) -> (String, Vec<ColorSpan>) {
    let basic = |n: u32| -> Option<Color> {
        Some(match n % 10 {
            1 => p.danger,
            2 => p.success,
            3 => p.warning,
            4 | 6 => p.info,
            5 => p.accent,
            0 if n >= 90 => p.faint,
            7 => p.text,
            _ => return None,
        })
    };
    let mut out = String::with_capacity(raw.len());
    let mut spans = Vec::new();
    let mut cur: Option<(usize, Color)> = None;
    let mut chars = raw.chars().peekable();
    let set = |out: &String, cur: &mut Option<(usize, Color)>, next: Option<Color>, spans: &mut Vec<ColorSpan>| {
        if let Some((start, c)) = cur.take()
            && out.len() > start
        {
            spans.push(ColorSpan::new(start as u32, out.len() as u32, c));
        }
        *cur = next.map(|c| (out.len(), c));
    };
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        if chars.peek() != Some(&'[') {
            continue;
        }
        chars.next();
        let mut params = String::new();
        let mut fin = ' ';
        for c in chars.by_ref() {
            if c.is_ascii_alphabetic() {
                fin = c;
                break;
            }
            params.push(c);
        }
        if fin != 'm' {
            continue;
        }
        let nums: Vec<u32> = params.split(';').map(|x| x.parse().unwrap_or(0)).collect();
        let mut i = 0;
        let mut next = cur.map(|(_, c)| c);
        while i < nums.len() {
            match nums[i] {
                0 | 39 => next = None,
                38 if nums.get(i + 1) == Some(&2) && nums.len() >= i + 5 => {
                    next = Some(Color::srgb_u8(nums[i + 2] as u8, nums[i + 3] as u8, nums[i + 4] as u8));
                    i += 4;
                }
                38 if nums.get(i + 1) == Some(&5) => i += 2,
                n @ (30..=37 | 90..=97) => next = basic(n),
                _ => {}
            }
            i += 1;
        }
        if next != cur.map(|(_, c)| c) {
            set(&out, &mut cur, next, &mut spans);
        }
    }
    set(&out, &mut cur, None, &mut spans);
    (out, spans)
}

fn glyph_icon(g: Glyph) -> &'static rune::Icon {
    match g {
        Glyph::Task => &NEW_SESSION,
        Glyph::Worktree | Glyph::Base => &FOLDER,
        Glyph::Link => &TERMINAL,
    }
}

fn row_el(f: &Finder, p: &Pal, at: usize, i: usize, query: &str) -> El {
    let r = &f.rows[i];
    let on = at == f.active;
    let marked = f.marked.contains(&r.key);
    let mut title = text(r.title.clone()).font(LABEL).color(if on { p.text } else { p.muted }).max_lines(1);
    let hl: Vec<ColorSpan> = SearchArena::highlights(&r.title, query)
        .into_iter()
        .map(|rg| ColorSpan::new(rg.start as u32, rg.end as u32, p.accent))
        .collect();
    if !hl.is_empty() {
        title = title.color_spans_shared(Rc::from(hl));
    }
    let tone = match r.tone {
        Tone::Plain => p.muted,
        Tone::Good => p.success,
        Tone::Warn => p.warning,
        Tone::Dim => p.faint,
    };
    let key = r.key.clone();
    row()
        .key(format!("finder-row-{i}"))
        .role("option")
        .label(r.title.clone())
        .checked(marked)
        .w_full()
        .h(ROW_H)
        .pr(8.0)
        .gap(8.0)
        .center_y()
        .radius(5.0)
        .fill(if on { p.row_active } else { p.bg_base })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            if let Some(f) = &mut s.finder
                && let Some(pos) = f.shown().iter().position(|&j| f.rows[j].key == key)
            {
                f.active = pos;
            }
            tx.instant();
        })
        .child(el().w(3.0).h(ROW_H - 10.0).radius(2.0).fill(if on { p.accent } else { p.bg_base }))
        .child(text(if marked { "▍" } else { " " }).font(LABEL).color(p.accent).w(8.0))
        .child(icon(glyph_icon(r.glyph), 14.0).color(if on { p.icon } else { p.icon_faint }))
        .child(title.shrink().min_w(0.0))
        .child(text(r.detail.clone()).font(LABEL).color(p.faint).max_lines(1).shrink().min_w(0.0))
        .child(el().grow(1.0))
        .child(text(r.tag.clone()).font(LABEL).color(tone).max_lines(1))
}

pub fn overlays(s: &App, p: &Pal, cx: &Cx<App>) -> Vec<El> {
    let Some(f) = &s.finder else { return Vec::new() };
    let [win_w, win_h] = opencode_ui::widgets::dialog_window(cx, s.cfg.zoom);
    let (w, h) = ((win_w * 0.8).max(480.0), (win_h * 0.7).max(320.0));
    let stacked = w < 720.0;
    let query = f.edit.text.trim().to_owned();
    let topic = matches!(f.stage, Stage::Topic { .. });
    let placeholder = if topic { "topic" } else { "Search" };
    let field = opencode_ui::popover::search_field(p, "finder-query", &f.edit, placeholder)
        .on_edit(|s: &mut App| &mut s.finder.as_mut().expect("finder").edit)
        .on_input_key(|s: &mut App, ev, tx| s.finder_key(ev, tx));
    let shown = f.shown();
    let count = if topic { String::new() } else { format!("{}/{}", shown.len(), f.rows.len()) };
    let head = row()
        .key("finder-head")
        .w_full()
        .gap(10.0)
        .center_y()
        .child(text(f.label()).font(opencode_ui::dialog::TITLE).color(p.text).max_lines(1))
        .child(text("❯").font(LABEL).color(p.accent))
        .child(el().grow(1.0).shrink().min_w(0.0).child(field))
        .child(text(count).font(LABEL).color(p.faint));
    let hint_row = f.busy.as_ref().map(|(label, _)| row().key("finder-hints").w_full().child(el().grow(1.0)).child(text(label.clone()).font(LABEL).color(p.warning)));
    let list_items: Vec<El> = if f.loading.is_some() && f.rows.is_empty() {
        vec![text("Loading…").key("finder-loading").font(LABEL).color(p.faint).px(10.0).h(ROW_H)]
    } else if topic {
        vec![text(format!("Base: {}", short_dir(match &f.stage {
            Stage::Topic { base } => base,
            _ => "",
        })))
        .key("finder-topic-base")
        .font(LABEL)
        .color(p.faint)
        .px(10.0)
        .h(ROW_H)]
    } else if shown.is_empty() {
        vec![text("No matches").key("finder-empty").font(LABEL).color(p.faint).px(10.0).h(ROW_H)]
    } else {
        shown.iter().enumerate().map(|(at, &i)| row_el(f, p, at, i, &query)).collect()
    };
    let list = col()
        .key("finder-list")
        .gap(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .children(list_items);
    let preview_body = match f.current().and_then(|r| f.previews.get(&r.key)) {
        Some(Some(raw)) => {
            let (body, spans) = ansi(p, raw);
            let t = text(body).font(CODE).color(p.text).selectable(true);
            if spans.is_empty() { t } else { t.color_spans_shared(Rc::from(spans)) }
        }
        Some(None) => text("…").font(CODE).color(p.faint),
        None => text("").font(CODE),
    };
    let preview = col()
        .key("finder-preview")
        .min_h(0.0)
        .min_w(0.0)
        .px(12.0)
        .py(6.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .child(preview_body);
    let body = if stacked {
        col()
            .key("finder-body")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(list.w_full().grow(1.0))
            .child(preview.w_full().grow(1.0).border_sides([0.0, 1.0, 0.0, 0.0], p.border))
    } else {
        row()
            .key("finder-body")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(list.w(w * 0.45).h_full())
            .child(preview.grow(1.0).h_full().border_sides([1.0, 0.0, 0.0, 0.0], p.border))
    };
    let mut card = col().key("finder-body-wrap").w(w).h(h).px(12.0).py(10.0).gap(8.0).child(head).children(hint_row);
    if let Some(e) = &f.error {
        card = card.child(text(e.clone()).key("finder-error").font(LABEL).color(p.danger).wrap());
    }
    ui::dialog("finder", p, card.child(body), None, App::close_finder)
}
