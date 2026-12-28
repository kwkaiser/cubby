use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use opencode_kit::client::Request;
use opencode_kit::model::SessionInfo;
use rune::{Key, KeyEvent, TextEdit, Tx};

use crate::app::App;
use crate::keymap::{Scope, Walk};
use crate::tags::{PARENT, WORKSPACE};

const PREFETCH: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Workspace(String),
    Session(String),
}

pub struct Node {
    pub item: Item,
    pub depth: usize,
    pub open: bool,
    pub kids: usize,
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

fn siblings(nodes: &[Node], at: usize) -> Vec<String> {
    let depth = nodes[at].depth;
    let start = nodes[..at].iter().rposition(|n| n.depth < depth).map_or(0, |p| p + 1);
    nodes[start..]
        .iter()
        .take_while(|n| n.depth >= depth)
        .filter(|n| n.depth == depth)
        .filter_map(|n| match &n.item {
            Item::Session(id) => Some(id.clone()),
            Item::Workspace(_) => None,
        })
        .collect()
}

pub fn workspace_label(name: &str) -> String {
    if name.is_empty() { "Unfiled".to_owned() } else { name.to_owned() }
}

impl App {
    pub fn is_archived(&self, id: &str) -> bool {
        self.archived_session(id).is_some() || self.session(id).is_some_and(SessionInfo::is_archived)
    }

    pub fn server_parent(&self, id: &str) -> Option<String> {
        let info = self.session(id)?;
        info.parent.as_deref().or_else(|| info.fork_source()).map(str::to_owned)
    }

    pub fn parent_of(&self, id: &str) -> Option<String> {
        match self.tags.get(id, PARENT) {
            Some("") => None,
            Some(p) => Some(p.to_owned()),
            None => self.server_parent(id),
        }
    }

    pub fn workspace_of(&self, id: &str) -> String {
        let mut cur = id.to_owned();
        for _ in 0..64 {
            if let Some(w) = self.tags.get(&cur, WORKSPACE) {
                return w.to_owned();
            }
            match self.parent_of(&cur) {
                Some(p) => cur = p,
                None => break,
            }
        }
        String::new()
    }

    pub fn inherited(&self, id: &str) -> Vec<String> {
        let mut have: Vec<String> = self.tags.of(id).iter().filter(|t| !crate::tags::hidden(t)).cloned().collect();
        let mut out = Vec::new();
        for a in self.ancestors(id) {
            for t in self.tags.of(&a) {
                let taken = have.iter().any(|h| h == t || (crate::tags::value(t).is_some() && crate::tags::key(h) == crate::tags::key(t)));
                if !crate::tags::hidden(t) && !taken {
                    have.push(t.clone());
                    out.push(t.clone());
                }
            }
        }
        out
    }

    pub fn effective_tags(&self, id: &str) -> Vec<String> {
        let mut out: Vec<String> = self.tags.of(id).iter().filter(|t| !crate::tags::hidden(t)).cloned().collect();
        out.extend(self.inherited(id));
        out
    }

    pub fn descends(&self, id: &str, ancestor: &str) -> bool {
        let mut cur = id.to_owned();
        for _ in 0..64 {
            match self.parent_of(&cur) {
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

    fn pool(&self) -> Vec<&SessionInfo> {
        let mut seen = HashSet::new();
        let archived = self.archive.shown.then_some(&self.archive.sessions).into_iter().flatten();
        self.sessions
            .iter()
            .chain(archived)
            .chain(self.children.values().flatten())
            .filter(|i| self.archive.shown || !i.is_archived())
            .filter(|i| seen.insert(i.id.to_string()))
            .collect()
    }

    pub fn tree(&self) -> Vec<Node> {
        let pool = self.pool();
        let ids: HashSet<&str> = pool.iter().map(|i| &*i.id).collect();
        let mut up: HashMap<String, String> = HashMap::new();
        for info in &pool {
            if let Some(p) = self.parent_of(&info.id).filter(|p| ids.contains(p.as_str())) {
                up.insert(info.id.to_string(), p);
            }
        }
        let starts: Vec<String> = up.keys().cloned().collect();
        for id in starts {
            let mut cur = up.get(&id).cloned();
            for _ in 0..=up.len() {
                match cur {
                    Some(c) if c == id => {
                        up.remove(&id);
                        break;
                    }
                    Some(c) => cur = up.get(&c).cloned(),
                    None => break,
                }
            }
        }
        let keep: Option<HashSet<String>> = (!self.filter.is_empty()).then(|| {
            let mut keep = HashSet::new();
            for info in &pool {
                let have = self.effective_tags(&info.id);
                if self.filter.iter().all(|f| have.contains(f)) {
                    let mut cur = Some(info.id.to_string());
                    while let Some(c) = cur {
                        if !keep.insert(c.clone()) {
                            break;
                        }
                        cur = up.get(&c).cloned();
                    }
                }
            }
            keep
        });
        let filtering = keep.is_some();
        let mut kids: HashMap<String, Vec<&SessionInfo>> = HashMap::new();
        let mut groups: HashMap<String, Vec<&SessionInfo>> = HashMap::new();
        let mut names = self.tags.workspaces();
        for info in pool.iter().filter(|i| keep.as_ref().is_none_or(|k| k.contains(&*i.id))) {
            match up.get(&*info.id) {
                Some(p) => kids.entry(p.clone()).or_default().push(info),
                None => {
                    let w = self.tags.get(&info.id, WORKSPACE).unwrap_or("").to_owned();
                    if !w.is_empty() && !names.contains(&w) {
                        names.push(w.clone());
                    }
                    groups.entry(w).or_default().push(info);
                }
            }
        }
        for list in kids.values_mut().chain(groups.values_mut()) {
            list.sort_by_key(|i| (self.tags.rank.get(&*i.id).map_or((0, 0), |r| (1, *r)), Reverse(activity(i))));
        }
        if groups.contains_key("") {
            names.push(String::new());
        }
        let mut out = Vec::new();
        let drafting = self.active.is_none().then(|| self.draft_workspace.clone().unwrap_or_default());
        for name in names {
            let list = groups.remove(&name).unwrap_or_default();
            if list.is_empty() && (filtering || !self.archive.shown && drafting.as_ref() != Some(&name)) {
                continue;
            }
            let open = filtering || !self.tags.folded.contains(&name);
            out.push(Node { item: Item::Workspace(name), depth: 0, open, kids: list.len() });
            if open {
                for info in list {
                    self.walk(info, 1, &kids, filtering, &mut out);
                }
            }
        }
        out
    }

    fn walk(&self, info: &SessionInfo, depth: usize, kids: &HashMap<String, Vec<&SessionInfo>>, filtering: bool, out: &mut Vec<Node>) {
        let id = info.id.to_string();
        let mine = kids.get(&id);
        let open = self.tags.open.contains(&id) || (filtering && mine.is_some());
        out.push(Node { item: Item::Session(id), depth, open, kids: mine.map_or(0, Vec::len) });
        if open && let Some(list) = mine {
            for k in list {
                self.walk(k, depth + 1, kids, filtering, out);
            }
        }
    }

    fn rerank(&mut self, ids: &[String]) {
        for (i, id) in ids.iter().enumerate() {
            self.tags.rank.insert(id.clone(), i as i64);
        }
    }

    pub fn move_item(&mut self, item: &Item, dir: isize) {
        let nodes = self.tree();
        let Some(at) = nodes.iter().position(|n| n.item == *item) else { return };
        match item {
            Item::Workspace(name) => {
                let mut names: Vec<String> = nodes
                    .iter()
                    .filter_map(|n| match &n.item {
                        Item::Workspace(w) if !w.is_empty() => Some(w.clone()),
                        _ => None,
                    })
                    .collect();
                let Some(i) = names.iter().position(|w| w == name) else { return };
                let j = i as isize + dir;
                if j < 0 || j as usize >= names.len() {
                    return;
                }
                names.swap(i, j as usize);
                let mut order = names.iter().map(|w| crate::tags::workspace(w));
                for t in self.tags.defined.iter_mut() {
                    if crate::tags::key(t) == WORKSPACE
                        && let Some(next) = order.next()
                    {
                        *t = next;
                    }
                }
                self.tags.defined.extend(order);
            }
            Item::Session(id) => {
                let sibs = siblings(&nodes, at);
                let Some(i) = sibs.iter().position(|s| s == id) else { return };
                let j = i as isize + dir;
                if j >= 0 && (j as usize) < sibs.len() {
                    let mut sibs = sibs;
                    sibs.swap(i, j as usize);
                    self.rerank(&sibs);
                } else if nodes[at].depth == 1 {
                    let groups: Vec<String> = nodes
                        .iter()
                        .filter_map(|n| match &n.item {
                            Item::Workspace(w) => Some(w.clone()),
                            _ => None,
                        })
                        .collect();
                    let here = self.tags.get(id, WORKSPACE).unwrap_or("").to_owned();
                    let Some(k) = groups.iter().position(|w| *w == here) else { return };
                    let k = k as isize + dir;
                    if k < 0 || k as usize >= groups.len() {
                        return;
                    }
                    let target = groups[k as usize].clone();
                    if target.is_empty() {
                        self.tags.drop_key(id, WORKSPACE);
                    } else {
                        self.tags.put(id, crate::tags::workspace(&target));
                    }
                    self.tags.folded.remove(&target);
                    let nodes = self.tree();
                    if let Some(at) = nodes.iter().position(|n| n.item == *item) {
                        let mut sibs = siblings(&nodes, at);
                        sibs.retain(|s| s != id);
                        if dir > 0 { sibs.insert(0, id.clone()) } else { sibs.push(id.clone()) }
                        self.rerank(&sibs);
                    }
                    self.status = Some(format!("Moved to {}", workspace_label(&target)));
                } else {
                    return;
                }
            }
        }
        self.save_tags();
    }

    fn session_neighbors(&self, id: &str, hidden: &[String]) -> Vec<String> {
        let items = self.nav_items();
        let Some(at) = items.iter().position(|i| matches!(i, Item::Session(s) if s == id)) else { return Vec::new() };
        items[at + 1..]
            .iter()
            .chain(items[..at].iter().rev())
            .filter_map(|i| match i {
                Item::Session(s) if !hidden.iter().any(|h| h == s) && !self.is_archived(s) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn next_unhidden_session(&self, id: &str, hidden: &[String]) -> Option<String> {
        self.session_neighbors(id, hidden).into_iter().next()
    }

    pub fn neighbor(&self, id: &str) -> Vec<Item> {
        let mut hidden = self.descendants(id);
        if !hidden.iter().any(|h| h == id) {
            hidden.push(id.to_owned());
        }
        self.session_neighbors(id, &hidden).into_iter().map(Item::Session).collect()
    }

    pub fn keep_nav(&mut self, near: Vec<Item>) {
        let Some(cur) = self.nav.clone() else { return };
        let items = self.nav_items();
        if !items.contains(&cur) {
            self.nav = near.into_iter().find(|n| items.contains(n)).or_else(|| Some(self.current_item()));
        }
    }

    pub fn nav_items(&self) -> Vec<Item> {
        self.tree().into_iter().map(|n| n.item).collect()
    }

    pub fn current_workspace(&self) -> String {
        match &self.active {
            Some(id) if self.session(id).is_some() => self.workspace_of(id),
            _ => self.draft_workspace.clone().unwrap_or_default(),
        }
    }

    pub fn current_item(&self) -> Item {
        let items = self.nav_items();
        if let Some(id) = &self.active {
            let it = Item::Session(id.clone());
            if items.contains(&it) {
                return it;
            }
        }
        let it = Item::Workspace(self.current_workspace());
        if items.contains(&it) {
            return it;
        }
        items.into_iter().next().unwrap_or(it)
    }

    pub fn want_children(&mut self) {
        if self.link().is_none() {
            return;
        }
        let ask: Vec<String> = self
            .tree()
            .into_iter()
            .filter_map(|n| match n.item {
                Item::Session(id) if !self.children_asked.contains(&id) => Some(id),
                _ => None,
            })
            .take(PREFETCH)
            .collect();
        for id in ask {
            self.children_asked.insert(id.clone());
            self.read(Request::Children(id));
        }
    }

    pub fn set_open(&mut self, item: &Item, open: bool) {
        match item {
            Item::Workspace(name) => {
                if open {
                    self.tags.folded.remove(name);
                } else {
                    self.tags.folded.insert(name.clone());
                }
            }
            Item::Session(id) => {
                if open {
                    self.tags.open.insert(id.clone());
                } else {
                    self.tags.open.remove(id);
                }
            }
        }
        self.save_tags();
        self.want_children();
    }

    pub fn new_session_in(&mut self, workspace: &str, dir: Option<String>, tx: &mut Tx) {
        self.start_new_session(Some(workspace.to_owned()), tx);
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

    pub fn adopt_draft(&mut self, id: &str) {
        if let Some(w) = self.draft_workspace.clone() {
            self.tags.put(id, crate::tags::workspace(&w));
            self.save_tags();
        }
    }

    fn yank(&mut self, id: &str) {
        let title = self.session(id).map(|i| i.title.to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| "Untitled".into());
        self.yanked = Some(id.to_owned());
        self.status = Some(format!("Yanked “{title}”: p puts it under a session or workspace"));
    }

    fn put(&mut self, target: &Item) {
        let Some(id) = self.yanked.clone() else {
            self.status = Some("Nothing yanked: y on a session first".into());
            return;
        };
        match target {
            Item::Session(t) => {
                if *t == id || self.descends(t, &id) {
                    self.status = Some("Can't put a session under itself".into());
                    return;
                }
                self.tags.put(&id, format!("{PARENT}={t}"));
                self.tags.open.insert(t.clone());
            }
            Item::Workspace(w) => {
                if self.server_parent(&id).is_some() {
                    self.tags.put(&id, format!("{PARENT}="));
                } else {
                    self.tags.drop_key(&id, PARENT);
                }
                if w.is_empty() {
                    self.tags.drop_key(&id, WORKSPACE);
                } else {
                    self.tags.put(&id, crate::tags::workspace(w));
                    self.tags.folded.remove(w);
                }
            }
        }
        self.yanked = None;
        self.save_tags();
        self.status = None;
        self.nav = Some(Item::Session(id));
        self.want_children();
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
        let ws = self.current_workspace();
        self.new_session_in(&ws, Some(dir), tx);
        tx.focus("prompt", tx.focus_visible());
    }

    pub fn workspace_prompt_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(prompt) = &mut self.ws_prompt else { return false };
        let n = prompt.matches().len();
        match &ev.key {
            _ if crate::ui::list_key(&self.keys, ev, &mut prompt.active, n) => {}
            _ if self.keys.hit(Scope::Dialog, "close", ev) => self.close_workspace_prompt(tx),
            _ if self.keys.hit(Scope::Dialog, "confirm", ev) => self.submit_workspace_prompt(tx),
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
            s.strokes.clear();
            tx.animated();
            leader_command(s, id, tx);
            true
        }
    }
}

pub fn capture(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if matches!(ev.key, Key::Modifier { .. }) {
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
    if s.tag_picker.is_some() || s.filter_ui.is_some() && s.nav.is_none() {
        return false;
    }
    if s.nav.is_some() {
        tx.animated();
        let before = s.nav.clone();
        let handled = nav_key(s, ev, tx);
        if s.nav != before
            && let Some(Item::Session(id)) = s.nav.clone()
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
    let Some(item) = s.nav.clone() else { return };
    let mut chain = vec![item.clone()];
    if let Item::Session(id) = &item {
        chain.extend(s.ancestors(id).into_iter().map(Item::Session));
        chain.push(Item::Workspace(s.workspace_of(id)));
    }
    tx.scroll_into_view(match &item {
        Item::Workspace(name) => format!("ws-{name}"),
        Item::Session(id) => format!("session-{id}"),
    });
    for it in chain.iter().skip(1) {
        tx.scroll_into_view(crate::view::window_key(it));
    }
}

fn leader_command(s: &mut App, id: &str, tx: &mut Tx) {
    if s.tag_picker.is_some() {
        s.close_tag_picker(tx);
    }
    if id != "delete" {
        s.confirm_delete = None;
        if s.status.as_deref().is_some_and(|m| m.starts_with(&delete_hint(s))) {
            s.status = None;
        }
    }
    match id {
        "workspace" => s.open_workspace_picker(tx),
        "new-session-in-directory" => s.open_workspace_prompt(tx),
        "navigate" => {
            if s.nav.is_some() {
                s.nav = None;
            } else {
                s.ws_prompt = None;
                s.filter_ui = None;
                s.sidebar_open = true;
                s.nav = Some(s.current_item());
                s.edit.focused = false;
                tx.focus("sidebar", tx.focus_visible());
            }
        }
        "new-session" => {
            s.new_session(tx);
            s.nav = None;
            tx.focus("prompt", tx.focus_visible());
        }
        "tags" => s.open_tag_picker("", tx),
        "toggle-archived" => s.toggle_archived(tx),
        "archive" if matches!(s.nav, Some(Item::Workspace(_))) => {
            if let Some(Item::Workspace(w)) = s.nav.clone() {
                s.toggle_workspace_archived(&w, tx);
            }
        }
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
                let title = s.session(&id).map(|i| i.title.to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| "Untitled".into());
                s.status = Some(format!("{} to delete “{title}” permanently", delete_hint(s)));
                s.confirm_delete = Some(id);
            }
            None => s.status = Some("No session to delete".into()),
        },
        "close-tab" => crate::term::close_current(s, tx),
        "steps" => crate::steps::open_latest(s, tx),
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
        "rename-tab" => s.open_rename(crate::keys::Pick::Tab, tx),
        "rename-workspace" => s.open_rename(crate::keys::Pick::Workspace, tx),
        "help" => s.toggle_help(tx),
        tab => {
            if let Some(n) = tab.strip_prefix("tab-").and_then(|n| n.parse::<u8>().ok()) {
                crate::term::goto_tab(s, n, tx);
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
    let nodes = s.tree();
    let items: Vec<Item> = nodes.iter().map(|n| n.item.clone()).collect();
    let at = items.iter().position(|i| *i == cur).unwrap_or(0);
    let node = nodes.get(at).filter(|n| n.item == cur);
    let step = |d: isize| -> Option<Item> {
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
    if !matches!(action, "delete" | "remove" | "yank") && s.status.as_deref().is_some_and(|m| m.starts_with("Press ")) {
        s.status = None;
    }
    let fallback = step(1).filter(|i| *i != cur).or_else(|| step(-1));
    let next = match &cur {
        Item::Session(id) => s.neighbor(id).into_iter().next().or(fallback),
        _ => fallback,
    };
    let expandable = |n: &Node| n.kids > 0 || matches!(n.item, Item::Workspace(_));
    match action {
        "down" => s.nav = step(1),
        "up" => s.nav = step(-1),
        "move-down" => s.move_item(&cur, 1),
        "move-up" => s.move_item(&cur, -1),
        "first" => s.nav = items.first().cloned(),
        "last" => s.nav = items.last().cloned(),
        "fold" => match node {
            Some(n) if n.open && expandable(n) => s.set_open(&cur, false),
            Some(n) if n.depth > 0 => {
                s.nav = nodes[..at].iter().rev().find(|p| p.depth + 1 == n.depth).map(|p| p.item.clone());
            }
            _ => {}
        },
        "unfold" => match node {
            Some(n) if !n.open && expandable(n) => s.set_open(&cur, true),
            Some(Node { item: Item::Session(id), .. }) => {
                let id = id.clone();
                s.open_session(&id, tx);
            }
            _ => {}
        },
        "open" => {
            match &cur {
                Item::Workspace(w) => {
                    let w = w.clone();
                    s.new_session_in(&w, None, tx);
                }
                Item::Session(id) => {
                    let id = id.clone();
                    s.open_session(&id, tx);
                }
            }
            leave_nav(s, tx);
        }
        "new-session" => {
            match &cur {
                Item::Workspace(w) => {
                    let w = w.clone();
                    s.new_session_in(&w, None, tx);
                }
                Item::Session(id) => {
                    let (w, dir) = (s.workspace_of(id), s.session_dir(id));
                    s.new_session_in(&w, dir, tx);
                }
            }
            leave_nav(s, tx);
        }
        "remove" => {
            if let Item::Workspace(w) = &cur {
                let w = w.clone();
                let token = crate::tags::workspace(&w);
                if s.workspace_hidden(&w) {
                    s.status = Some(format!("Already hidden: {} restores it", s.keys.label(Scope::Nav, "restore")));
                } else if s.confirm_remove.as_deref() == Some(token.as_str()) {
                    s.confirm_remove = None;
                    s.toggle_workspace_archived(&w, tx);
                } else {
                    s.status = Some(format!("Press {} again to hide {w}", s.keys.label(Scope::Nav, "remove")));
                    s.confirm_remove = Some(token);
                }
            } else if let Item::Session(id) = &cur {
                let id = id.clone();
                if s.is_archived(&id) && s.cfg.remove == crate::config::Remove::Archive {
                    s.status = Some(format!("Already archived: {} restores it", s.keys.label(Scope::Nav, "restore")));
                } else if s.confirm_remove.as_deref() == Some(id.as_str()) {
                    s.confirm_remove = None;
                    s.status = None;
                    if !(s.archive.shown && !matches!(&next, Some(Item::Session(_)))) {
                        s.nav = next;
                    }
                    s.remove_session(&id, tx);
                } else {
                    s.confirm_remove = Some(id);
                }
            }
        }
        "restore" => {
            if let Item::Workspace(w) = &cur
                && s.workspace_hidden(w)
            {
                let w = w.clone();
                s.toggle_workspace_archived(&w, tx);
            } else if let Item::Session(id) = &cur
                && s.is_archived(id)
            {
                let id = id.clone();
                s.restore_session(&id, tx);
            }
        }
        "delete" => crate::archive::delete_key(s, &cur, next, tx),
        "yank" => {
            if let Item::Session(id) = &cur {
                let id = id.clone();
                s.yank(&id);
            }
        }
        "put" => s.put(&cur),
        "tags" => s.open_tag_picker("", tx),
        "workspace" => s.open_workspace_picker(tx),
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
