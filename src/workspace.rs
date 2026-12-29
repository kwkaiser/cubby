use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::HashSet;
use std::path::Path;

use opencode_kit::client::Request;
use opencode_kit::model::SessionInfo;
use rune::{Key, KeyEvent, TextEdit, Tx};

use crate::app::App;
use crate::config::Remove;
use crate::keymap::{Scope, Walk};

const PREFETCH: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineageStep {
    pub id: String,
    pub title: String,
    pub fork: bool,
}

#[derive(Default)]
pub struct Prompt {
    pub edit: TextEdit,
    pub active: usize,
    cache: RefCell<Option<(String, Vec<String>)>>,
}

pub fn activity(info: &SessionInfo) -> i64 {
    match info.busy.get().max(info.idle.get()) {
        Some(t) => t.max(info.created),
        None => info.updated,
    }
}

impl App {
    pub fn is_archived(&self, id: &str) -> bool {
        self.archived_session(id).is_some() || self.session(id).is_some_and(SessionInfo::is_archived)
    }

    pub fn subagent_parent(&self, id: &str) -> Option<String> {
        self.session(id).and_then(|i| i.parent.as_deref()).map(str::to_owned)
    }

    pub fn fork_source(&self, id: &str) -> Option<String> {
        self.session(id).and_then(|i| i.fork_source()).map(str::to_owned)
    }

    pub fn parent_of(&self, id: &str) -> Option<String> {
        self.subagent_parent(id).or_else(|| self.fork_source(id))
    }

    pub fn session_title(&self, id: &str) -> String {
        self.session(id)
            .map(|i| i.title.trim())
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| "Untitled".into())
    }

    pub fn lineage(&self, id: &str) -> Vec<LineageStep> {
        let mut chain: Vec<LineageStep> = Vec::new();
        let mut cur = id.to_owned();
        for _ in 0..64 {
            if chain.iter().any(|s| s.id == cur) {
                break;
            }
            let title = self.session_title(&cur);
            let fork = self.subagent_parent(&cur).is_none() && self.fork_source(&cur).is_some();
            let parent = self.parent_of(&cur);
            chain.push(LineageStep { id: cur.clone(), title, fork });
            match parent {
                Some(p) if p != cur => cur = p,
                _ => break,
            }
        }
        chain.reverse();
        chain
    }

    pub fn subagent_children(&self, id: &str) -> &[SessionInfo] {
        self.children.get(id).map_or(&[], Vec::as_slice)
    }

    pub fn running_subagents(&self, id: &str) -> usize {
        let mut seen = HashSet::from([id.to_owned()]);
        let mut stack = vec![id.to_owned()];
        let mut count = 0;
        while let Some(parent) = stack.pop() {
            for child in self.subagent_children(&parent) {
                let child = child.id.to_string();
                if !seen.insert(child.clone()) {
                    continue;
                }
                if self.busy.contains(&child) {
                    count += 1;
                }
                stack.push(child);
            }
        }
        count
    }

    pub fn descends(&self, id: &str, ancestor: &str) -> bool {
        let mut cur = id.to_owned();
        for _ in 0..64 {
            match self.subagent_parent(&cur) {
                Some(p) if p == ancestor => return true,
                Some(p) => cur = p,
                None => return false,
            }
        }
        false
    }

    pub fn session_dir(&self, id: &str) -> Option<String> {
        self.session(id).map(|s| s.directory.to_string()).filter(|d| !d.is_empty())
    }

    pub fn sidebar_sessions(&self) -> Vec<&SessionInfo> {
        let mut seen: HashSet<&str> = HashSet::new();
        let archived = self.archive.shown.then_some(&self.archive.sessions).into_iter().flatten();
        let mut list: Vec<&SessionInfo> = self
            .sessions
            .iter()
            .chain(archived)
            .filter(|i| i.parent.is_none())
            .filter(|i| self.archive.shown || !i.is_archived())
            .filter(|i| self.filter.iter().all(|f| self.tags.of(&i.id).contains(f)))
            .filter(|i| seen.insert(&i.id))
            .collect();
        list.sort_by_key(|i| (self.tags.rank.get(&*i.id).map_or((0, 0), |r| (1, *r)), Reverse(activity(i))));
        list
    }

    fn rerank(&mut self, ids: &[String]) {
        for (i, id) in ids.iter().enumerate() {
            self.tags.rank.insert(id.clone(), i as i64);
        }
    }

    pub fn move_item(&mut self, id: &str, dir: isize) {
        let mut ids = self.nav_items();
        let Some(i) = ids.iter().position(|s| s == id) else { return };
        let j = i as isize + dir;
        if j < 0 || j as usize >= ids.len() {
            return;
        }
        ids.swap(i, j as usize);
        self.rerank(&ids);
        self.save_tags();
    }

    fn session_neighbors(&self, id: &str, hidden: &[String]) -> Vec<String> {
        let items = self.nav_items();
        let Some(at) = items.iter().position(|s| s == id) else { return Vec::new() };
        items[at + 1..]
            .iter()
            .chain(items[..at].iter().rev())
            .filter(|s| !hidden.contains(s) && !self.is_archived(s))
            .cloned()
            .collect()
    }

    pub fn next_unhidden_session(&self, id: &str, hidden: &[String]) -> Option<String> {
        self.session_neighbors(id, hidden).into_iter().next()
    }

    pub fn neighbor(&self, id: &str) -> Vec<String> {
        let mut hidden = self.descendants(id);
        if !hidden.iter().any(|h| h == id) {
            hidden.push(id.to_owned());
        }
        self.session_neighbors(id, &hidden)
    }

    pub fn keep_nav(&mut self, near: Vec<String>) {
        let Some(cur) = self.nav.clone() else { return };
        let items = self.nav_items();
        if !items.contains(&cur) {
            self.nav = near.into_iter().find(|n| items.contains(n)).or_else(|| self.current_item());
        }
    }

    pub fn nav_items(&self) -> Vec<String> {
        self.sidebar_sessions().into_iter().map(|i| i.id.to_string()).collect()
    }

    pub fn current_item(&self) -> Option<String> {
        let items = self.nav_items();
        if let Some(id) = &self.active
            && items.contains(id)
        {
            return Some(id.clone());
        }
        items.into_iter().next()
    }

    pub fn want_children(&mut self) {
        if self.link().is_none() {
            return;
        }
        let mut ask: Vec<String> = Vec::new();
        let archived = self.archive.shown.then_some(&self.archive.sessions).into_iter().flatten();
        let active = self.active.clone();
        if let Some(id) = &active
            && !self.children_asked.contains(id)
        {
            ask.push(id.clone());
        }
        let active_info = active.as_deref().and_then(|id| self.session(id));
        for info in self.sessions.iter().chain(archived).chain(self.children.values().flatten()).chain(active_info) {
            let id = info.id.to_string();
            if !self.children_asked.contains(&id) && !ask.contains(&id) {
                ask.push(id);
            }
        }
        for id in ask.into_iter().take(PREFETCH) {
            self.children_asked.insert(id.clone());
            self.read(Request::Children(id));
        }
    }

    pub fn new_session_in(&mut self, dir: Option<String>, tx: &mut Tx) {
        self.new_session(tx);
        if let Some(dir) = dir {
            self.set_directory(dir);
        }
    }

    pub fn set_directory(&mut self, dir: String) {
        if self.directory != dir {
            self.directory = dir;
            self.tags.current = Some(self.directory.clone());
            self.save_tags();
        }
    }

    pub fn open_directory_prompt(&mut self, tx: &mut Tx) {
        let start = format!("{}/", crate::app::short_dir(&self.directory).trim_end_matches('/'));
        let mut edit = TextEdit::new(&start);
        edit.focused = true;
        edit.set_caret(start.len());
        self.dir_prompt = Some(Prompt { edit, ..Prompt::default() });
        self.nav = None;
        tx.focus("dir-path", tx.focus_visible());
        tx.instant();
    }

    pub fn close_directory_prompt(&mut self, tx: &mut Tx) {
        self.dir_prompt = None;
        self.edit.focused = true;
        tx.focus("prompt", tx.focus_visible());
        tx.instant();
    }

    pub fn submit_directory_prompt(&mut self, tx: &mut Tx) {
        let Some(prompt) = &self.dir_prompt else { return };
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
        self.dir_prompt = None;
        self.status = None;
        self.new_session_in(Some(dir), tx);
        tx.focus("prompt", tx.focus_visible());
    }

    pub fn directory_prompt_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(prompt) = &mut self.dir_prompt else { return false };
        let n = prompt.matches().len();
        match &ev.key {
            _ if crate::ui::list_key(&self.keys, ev, &mut prompt.active, n) => {}
            _ if self.keys.hit(Scope::Dialog, "close", ev) => self.close_directory_prompt(tx),
            _ if self.keys.hit(Scope::Dialog, "confirm", ev) => self.submit_directory_prompt(tx),
            _ if self.keys.hit(Scope::Dialog, "complete", ev) => {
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

pub fn delete_hint(s: &App) -> String {
    format!("Press {} again", s.keys.leader("delete"))
}

fn leader_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    s.leader = None;
    s.strokes.push(ev.clone());
    match s.keys.walk(Scope::Leader, &s.strokes) {
        Walk::Prefix => {
            tx.animated();
            true
        }
        Walk::Miss => {
            s.strokes.clear();
            tx.animated();
            true
        }
        Walk::Done("send-leader") => {
            s.strokes.clear();
            tx.instant();
            crate::term::send_leader(s, ev, tx)
        }
        Walk::Done("dictate") => {
            s.strokes.clear();
            tx.animated();
            crate::dictation::leader(s, ev, tx);
            true
        }
        Walk::Done(id) => {
            let shifted = ev.mods.shift;
            s.strokes.clear();
            tx.animated();
            leader_command(s, id, shifted, tx);
            true
        }
    }
}

pub fn capture(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if matches!(ev.key, Key::Modifier { .. }) {
        return false;
    }
    if s.search.is_open() {
        return false;
    }
    if s.keys.hit(Scope::Global, "mcp", ev) {
        if !matches!(s.providers.connect.modal, opencode_feature_connect::Modal::Closed) {
            return true;
        }
        s.toggle_mcp_dialog(tx);
        return true;
    }
    if s.mcp_modal_open() {
        return false;
    }
    if s.leader.is_some() || !s.strokes.is_empty() {
        return leader_key(s, ev, tx);
    }
    if let Some(id) = ["zoom-in", "zoom-out", "zoom-reset"].into_iter().find(|id| s.keys.hit(Scope::Global, id, ev)) {
        s.zoom(id);
        tx.animated();
        return true;
    }
    if s.keys.hit(Scope::Global, "leader", ev) {
        s.leader = Some(f64::NAN);
        tx.wake_after(std::time::Duration::from_secs_f64(s.cfg.leader_timeout.max(0.05)));
        tx.instant();
        return true;
    }
    if s.keys.hit(Scope::Global, "costs", ev) {
        s.open_costs(tx);
        return true;
    }
    let close = s.keys.hit(Scope::Dialog, "close", ev);
    if s.help && close {
        s.close_help(tx);
        return true;
    }
    if s.plugin_dialog.is_some() && close {
        s.dismiss_plugin_dialog(tx);
        tx.animated();
        return true;
    }
    if s.pair.is_some() && close {
        s.close_remote(tx);
        return true;
    }
    if s.tag_picker.is_some() || s.task_picker.is_some() || s.find.is_open() || s.filter_ui.is_some() && s.nav.is_none() {
        return false;
    }
    if s.nav.is_some() {
        tx.animated();
        let before = s.nav.clone();
        let handled = nav_key(s, ev, tx);
        if s.nav != before
            && let Some(id) = s.nav.clone()
        {
            s.open_session(&id, tx);
            s.edit.focused = false;
        }
        reveal_nav(s, tx);
        return handled;
    }
    false
}

fn reveal_nav(s: &App, tx: &mut Tx) {
    if let Some(id) = &s.nav {
        tx.scroll_into_view(format!("session-{id}"));
    }
}

fn leader_command(s: &mut App, id: &str, shifted: bool, tx: &mut Tx) {
    if s.tag_picker.is_some() {
        s.close_tag_picker(tx);
    }
    if s.task_picker.is_some() {
        s.close_task_picker(tx);
    }
    if id != "session-search" && s.search.is_open() {
        crate::search::close(s, tx);
    }
    if id != "find" && s.find.is_open() {
        crate::find::close(s, tx);
    }
    if id != "delete" {
        s.confirm_delete = None;
        if s.status.as_deref().is_some_and(|m| m.starts_with(&delete_hint(s))) {
            s.status = None;
        }
    }
    match id {
        "new-session-in-directory" => s.open_directory_prompt(tx),
        "navigate" => {
            if s.nav.is_some() {
                s.nav = None;
            } else {
                s.dir_prompt = None;
                s.filter_ui = None;
                s.sidebar_open = true;
                s.nav = s.current_item();
                if s.nav.is_some() {
                    s.edit.focused = false;
                    tx.focus("sidebar", tx.focus_visible());
                } else {
                    s.status = Some("No sessions to navigate".into());
                }
            }
        }
        "new-session" => {
            s.new_session(tx);
            s.nav = None;
            tx.focus("prompt", tx.focus_visible());
        }
        "tags" => s.open_tag_picker("", tx),
        "costs" => s.open_costs(tx),
        "task" => s.open_task_picker(tx),
        "find" => crate::find::open(s, tx),
        "session-search" => crate::search::open(s, tx),
        "toggle-archived" => s.toggle_archived(tx),
        "archive" => match s.tag_target() {
            Some(id) => {
                let next = s.neighbor(&id);
                s.toggle_session_archived(&id, tx);
                s.keep_nav(next);
            }
            None => s.status = Some("No session to archive".into()),
        },
        "delete" => match s.tag_target() {
            Some(id) if s.confirm_delete.as_deref() == Some(id.as_str()) => {
                let next = s.neighbor(&id);
                s.status = None;
                s.delete_session(&id, tx);
                s.keep_nav(next);
            }
            Some(id) => {
                let title = s.session_title(&id);
                s.status = Some(format!("{} to delete “{title}” permanently", delete_hint(s)));
                s.confirm_delete = Some(id);
            }
            None => s.status = Some("No session to delete".into()),
        },
        "close-tab" => crate::term::close_current(s, tx),
        "review" => s.toggle_review(tx),
        "steps" => crate::steps::toggle_latest(s, tx),
        "context" => s.toggle_context(tx),
        "pair" => s.open_pair(tx),
        "servers" => s.open_servers(tx),
        "cycle-detail" => {
            use session_view::detail::PRESETS;
            let current = s.detail_preset.unwrap_or_else(|| PRESETS.iter().position(|(id, _, _)| *id == s.cfg.detail).unwrap_or(2));
            let next = (current + 1) % PRESETS.len();
            s.detail_preset = Some(next);
            s.status = Some(format!("Timeline detail: {}", PRESETS[next].0));
        }
        "sidebar" => {
            s.sidebar_open = !s.sidebar_open;
            if !s.sidebar_open {
                s.nav = None;
                s.filter_ui = None;
            }
        }
        "tag-filter" => s.toggle_filter(tx),
        "connect" => s.open_connect(None, tx),
        "mcp" => s.toggle_mcp_dialog(tx),
        "rename-tab" => s.open_rename(crate::keys::Pick::Tab, tx),
        "help" => s.toggle_help(tx),
        tab => {
            if let Some(n) = tab.strip_prefix("tab-").and_then(|n| n.parse::<u8>().ok()) {
                if shifted {
                    crate::term::goto_tmt_tab(s, n, tx);
                } else {
                    crate::term::goto_tab(s, n, tx);
                }
            }
        }
    }
}

fn leave_nav(s: &mut App, tx: &mut Tx) {
    s.nav = None;
    s.edit.focused = true;
    tx.focus("prompt", tx.focus_visible());
}

fn nav_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(cur) = s.nav.clone() else { return false };
    let items = s.nav_items();
    let at = items.iter().position(|i| *i == cur).unwrap_or(0);
    let step = |d: isize| -> Option<String> {
        if items.is_empty() {
            return None;
        }
        let i = (at as isize + d).clamp(0, items.len() as isize - 1) as usize;
        Some(items[i].clone())
    };
    let Some(action) = s.keys.find(Scope::Nav, ev) else { return true };
    if action != "delete" {
        s.confirm_delete = None;
    }
    if action != "remove" {
        s.confirm_remove = None;
    }
    if !matches!(action, "delete" | "remove") && s.status.as_deref().is_some_and(|m| m.starts_with("Press ")) {
        s.status = None;
    }
    let fallback = step(1).filter(|i| *i != cur).or_else(|| step(-1));
    let next = s.neighbor(&cur).into_iter().next().or(fallback);
    match action {
        "down" => s.nav = step(1),
        "up" => s.nav = step(-1),
        "move-down" => s.move_item(&cur, 1),
        "move-up" => s.move_item(&cur, -1),
        "first" => s.nav = items.first().cloned(),
        "last" => s.nav = items.last().cloned(),
        "open" => {
            s.open_session(&cur, tx);
            leave_nav(s, tx);
        }
        "new-session" => {
            let dir = s.session_dir(&cur);
            s.new_session_in(dir, tx);
            leave_nav(s, tx);
        }
        "remove" => {
            if s.is_archived(&cur) && s.cfg.remove == Remove::Archive {
                s.status = Some(format!("Already archived: {} restores it", s.keys.label(Scope::Nav, "restore")));
            } else if s.confirm_remove.as_deref() == Some(cur.as_str()) {
                s.confirm_remove = None;
                s.status = None;
                s.nav = next;
                s.remove_session(&cur, tx);
            } else {
                let title = s.session_title(&cur);
                let verb = match s.cfg.remove {
                    Remove::Archive => "archive",
                    Remove::Delete => "delete",
                };
                s.status = Some(format!("Press {} again to {verb} “{title}”", s.keys.label(Scope::Nav, "remove")));
                s.confirm_remove = Some(cur);
            }
        }
        "restore" => {
            if s.is_archived(&cur) {
                s.restore_session(&cur, tx);
            }
        }
        "delete" => crate::archive::delete_key(s, &cur, next, tx),
        "tags" => s.open_tag_picker("", tx),
        "leave" => leave_nav(s, tx),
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

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_kit::model::parse_session;

    fn session(id: &str, title: &str, updated: i64) -> SessionInfo {
        parse_session(&serde_json::json!({
            "id": id,
            "title": title,
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": updated },
        }))
    }

    fn app(ids: &[&str]) -> App {
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        for (i, id) in ids.iter().enumerate() {
            s.sessions.push(session(id, id, 100 - i as i64));
        }
        s
    }

    #[test]
    fn sidebar_lists_roots_only_in_activity_order() {
        let mut s = app(&["ses_a", "ses_b"]);
        let sub = parse_session(&serde_json::json!({
            "id": "ses_sub",
            "title": "Subagent",
            "parentID": "ses_a",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 999 },
        }));
        let fork = parse_session(&serde_json::json!({
            "id": "ses_fork",
            "title": "Fork",
            "fork": { "sessionID": "ses_a" },
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 50 },
        }));
        s.sessions.push(sub);
        s.sessions.push(fork);
        let sub_clone = s.session("ses_sub").unwrap().clone();
        s.children.insert("ses_a".into(), vec![sub_clone]);
        assert_eq!(s.nav_items(), vec!["ses_a".to_owned(), "ses_b".to_owned(), "ses_fork".to_owned()]);
        s.tags.rank.insert("ses_b".into(), 0);
        s.tags.rank.insert("ses_a".into(), 1);
        s.tags.rank.insert("ses_fork".into(), 2);
        assert_eq!(s.nav_items(), vec!["ses_b".to_owned(), "ses_a".to_owned(), "ses_fork".to_owned()]);
    }

    #[test]
    fn sidebar_filter_uses_direct_tags() {
        let mut s = app(&["ses_a", "ses_b"]);
        s.tags.put("ses_a", "spike".into());
        s.filter.push("spike".into());
        assert_eq!(s.nav_items(), vec!["ses_a".to_owned()]);
    }

    #[test]
    fn archived_sessions_show_inline_when_enabled() {
        let mut s = app(&["ses_a"]);
        let mut archived = session("ses_old", "Old", 1);
        archived.set_archived(opencode_kit::model::OptTimestamp::some(10));
        s.archive.sessions.push(archived);
        assert_eq!(s.nav_items(), vec!["ses_a".to_owned()]);
        s.archive.shown = true;
        assert_eq!(s.nav_items(), vec!["ses_a".to_owned(), "ses_old".to_owned()]);
    }

    #[test]
    fn lineage_comes_from_server_parent_and_fork_source() {
        let mut s = app(&["ses_root"]);
        s.sessions.push(parse_session(&serde_json::json!({
            "id": "ses_child",
            "title": "Child",
            "parentID": "ses_root",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 10 },
        })));
        s.sessions.push(parse_session(&serde_json::json!({
            "id": "ses_grand",
            "title": "Grandchild",
            "parentID": "ses_child",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 10 },
        })));
        s.sessions.push(parse_session(&serde_json::json!({
            "id": "ses_fork",
            "title": "Fork",
            "fork": { "sessionID": "ses_root" },
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 10 },
        })));
        s.tags.put("ses_grand", "parent=ses_missing".into());
        assert_eq!(s.parent_of("ses_child").as_deref(), Some("ses_root"));
        assert_eq!(s.parent_of("ses_grand").as_deref(), Some("ses_child"));
        assert_eq!(s.parent_of("ses_fork").as_deref(), Some("ses_root"));
        assert_eq!(s.fork_source("ses_fork").as_deref(), Some("ses_root"));
        let chain = s.lineage("ses_grand");
        assert_eq!(
            chain.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            vec!["ses_root", "ses_child", "ses_grand"]
        );
        assert_eq!(chain.iter().map(|n| n.fork).collect::<Vec<_>>(), vec![false, false, false]);
        let fork_chain = s.lineage("ses_fork");
        assert_eq!(fork_chain.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), vec!["ses_root", "ses_fork"]);
        assert!(fork_chain[1].fork);
        assert_eq!(fork_chain[1].title, "Fork");
    }

    #[test]
    fn lineage_survives_missing_parents_and_cycles() {
        let mut s = app(&["ses_a"]);
        s.sessions.push(parse_session(&serde_json::json!({
            "id": "ses_orphan",
            "title": "Orphan",
            "parentID": "ses_missing",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 10 },
        })));
        let chain = s.lineage("ses_orphan");
        assert_eq!(chain.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), vec!["ses_missing", "ses_orphan"]);
        assert!(s.lineage("ses_nope").len() == 1);
    }

    #[test]
    fn subagent_children_are_reachable_from_parent() {
        let mut s = app(&["ses_root"]);
        let child = parse_session(&serde_json::json!({
            "id": "ses_child",
            "title": "Child",
            "parentID": "ses_root",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 10 },
        }));
        s.children.insert("ses_root".into(), vec![child]);
        let kids = s.subagent_children("ses_root");
        assert_eq!(kids.len(), 1);
        assert_eq!(&*kids[0].id, "ses_child");
        assert_eq!(s.subagent_children("ses_missing").len(), 0);
        s.open_session("ses_child", &mut Tx::default());
        assert_eq!(s.active.as_deref(), Some("ses_child"));
    }

    #[test]
    fn running_subagents_counts_busy_descendants() {
        let mut s = app(&["ses_root"]);
        let child = parse_session(&serde_json::json!({
            "id": "ses_child",
            "title": "Child",
            "parentID": "ses_root",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 10 },
        }));
        let grandchild = parse_session(&serde_json::json!({
            "id": "ses_grand",
            "title": "Grandchild",
            "parentID": "ses_child",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 10 },
        }));
        let sibling = parse_session(&serde_json::json!({
            "id": "ses_sibling",
            "title": "Sibling",
            "parentID": "ses_root",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 10 },
        }));
        s.children.insert("ses_root".into(), vec![child.clone(), sibling]);
        s.children.insert("ses_child".into(), vec![grandchild]);
        assert_eq!(s.running_subagents("ses_root"), 0);
        s.busy.insert("ses_root".into());
        assert_eq!(s.running_subagents("ses_root"), 0);
        s.busy.insert("ses_child".into());
        assert_eq!(s.running_subagents("ses_root"), 1);
        s.busy.insert("ses_grand".into());
        assert_eq!(s.running_subagents("ses_root"), 2);
        assert_eq!(s.running_subagents("ses_child"), 1);
        assert_eq!(s.running_subagents("ses_missing"), 0);
    }
}
