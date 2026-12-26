use std::cell::RefCell;
use std::path::{Path, PathBuf};

use rune::{Key, KeyEvent, TextEdit, Tx};
use serde::{Deserialize, Serialize};

use crate::app::App;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    pub dir: String,
    pub open: bool,
    pub pinned: bool,
    pub name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Workspace(String),
    Session(String),
}

#[derive(Default)]
pub struct Prompt {
    pub edit: TextEdit,
    pub active: usize,
    cache: RefCell<Option<(String, Vec<String>)>>,
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    current: Option<String>,
    #[serde(default)]
    workspace: Vec<StoredWorkspace>,
    #[serde(default, alias = "hidden")]
    archived: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredWorkspace {
    dir: String,
    #[serde(default)]
    open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

fn state_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("wyrda/workspaces.toml"))
}

pub fn load() -> (Vec<Workspace>, Option<String>, Vec<String>) {
    let stored: Stored = state_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| toml::from_str(&s).ok())
        .unwrap_or_default();
    let list = stored.workspace.into_iter().map(|w| Workspace { dir: w.dir, open: w.open, pinned: true, name: w.name }).collect();
    (list, stored.current, stored.archived)
}

pub fn base_name(dir: &str) -> String {
    Path::new(dir).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| dir.to_owned())
}

impl App {
    pub fn workspace_name(&self, dir: &str) -> String {
        self.workspaces.iter().find(|w| w.dir == dir).and_then(|w| w.name.clone()).unwrap_or_else(|| base_name(dir))
    }

    pub fn save_workspaces(&self) {
        if self.headless {
            return;
        }
        let Some(path) = state_path() else { return };
        let stored = Stored {
            current: Some(self.directory.clone()),
            workspace: self
                .workspaces
                .iter()
                .filter(|w| w.pinned)
                .map(|w| StoredWorkspace { dir: w.dir.clone(), open: w.open, name: w.name.clone() })
                .collect(),
            archived: self.archived_workspaces.clone(),
        };
        if let Ok(body) = toml::to_string_pretty(&stored) {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(path, body);
        }
    }

    pub fn sync_workspaces(&mut self) {
        if !self.workspaces.iter().any(|w| w.dir == self.directory) {
            self.workspaces.insert(0, Workspace { dir: self.directory.clone(), open: true, pinned: true, name: None });
        }
        let mut seen: Vec<String> = Vec::new();
        for s in &self.sessions {
            let dir = s.directory.as_str();
            if dir.is_empty()
                || seen.iter().any(|d| d == dir)
                || self.workspaces.iter().any(|w| w.dir == dir)
                || self.archived_workspaces.iter().any(|d| d == dir)
            {
                continue;
            }
            seen.push(dir.to_owned());
        }
        self.workspaces.extend(seen.into_iter().map(|dir| Workspace { dir, open: false, pinned: false, name: None }));
    }

    pub fn workspace_sessions<'a>(&'a self, dir: &'a str) -> impl Iterator<Item = &'a opencode_kit::model::SessionInfo> + 'a {
        self.sessions.iter().filter(move |s| s.directory.as_str() == dir)
    }

    pub fn nav_items(&self) -> Vec<Item> {
        if self.archive.shown {
            return self.archive_items();
        }
        let mut out = Vec::new();
        for w in &self.workspaces {
            out.push(Item::Workspace(w.dir.clone()));
            if w.open {
                out.extend(self.workspace_sessions(&w.dir).map(|s| Item::Session(s.id.to_string())));
            }
        }
        out
    }

    pub fn current_item(&self) -> Item {
        if self.archive.shown {
            let items = self.archive_items();
            return self.active.clone().map(Item::Session).filter(|i| items.contains(i)).or_else(|| items.into_iter().next()).unwrap_or(Item::Workspace(self.directory.clone()));
        }
        match &self.active {
            Some(id) if self.session(id).is_some() => Item::Session(id.clone()),
            _ => Item::Workspace(self.directory.clone()),
        }
    }

    pub fn set_workspace_open(&mut self, dir: &str, open: bool) {
        if let Some(w) = self.workspaces.iter_mut().find(|w| w.dir == dir) {
            w.open = open;
            w.pinned |= open;
        }
        self.save_workspaces();
    }

    pub fn archive_workspace(&mut self, dir: &str, tx: &mut Tx) {
        let Some(at) = self.workspaces.iter().position(|w| w.dir == dir) else { return };
        self.workspaces.remove(at);
        if !self.archived_workspaces.iter().any(|d| d == dir) {
            self.archived_workspaces.push(dir.to_owned());
        }
        if let Some(Item::Workspace(d)) | Some(Item::Session(d)) = &self.nav
            && (d == dir || self.session_workspace(d).as_deref() == Some(dir))
        {
            let next = self.workspaces.get(at.min(self.workspaces.len().saturating_sub(1)));
            self.nav = next.map(|w| Item::Workspace(w.dir.clone()));
        }
        self.status = Some(format!("Archived {}; its sessions are kept", crate::app::short_dir(dir)));
        if self.directory == dir {
            match self.workspaces.get(at.min(self.workspaces.len().saturating_sub(1))).map(|w| w.dir.clone()) {
                Some(next) => self.enter_workspace(&next, tx),
                None => {
                    self.active = None;
                    self.save_workspaces();
                }
            }
        } else {
            self.save_workspaces();
        }
        tx.instant();
    }

    pub fn enter_workspace(&mut self, dir: &str, tx: &mut Tx) {
        self.archived_workspaces.retain(|d| d != dir);
        self.directory = dir.to_owned();
        if !self.workspaces.iter().any(|w| w.dir == dir) {
            self.workspaces.push(Workspace { dir: dir.to_owned(), open: true, pinned: true, name: None });
        }
        self.set_workspace_open(dir, true);
        self.new_session(tx);
    }

    pub fn session_workspace(&self, id: &str) -> Option<String> {
        self.session(id).map(|s| s.directory.to_string()).filter(|d| !d.is_empty())
    }

    pub fn open_workspace_prompt(&mut self, tx: &mut Tx) {
        let start = format!("{}/", crate::app::short_dir(&self.directory).trim_end_matches('/'));
        let mut edit = TextEdit::new(&start);
        edit.focused = true;
        edit.set_caret(start.len());
        self.ws_prompt = Some(Prompt { edit, ..Prompt::default() });
        self.nav = None;
        tx.focus("workspace-path", tx.focus_visible());
        tx.instant();
    }

    pub fn close_workspace_prompt(&mut self, tx: &mut Tx) {
        self.ws_prompt = None;
        self.edit.focused = true;
        tx.focus("prompt", tx.focus_visible());
        tx.instant();
    }

    pub fn submit_workspace_prompt(&mut self, tx: &mut Tx) {
        let Some(prompt) = &self.ws_prompt else { return };
        let picked = prompt.matches().get(prompt.active).cloned();
        let typed = expand(&prompt.edit.text);
        let dir = match picked {
            Some(p) if !Path::new(&typed).is_dir() || prompt.edit.text.ends_with('/') && typed != p => p,
            _ => typed,
        };
        let dir = dir.trim_end_matches('/').to_owned();
        if !Path::new(&dir).is_dir() {
            self.status = Some(format!("{} is not a directory", crate::app::short_dir(&dir)));
            tx.instant();
            return;
        }
        let dir = std::fs::canonicalize(&dir).map(|p| p.display().to_string()).unwrap_or(dir);
        self.ws_prompt = None;
        self.status = None;
        if let Some(w) = self.workspaces.iter_mut().find(|w| w.dir == dir) {
            w.pinned = true;
        }
        self.enter_workspace(&dir, tx);
        tx.focus("prompt", tx.focus_visible());
    }

    pub fn workspace_prompt_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(prompt) = &mut self.ws_prompt else { return false };
        let n = prompt.matches().len();
        match &ev.key {
            _ if crate::ui::list_key(ev, &mut prompt.active, n) => {}
            Key::Escape => self.close_workspace_prompt(tx),
            Key::Enter => self.submit_workspace_prompt(tx),
            Key::Tab => {
                if let Some(m) = prompt.matches().get(prompt.active).cloned() {
                    let shown = format!("{}/", crate::app::short_dir(&m));
                    let focused = prompt.edit.focused;
                    prompt.edit = TextEdit::new(&shown);
                    prompt.edit.focused = focused;
                    prompt.edit.set_caret(shown.len());
                    prompt.active = 0;
                }
            }
            _ => return false,
        }
        tx.instant();
        true
    }
}

impl Prompt {
    pub fn matches(&self) -> Vec<String> {
        let text = self.edit.text.clone();
        if let Some((key, list)) = &*self.cache.borrow()
            && *key == text
        {
            return list.clone();
        }
        let list = complete(&text);
        *self.cache.borrow_mut() = Some((text, list.clone()));
        list
    }
}

pub fn expand(text: &str) -> String {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix('~')
        && let Some(home) = std::env::var_os("HOME")
    {
        return format!("{}{rest}", home.to_string_lossy());
    }
    text.to_owned()
}

fn complete(text: &str) -> Vec<String> {
    let full = expand(text);
    let (parent, stem) = match full.rfind('/') {
        Some(i) => (&full[..=i], &full[i + 1..]),
        None => return Vec::new(),
    };
    let Ok(read) = std::fs::read_dir(parent) else { return Vec::new() };
    let lower = stem.to_lowercase();
    let mut out: Vec<String> = read
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir() || t.is_symlink()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| (stem.starts_with('.') || !n.starts_with('.')) && n.to_lowercase().starts_with(&lower))
        .map(|n| format!("{parent}{n}"))
        .filter(|p| Path::new(p).is_dir())
        .collect();
    out.sort();
    out.truncate(12);
    out
}

pub fn leader_pressed(ev: &KeyEvent) -> bool {
    let m = ev.mods;
    if !m.ctrl || m.alt || m.shift || m.logo {
        return false;
    }
    match &ev.key {
        Key::Text(t) => t.eq_ignore_ascii_case("a"),
        Key::Command(c) => c.eq_ignore_ascii_case(&'a'),
        _ => false,
    }
}

fn plain(ev: &KeyEvent) -> Option<&str> {
    let m = ev.mods;
    if m.ctrl || m.cmd || m.alt || m.logo {
        return None;
    }
    match &ev.key {
        Key::Text(t) => Some(t.as_str()),
        _ => None,
    }
}

pub fn capture(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if matches!(ev.key, Key::Modifier { .. }) {
        return false;
    }
    if s.rename_choose(ev, tx) {
        return true;
    }
    if s.leader.is_some() {
        s.leader = None;
        if leader_pressed(ev) {
            tx.instant();
            return crate::term::send_leader(s, ev, tx);
        }
        tx.animated();
        leader_command(s, ev, tx);
        return true;
    }
    if leader_pressed(ev) {
        s.leader = Some(f64::NAN);
        tx.wake_after(std::time::Duration::from_secs_f64(s.cfg.leader_timeout.max(0.05)));
        tx.instant();
        return true;
    }
    if s.help && ev.key == Key::Escape {
        s.close_help(tx);
        return true;
    }
    if s.pair.is_some() && ev.key == Key::Escape {
        s.close_remote(tx);
        return true;
    }
    if s.nav.is_some() {
        tx.animated();
        return nav_key(s, ev, tx);
    }
    false
}

fn leader_command(s: &mut App, ev: &KeyEvent, tx: &mut Tx) {
    if ev.key == Key::Escape {
        return;
    }
    let Some(k) = plain(ev).map(str::to_owned) else { return };
    match k.as_str() {
        "c" => s.open_workspace_prompt(tx),
        "w" => {
            if s.nav.is_some() {
                s.nav = None;
            } else {
                s.ws_prompt = None;
                s.sidebar_open = true;
                s.nav = Some(s.current_item());
                s.edit.focused = false;
                tx.focus("sidebar", tx.focus_visible());
            }
        }
        "n" => {
            s.nav = None;
            s.new_session(tx);
            tx.focus("prompt", tx.focus_visible());
        }
        "q" => crate::term::close_current(s, tx),
        "s" => crate::steps::open_latest(s, tx),
        "p" => s.open_pair(tx),
        "o" => s.open_servers(tx),
        "d" => {
            use session_view::detail::PRESETS;
            let current = s.detail_preset.unwrap_or_else(|| PRESETS.iter().position(|(id, _, _)| *id == s.cfg.detail).unwrap_or(2));
            let next = (current + 1) % PRESETS.len();
            s.detail_preset = Some(next);
            s.status = Some(format!("Timeline detail: {}", PRESETS[next].0));
        }
        "b" => {
            s.sidebar_open = !s.sidebar_open;
            if !s.sidebar_open {
                s.nav = None;
            }
        }
        "i" => s.open_connect(None, tx),
        "g" => s.open_tasks(tx),
        "G" => s.open_task_create(tx),
        "X" => s.open_task_close(tx),
        "x" => {
            let dir = s.directory.clone();
            s.archive_workspace(&dir, tx);
        }
        "a" => s.toggle_archived(tx),
        "r" => s.open_rename(tx),
        "?" => s.toggle_help(tx),
        d if d.len() == 1 && d.chars().all(|c| c.is_ascii_digit()) => {
            let n: u8 = d.parse().unwrap_or(1);
            crate::term::goto_tab(s, if n == 0 { 10 } else { n }, tx);
        }
        _ => {}
    }
}

fn nav_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(cur) = s.nav.clone() else { return false };
    let items = s.nav_items();
    let at = items.iter().position(|i| *i == cur).unwrap_or(0);
    let step = |d: isize| -> Option<Item> {
        if items.is_empty() {
            return None;
        }
        let i = (at as isize + d).clamp(0, items.len() as isize - 1) as usize;
        Some(items[i].clone())
    };
    let key = match &ev.key {
        Key::Down => "j".to_owned(),
        Key::Up => "k".to_owned(),
        Key::Left => "h".to_owned(),
        Key::Right => "l".to_owned(),
        Key::Enter => "\n".to_owned(),
        Key::Escape => "\x1b".to_owned(),
        _ => match plain(ev) {
            Some(t) => t.to_owned(),
            None => return true,
        },
    };
    if key != "D" {
        s.confirm_delete = None;
    }
    if key != "d" {
        s.confirm_remove = None;
    }
    if key != "D" && key != "d" && s.status.as_deref().is_some_and(|m| m.starts_with("Press ")) {
        s.status = None;
    }
    let next = step(1).filter(|i| *i != cur).or_else(|| step(-1));
    match key.as_str() {
        "a" => s.toggle_archived(tx),
        "D" => crate::archive::delete_key(s, &cur, next, tx),
        "u" | "\n" | "o" | "l" | "h" | "n" | "x" | "d" if s.archive.shown => match key.as_str() {
            "u" => {
                s.restore_item(&cur, tx);
                s.nav = next.filter(|i| *i != cur);
                if s.archive_items().is_empty() {
                    s.archive.shown = false;
                    s.nav = Some(cur.clone());
                }
            }
            "\n" | "o" | "l" => {
                if let Item::Session(id) = &cur {
                    let id = id.clone();
                    s.open_session(&id, tx);
                }
            }
            _ => {}
        },
        "j" => s.nav = step(1),
        "k" => s.nav = step(-1),
        "g" => s.nav = items.first().cloned(),
        "G" => s.nav = items.last().cloned(),
        "h" => {
            let dir = match &cur {
                Item::Workspace(d) => Some(d.clone()),
                Item::Session(id) => s.session_workspace(id),
            };
            if let Some(dir) = dir {
                s.set_workspace_open(&dir, false);
                s.nav = Some(Item::Workspace(dir));
            }
        }
        "l" => match &cur {
            Item::Workspace(d) => {
                let d = d.clone();
                s.set_workspace_open(&d, true);
            }
            Item::Session(id) => {
                let id = id.clone();
                s.open_session(&id, tx);
            }
        },
        "\n" | "o" => {
            match &cur {
                Item::Workspace(d) => {
                    let d = d.clone();
                    s.enter_workspace(&d, tx);
                }
                Item::Session(id) => {
                    let id = id.clone();
                    s.open_session(&id, tx);
                }
            }
            s.nav = None;
            s.edit.focused = true;
            tx.focus("prompt", tx.focus_visible());
        }
        "n" => {
            let dir = match &cur {
                Item::Workspace(d) => Some(d.clone()),
                Item::Session(id) => s.session_workspace(id),
            };
            if let Some(d) = dir {
                s.enter_workspace(&d, tx);
            }
            s.nav = None;
            tx.focus("prompt", tx.focus_visible());
        }
        "x" => {
            let dir = match &cur {
                Item::Workspace(d) => Some(d.clone()),
                Item::Session(id) => s.session_workspace(id),
            };
            if let Some(d) = dir {
                s.archive_workspace(&d, tx);
            }
        }
        "d" => {
            if let Item::Session(id) = &cur {
                let id = id.clone();
                if s.confirm_remove.as_deref() == Some(id.as_str()) {
                    s.confirm_remove = None;
                    s.status = None;
                    s.nav = next;
                    s.remove_session(&id, tx);
                } else {
                    s.confirm_remove = Some(id);
                }
            }
        }
        "c" => s.open_workspace_prompt(tx),
        "q" | "\x1b" => {
            s.nav = None;
            s.edit.focused = true;
            tx.focus("prompt", tx.focus_visible());
        }
        _ => {}
    }
    tx.instant();
    true
}

pub fn poll_leader(s: &mut App, tx: &mut Tx) -> bool {
    let Some(mut at) = s.leader else { return false };
    if at.is_nan() {
        at = s.clock;
        s.leader = Some(at);
    }
    let left = at + s.cfg.leader_timeout - s.clock;
    if left <= 0.0 {
        s.leader = None;
        tx.instant();
        return true;
    }
    tx.wake_after(std::time::Duration::from_secs_f64(left));
    false
}
