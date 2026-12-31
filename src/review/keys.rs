use rune::{Key, KeyEvent, Tx};

use super::{Focus, Pending, Review};
use crate::app::App;
use crate::keys::KeyPress;
use crate::vim::{Mode as VimMode, Outcome};

const HELP: &str = "Tab/S-Tab next/previous file · C-w h/l or Space b switch pane · files: j/k gg/G C-d/u, h/l collapse/expand, Enter open · diff: j/k gg/G v c add/edit d gd []c · r or Space r: c/d/C/r/l/h/o/i · q abort · Q submit";
const PAGE: isize = 10;

enum Action {
    Ignored,
    Done,
    Flush,
    Submit,
    Abort,
    Refresh,
    Definition,
}

impl Review {
    fn wait(&mut self, pending: Pending) -> Action {
        self.pending = pending;
        Action::Done
    }

    fn step(&mut self, delta: isize) {
        match self.focus {
            Focus::Files => self.move_file_cursor(delta),
            Focus::Diff => self.move_line(delta),
        }
    }

    fn jump(&mut self, delta: isize) {
        if self.focus == Focus::Diff {
            self.jump_history(delta);
        }
    }

    fn after_pending(&mut self, pending: Pending, key: &str) -> Action {
        let diff = self.focus == Focus::Diff;
        match (pending, key) {
            (Pending::Window, "h" | "H" | "ArrowLeft") => self.set_focus(Focus::Files),
            (Pending::Window, "l" | "L" | "ArrowRight") => self.set_focus(Focus::Diff),
            (Pending::Window, "w" | "W") | (Pending::Leader, "b" | "B") => self.toggle_focus(),
            (Pending::Leader, "r" | "R") => self.pending = Pending::Review,
            (Pending::Go, "g" | "G") if diff => self.first_line(),
            (Pending::Go, "g" | "G") => self.file_cursor = 0,
            (Pending::Go, "d" | "D") if diff => return Action::Definition,
            (Pending::Hunk(delta), "c" | "C") if diff => self.next_hunk(delta),
            (Pending::Review, "C") => return Action::Flush,
            (Pending::Review, "c") => self.edit_or_create(),
            (Pending::Review, "d") => self.delete_at_cursor(),
            (Pending::Review, "r" | "R") => return Action::Refresh,
            (Pending::Review, "l" | "L") => self.split = !self.split,
            (Pending::Review, "h" | "H") => self.highlight = !self.highlight,
            (Pending::Review, "o" | "O") => self.jump(-1),
            (Pending::Review, "i" | "I") => self.jump(1),
            _ => {}
        }
        Action::Done
    }

    fn escape(&mut self) -> Action {
        if self.visual.is_none() && self.message.is_empty() && self.focus == Focus::Diff {
            return Action::Ignored;
        }
        self.visual = None;
        self.message.clear();
        self.focus = Focus::Diff;
        Action::Done
    }

    fn press(&mut self, press: &KeyPress) -> Action {
        let shifted = press.shift && press.key.len() == 1;
        let key = if shifted { press.key.to_uppercase() } else { press.key.clone() };
        let key = key.as_str();
        if self.editing.is_some() {
            if key != "Escape" {
                return Action::Ignored;
            }
            self.close_editor();
            return Action::Done;
        }
        if key == "Tab" {
            self.pending = Pending::None;
            self.cycle_file(if press.shift { -1 } else { 1 });
            return Action::Done;
        }
        if press.ctrl && key == "w" && self.pending != Pending::Window {
            return self.wait(Pending::Window);
        }
        let pending = std::mem::take(&mut self.pending);
        if pending != Pending::None {
            return self.after_pending(pending, key);
        }
        match key {
            "d" if press.ctrl => self.step(PAGE),
            "u" if press.ctrl => self.step(-PAGE),
            "o" if press.ctrl => self.jump(-1),
            "i" if press.alt => self.jump(1),
            _ if press.ctrl || press.alt || press.meta => return Action::Ignored,
            "?" => self.message = HELP.into(),
            "Escape" => return self.escape(),
            "Q" => return Action::Submit,
            "q" => return Action::Abort,
            "R" => return Action::Refresh,
            "r" => return self.wait(Pending::Review),
            " " | "Space" => return self.wait(Pending::Leader),
            "g" => return self.wait(Pending::Go),
            "j" => self.step(1),
            "k" => self.step(-1),
            "J" => self.step(PAGE),
            "K" => self.step(-PAGE),
            "ArrowDown" => self.step(if press.shift { PAGE } else { 1 }),
            "ArrowUp" => self.step(if press.shift { -PAGE } else { -1 }),
            _ if self.focus == Focus::Files => return self.files_key(key),
            _ => return self.diff_key(key),
        }
        Action::Done
    }

    fn files_key(&mut self, key: &str) -> Action {
        match key {
            "G" => self.last_file_row(),
            "Enter" => self.open_at_cursor(),
            "h" | "ArrowLeft" => self.collapse_at_cursor(),
            "l" | "ArrowRight" => self.expand_at_cursor(),
            _ => return Action::Ignored,
        }
        Action::Done
    }

    fn diff_key(&mut self, key: &str) -> Action {
        match key {
            "G" => self.last_line(),
            "[" => return self.wait(Pending::Hunk(-1)),
            "]" => return self.wait(Pending::Hunk(1)),
            "h" | "ArrowLeft" => self.set_col(self.col.saturating_sub(1)),
            "l" | "ArrowRight" => self.set_col(self.col + 1),
            "w" => self.next_word(),
            "b" => self.prev_word(),
            "0" => self.set_col(0),
            "^" => self.first_non_blank(),
            "$" => self.set_col(usize::MAX),
            "v" | "V" => self.toggle_visual(),
            "C" => return Action::Flush,
            "c" => self.edit_or_create(),
            "d" => self.delete_at_cursor(),
            _ => return Action::Ignored,
        }
        Action::Done
    }
}

pub fn key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(press) = KeyPress::of(ev) else { return false };
    let before = s.review.cursor();
    let action = s.review.press(&press);
    match action {
        Action::Ignored => return false,
        Action::Done => {}
        Action::Flush | Action::Submit => {
            if let Some(text) = s.review.flush() {
                tx.copy(text);
                if matches!(action, Action::Submit) {
                    s.close_panel(tx);
                }
            }
        }
        Action::Abort => {
            s.review.abort();
            s.close_panel(tx);
        }
        Action::Refresh => {
            s.review.refresh();
            *s.task_cache.borrow_mut() = None;
        }
        Action::Definition => s.review.find_definition(s.waker.clone()),
    }
    if s.review.cursor() != before {
        s.review.reveal_cursor(tx);
    }
    tx.instant();
    true
}

pub fn field_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if matches!(ev.key, Key::Modifier { .. }) {
        return false;
    }
    let r = &mut s.review;
    let inserting = r.vim.mode() == VimMode::Insert;
    let Some(press) = KeyPress::of(ev) else { return !inserting };
    let command = press.meta || press.ctrl;
    let outcome = match press.key.as_str() {
        "Enter" if command && !press.shift && !press.alt => Outcome::Commit,
        "Escape" if !command && !press.alt => r.vim.key(&mut r.field, "Escape", false),
        "Tab" if !command && !press.alt => Outcome::Handled,
        _ if inserting => return false,
        "r" if press.ctrl => r.vim.key(&mut r.field, "r", true),
        _ if command || press.alt => Outcome::Handled,
        key => r.vim.key(&mut r.field, key, false),
    };
    match outcome {
        Outcome::Commit => r.commit_editor(),
        Outcome::Cancel => r.close_editor(),
        Outcome::Handled | Outcome::Ignored => {}
    }
    tx.instant();
    true
}
