use rune::{Cx, El, KeyEvent, Tx};
use session_view::palette::Pal;

use crate::app::{App, short_dir};
use crate::keymap::Scope;
use crate::picker::{self, FuzzyList};
use crate::tmt::TaskContext;
use crate::ui;

pub struct TaskPicker {
    pub list: FuzzyList<TaskContext>,
    target: Option<String>,
    error: Option<String>,
    back: Option<String>,
}

impl TaskPicker {
    pub fn query_changed(&mut self) {
        if self.list.typed() {
            self.error = None;
        }
    }
}

fn search_text(task: &TaskContext) -> String {
    format!("{} {} {}", task.topic, task.base, task.branch)
}

impl App {
    pub fn task_target(&self) -> Option<String> {
        self.active
            .clone()
            .filter(|id| self.session(id).is_some())
            .or_else(|| self.tag_target())
    }

    pub fn open_task_picker(&mut self, tx: &mut Tx) {
        self.modal_vim.remove("task-query");
        let target = self.task_target();
        let current = target.as_deref().and_then(|id| self.tags.task(id)).map(str::to_owned);
        let rows = crate::tmt::list_tasks();
        let active = current.and_then(|dir| rows.iter().position(|t| t.dir == dir)).unwrap_or(0);
        let mut list = FuzzyList::new("");
        list.set_rows(rows, search_text);
        list.active = active;
        self.task_picker = Some(TaskPicker { list, target, error: None, back: self.nav.take() });
        self.edit.focused = false;
        tx.focus("task-query", tx.focus_visible());
        tx.animated();
    }

    pub fn close_task_picker(&mut self, tx: &mut Tx) {
        let back = self.task_picker.take().and_then(|p| p.back);
        if !self.return_to_nav(back, tx) {
            self.focus_prompt(tx);
        }
        tx.animated();
    }

    fn apply_task(&mut self, id: &str, task: Option<&TaskContext>) {
        self.tags.set_task(id, task.map(|t| t.dir.clone()));
        self.save_tags();
        *self.task_cache.borrow_mut() = None;
    }

    pub fn task_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(p) = &mut self.task_picker else { return false };
        p.query_changed();
        if p.list.key(&self.keys, ev) {
            tx.instant();
            return true;
        }
        let action = if self.keys.hit(Scope::Dialog, "close", ev) { Some("close") } else { self.keys.find(Scope::Picker, ev) };
        match action {
            Some("close") => self.close_task_picker(tx),
            Some("apply" | "delete") => {
                let Some(id) = p.target.clone() else {
                    p.error = Some("No session selected: open or select one first".into());
                    tx.instant();
                    return true;
                };
                let task = if action == Some("apply") {
                    let Some(task) = p.list.current().cloned() else {
                        p.error = Some("No TMT tasks found".into());
                        tx.instant();
                        return true;
                    };
                    Some(task)
                } else {
                    None
                };
                self.apply_task(&id, task.as_ref());
                self.close_task_picker(tx);
            }
            _ => return false,
        }
        true
    }
}

fn row_el(s: &App, f: &TaskPicker, p: &Pal, at: usize, i: usize) -> El {
    let task = &f.list.rows()[i];
    let detail = match (task.branch.is_empty(), task.base.is_empty()) {
        (true, true) => String::new(),
        (true, false) => short_dir(&task.base),
        (false, true) => task.branch.clone(),
        (false, false) => format!("{} · {}", short_dir(&task.base), task.branch),
    };
    let current = f.target.as_deref().and_then(|id| s.tags.task(id)) == Some(task.dir.as_str());
    let row = picker::Row { key: format!("task-row-{i}"), label: &task.topic, detail, active: at == f.list.active(), checked: current };
    let pick = task.dir.clone();
    picker::row_el(p, row, f.list.query()).on_press(move |s: &mut App, tx: &mut Tx| {
        if let Some(f) = &mut s.task_picker {
            f.list.select(|task| task.dir == pick);
        }
        tx.focus("task-query", tx.focus_visible());
        tx.instant();
    })
}

pub fn overlays(s: &App, p: &Pal, cx: &Cx<App>) -> Vec<El> {
    let Some(f) = &s.task_picker else { return Vec::new() };
    let apply = s.keys.label(Scope::Picker, "apply");
    let clear = s.keys.label(Scope::Picker, "delete");
    let close = s.keys.label(Scope::Dialog, "close");
    let field = opencode_ui::popover::search_field(p, "task-query", &f.list.edit, "Search TMT tasks")
        .on_edit(|s: &mut App| &mut s.task_picker.as_mut().expect("task picker").list.edit)
        .on_input_key(|s: &mut App, ev, tx| s.task_key(ev, tx));
    let shown = f.list.shown();
    let mut items: Vec<El> = shown.iter().enumerate().map(|(at, &i)| row_el(s, f, p, at, i)).collect();
    if items.is_empty() {
        items.push(picker::hint_row(p, "tasks-empty", "No TMT tasks found".into()));
    }
    let card = picker::Card {
        name: "tasks",
        width: 620.0,
        field,
        count: format!("{}/{}", shown.len(), f.list.rows().len()),
        error: f.error.clone(),
        items,
        hints: format!("{apply} select · {clear} clear · {close} close"),
    };
    ui::dialog("task-picker", p, picker::card(s, p, cx, card), Some(96.0), App::close_task_picker)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::session;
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
        let mut s = crate::testing::app();
        for (id, title) in [("ses_a", "A"), ("ses_b", "B")] {
            s.sessions.push(session(id, title, "/tmp", 100));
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
        let mut s = crate::testing::app();
        s.sessions.push(session("ses_a", "A", "/tmp", 100));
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
        s.apply_task("ses_a", None);
        assert_eq!(s.tags.task("ses_a"), None);
        s.tags.set_task("ses_a", Some(task.dir.clone()));
        s.tags.forget("ses_a");
        assert_eq!(s.tags.task("ses_a"), None);
    }
}
