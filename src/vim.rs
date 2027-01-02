mod motions;

use std::collections::{HashMap, HashSet};

use rune::{KeyEvent, TextEdit, Tx};
use serde_json::Value;

use crate::app::App;
use crate::keys::KeyPress;
use motions::{clamp, find_char, first_non_blank, inner_word, last_char, line_end, line_start, next_word, prev_word, vertical, word_end};

const UNDO_MAX: usize = 200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Insert,
    Normal,
    Visual,
    VisualLine,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Insert => "INSERT",
            Mode::Normal => "NORMAL",
            Mode::Visual => "VISUAL",
            Mode::VisualLine => "V-LINE",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Delete,
    Change,
    Yank,
}

impl Op {
    fn parse(c: char) -> Option<Self> {
        match c {
            'd' => Some(Op::Delete),
            'c' => Some(Op::Change),
            'y' => Some(Op::Yank),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
enum Pending {
    Find { forward: bool, till: bool },
    Replace,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    Exclusive,
    Inclusive,
    Line,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Ignored,
    Handled,
    Commit,
    Cancel,
}

struct Snapshot {
    text: Vec<char>,
    cursor: usize,
}

#[derive(Default)]
pub struct Vim {
    mode: Mode,
    cursor: usize,
    anchor: usize,
    count: String,
    op: Option<Op>,
    op_count: Option<usize>,
    object: Option<bool>,
    pending: Option<Pending>,
    g: bool,
    register: (Vec<char>, bool),
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    base: Option<Snapshot>,
}

fn chars_before(text: &str, byte: usize) -> usize {
    text.get(..byte).unwrap_or(text).chars().count()
}

fn byte_at(text: &str, chars: usize) -> usize {
    text.char_indices().nth(chars).map_or(text.len(), |(i, _)| i)
}

impl Vim {
    pub fn mode(&self) -> Mode {
        self.mode
    }

    fn starting(start_in_normal: bool) -> Self {
        let mode = if start_in_normal { Mode::Normal } else { Mode::Insert };
        Vim { mode, ..Vim::default() }
    }

    pub fn editing(text: &str) -> Self {
        let text: Vec<char> = text.chars().collect();
        let cursor = text.len();
        Vim { cursor, base: Some(Snapshot { text, cursor }), ..Vim::default() }
    }

    pub fn key(&mut self, edit: &mut TextEdit, key: &str, redo: bool) -> Outcome {
        let mut t: Vec<char> = edit.text.chars().collect();
        let (anchor, focus) = (chars_before(&edit.text, edit.anchor), chars_before(&edit.text, edit.focus));
        let outcome = match self.mode {
            Mode::Insert if key == "Escape" => {
                self.leave_insert(&t, focus);
                Outcome::Handled
            }
            Mode::Insert => return Outcome::Ignored,
            Mode::Normal => {
                if anchor.min(focus) != self.cursor || self.cursor > t.len() {
                    self.cursor = clamp(&t, anchor.min(focus));
                }
                if redo {
                    self.redo(&mut t);
                    Outcome::Handled
                } else {
                    self.normal(&mut t, key)
                }
            }
            Mode::Visual | Mode::VisualLine if redo => Outcome::Ignored,
            Mode::Visual | Mode::VisualLine => self.visual(&mut t, key),
        };
        let next: String = t.iter().collect();
        if next != edit.text {
            let focused = edit.focused;
            *edit = TextEdit::new(&next);
            edit.focused = focused;
        }
        let (a, b) = self.selection(&t);
        edit.set_selection(byte_at(&edit.text, a), byte_at(&edit.text, b));
        outcome
    }

    fn selection(&self, t: &[char]) -> (usize, usize) {
        match self.mode {
            Mode::Insert => (self.cursor, self.cursor),
            Mode::Normal => (self.cursor, self.cursor + usize::from(self.on_char(t))),
            Mode::Visual | Mode::VisualLine => self.visual_range(t),
        }
    }

    fn visual_range(&self, t: &[char]) -> (usize, usize) {
        let (a, b) = (self.anchor.min(self.cursor), self.anchor.max(self.cursor));
        if self.mode == Mode::VisualLine {
            (line_start(t, a), (line_end(t, b) + 1).min(t.len()))
        } else {
            (a.min(t.len()), (b + 1).min(t.len()))
        }
    }

    fn on_char(&self, t: &[char]) -> bool {
        t.get(self.cursor).is_some_and(|c| *c != '\n')
    }

    fn reset_command(&mut self) {
        self.count.clear();
        self.op = None;
        self.op_count = None;
        self.object = None;
        self.pending = None;
        self.g = false;
    }

    fn leave_insert(&mut self, t: &[char], focus: usize) {
        if let Some(base) = self.base.take()
            && base.text != t
        {
            self.push_undo(base);
        }
        self.cursor = clamp(t, focus.saturating_sub(1).max(line_start(t, focus)));
        self.mode = Mode::Normal;
        self.reset_command();
    }

    fn enter_insert(&mut self, t: &[char], at: usize) {
        self.cursor = at.min(t.len());
        self.mode = Mode::Insert;
        self.base = Some(Snapshot { text: t.to_vec(), cursor: self.cursor });
        self.reset_command();
    }

    fn push_undo(&mut self, snapshot: Snapshot) {
        self.undo.push(snapshot);
        if self.undo.len() > UNDO_MAX {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn write(&mut self, t: &mut Vec<char>, range: std::ops::Range<usize>, with: &[char]) {
        self.push_undo(Snapshot { text: t.clone(), cursor: self.cursor });
        t.splice(range, with.iter().copied());
    }

    fn undo(&mut self, t: &mut Vec<char>) {
        if let Some(back) = self.undo.pop() {
            let now = std::mem::replace(t, back.text);
            self.redo.push(Snapshot { text: now, cursor: self.cursor });
            self.cursor = clamp(t, back.cursor);
        }
    }

    fn redo(&mut self, t: &mut Vec<char>) {
        if let Some(forward) = self.redo.pop() {
            let now = std::mem::replace(t, forward.text);
            self.undo.push(Snapshot { text: now, cursor: self.cursor });
            self.cursor = clamp(t, forward.cursor);
        }
    }

    fn digit(&mut self, key: &str) -> bool {
        let digit = matches!(key.as_bytes(), [b'1'..=b'9']) || (key == "0" && !self.count.is_empty());
        if digit {
            self.count.push_str(key);
        }
        digit
    }

    fn take_count(&mut self) -> usize {
        let typed: usize = std::mem::take(&mut self.count).parse().unwrap_or(1);
        typed.saturating_mul(self.op_count.take().unwrap_or(1))
    }

    fn motion(&self, t: &[char], key: &str, n: usize) -> Option<(usize, Reach)> {
        let c = self.cursor;
        let repeat = |step: fn(&[char], usize, bool) -> usize, big: bool| (0..n.min(t.len() + 1)).fold(c, |i, _| step(t, i, big));
        let lines = n.min(t.len() + 1) as isize;
        Some(match key {
            "h" | "ArrowLeft" | "Backspace" => (c.saturating_sub(n).max(line_start(t, c)), Reach::Exclusive),
            "l" | "ArrowRight" => (c.saturating_add(n).min(last_char(t, c) + 1), Reach::Exclusive),
            "j" | "ArrowDown" => (vertical(t, c, lines), Reach::Line),
            "k" | "ArrowUp" => (vertical(t, c, -lines), Reach::Line),
            "w" | "W" => (repeat(next_word, key == "W"), Reach::Exclusive),
            "b" | "B" => (repeat(prev_word, key == "B"), Reach::Exclusive),
            "e" | "E" => (repeat(word_end, key == "E"), Reach::Inclusive),
            "0" | "Home" => (line_start(t, c), Reach::Exclusive),
            "^" => (first_non_blank(t, c), Reach::Exclusive),
            "$" | "End" => (last_char(t, c), Reach::Inclusive),
            "G" => (line_start(t, t.len()), Reach::Line),
            _ => return None,
        })
    }

    fn go(&mut self, t: &mut Vec<char>, to: usize, reach: Reach) {
        let Some(op) = self.op.take() else {
            self.cursor = clamp(t, to);
            return;
        };
        let (a, b) = (self.cursor.min(to), self.cursor.max(to));
        match reach {
            Reach::Exclusive => self.operate(t, op, a, b, false),
            Reach::Inclusive => self.operate(t, op, a, b + 1, false),
            Reach::Line => self.operate(t, op, line_start(t, a), line_end(t, b) + 1, true),
        }
    }

    fn operate(&mut self, t: &mut Vec<char>, op: Op, a: usize, b: usize, linewise: bool) {
        let b = b.min(t.len());
        let a = a.min(b);
        self.register = (t[a..b].to_vec(), linewise);
        match op {
            Op::Yank => self.cursor = clamp(t, a),
            Op::Change => {
                let keep_line = linewise && !(b >= t.len() && a > 0 && t[b - 1] != '\n');
                self.write(t, a..b, if keep_line { &['\n'] } else { &[] });
                self.cursor = a;
                self.mode = Mode::Insert;
                self.base = None;
            }
            Op::Delete => {
                self.write(t, a..b, &[]);
                let mut at = a;
                if linewise && a > 0 && a >= t.len() {
                    if t.last() == Some(&'\n') {
                        t.pop();
                    }
                    at = line_start(t, t.len());
                }
                self.cursor = clamp(t, at);
            }
        }
    }

    fn put(&mut self, t: &mut Vec<char>, before: bool) {
        let (mut text, linewise) = self.register.clone();
        if text.is_empty() {
            return;
        }
        if !linewise {
            let at = if before { self.cursor } else { (self.cursor + 1).min(t.len()) };
            self.write(t, at..at, &text);
            self.cursor = clamp(t, at + text.len() - 1);
            return;
        }
        if text.last() != Some(&'\n') {
            text.push('\n');
        }
        let end = line_end(t, self.cursor);
        let (at, cursor) = if before {
            let start = line_start(t, self.cursor);
            (start, start)
        } else if end < t.len() {
            (end + 1, end + 1)
        } else {
            text.pop();
            text.insert(0, '\n');
            (end, end + 1)
        };
        self.write(t, at..at, &text);
        self.cursor = clamp(t, cursor);
    }

    fn resolve_pending(&mut self, t: &mut Vec<char>, pending: Pending, key: &str) {
        let n = self.take_count();
        let mut typed = key.chars();
        let (Some(c), None) = (typed.next(), typed.next()) else {
            self.op = None;
            return;
        };
        match pending {
            Pending::Replace if self.on_char(t) => {
                let end = self.cursor.saturating_add(n).min(line_end(t, self.cursor));
                self.write(t, self.cursor..end, &vec![c; end - self.cursor]);
                self.cursor = clamp(t, end - 1);
            }
            Pending::Replace => {}
            Pending::Find { forward, till } => match find_char(t, self.cursor, c, n, forward, till) {
                Some(to) => self.go(t, to, if forward { Reach::Inclusive } else { Reach::Exclusive }),
                None => self.op = None,
            },
        }
    }

    fn normal(&mut self, t: &mut Vec<char>, key: &str) -> Outcome {
        if key == "Escape" {
            self.reset_command();
            return Outcome::Cancel;
        }
        if key == "Enter" {
            return Outcome::Commit;
        }
        if let Some(pending) = self.pending.take() {
            self.resolve_pending(t, pending, key);
            return Outcome::Handled;
        }
        if let Some(around) = self.object.take() {
            let word = matches!(key, "w" | "W").then(|| inner_word(t, self.cursor, around)).flatten();
            self.take_count();
            if let (Some(op), Some((a, b))) = (self.op.take(), word) {
                self.operate(t, op, a, b, false);
            }
            return Outcome::Handled;
        }
        if self.op.is_some() && matches!(key, "i" | "a") {
            self.object = Some(key == "a");
            return Outcome::Handled;
        }
        if self.digit(key) {
            return Outcome::Handled;
        }
        self.pending = match key {
            "f" | "F" | "t" | "T" => Some(Pending::Find { forward: matches!(key, "f" | "t"), till: matches!(key, "t" | "T") }),
            "r" if self.op.is_none() => Some(Pending::Replace),
            _ => None,
        };
        if self.pending.is_some() {
            return Outcome::Handled;
        }
        if key == "g" {
            self.g = !self.g;
            if !self.g {
                self.take_count();
                self.go(t, 0, Reach::Line);
            }
            return Outcome::Handled;
        }
        self.g = false;
        let n = self.take_count();
        if let Some(op) = self.op {
            let typed = key.chars().next().and_then(Op::parse).filter(|_| key.len() == 1);
            if typed == Some(op) {
                self.op = None;
                self.lines(t, op, n);
                return Outcome::Handled;
            }
            let key = match (op, key) {
                (Op::Change, "w") => "e",
                (Op::Change, "W") => "E",
                _ => key,
            };
            match self.motion(t, key, n) {
                Some((to, reach)) => self.go(t, to, reach),
                None => self.op = None,
            }
            return Outcome::Handled;
        }
        if let Some((to, reach)) = self.motion(t, key, n) {
            self.go(t, to, reach);
            return Outcome::Handled;
        }
        self.command(t, key, n)
    }

    fn lines(&mut self, t: &mut Vec<char>, op: Op, n: usize) {
        let last = vertical(t, self.cursor, n.min(t.len() + 1) as isize - 1);
        self.operate(t, op, line_start(t, self.cursor), line_end(t, last) + 1, true);
    }

    fn open_line(&mut self, t: &mut Vec<char>, at: usize, cursor: usize) {
        self.write(t, at..at, &['\n']);
        self.cursor = cursor;
        self.mode = Mode::Insert;
        self.base = None;
    }

    fn command(&mut self, t: &mut Vec<char>, key: &str, n: usize) -> Outcome {
        let c = self.cursor;
        let (start, end) = (line_start(t, c), line_end(t, c));
        match key {
            "i" => self.enter_insert(t, c),
            "a" => self.enter_insert(t, c + usize::from(self.on_char(t))),
            "I" => self.enter_insert(t, first_non_blank(t, c)),
            "A" => self.enter_insert(t, end),
            "o" => self.open_line(t, end, end + 1),
            "O" => self.open_line(t, start, start),
            "d" | "c" | "y" => {
                self.op = key.chars().next().and_then(Op::parse);
                self.op_count = Some(n);
            }
            "D" => self.operate(t, Op::Delete, c, end, false),
            "C" => self.operate(t, Op::Change, c, end, false),
            "Y" => self.lines(t, Op::Yank, n),
            "x" | "Delete" if self.on_char(t) => self.operate(t, Op::Delete, c, c.saturating_add(n).min(end), false),
            "X" if c > start => self.operate(t, Op::Delete, c.saturating_sub(n).max(start), c, false),
            "s" => self.operate(t, Op::Change, c, c.saturating_add(n).min(end), false),
            "S" => self.operate(t, Op::Change, start, end, false),
            "p" | "P" => self.put(t, key == "P"),
            "u" => self.undo(t),
            "~" if self.on_char(t) => {
                let ch = t[c];
                let flipped: Vec<char> = if ch.is_uppercase() { ch.to_lowercase().collect() } else { ch.to_uppercase().collect() };
                self.write(t, c..c + 1, &flipped);
                self.cursor = clamp(t, c + flipped.len());
            }
            "J" if end < t.len() => {
                let blanks = t[end + 1..].iter().take_while(|c| matches!(c, ' ' | '\t')).count();
                self.write(t, end..end + 1 + blanks, &[' ']);
                self.cursor = clamp(t, end);
            }
            "v" | "V" => {
                self.anchor = c;
                self.mode = if key == "v" { Mode::Visual } else { Mode::VisualLine };
            }
            "Tab" | "Delete" => {}
            _ if key.chars().count() == 1 => {}
            _ => return Outcome::Ignored,
        }
        Outcome::Handled
    }

    fn visual(&mut self, t: &mut Vec<char>, key: &str) -> Outcome {
        self.mode = match (key, self.mode) {
            ("v", Mode::VisualLine) => Mode::Visual,
            ("V", Mode::Visual) => Mode::VisualLine,
            ("Escape" | "v" | "V", _) => Mode::Normal,
            _ => {
                if self.digit(key) {
                    return Outcome::Handled;
                }
                let n = self.take_count();
                if let Some((to, _)) = self.motion(t, key, n) {
                    self.cursor = clamp(t, to);
                    return Outcome::Handled;
                }
                let op = match key {
                    "d" | "x" => Op::Delete,
                    "c" | "s" => Op::Change,
                    "y" => Op::Yank,
                    _ if key.chars().count() == 1 => return Outcome::Handled,
                    _ => return Outcome::Ignored,
                };
                let (a, b) = self.visual_range(t);
                let linewise = self.mode == Mode::VisualLine;
                self.mode = Mode::Normal;
                self.operate(t, op, a, b, linewise);
                return Outcome::Handled;
            }
        };
        self.count.clear();
        self.cursor = clamp(t, self.cursor);
        Outcome::Handled
    }
}

#[derive(Default, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Options {
    show_insert: bool,
    start_in_normal: bool,
}

pub struct Composer {
    vim: Vim,
    show_insert: bool,
}

impl Composer {
    fn new(options: &Value) -> Self {
        let options: Options = serde_json::from_value(options.clone()).unwrap_or_default();
        let mode = if options.start_in_normal { Mode::Normal } else { Mode::Insert };
        Composer { vim: Vim { mode, ..Vim::default() }, show_insert: options.show_insert }
    }

    fn badge(&self) -> Option<String> {
        (self.vim.mode != Mode::Insert || self.show_insert).then(|| self.vim.mode.label().to_owned())
    }
}

fn options(cfg: &crate::config::Config) -> Options {
    serde_json::from_value(cfg.plugins.get("vim").cloned().unwrap_or(Value::Null)).unwrap_or_default()
}

fn modal_vim<'a>(map: &'a mut HashMap<String, Vim>, key: &str, start_in_normal: bool) -> &'a mut Vim {
    map.entry(key.to_owned()).or_insert_with(|| Vim::starting(start_in_normal))
}

fn modal_press(vim: &mut Vim, edit: &mut TextEdit, press: &KeyPress, tx: &mut Tx) -> bool {
    let inserting = vim.mode == Mode::Insert;
    let redo = !inserting && press.ctrl && press.key == "r";
    let key = if inserting && press.ctrl && press.key == "[" { "Escape" } else { press.key.as_str() };
    if !inserting && (press.meta || press.ctrl) && !redo {
        return false;
    }
    match vim.key(edit, key, redo) {
        Outcome::Handled => {
            tx.instant();
            true
        }
        Outcome::Ignored | Outcome::Commit | Outcome::Cancel => false,
    }
}

pub fn modal_key(s: &mut App, focused: &str, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.composer_vim.is_none() {
        return false;
    }
    let Some(press) = KeyPress::of(ev) else { return false };
    let start_normal = options(&s.cfg).start_in_normal;
    match focused {
        "dir-path" => {
            let Some(prompt) = &mut s.dir_prompt else { return false };
            let vim = modal_vim(&mut s.modal_vim, "dir-path", start_normal);
            modal_press(vim, &mut prompt.edit, &press, tx)
        }
        "picker-search" => {
            if s.pickers.open().is_none() {
                return false;
            }
            let before = s.pickers.search.text.clone();
            let consumed = {
                let vim = modal_vim(&mut s.modal_vim, "picker-search", start_normal);
                let edit: &mut TextEdit = &mut s.pickers.search;
                modal_press(vim, edit, &press, tx)
            };
            if consumed && s.pickers.search.text != before {
                s.pickers.query_changed();
            }
            consumed
        }
        "q-input" => {
            let Some(form) = session_view::dock::question::asking(s) else { return false };
            let Some(field) = s.dock.focused_field(&form.id, &form.fields) else { return false };
            let key = format!("{}/{}", form.id, field);
            if !s.dock.typed.contains_key(&key) {
                return false;
            }
            let state_key = format!("q-input:{key}");
            let before = s.dock.typed.get(&key).map(|e| e.text.clone()).unwrap_or_default();
            let consumed = {
                let edit = s.dock.typed.get_mut(&key).expect("question input");
                let vim = modal_vim(&mut s.modal_vim, &state_key, start_normal);
                modal_press(vim, edit, &press, tx)
            };
            if consumed && s.dock.typed.get(&key).is_some_and(|e| e.text != before) {
                let text = s.dock.typed.get(&key).map(|e| e.text.clone()).unwrap_or_default();
                if !s.dock.custom_on(&key) && !text.is_empty() {
                    let taken = s.dock.typed.get_mut(&key).map(std::mem::take).unwrap_or_default();
                    session_view::dock::question::type_text(s, &text);
                    if let Some(slot) = s.dock.typed.get_mut(&key) {
                        *slot = taken;
                    }
                }
            }
            consumed
        }
        "tags-query" => {
            let Some(p) = &mut s.tag_picker else { return false };
            let before = p.list.edit.text.clone();
            let consumed = {
                let vim = modal_vim(&mut s.modal_vim, "tags-query", start_normal);
                modal_press(vim, &mut p.list.edit, &press, tx)
            };
            if consumed && p.list.edit.text != before {
                p.query_changed();
            }
            consumed
        }
        "task-query" => {
            let Some(p) = &mut s.task_picker else { return false };
            let before = p.list.edit.text.clone();
            let consumed = {
                let vim = modal_vim(&mut s.modal_vim, "task-query", start_normal);
                modal_press(vim, &mut p.list.edit, &press, tx)
            };
            if consumed && p.list.edit.text != before {
                p.query_changed();
            }
            consumed
        }
        "session-search-query" => {
            if !s.search.is_open() {
                return false;
            }
            let before = s.search.edit.text.clone();
            let consumed = {
                let vim = modal_vim(&mut s.modal_vim, "session-search-query", start_normal);
                modal_press(vim, &mut s.search.edit, &press, tx)
            };
            if consumed && s.search.edit.text != before {
                s.search.query_changed();
            }
            consumed
        }
        "filter-query" => {
            let Some(f) = &mut s.filter_ui else { return false };
            let before = f.edit.text.clone();
            let consumed = {
                let vim = modal_vim(&mut s.modal_vim, "filter-query", start_normal);
                modal_press(vim, &mut f.edit, &press, tx)
            };
            if consumed && f.edit.text != before {
                f.typed();
            }
            consumed
        }
        "rename-field" => {
            let Some(r) = &mut s.rename else { return false };
            let vim = modal_vim(&mut s.modal_vim, "rename-field", start_normal);
            modal_press(vim, &mut r.edit, &press, tx)
        }
        "pair-link" => {
            let Some(d) = &mut s.servers_dialog else { return false };
            let vim = modal_vim(&mut s.modal_vim, "pair-link", start_normal);
            modal_press(vim, &mut d.edit, &press, tx)
        }
        "mcp-search" => {
            let Some(open) = &mut s.mcp.mcp.open else { return false };
            let before = open.search.text.clone();
            let consumed = {
                let vim = modal_vim(&mut s.modal_vim, "mcp-search", start_normal);
                modal_press(vim, &mut open.search, &press, tx)
            };
            if consumed && open.search.text != before {
                open.active = None;
            }
            consumed
        }
        "connect-models-search" => {
            let Some(open) = s.providers.connect.dialog_mut() else { return false };
            let before = open.search.text.clone();
            let consumed = {
                let vim = modal_vim(&mut s.modal_vim, "connect-models-search", start_normal);
                modal_press(vim, &mut open.search, &press, tx)
            };
            if consumed && open.search.text != before {
                open.active = None;
            }
            consumed
        }
        "connect-entry" | "connect-redirect" => {
            let Some(open) = s.providers.connect.dialog_mut() else { return false };
            let vim = modal_vim(&mut s.modal_vim, focused, start_normal);
            modal_press(vim, &mut open.entry, &press, tx)
        }
        "connect-field" => {
            let Some(open) = s.providers.connect.dialog_mut() else { return false };
            let vim = modal_vim(&mut s.modal_vim, "connect-field", start_normal);
            modal_press(vim, &mut open.field, &press, tx)
        }
        key if key.starts_with("account-rename-") => {
            let Some(open) = s.providers.connect.dialog_mut() else { return false };
            let vim = modal_vim(&mut s.modal_vim, key, start_normal);
            modal_press(vim, &mut open.rename, &press, tx)
        }
        _ => false,
    }
}

pub fn prune(s: &mut App) {
    if s.dir_prompt.is_none() {
        s.modal_vim.remove("dir-path");
    }
    if s.rename.is_none() {
        s.modal_vim.remove("rename-field");
    }
    if s.servers_dialog.is_none() {
        s.modal_vim.remove("pair-link");
    }
    if s.tag_picker.is_none() {
        s.modal_vim.remove("tags-query");
    }
    if s.task_picker.is_none() {
        s.modal_vim.remove("task-query");
    }
    if !s.search.is_open() {
        s.modal_vim.remove("session-search-query");
    }
    if s.filter_ui.is_none() {
        s.modal_vim.remove("filter-query");
    }
    if s.pickers.open().is_none() {
        s.modal_vim.remove("picker-search");
    }
    if s.mcp.mcp.open.is_none() {
        s.modal_vim.remove("mcp-search");
    }
    if s.providers.connect.dialog().is_none() {
        for key in ["connect-models-search", "connect-entry", "connect-redirect", "connect-field"] {
            s.modal_vim.remove(key);
        }
        s.modal_vim.retain(|k, _| !k.starts_with("account-rename-"));
    }
    if let Some(form) = session_view::dock::question::asking(s) {
        let live: HashSet<String> = form.fields.iter().map(|f| format!("q-input:{}/{}", form.id, f.key)).collect();
        s.modal_vim.retain(|k, _| !k.starts_with("q-input:") || live.contains(k));
    } else {
        s.modal_vim.retain(|k, _| !k.starts_with("q-input:"));
    }
}

impl App {
    pub fn start_vim(&mut self) {
        if self.cfg.disabled_plugins.iter().any(|id| id == "vim") || self.plugins.find("vim").is_some() {
            return;
        }
        let composer = Composer::new(self.cfg.plugins.get("vim").unwrap_or(&Value::Null));
        self.composer_mode = composer.badge();
        self.composer_vim = Some(composer);
    }

    pub fn vim_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        use session_view::composer::ComposerHost as _;
        let Some(composer) = &mut self.composer_vim else { return false };
        let Some(press) = KeyPress::of(ev) else { return false };
        let inserting = composer.vim.mode == Mode::Insert;
        let redo = !inserting && press.ctrl && press.key == "r";
        let key = if inserting && press.ctrl && press.key == "[" { "Escape" } else { press.key.as_str() };
        if !inserting && (press.meta || press.ctrl) && !redo {
            return false;
        }
        let outcome = composer.vim.key(&mut self.edit, key, redo);
        self.composer_mode = composer.badge();
        match outcome {
            Outcome::Ignored => return false,
            Outcome::Handled | Outcome::Cancel => {}
            Outcome::Commit => self.composer_send(tx),
        }
        tx.instant();
        true
    }
}

#[cfg(test)]
mod tests;
