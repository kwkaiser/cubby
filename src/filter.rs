use opencode_ui::widgets::LABEL;
use rune::{Cursor, El, KeyEvent, Tx, col, el, row, text};
use session_view::palette::Pal;

use crate::app::App;
use crate::keymap::{Keymap, Scope};
use crate::picker::{self, FuzzyList};

const ROW_H: f32 = 24.0;
const MAX_ROWS: usize = 8;

impl App {
    pub fn toggle_filter(&mut self, tx: &mut Tx) {
        if self.filter_ui.is_some() {
            self.close_filter(tx);
            return;
        }
        let mut rows: Vec<String> = Vec::new();
        for t in self.tags.defined.iter().chain(self.tags.sessions.values().flatten()) {
            if !rows.contains(t) {
                rows.push(t.clone());
            }
        }
        let mut list = FuzzyList::new("");
        list.set_rows(rows, String::clone);
        self.modal_vim.remove("filter-query");
        self.filter_ui = Some(list);
        self.sidebar_open = true;
        self.nav = None;
        self.edit.focused = false;
        tx.focus("filter-query", tx.focus_visible());
        tx.animated();
    }

    pub fn close_filter(&mut self, tx: &mut Tx) {
        self.filter_ui = None;
        self.focus_prompt(tx);
        tx.animated();
    }

    pub fn clear_filter(&mut self, tx: &mut Tx) {
        self.filter.clear();
        self.want_children();
        tx.animated();
    }

    fn set_filtered(&mut self, tag: &str, on: bool) {
        self.filter.retain(|t| t != tag);
        if on {
            self.filter.push(tag.to_owned());
        }
        self.want_children();
    }

    pub fn filter_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(f) = &mut self.filter_ui else { return false };
        f.typed();
        if f.key(&self.keys, ev) {
            tx.instant();
            return true;
        }
        match self.keys.find(Scope::Filter, ev) {
            Some("close") => self.close_filter(tx),
            Some("toggle") => {
                let Some(tag) = f.current().cloned() else { return true };
                f.advance();
                let on = !self.filter.contains(&tag);
                self.set_filtered(&tag, on);
                tx.instant();
            }
            Some("clear") => self.clear_filter(tx),
            _ => return false,
        }
        true
    }
}

fn filter_row(s: &App, f: &FuzzyList<String>, p: &Pal, at: usize, i: usize) -> El {
    let tag = &f.rows()[i];
    let on = at == f.active();
    let picked = s.filter.contains(tag);
    let toggle = tag.clone();
    row()
        .key(format!("filter-row-{i}"))
        .role("option")
        .label(tag.clone())
        .checked(picked)
        .w_full()
        .h(ROW_H)
        .pr(6.0)
        .gap(6.0)
        .center_y()
        .radius(5.0)
        .fill(if on { p.row_active } else { p.bg_deep })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            let on = !s.filter.contains(&toggle);
            s.set_filtered(&toggle, on);
            tx.focus("filter-query", tx.focus_visible());
            tx.instant();
        })
        .child(picker::marker(p, picked))
        .child(picker::label(tag, f.query(), if picked || on { p.text } else { p.muted }, p.accent).shrink().min_w(0.0))
}

fn hints(keys: &Keymap) -> Option<String> {
    let parts: Vec<String> = [("toggle", " toggle"), ("clear", " clear"), ("close", "")]
        .into_iter()
        .map(|(id, what)| (keys.label(Scope::Filter, id), what))
        .filter(|(key, _)| !key.is_empty())
        .map(|(key, what)| format!("{key}{what}"))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub fn panel(s: &App, p: &Pal) -> Vec<El> {
    let mut out = Vec::new();
    if let Some(f) = &s.filter_ui {
        let field = opencode_ui::popover::search_field(p, "filter-query", &f.edit, "Filter by tag")
            .on_edit(|s: &mut App| &mut s.filter_ui.as_mut().expect("filter").edit)
            .on_input_key(|s: &mut App, ev, tx| s.filter_key(ev, tx));
        let shown = f.shown();
        let at = f.active();
        let skip = at.saturating_sub(MAX_ROWS - 1);
        let mut rows: Vec<El> = shown.iter().enumerate().skip(skip).take(MAX_ROWS).map(|(at, &i)| filter_row(s, f, p, at, i)).collect();
        if rows.is_empty() {
            rows.push(text(if f.rows().is_empty() { "No tags yet" } else { "No matches" }).key("filter-empty").font(LABEL).color(p.faint).px(10.0).h(ROW_H));
        }
        out.push(
            col()
                .key("filter-panel")
                .w_full()
                .gap(4.0)
                .child(row().key("filter-field").w_full().h(28.0).px(8.0).center_y().radius(7.0).fill(p.search_bg).child(el().grow(1.0).child(field)))
                .child(col().key("filter-rows").w_full().gap(1.0).children(rows))
                .children(hints(&s.keys).map(|h| text(h).key("filter-hints").font(LABEL).color(p.faint).px(4.0).wrap())),
        );
    }
    if !s.filter.is_empty() {
        out.push(
            row()
                .key("filter-active")
                .w_full()
                .px(10.0)
                .gap(6.0)
                .center_y()
                .child(text(format!("Filter: {}", s.filter.join(" + "))).font(LABEL).color(p.accent).max_lines(1).shrink().min_w(0.0))
                .child(el().grow(1.0))
                .child(
                    text("clear")
                        .key("filter-clear")
                        .role("button")
                        .font(LABEL)
                        .color(p.faint)
                        .cursor(Cursor::Pointer)
                        .on_press(|s: &mut App, tx: &mut Tx| s.clear_filter(tx)),
                ),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Overrides;

    fn hints_with(toml: &str) -> Option<String> {
        let over: Overrides = toml::from_str(toml).expect("toml");
        let (keys, errors) = Keymap::new(&over);
        assert!(errors.is_empty(), "{errors:?}");
        hints(&keys)
    }

    #[test]
    fn hints_follow_the_keymap() {
        assert_eq!(hints_with("").as_deref(), Some("tab toggle · C-c clear · esc"));
        let rebound = "[filter]\ntoggle = \"ctrl+t\"\nclear = \"ctrl+l\"\nclose = [\"ctrl+g\", \"escape\"]";
        assert_eq!(hints_with(rebound).as_deref(), Some("C-t toggle · C-l clear · C-g"));
    }

    #[test]
    fn hints_leave_out_unbound_actions() {
        assert_eq!(hints_with("[filter]\nclear = \"none\"").as_deref(), Some("tab toggle · esc"));
        assert_eq!(hints_with("[filter]\ntoggle = \"none\"\nclear = []\nclose = \"none\""), None);
    }
}
