use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;

use opencode_search::SearchArena;
use opencode_ui::widgets::LABEL;
use rune::{ColorSpan, Cursor, Cx, El, KeyEvent, TextEdit, Tx, col, el, row, text};
use serde::{Deserialize, Serialize};
use session_view::palette::Pal;

use crate::app::App;
use crate::keymap::Scope;
use crate::ui;
use crate::workspace::Item;

pub const WORKSPACE: &str = "workspace";
pub const PARENT: &str = "parent";
pub const ARCHIVED: &str = "archived";
pub const SWEPT: &str = "swept";
pub const VOICE: &str = "voice";
const ROW_H: f32 = 28.0;

#[derive(Default, Serialize, Deserialize)]
pub struct Tags {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    #[serde(default)]
    pub defined: Vec<String>,
    #[serde(default)]
    pub folded: BTreeSet<String>,
    #[serde(default)]
    pub open: BTreeSet<String>,
    #[serde(default)]
    pub rank: BTreeMap<String, i64>,
    #[serde(default)]
    pub sessions: BTreeMap<String, Vec<String>>,
}

pub fn key(tag: &str) -> &str {
    tag.split_once('=').map_or(tag, |(k, _)| k)
}

pub fn value(tag: &str) -> Option<&str> {
    tag.split_once('=').map(|(_, v)| v)
}

pub fn workspace(name: &str) -> String {
    format!("{WORKSPACE}={name}")
}

pub fn swept(name: &str) -> String {
    format!("{SWEPT}={name}")
}

pub fn hidden(tag: &str) -> bool {
    matches!(key(tag), PARENT | SWEPT)
}

pub fn validate(raw: &str) -> Result<String, String> {
    let tag = raw.trim();
    if tag.is_empty() {
        return Err("Type a tag, or key=value".into());
    }
    if tag.chars().any(char::is_whitespace) {
        return Err("Tags can't contain spaces".into());
    }
    let k = key(tag);
    if k.is_empty() {
        return Err("A tag needs a name before =".into());
    }
    if k == PARENT || k == ARCHIVED || k == VOICE {
        return Err(format!("{k} is reserved"));
    }
    if k == WORKSPACE && value(tag).is_none_or(str::is_empty) {
        return Err("Name the workspace: workspace=<name>".into());
    }
    Ok(tag.to_owned())
}

fn state_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("wyrda/tags.toml"))
}

impl Tags {
    pub fn load() -> Self {
        state_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = state_path() else { return };
        let Ok(body) = toml::to_string_pretty(self) else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, body);
    }

    pub fn of(&self, id: &str) -> &[String] {
        self.sessions.get(id).map_or(&[], Vec::as_slice)
    }

    pub fn get(&self, id: &str, k: &str) -> Option<&str> {
        self.of(id).iter().find(|t| key(t) == k).map(|t| value(t).unwrap_or(""))
    }

    pub fn set(&mut self, id: &str, tags: Vec<String>) {
        if tags.is_empty() {
            self.sessions.remove(id);
        } else {
            self.sessions.insert(id.to_owned(), tags);
        }
    }

    pub fn put(&mut self, id: &str, tag: String) {
        let mut list = self.of(id).to_vec();
        if value(&tag).is_some() {
            list.retain(|t| key(t) != key(&tag));
        } else {
            list.retain(|t| *t != tag);
        }
        list.push(tag);
        self.set(id, list);
    }

    pub fn drop_key(&mut self, id: &str, k: &str) {
        let list = self.of(id).iter().filter(|t| key(t) != k).cloned().collect();
        self.set(id, list);
    }

    pub fn define(&mut self, tag: &str) {
        if !self.defined.iter().any(|t| t == tag) {
            self.defined.push(tag.to_owned());
        }
    }

    pub fn uses(&self, tag: &str) -> usize {
        self.sessions.values().filter(|l| l.iter().any(|t| t == tag)).count()
    }

    pub fn undefine(&mut self, tag: &str) {
        self.defined.retain(|t| t != tag);
        for list in self.sessions.values_mut() {
            list.retain(|t| t != tag);
        }
        self.sessions.retain(|_, l| !l.is_empty());
        if key(tag) == WORKSPACE {
            self.folded.remove(value(tag).unwrap_or(""));
        }
    }

    pub fn rename(&mut self, old: &str, new: &str) {
        for t in self.defined.iter_mut().chain(self.sessions.values_mut().flatten()) {
            if t == old {
                *t = new.to_owned();
            }
        }
        if key(old) == WORKSPACE {
            let (from, to) = (swept(value(old).unwrap_or("")), swept(value(new).unwrap_or("")));
            for t in self.sessions.values_mut().flatten().filter(|t| **t == from) {
                t.clone_from(&to);
            }
            if self.folded.remove(value(old).unwrap_or("")) {
                self.folded.insert(value(new).unwrap_or("").to_owned());
            }
        }
    }

    pub fn forget(&mut self, id: &str) {
        self.sessions.remove(id);
        self.open.remove(id);
        self.rank.remove(id);
    }

    pub fn workspaces(&self) -> Vec<String> {
        self.defined.iter().filter(|t| key(t) == WORKSPACE).filter_map(|t| value(t)).map(str::to_owned).collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Tags,
    Workspaces,
}

impl Kind {
    fn owns(self, tag: &str) -> bool {
        !hidden(tag) && tag != ARCHIVED && tag != VOICE && (key(tag) == WORKSPACE) == (self == Kind::Workspaces)
    }

    fn shown(self, tag: &str) -> &str {
        match self {
            Kind::Workspaces => value(tag).unwrap_or(tag),
            Kind::Tags => tag,
        }
    }

    fn tag_for(self, typed: &str) -> String {
        match self {
            Kind::Workspaces => workspace(typed.trim()),
            Kind::Tags => typed.trim().to_owned(),
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Kind::Workspaces => "workspace",
            Kind::Tags => "tag",
        }
    }
}

pub struct Picker {
    pub kind: Kind,
    pub target: Option<String>,
    pub edit: TextEdit,
    rows: Vec<String>,
    arena: SearchArena,
    cache: RefCell<Option<(String, Vec<usize>)>>,
    seen: String,
    active: usize,
    marked: Vec<String>,
    inherited: Vec<String>,
    touched: bool,
    armed: Option<String>,
    error: Option<String>,
    back: Option<Item>,
}

impl Picker {
    fn set_rows(&mut self, rows: Vec<String>) {
        let mut arena = SearchArena::default();
        for r in &rows {
            arena.push(self.kind.shown(r));
        }
        self.arena = arena;
        self.rows = rows;
        self.cache.replace(None);
        self.active = self.active.min(self.rows.len().saturating_sub(1));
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

    fn active(&self) -> usize {
        self.active.min(self.shown().len().saturating_sub(1))
    }

    fn current(&self) -> Option<&String> {
        self.shown().get(self.active()).and_then(|&i| self.rows.get(i))
    }

    fn mark(&mut self, tag: &str, on: bool) {
        self.marked.retain(|t| t != tag);
        if on {
            if value(tag).is_some() {
                self.marked.retain(|t| key(t) != key(tag));
            }
            self.marked.push(tag.to_owned());
        }
    }
}

impl App {
    pub fn save_tags(&self) {
        if !self.headless {
            self.tags.save();
        }
    }

    pub fn tag_target(&self) -> Option<String> {
        if let Some(Item::Session(id)) = &self.nav {
            return Some(id.clone());
        }
        self.active.clone().filter(|id| self.session(id).is_some())
    }

    fn picker_rows(&self, kind: Kind, target: Option<&str>) -> Vec<String> {
        let mut rows: Vec<String> = self.tags.defined.iter().filter(|t| kind.owns(t)).cloned().collect();
        if let Some(id) = target {
            for t in self.tags.of(id).iter().cloned().chain(self.inherited(id)) {
                if kind.owns(&t) && !rows.contains(&t) {
                    rows.push(t);
                }
            }
        }
        rows
    }

    pub fn open_tag_picker(&mut self, start: &str, tx: &mut Tx) {
        self.open_picker(Kind::Tags, start, tx);
    }

    pub fn open_workspace_picker(&mut self, tx: &mut Tx) {
        self.open_picker(Kind::Workspaces, "", tx);
    }

    fn open_picker(&mut self, kind: Kind, start: &str, tx: &mut Tx) {
        let target = self.tag_target();
        let rows = self.picker_rows(kind, target.as_deref());
        let (marked, inherited) = match &target {
            Some(id) => (
                self.tags.of(id).iter().filter(|t| kind.owns(t)).cloned().collect::<Vec<_>>(),
                self.inherited(id).into_iter().filter(|t| kind.owns(t)).collect(),
            ),
            None => (Vec::new(), Vec::new()),
        };
        let mut edit = TextEdit::new(start);
        edit.focused = true;
        edit.set_caret(start.len());
        let mut picker = Picker {
            kind,
            target,
            edit,
            rows: Vec::new(),
            arena: SearchArena::default(),
            cache: RefCell::new(None),
            seen: start.to_owned(),
            active: 0,
            marked,
            inherited,
            touched: false,
            armed: None,
            error: None,
            back: self.nav.take(),
        };
        picker.set_rows(rows);
        self.tag_picker = Some(picker);
        tx.focus("tags-query", tx.focus_visible());
        tx.animated();
    }

    pub fn close_tag_picker(&mut self, tx: &mut Tx) {
        let back = self.tag_picker.take().and_then(|p| p.back);
        let items = self.nav_items();
        match back {
            Some(item) => {
                self.nav = Some(if items.contains(&item) { item } else { self.current_item() });
                tx.focus("sidebar", tx.focus_visible());
            }
            None => {
                self.edit.focused = true;
                tx.focus("prompt", tx.focus_visible());
            }
        }
        tx.animated();
    }

    fn apply_tags(&mut self, kind: Kind, id: &str, marked: Vec<String>) {
        let mut next: Vec<String> = self.tags.of(id).iter().filter(|t| !kind.owns(t)).cloned().collect();
        next.extend(marked.iter().cloned());
        for t in &marked {
            self.tags.define(t);
        }
        self.tags.set(id, next);
        self.save_tags();
        let title = self.session(id).map(|i| i.title.to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| "Untitled".into());
        let list = marked.iter().map(|t| kind.shown(t)).collect::<Vec<_>>().join(" ");
        self.status = Some(match (kind, list.is_empty()) {
            (Kind::Tags, true) => format!("Cleared tags on “{title}”"),
            (Kind::Tags, false) => format!("Tagged “{title}”: {list}"),
            (Kind::Workspaces, true) => format!("Moved “{title}” to Unfiled"),
            (Kind::Workspaces, false) => format!("Moved “{title}” to {list}"),
        });
        if kind == Kind::Workspaces {
            self.want_children();
        }
    }

    fn create_from_query(&mut self, tx: &mut Tx) {
        let Some(p) = &mut self.tag_picker else { return };
        let kind = p.kind;
        let tag = match validate(&kind.tag_for(&p.edit.text)) {
            Ok(tag) if kind == Kind::Tags && key(&tag) == WORKSPACE => {
                p.error = Some(format!("Workspaces live in {}", self.keys.leader("workspace")));
                tx.instant();
                return;
            }
            Ok(tag) => tag,
            Err(e) => {
                p.error = Some(if kind == Kind::Workspaces { "Type a workspace name without spaces".into() } else { e });
                tx.instant();
                return;
            }
        };
        let created = !self.tags.defined.contains(&tag);
        self.tags.define(&tag);
        self.save_tags();
        let Some(p) = &mut self.tag_picker else { return };
        let shown = kind.shown(&tag).to_owned();
        match p.target.clone() {
            Some(id) => {
                p.mark(&tag, true);
                let marked = p.marked.clone();
                self.apply_tags(kind, &id, marked);
            }
            None => {
                self.status = Some(if created { format!("Created {} {shown}", kind.noun()) } else { format!("{shown} already exists") });
            }
        }
        self.close_tag_picker(tx);
    }

    fn delete_highlighted(&mut self, tx: &mut Tx) {
        let Some(p) = &mut self.tag_picker else { return };
        let Some(tag) = p.current().cloned() else { return };
        let kind = p.kind;
        let shown = kind.shown(&tag).to_owned();
        if p.armed.as_deref() == Some(tag.as_str()) {
            p.armed = None;
            p.error = None;
            p.marked.retain(|t| *t != tag);
            p.inherited.retain(|t| *t != tag);
            self.tags.undefine(&tag);
            if self.filter.contains(&tag) {
                self.filter.retain(|t| *t != tag);
                self.want_children();
            }
            self.save_tags();
            self.status = Some(format!("Deleted {} {shown}", kind.noun()));
            let target = self.tag_picker.as_ref().and_then(|p| p.target.clone());
            let rows = self.picker_rows(kind, target.as_deref());
            if let Some(p) = &mut self.tag_picker {
                p.set_rows(rows);
            }
        } else {
            let noun = kind.noun();
            let del = self.keys.label(Scope::Picker, "delete");
            p.error = Some(match self.tags.uses(&tag) {
                0 => format!("Press {del} again to delete {noun} {shown}"),
                1 => format!("Press {del} again to delete {noun} {shown} from 1 session"),
                n => format!("Press {del} again to delete {noun} {shown} from {n} sessions"),
            });
            p.armed = Some(tag);
        }
        tx.instant();
    }

    pub fn tag_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(p) = &mut self.tag_picker else { return false };
        if p.edit.text != p.seen {
            p.seen = p.edit.text.clone();
            p.active = 0;
            p.armed = None;
            p.error = None;
        }
        let n = p.shown().len();
        p.active = p.active();
        if ui::list_key(&self.keys, ev, &mut p.active, n) {
            p.armed = None;
            tx.instant();
            return true;
        }
        let kind = p.kind;
        let action = if self.keys.hit(Scope::Dialog, "close", ev) { Some("close") } else { self.keys.find(Scope::Picker, ev) };
        match action {
            Some("close") => self.close_tag_picker(tx),
            Some("create") => self.create_from_query(tx),
            Some("mark") => {
                let Some(tag) = p.current().cloned() else { return true };
                if p.target.is_none() {
                    p.error = Some("No session selected: open or select one first".into());
                } else if p.inherited.contains(&tag) && !p.marked.contains(&tag) {
                    p.error = Some(format!("{} comes from a parent session: change it on the parent", kind.shown(&tag)));
                } else {
                    let on = !p.marked.contains(&tag);
                    p.mark(&tag, on);
                    p.touched = true;
                    p.error = None;
                    p.active = (p.active + 1).min(n.saturating_sub(1));
                }
                tx.instant();
            }
            Some("apply") => {
                let Some(id) = p.target.clone() else {
                    p.error = Some(format!("No session selected: {} only creates the {}", self.keys.label(Scope::Picker, "create"), kind.noun()));
                    tx.instant();
                    return true;
                };
                let cur = p.current().cloned().filter(|t| !p.inherited.contains(t));
                if !p.touched {
                    match cur {
                        Some(tag) => p.mark(&tag, true),
                        None if !p.edit.text.trim().is_empty() => {
                            p.error = Some(format!("No {} “{}”: {} creates it", kind.noun(), p.edit.text.trim(), self.keys.label(Scope::Picker, "create")));
                            tx.instant();
                            return true;
                        }
                        None => {}
                    }
                }
                let marked = p.marked.clone();
                self.apply_tags(kind, &id, marked);
                self.close_tag_picker(tx);
            }
            Some("delete") => self.delete_highlighted(tx),
            _ => return false,
        }
        true
    }
}

fn row_el(s: &App, f: &Picker, p: &Pal, at: usize, i: usize, query: &str) -> El {
    let tag = &f.rows[i];
    let shown = f.kind.shown(tag).to_owned();
    let on = at == f.active();
    let marked = f.marked.contains(tag);
    let inherited = !marked && f.inherited.contains(tag);
    let mut title = text(shown.clone()).font(LABEL).color(if on { p.text } else { p.muted }).max_lines(1);
    let hl: Vec<ColorSpan> = SearchArena::highlights(&shown, query).into_iter().map(|rg| ColorSpan::new(rg.start as u32, rg.end as u32, p.accent)).collect();
    if !hl.is_empty() {
        title = title.color_spans_shared(Rc::from(hl));
    }
    let detail = if inherited {
        "inherited".to_owned()
    } else {
        match s.tags.uses(tag) {
            0 => String::new(),
            n => n.to_string(),
        }
    };
    let pick = tag.clone();
    row()
        .key(format!("tags-row-{i}"))
        .role("option")
        .label(shown)
        .checked(marked || inherited)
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
            if let Some(f) = &mut s.tag_picker
                && let Some(pos) = f.shown().iter().position(|&j| f.rows[j] == pick)
            {
                f.active = pos;
            }
            tx.focus("tags-query", tx.focus_visible());
            tx.instant();
        })
        .child(el().w(3.0).h(ROW_H - 10.0).radius(2.0).fill(if on { p.accent } else { p.bg_base }))
        .child(text(if marked || inherited { "▍" } else { " " }).font(LABEL).color(if inherited { p.faint } else { p.accent }).w(8.0))
        .child(title.shrink().min_w(0.0))
        .child(el().grow(1.0))
        .child(text(detail).font(LABEL).color(p.faint).max_lines(1))
}

pub fn overlays(s: &App, p: &Pal, cx: &Cx<App>) -> Vec<El> {
    let Some(f) = &s.tag_picker else { return Vec::new() };
    let [_, win_h] = opencode_ui::widgets::dialog_window(cx, s.cfg.zoom);
    let h = (win_h * 0.6).max(280.0);
    let query = f.edit.text.trim().to_owned();
    let title = f.target.as_deref().map(|id| s.session(id).map(|i| i.title.to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| "Untitled".into()));
    let label = match (f.kind, title) {
        (Kind::Tags, Some(t)) => format!("Tag “{t}”"),
        (Kind::Tags, None) => "Tags".to_owned(),
        (Kind::Workspaces, Some(t)) => format!("Workspace for “{t}”"),
        (Kind::Workspaces, None) => "Workspaces".to_owned(),
    };
    let k = |id| s.keys.label(Scope::Picker, id);
    let (create, delete, close) = (k("create"), k("delete"), s.keys.label(Scope::Dialog, "close"));
    let hints = match (f.kind, f.target.is_some()) {
        (Kind::Tags, true) => format!("{} mark · {} apply · {create} create + apply · {delete} ×2 delete · {close}", k("mark"), k("apply")),
        (Kind::Workspaces, true) => format!("{} move here · {create} create + move · {delete} ×2 delete · {close}", k("apply")),
        (_, false) => format!("{create} create · {delete} ×2 delete · {close}"),
    };
    let placeholder = match f.kind {
        Kind::Tags => "Search, or type a new tag / key=value",
        Kind::Workspaces => "name",
    };
    let field = opencode_ui::popover::search_field(p, "tags-query", &f.edit, placeholder)
        .on_edit(|s: &mut App| &mut s.tag_picker.as_mut().expect("tag picker").edit)
        .on_input_key(|s: &mut App, ev, tx| s.tag_key(ev, tx));
    let shown = f.shown();
    let mut head = row()
        .key("tags-head")
        .w_full()
        .gap(10.0)
        .center_y()
        .child(text(label).font(opencode_ui::dialog::TITLE).color(p.text).max_lines(1).shrink().min_w(0.0))
        .child(text("❯").font(LABEL).color(p.accent));
    if f.kind == Kind::Workspaces {
        head = head.child(text(format!("{WORKSPACE}=")).font(opencode_ui::style::CODE).color(p.faint));
    }
    let head = head
        .child(el().grow(1.0).shrink().min_w(0.0).child(field))
        .child(text(format!("{}/{}", shown.len(), f.rows.len())).font(LABEL).color(p.faint));
    let mut items: Vec<El> = shown.iter().enumerate().map(|(at, &i)| row_el(s, f, p, at, i, &query)).collect();
    let exact = f.rows.iter().any(|r| f.kind.shown(r) == query);
    if !query.is_empty() && !exact {
        let tag = f.kind.tag_for(&query);
        let msg = match validate(&tag) {
            Ok(_) if f.kind == Kind::Tags && key(&tag) == WORKSPACE => format!("Workspaces live in {}", s.keys.leader("workspace")),
            Ok(_) => format!("{} creates {} “{}”", k("create"), f.kind.noun(), f.kind.shown(&tag)),
            Err(e) => e,
        };
        items.push(text(msg).key("tags-create-hint").font(LABEL).color(p.faint).px(10.0).h(ROW_H));
    } else if items.is_empty() {
        items.push(text(format!("No {}s yet: type one and press {}", f.kind.noun(), k("create"))).key("tags-empty").font(LABEL).color(p.faint).px(10.0).h(ROW_H));
    }
    let list = col().key("tags-list").w_full().grow(1.0).gap(1.0).min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).children(items);
    let mut card = col().key("tags-body").w(560.0).h(h).px(12.0).py(10.0).gap(8.0).child(head);
    if let Some(e) = &f.error {
        card = card.child(text(e.clone()).key("tags-error").font(LABEL).color(p.danger).wrap());
    }
    let card = card.child(list).child(row().key("tags-hints").w_full().child(el().grow(1.0)).child(text(hints).font(LABEL).color(p.faint)));
    ui::dialog("tags", p, card, Some(96.0), App::close_tag_picker)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_is_reserved_and_not_in_manual_tag_picker() {
        assert_eq!(validate(VOICE), Err(format!("{VOICE} is reserved")));
        assert_eq!(validate("voice=custom"), Err(format!("{VOICE} is reserved")));
        assert!(!Kind::Tags.owns(VOICE));
        assert!(!Kind::Workspaces.owns(VOICE));
        assert!(Kind::Tags.owns("spike"));
    }

    #[test]
    fn voice_tag_survives_manual_tag_edits() {
        let mut tags = Tags::default();
        tags.put("ses_voice", VOICE.to_owned());
        let marked = vec!["spike".to_owned()];
        let mut next: Vec<String> = tags.of("ses_voice").iter().filter(|t| !Kind::Tags.owns(t)).cloned().collect();
        next.extend(marked);
        tags.set("ses_voice", next);
        assert_eq!(tags.of("ses_voice"), &[VOICE.to_owned(), "spike".to_owned()]);
    }
}
