use std::cell::RefCell;
use std::rc::Rc;

use opencode_search::SearchArena;
use opencode_ui::widgets::LABEL;
use rune::{ColorSpan, Cursor, Cx, El, KeyEvent, TextEdit, Tx, col, el, row, text};
use session_view::palette::Pal;

use crate::app::{App, short_dir};
use crate::keymap::Scope;
use crate::tmt::TaskContext;
use crate::ui;

const ROW_H: f32 = 28.0;

pub struct TaskPicker {
    pub target: Option<String>,
    pub edit: TextEdit,
    rows: Vec<TaskContext>,
    arena: SearchArena,
    cache: RefCell<Option<(String, Vec<usize>)>>,
    seen: String,
    active: usize,
    error: Option<String>,
    back: Option<String>,
}

fn search_text(task: &TaskContext) -> String {
    format!("{} {} {}", task.topic, task.base, task.branch)
}

impl TaskPicker {
    fn set_rows(&mut self, rows: Vec<TaskContext>) {
        let keys: Vec<String> = rows.iter().map(search_text).collect();
        let mut arena = SearchArena::default();
        for key in &keys {
            arena.push(key);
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

    fn current(&self) -> Option<&TaskContext> {
        self.shown().get(self.active()).and_then(|&i| self.rows.get(i))
    }
}

impl App {
    pub fn task_target(&self) -> Option<String> {
        self.active
            .clone()
            .filter(|id| self.session(id).is_some())
            .or_else(|| self.tag_target())
    }

    pub fn open_task_picker(&mut self, tx: &mut Tx) {
        let target = self.task_target();
        let current = target.as_deref().and_then(|id| self.tags.task(id)).map(str::to_owned);
        let rows = crate::tmt::list_tasks();
        let active = current.and_then(|dir| rows.iter().position(|t| t.dir == dir)).unwrap_or(0);
        let mut edit = TextEdit::new("");
        edit.focused = true;
        let mut picker = TaskPicker {
            target,
            edit,
            rows: Vec::new(),
            arena: SearchArena::default(),
            cache: RefCell::new(None),
            seen: String::new(),
            active: 0,
            error: None,
            back: self.nav.take(),
        };
        picker.set_rows(rows);
        picker.active = active.min(picker.rows.len().saturating_sub(1));
        self.task_picker = Some(picker);
        self.edit.focused = false;
        tx.focus("task-query", tx.focus_visible());
        tx.animated();
    }

    pub fn close_task_picker(&mut self, tx: &mut Tx) {
        let back = self.task_picker.take().and_then(|p| p.back);
        let items = self.nav_items();
        match back {
            Some(item) => {
                self.nav = if items.contains(&item) { Some(item) } else { self.current_item() };
                tx.focus("sidebar", tx.focus_visible());
            }
            None => {
                self.edit.focused = true;
                tx.focus("prompt", tx.focus_visible());
            }
        }
        tx.animated();
    }

    fn apply_task(&mut self, id: &str, task: Option<&TaskContext>) {
        self.tags.set_task(id, task.map(|t| t.dir.clone()));
        self.save_tags();
        *self.plugin_task.borrow_mut() = None;
        let title = self.session(id).map(|i| i.title.to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| "Untitled".into());
        self.status = Some(match task {
            Some(task) => format!("Task for “{title}”: {}", task.topic),
            None => format!("Cleared task for “{title}”"),
        });
    }

    pub fn task_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(p) = &mut self.task_picker else { return false };
        if p.edit.text != p.seen {
            p.seen = p.edit.text.clone();
            p.active = 0;
            p.error = None;
        }
        let n = p.shown().len();
        p.active = p.active();
        if ui::list_key(&self.keys, ev, &mut p.active, n) {
            tx.instant();
            return true;
        }
        let action = if self.keys.hit(Scope::Dialog, "close", ev) { Some("close") } else { self.keys.find(Scope::Picker, ev) };
        match action {
            Some("close") => self.close_task_picker(tx),
            Some("apply") => {
                let Some(id) = p.target.clone() else {
                    p.error = Some("No session selected: open or select one first".into());
                    tx.instant();
                    return true;
                };
                let Some(task) = p.current().cloned() else {
                    p.error = Some("No TMT tasks found".into());
                    tx.instant();
                    return true;
                };
                self.apply_task(&id, Some(&task));
                self.close_task_picker(tx);
            }
            Some("delete") => {
                let Some(id) = p.target.clone() else {
                    p.error = Some("No session selected: open or select one first".into());
                    tx.instant();
                    return true;
                };
                self.apply_task(&id, None);
                self.close_task_picker(tx);
            }
            _ => return false,
        }
        true
    }
}

fn row_el(s: &App, f: &TaskPicker, p: &Pal, at: usize, i: usize, query: &str) -> El {
    let task = &f.rows[i];
    let on = at == f.active();
    let current = f.target.as_deref().and_then(|id| s.tags.task(id)) == Some(task.dir.as_str());
    let mut title = text(task.topic.clone()).font(LABEL).color(if on { p.text } else { p.muted }).max_lines(1);
    let hl: Vec<ColorSpan> = SearchArena::highlights(&task.topic, query).into_iter().map(|rg| ColorSpan::new(rg.start as u32, rg.end as u32, p.accent)).collect();
    if !hl.is_empty() {
        title = title.color_spans_shared(Rc::from(hl));
    }
    let detail = match (task.branch.is_empty(), task.base.is_empty()) {
        (true, true) => String::new(),
        (true, false) => short_dir(&task.base),
        (false, true) => task.branch.clone(),
        (false, false) => format!("{} · {}", short_dir(&task.base), task.branch),
    };
    let pick = task.dir.clone();
    row()
        .key(format!("task-row-{i}"))
        .role("option")
        .label(task.topic.clone())
        .checked(current)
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
            if let Some(f) = &mut s.task_picker
                && let Some(pos) = f.shown().iter().position(|&j| f.rows[j].dir == pick)
            {
                f.active = pos;
            }
            tx.focus("task-query", tx.focus_visible());
            tx.instant();
        })
        .child(el().w(3.0).h(ROW_H - 10.0).radius(2.0).fill(if on { p.accent } else { p.bg_base }))
        .child(text(if current { "▍" } else { " " }).font(LABEL).color(p.accent).w(8.0))
        .child(title.shrink().min_w(0.0))
        .child(el().grow(1.0))
        .child(text(detail).font(LABEL).color(p.faint).max_lines(1))
}

pub fn overlays(s: &App, p: &Pal, cx: &Cx<App>) -> Vec<El> {
    let Some(f) = &s.task_picker else { return Vec::new() };
    let [_, win_h] = opencode_ui::widgets::dialog_window(cx, s.cfg.zoom);
    let h = (win_h * 0.6).max(280.0);
    let query = f.edit.text.trim().to_owned();
    let apply = s.keys.label(Scope::Picker, "apply");
    let clear = s.keys.label(Scope::Picker, "delete");
    let close = s.keys.label(Scope::Dialog, "close");
    let hints = format!("{apply} select · {clear} clear · {close} close");
    let field = opencode_ui::popover::search_field(p, "task-query", &f.edit, "Search TMT tasks")
        .on_edit(|s: &mut App| &mut s.task_picker.as_mut().expect("task picker").edit)
        .on_input_key(|s: &mut App, ev, tx| s.task_key(ev, tx));
    let shown = f.shown();
    let head = row()
        .key("task-head")
        .w_full()
        .gap(10.0)
        .center_y()
        .child(el().grow(1.0).shrink().min_w(0.0).child(field))
        .child(text(format!("{}/{}", shown.len(), f.rows.len())).font(LABEL).color(p.faint));
    let mut items: Vec<El> = shown.iter().enumerate().map(|(at, &i)| row_el(s, f, p, at, i, &query)).collect();
    if items.is_empty() {
        items.push(text("No TMT tasks found").key("tasks-empty").font(LABEL).color(p.faint).px(10.0).h(ROW_H));
    }
    let list = col().key("tasks-list").w_full().grow(1.0).gap(1.0).min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).children(items);
    let mut card = col().key("tasks-body").w(620.0).h(h).px(12.0).py(10.0).gap(8.0).child(head);
    if let Some(e) = &f.error {
        card = card.child(text(e.clone()).key("tasks-error").font(LABEL).color(p.danger).wrap());
    }
    let card = card.child(list).child(row().key("tasks-hints").w_full().child(el().grow(1.0)).child(text(hints).font(LABEL).color(p.faint)));
    ui::dialog("task-picker", p, card, Some(96.0), App::close_task_picker)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Scope;

    fn key(name: &str) -> KeyEvent {
        KeyEvent { key: rune::Key::Text(name.into()), mods: Default::default() }
    }

    #[test]
    fn task_picker_binds_shift_g() {
        let (k, errors) = crate::keymap::Keymap::new(&Default::default());
        assert!(errors.is_empty());
        let mut ev = key("G");
        ev.mods.shift = true;
        assert_eq!(k.find(Scope::Leader, &ev), Some("task"));
    }

    #[test]
    fn task_picker_targets_the_active_session() {
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        for (id, title) in [("ses_a", "A"), ("ses_b", "B")] {
            s.sessions.push(opencode_kit::model::parse_session(&serde_json::json!({
                "id": id,
                "title": title,
                "location": { "directory": "/tmp" },
                "time": { "created": 1, "updated": 100 },
            })));
        }
        s.active = Some("ses_a".into());
        s.nav = Some("ses_b".into());
        assert_eq!(s.task_target().as_deref(), Some("ses_a"));
        s.open_session("ses_b", &mut Tx::default());
        assert_eq!(s.nav.as_deref(), Some("ses_b"));
        assert_eq!(s.task_target().as_deref(), Some("ses_b"));
        s.active = None;
        assert_eq!(s.task_target().as_deref(), Some("ses_b"));
    }

    #[test]
    fn applying_task_persists_association() {
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        s.sessions.push(opencode_kit::model::parse_session(&serde_json::json!({
            "id": "ses_a",
            "title": "A",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 100 },
        })));
        s.active = Some("ses_a".into());
        let task = TaskContext {
            dir: "/tmp/tasks/personal/personal-one".into(),
            topic: "personal-one".into(),
            base: "/tmp".into(),
            branch: "u/me/one-1".into(),
            worktrees: Vec::new(),
        };
        s.apply_task("ses_a", Some(&task));
        assert_eq!(s.tags.task("ses_a"), Some(task.dir.as_str()));
        assert!(s.status.as_deref().unwrap().contains("personal-one"));
        s.apply_task("ses_a", None);
        assert_eq!(s.tags.task("ses_a"), None);
        s.tags.set_task("ses_a", Some(task.dir.clone()));
        s.tags.forget("ses_a");
        assert_eq!(s.tags.task("ses_a"), None);
    }
}
