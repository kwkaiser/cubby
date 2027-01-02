use std::collections::BTreeMap;
use std::path::PathBuf;

use rune::{Cx, El, KeyEvent, Tx};
use serde::{Deserialize, Serialize};
use session_view::palette::Pal;

use crate::app::App;
use crate::keymap::Scope;
use crate::picker::{self, FuzzyList};
use crate::ui;

pub const ARCHIVED: &str = "archived";
pub const VOICE: &str = "voice";

#[derive(Default, Serialize, Deserialize)]
pub struct Tags {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_width: Option<f32>,
    #[serde(default)]
    pub defined: Vec<String>,
    #[serde(default)]
    pub rank: BTreeMap<String, i64>,
    #[serde(default)]
    pub sessions: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub synced: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tasks: BTreeMap<String, String>,
    #[serde(skip)]
    pub rev: u64,
}

pub fn key(tag: &str) -> &str {
    tag.split_once('=').map_or(tag, |(k, _)| k)
}

pub fn value(tag: &str) -> Option<&str> {
    tag.split_once('=').map(|(_, v)| v)
}

pub fn structural(tag: &str) -> bool {
    matches!(key(tag), "workspace" | "parent" | "swept")
}

pub fn selectable(tag: &str) -> bool {
    !matches!(key(tag), ARCHIVED | VOICE)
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
    if k == ARCHIVED || k == VOICE {
        return Err(format!("{k} is reserved"));
    }
    Ok(tag.to_owned())
}

pub fn state_path() -> Option<PathBuf> {
    Some(crate::paths::state_dir()?.join("tags.toml"))
}

impl Tags {
    pub fn load() -> Self {
        let mut tags: Self =
            state_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| toml::from_str(&s).ok()).unwrap_or_default();
        tags.sanitize();
        tags
    }

    pub fn sanitize(&mut self) {
        self.defined.retain(|t| !structural(t));
        for list in self.sessions.values_mut() {
            list.retain(|t| !structural(t));
        }
        self.sessions.retain(|_, list| !list.is_empty());
        self.tasks.retain(|_, task| !task.is_empty());
    }

    pub fn save(&self) {
        let Some(path) = state_path() else { return };
        let Ok(body) = toml::to_string_pretty(self) else { return };
        let _ = crate::paths::write_private(&path, &body);
    }

    pub fn of(&self, id: &str) -> &[String] {
        self.sessions.get(id).map_or(&[], Vec::as_slice)
    }

    pub fn get(&self, id: &str, k: &str) -> Option<&str> {
        self.of(id).iter().find(|t| key(t) == k).map(|t| value(t).unwrap_or(""))
    }

    pub fn set(&mut self, id: &str, tags: Vec<String>) {
        if self.of(id).is_empty() {
            self.synced.entry(id.to_owned()).or_default();
        }
        self.replace(id, tags);
    }

    pub fn replace(&mut self, id: &str, tags: Vec<String>) {
        if tags.is_empty() {
            self.sessions.remove(id);
        } else {
            self.sessions.insert(id.to_owned(), tags);
        }
        self.rev = self.rev.wrapping_add(1);
    }

    pub fn task(&self, id: &str) -> Option<&str> {
        self.tasks.get(id).map(String::as_str)
    }

    pub fn set_task(&mut self, id: &str, task: Option<String>) {
        match task {
            Some(task) if !task.is_empty() => {
                self.tasks.insert(id.to_owned(), task);
            }
            _ => {
                self.tasks.remove(id);
            }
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
        self.rev = self.rev.wrapping_add(1);
    }

    pub fn forget(&mut self, id: &str) {
        self.sessions.remove(id);
        self.synced.remove(id);
        self.rank.remove(id);
        self.tasks.remove(id);
        self.rev = self.rev.wrapping_add(1);
    }
}

pub struct Picker {
    pub list: FuzzyList<String>,
    target: Option<String>,
    initial: Vec<String>,
    marked: Vec<String>,
    touched: bool,
    armed: Option<String>,
    error: Option<String>,
    back: Option<String>,
}

impl Picker {
    pub fn query_changed(&mut self) {
        if self.list.typed() {
            self.armed = None;
            self.error = None;
        }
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
        if let Some(id) = &self.nav {
            return Some(id.clone());
        }
        self.active.clone().filter(|id| self.session(id).is_some())
    }

    fn picker_rows(&self, target: Option<&str>) -> Vec<String> {
        let mut rows: Vec<String> = self.tags.defined.iter().filter(|t| selectable(t)).cloned().collect();
        if let Some(id) = target {
            for t in self.tags.of(id) {
                if selectable(t) && !rows.contains(t) {
                    rows.push(t.clone());
                }
            }
        }
        rows
    }

    pub fn open_tag_picker(&mut self, start: &str, tx: &mut Tx) {
        self.modal_vim.remove("tags-query");
        let target = self.tag_target();
        let rows = self.picker_rows(target.as_deref());
        let marked: Vec<String> = match &target {
            Some(id) => self.tags.of(id).iter().filter(|t| selectable(t)).cloned().collect(),
            None => Vec::new(),
        };
        let mut list = FuzzyList::new(start);
        list.set_rows(rows, String::clone);
        let picker = Picker { list, target, initial: marked.clone(), marked, touched: false, armed: None, error: None, back: self.nav.take() };
        self.tag_picker = Some(picker);
        tx.focus("tags-query", tx.focus_visible());
        tx.animated();
    }

    pub fn close_tag_picker(&mut self, tx: &mut Tx) {
        let back = self.tag_picker.take().and_then(|p| p.back);
        if !self.return_to_nav(back, tx) {
            self.focus_prompt(tx);
        }
        tx.animated();
    }

    fn apply_tags(&mut self, id: &str, marked: Vec<String>) {
        let initial = self.tag_picker.as_ref().map(|p| p.initial.clone()).unwrap_or_default();
        for t in &marked {
            self.tags.define(t);
        }
        self.tags.set(id, crate::tag_sync::merge(Some(&initial), &marked, Some(self.tags.of(id))));
        self.auto_tags.settle(id);
        self.save_tags();
    }

    fn create_from_query(&mut self, tx: &mut Tx) {
        let Some(p) = &mut self.tag_picker else { return };
        let tag = match validate(&p.list.edit.text) {
            Ok(tag) => tag,
            Err(e) => {
                p.error = Some(e);
                tx.instant();
                return;
            }
        };
        self.tags.define(&tag);
        self.save_tags();
        let Some(p) = &mut self.tag_picker else { return };
        if let Some(id) = p.target.clone() {
            p.mark(&tag, true);
            let marked = p.marked.clone();
            self.apply_tags(&id, marked);
        }
        self.close_tag_picker(tx);
    }

    fn delete_highlighted(&mut self, tx: &mut Tx) {
        let Some(p) = &mut self.tag_picker else { return };
        let Some(tag) = p.list.current().cloned() else { return };
        if p.armed.as_deref() == Some(tag.as_str()) {
            p.armed = None;
            p.error = None;
            p.marked.retain(|t| *t != tag);
            self.tags.undefine(&tag);
            if self.filter.contains(&tag) {
                self.filter.retain(|t| *t != tag);
            }
            self.save_tags();
            let target = self.tag_picker.as_ref().and_then(|p| p.target.clone());
            let rows = self.picker_rows(target.as_deref());
            if let Some(p) = &mut self.tag_picker {
                p.list.set_rows(rows, String::clone);
            }
        } else {
            let del = self.keys.label(Scope::Picker, "delete");
            p.error = Some(match self.tags.uses(&tag) {
                0 => format!("Press {del} again to delete tag {tag}"),
                1 => format!("Press {del} again to delete tag {tag} from 1 session"),
                n => format!("Press {del} again to delete tag {tag} from {n} sessions"),
            });
            p.armed = Some(tag);
        }
        tx.instant();
    }

    pub fn tag_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(p) = &mut self.tag_picker else { return false };
        p.query_changed();
        if p.list.key(&self.keys, ev) {
            p.armed = None;
            tx.instant();
            return true;
        }
        let action = if self.keys.hit(Scope::Dialog, "close", ev) { Some("close") } else { self.keys.find(Scope::Picker, ev) };
        match action {
            Some("close") => self.close_tag_picker(tx),
            Some("create") => self.create_from_query(tx),
            Some("mark") => {
                let Some(tag) = p.list.current().cloned() else { return true };
                if p.target.is_none() {
                    p.error = Some("No session selected: open or select one first".into());
                } else {
                    let on = !p.marked.contains(&tag);
                    p.mark(&tag, on);
                    p.touched = true;
                    p.error = None;
                    p.list.advance();
                }
                tx.instant();
            }
            Some("apply") => {
                let Some(id) = p.target.clone() else {
                    p.error = Some(format!("No session selected: {} only creates the tag", self.keys.label(Scope::Picker, "create")));
                    tx.instant();
                    return true;
                };
                let cur = p.list.current().cloned();
                if !p.touched {
                    match cur {
                        Some(tag) => p.mark(&tag, true),
                        None if !p.list.query().is_empty() => {
                            p.error = Some(format!("No tag “{}”: {} creates it", p.list.query(), self.keys.label(Scope::Picker, "create")));
                            tx.instant();
                            return true;
                        }
                        None => {}
                    }
                }
                let marked = p.marked.clone();
                self.apply_tags(&id, marked);
                self.close_tag_picker(tx);
            }
            Some("delete") => self.delete_highlighted(tx),
            _ => return false,
        }
        true
    }
}

fn row_el(s: &App, f: &Picker, p: &Pal, at: usize, i: usize) -> El {
    let tag = &f.list.rows()[i];
    let detail = match s.tags.uses(tag) {
        0 => String::new(),
        n => n.to_string(),
    };
    let row = picker::Row { key: format!("tags-row-{i}"), label: tag, detail, active: at == f.list.active(), checked: f.marked.contains(tag) };
    let pick = tag.clone();
    picker::row_el(p, row, f.list.query()).on_press(move |s: &mut App, tx: &mut Tx| {
        if let Some(f) = &mut s.tag_picker {
            f.list.select(|tag| *tag == pick);
        }
        tx.focus("tags-query", tx.focus_visible());
        tx.instant();
    })
}

pub fn overlays(s: &App, p: &Pal, cx: &Cx<App>) -> Vec<El> {
    let Some(f) = &s.tag_picker else { return Vec::new() };
    let k = |id| s.keys.label(Scope::Picker, id);
    let (create, delete, close) = (k("create"), k("delete"), s.keys.label(Scope::Dialog, "close"));
    let hints = if f.target.is_some() {
        format!("{} mark · {} apply · {create} create + apply · {delete} ×2 delete · {close}", k("mark"), k("apply"))
    } else {
        format!("{create} create · {delete} ×2 delete · {close}")
    };
    let field = opencode_ui::popover::search_field(p, "tags-query", &f.list.edit, "Search, or type a new tag / key=value")
        .on_edit(|s: &mut App| &mut s.tag_picker.as_mut().expect("tag picker").list.edit)
        .on_input_key(|s: &mut App, ev, tx| s.tag_key(ev, tx));
    let shown = f.list.shown();
    let query = f.list.query();
    let mut items: Vec<El> = shown.iter().enumerate().map(|(at, &i)| row_el(s, f, p, at, i)).collect();
    if !query.is_empty() && !f.list.rows().iter().any(|tag| tag == query) {
        let msg = match validate(query) {
            Ok(tag) => format!("{create} creates tag “{tag}”"),
            Err(e) => e,
        };
        items.push(picker::hint_row(p, "tags-create-hint", msg));
    } else if items.is_empty() {
        items.push(picker::hint_row(p, "tags-empty", format!("No tags yet: type one and press {create}")));
    }
    let card = picker::Card {
        name: "tags",
        width: 560.0,
        field,
        count: format!("{}/{}", shown.len(), f.list.rows().len()),
        error: f.error.clone(),
        items,
        hints,
    };
    ui::dialog("tags", p, picker::card(s, p, cx, card), Some(96.0), App::close_tag_picker)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_is_reserved_and_not_in_manual_tag_picker() {
        assert_eq!(validate(VOICE), Err(format!("{VOICE} is reserved")));
        assert_eq!(validate("voice=custom"), Err(format!("{VOICE} is reserved")));
        assert!(!selectable(VOICE));
        assert!(selectable("spike"));
    }

    #[test]
    fn voice_tag_survives_manual_tag_edits() {
        let mut tags = Tags::default();
        tags.put("ses_voice", VOICE.to_owned());
        let marked = vec!["spike".to_owned()];
        let mut next: Vec<String> = tags.of("ses_voice").iter().filter(|t| !selectable(t)).cloned().collect();
        next.extend(marked);
        tags.set("ses_voice", next);
        assert_eq!(tags.of("ses_voice"), &[VOICE.to_owned(), "spike".to_owned()]);
    }

    #[test]
    fn applying_the_picker_keeps_tags_added_while_it_was_open() {
        let mut s = crate::testing::app_with(&["ses_a"]);
        s.active = Some("ses_a".into());
        for tag in ["voice", "spike", "prio=low"] {
            s.tags.put("ses_a", tag.into());
        }
        s.open_tag_picker("", &mut Tx::default());
        s.tags.put("ses_a", "tool".into());
        let marked = vec!["prio=high".to_owned()];
        s.apply_tags("ses_a", marked);
        assert_eq!(s.tags.of("ses_a"), ["voice", "tool", "prio=high"].map(str::to_owned));
    }

    #[test]
    fn legacy_structural_tags_are_dropped() {
        let mut tags: Tags = toml::from_str(
            r#"
            current = "/tmp/project"
            defined = ["workspace=old", "parent=ses_x", "swept=old", "spike", "prio=high"]
            folded = ["old"]
            open = ["ses_x"]
            [sessions]
            ses_a = ["workspace=old", "parent=ses_b", "swept=old", "spike"]
            ses_b = ["workspace=old"]
            "#,
        )
        .expect("legacy tags");
        tags.sanitize();
        assert_eq!(tags.defined, vec!["spike".to_owned(), "prio=high".to_owned()]);
        assert_eq!(tags.of("ses_a"), &["spike".to_owned()]);
        assert!(tags.of("ses_b").is_empty());
        assert!(!tags.sessions.contains_key("ses_b"));
        assert_eq!(tags.current.as_deref(), Some("/tmp/project"));
    }
}
