use std::cell::RefCell;
use std::rc::Rc;

use opencode_search::SearchArena;
use opencode_ui::widgets::LABEL;
use rune::{Color, ColorSpan, Cursor, Cx, El, KeyEvent, TextEdit, col, el, row, text};
use session_view::palette::Pal;

use crate::app::App;
use crate::keymap::Keymap;

pub const ROW_H: f32 = 28.0;

pub struct FuzzyList<T> {
    pub edit: TextEdit,
    pub active: usize,
    rows: Vec<T>,
    arena: SearchArena,
    cache: RefCell<Option<(String, Vec<usize>)>>,
    seen: String,
}

impl<T> FuzzyList<T> {
    pub fn new(start: &str) -> Self {
        let mut edit = TextEdit::new(start);
        edit.focused = true;
        edit.set_caret(start.len());
        Self { edit, active: 0, rows: Vec::new(), arena: SearchArena::default(), cache: RefCell::new(None), seen: start.to_owned() }
    }

    pub fn set_rows(&mut self, rows: Vec<T>, search_text: impl Fn(&T) -> String) {
        self.arena = SearchArena::default();
        for row in &rows {
            self.arena.push(&search_text(row));
        }
        self.rows = rows;
        self.cache.replace(None);
        self.active = self.active.min(self.rows.len().saturating_sub(1));
    }

    pub fn rows(&self) -> &[T] {
        &self.rows
    }

    pub fn query(&self) -> &str {
        self.edit.text.trim()
    }

    pub fn typed(&mut self) -> bool {
        if self.edit.text == self.seen {
            return false;
        }
        self.seen = self.edit.text.clone();
        self.active = 0;
        true
    }

    pub fn shown(&self) -> Vec<usize> {
        let q = self.query();
        if let Some((k, v)) = &*self.cache.borrow()
            && k == q
        {
            return v.clone();
        }
        let v = if q.is_empty() { (0..self.rows.len()).collect() } else { self.arena.query(q, self.rows.len()) };
        self.cache.replace(Some((q.to_owned(), v.clone())));
        v
    }

    pub fn active(&self) -> usize {
        self.active.min(self.shown().len().saturating_sub(1))
    }

    pub fn current(&self) -> Option<&T> {
        self.shown().get(self.active()).and_then(|&i| self.rows.get(i))
    }

    pub fn key(&mut self, keys: &Keymap, ev: &KeyEvent) -> bool {
        self.active = self.active();
        let len = self.shown().len();
        crate::ui::list_key(keys, ev, &mut self.active, len)
    }

    pub fn advance(&mut self) {
        self.active = (self.active + 1).min(self.shown().len().saturating_sub(1));
    }

    pub fn select(&mut self, found: impl Fn(&T) -> bool) {
        if let Some(at) = self.shown().iter().position(|&i| found(&self.rows[i])) {
            self.active = at;
        }
    }
}

pub fn label(value: &str, query: &str, tone: Color, accent: Color) -> El {
    let title = text(value.to_owned()).font(LABEL).color(tone).max_lines(1);
    let spans: Vec<ColorSpan> =
        SearchArena::highlights(value, query).into_iter().map(|r| ColorSpan::new(r.start as u32, r.end as u32, accent)).collect();
    if spans.is_empty() { title } else { title.color_spans_shared(Rc::from(spans)) }
}

pub fn marker(p: &Pal, on: bool) -> El {
    text(if on { "▍" } else { " " }).font(LABEL).color(p.accent).w(8.0)
}

pub struct Row<'a> {
    pub key: String,
    pub label: &'a str,
    pub detail: String,
    pub active: bool,
    pub checked: bool,
}

pub fn row_el(p: &Pal, r: Row<'_>, query: &str) -> El {
    row()
        .key(r.key)
        .role("option")
        .label(r.label.to_owned())
        .checked(r.checked)
        .w_full()
        .h(ROW_H)
        .pr(8.0)
        .gap(8.0)
        .center_y()
        .radius(5.0)
        .fill(if r.active { p.row_active } else { p.bg_base })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .child(el().w(3.0).h(ROW_H - 10.0).radius(2.0).fill(if r.active { p.accent } else { p.bg_base }))
        .child(marker(p, r.checked))
        .child(label(r.label, query, if r.active { p.text } else { p.muted }, p.accent).shrink().min_w(0.0))
        .child(el().grow(1.0))
        .child(text(r.detail).font(LABEL).color(p.faint).max_lines(1))
}

pub fn hint_row(p: &Pal, key: &'static str, hint: String) -> El {
    text(hint).key(key).font(LABEL).color(p.faint).px(10.0).h(ROW_H)
}

pub struct Card {
    pub name: &'static str,
    pub width: f32,
    pub field: El,
    pub count: String,
    pub error: Option<String>,
    pub items: Vec<El>,
    pub hints: String,
}

pub fn card(s: &App, p: &Pal, cx: &Cx<App>, c: Card) -> El {
    let [_, win_h] = opencode_ui::widgets::dialog_window(cx, s.cfg.zoom);
    let key = |part: &str| format!("{}-{part}", c.name);
    let head = row()
        .key(key("head"))
        .w_full()
        .gap(10.0)
        .center_y()
        .child(el().grow(1.0).shrink().min_w(0.0).child(c.field))
        .child(text(c.count).font(LABEL).color(p.faint));
    let list = col().key(key("list")).w_full().grow(1.0).gap(1.0).min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).children(c.items);
    col()
        .key(key("body"))
        .w(c.width)
        .h((win_h * 0.6).max(280.0))
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .child(head)
        .children(c.error.map(|e| text(e).key(key("error")).font(LABEL).color(p.danger).wrap()))
        .child(list)
        .child(row().key(key("hints")).w_full().child(el().grow(1.0)).child(text(c.hints).font(LABEL).color(p.faint)))
}
