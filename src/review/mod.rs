mod comments;
mod git;
mod highlight;
mod keys;
mod nav;
mod patch;
mod tree;
mod view;

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

use rune::{TextEdit, Tx, Waker};

use crate::app::{App, Panel};
use crate::tmt::TaskContext;
use crate::vim::Vim;
use comments::{Comment, Editing};
use git::Definition;
use nav::{FileRef, Jump};
use patch::{File, Worktree};
use tree::Folded;

pub use keys::key;
pub use view::panel;

pub const PLUGIN: &str = "task-review";
const POLL_EVERY: f64 = 1.0;
const REFRESHING: &str = "Refreshing...";
const SIDEBAR: &str = "task-review-sidebar";
const DIFF: &str = "task-review-diff-scroll";
const DECLARATIONS: &[&str] = &[
    "pub", "import", "fn", "let", "const", "var", "function", "struct", "enum", "impl", "trait", "type", "class", "def", "export", "async", "unsafe",
    "static", "mut", "use", "mod",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Working,
    Branch,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Focus {
    Files,
    #[default]
    Diff,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Pending {
    #[default]
    None,
    Window,
    Leader,
    Review,
    Go,
    Hunk(isize),
}

type LoadKey = (TaskContext, Mode);

struct Load {
    key: LoadKey,
    reply: Receiver<(Vec<Worktree>, u64)>,
}

struct Lookup {
    word: String,
    reply: Receiver<Option<(Definition, Result<File, String>)>>,
}

pub struct Review {
    pub enabled: bool,
    pub field: TextEdit,
    vim: Vim,
    task: Option<TaskContext>,
    loaded: Option<LoadKey>,
    load: Option<Load>,
    lookup: Option<Lookup>,
    stamp: u64,
    next_poll: f64,
    mode: Mode,
    split: bool,
    highlight: bool,
    focus: Focus,
    pending: Pending,
    message: String,
    worktrees: Vec<Worktree>,
    folded: Folded,
    file_cursor: usize,
    selected: Option<FileRef>,
    line: usize,
    col: usize,
    visual: Option<usize>,
    comments: Vec<Comment>,
    next_id: usize,
    editing: Option<Editing>,
    jumps: Vec<Jump>,
    jump_index: Option<usize>,
}

impl Default for Review {
    fn default() -> Self {
        Review {
            enabled: true,
            field: TextEdit::new(""),
            vim: Vim::default(),
            task: None,
            loaded: None,
            load: None,
            lookup: None,
            stamp: 0,
            next_poll: 0.0,
            mode: Mode::default(),
            split: false,
            highlight: true,
            focus: Focus::default(),
            pending: Pending::default(),
            message: String::new(),
            worktrees: Vec::new(),
            folded: Folded::new(),
            file_cursor: 0,
            selected: None,
            line: 0,
            col: 0,
            visual: None,
            comments: Vec::new(),
            next_id: 0,
            editing: None,
            jumps: Vec::new(),
            jump_index: None,
        }
    }
}

fn background<T: Send + 'static>(waker: Option<Waker>, work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
        if let Some(wake) = waker {
            wake();
        }
    });
    rx
}

impl Review {
    fn clear(&mut self) {
        self.worktrees.clear();
        self.selected = None;
        self.file_cursor = 0;
        self.loaded = None;
        self.load = None;
        self.lookup = None;
        if self.editing.take().is_some() {
            self.field.focused = false;
        }
    }

    fn start_load(&mut self, key: LoadKey, waker: Option<Waker>) {
        let (task, mode) = key.clone();
        self.load = Some(Load { key, reply: background(waker, move || patch::load(&task, mode)) });
    }

    fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.message.clear();
    }

    fn refresh(&mut self) {
        self.message = REFRESHING.into();
        self.load = None;
        self.next_poll = 0.0;
        self.stamp = 0;
    }

    fn poll_load(&mut self, now: f64, waker: Option<Waker>, tx: &mut Tx) -> bool {
        let Some(task) = self.task.clone().filter(|t| !t.worktrees.is_empty()) else {
            let shown = self.loaded.is_some() || self.load.is_some();
            self.clear();
            return shown;
        };
        let key = (task, self.mode);
        let current = self.loaded.as_ref() == Some(&key);
        if !current && self.load.as_ref().is_none_or(|l| l.key != key) {
            self.clear();
            self.start_load(key, waker);
            return true;
        }
        let Some(load) = &self.load else {
            if now >= self.next_poll {
                self.start_load(key, waker);
            } else {
                tx.wake_after(Duration::from_secs_f64(self.next_poll - now));
            }
            return false;
        };
        let reply = load.reply.try_recv();
        if matches!(reply, Err(TryRecvError::Empty)) {
            return false;
        }
        self.load = None;
        self.loaded = Some(key);
        self.next_poll = now + POLL_EVERY;
        tx.wake_after(Duration::from_secs_f64(POLL_EVERY));
        let Ok((worktrees, stamp)) = reply else {
            self.message = "Could not read the task's changes".into();
            return true;
        };
        if current && stamp == self.stamp {
            return false;
        }
        self.stamp = stamp;
        self.show(worktrees);
        if !current || self.message == REFRESHING {
            self.message.clear();
        }
        true
    }

    fn find_definition(&mut self, waker: Option<Waker>) {
        let Some(word) = self.symbol() else {
            self.message = "No symbol under cursor".into();
            return;
        };
        let Some(task) = self.task.clone() else { return };
        self.message = format!("Finding definition of {word}...");
        let symbol = word.clone();
        let reply = background(waker, move || {
            let dirs: Vec<String> = task.worktrees.iter().map(|w| w.path.clone()).collect();
            let found = git::definition(&dirs, &symbol)?;
            let name = task.worktrees.iter().find(|w| w.path == found.worktree).map_or("", |w| w.name.as_str());
            let file = git::read_file(&found.worktree, &found.path).map(|text| File::whole(&found.worktree, name, &found.path, &text));
            Some((found, file))
        });
        self.lookup = Some(Lookup { word, reply });
    }

    fn poll_lookup(&mut self) -> Option<bool> {
        let reply = match self.lookup.as_ref()?.reply.try_recv() {
            Err(TryRecvError::Empty) => return None,
            reply => reply.ok().flatten(),
        };
        let word = self.lookup.take()?.word;
        let Some((found, whole)) = reply else {
            self.message = format!("No definition found for {word}");
            return Some(false);
        };
        let at = FileRef { worktree: found.worktree, path: found.path };
        let in_diff = self.file(&at).is_some_and(|f| f.lines.iter().any(|l| l.shown_number() == Some(found.line)));
        self.push_jump();
        if !in_diff {
            let whole = match whole {
                Ok(whole) => whole,
                Err(error) => {
                    self.message = format!("Could not open {}: {error}", at.path);
                    return Some(false);
                }
            };
            let worktree = self.worktrees.iter_mut().find(|w| w.path == at.worktree)?;
            worktree.files.retain(|f| f.path != at.path);
            worktree.files.push(whole);
        }
        self.message = format!("Jumped to definition of {word} at {}:{}", at.path, found.line);
        self.go_to(at, found.line);
        Some(true)
    }

    fn reveal_cursor(&self, tx: &mut Tx) {
        if let Some(key) = self.row_key() {
            tx.scroll_into_view_in(SIDEBAR, key);
        }
        if let Some(key) = self.line_key() {
            tx.scroll_into_view_in(DIFF, key);
        }
    }
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    if s.panel != Some(Panel::Review) {
        return false;
    }
    let task = s.current_task();
    let changed = s.review.task != task;
    s.review.task = task;
    let loaded = s.review.poll_load(s.clock, s.waker.clone(), tx);
    let found = s.review.poll_lookup();
    if found == Some(true) {
        s.review.reveal_cursor(tx);
    }
    changed || loaded || found.is_some()
}

#[cfg(test)]
mod tests;
