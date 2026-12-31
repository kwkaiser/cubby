use rune::{Align, Anim, Color, Cursor, Direction, El, Icon, Span, Spring, TextStyle, Tx, col, el, icon, row, text};
use rune_theme_opencode::icons as ic;
use session_view::palette::Pal;

use super::comments::{Anchor, Comment};
use super::patch::{File, Line, LineKind, Side, SplitRow, Status, Worktree, split_rows};
use super::tree::{Row, RowKind};
use super::{DIFF, Focus, Mode, Review, SIDEBAR, highlight, keys};
use crate::app::App;
use crate::vim::Mode as VimMode;

const LINE_H: f32 = 24.0;
const ROW_H: f32 = 28.0;
const FILE_HEADER_H: f32 = 36.0;
const INDENT: f32 = 18.0;
const REGULAR: f32 = 400.0;
const MEDIUM: f32 = 500.0;
const SEMIBOLD: f32 = 600.0;
const BOLD: f32 = 700.0;

struct Ui<'a> {
    p: &'a Pal,
    r: &'a Review,
    strong: Color,
    weak: Color,
    weaker: Color,
}

fn act(s: &mut App, tx: &mut Tx, f: impl FnOnce(&mut Review)) {
    s.edit.focused = false;
    f(&mut s.review);
    tx.instant();
}

fn on_press(e: El, f: impl Fn(&mut Review) + 'static) -> El {
    e.on_press(move |s: &mut App, tx: &mut Tx| act(s, tx, &f))
}

fn label(content: impl Into<String>, size: f32, weight: f32, color: Color) -> El {
    text(content.into()).dir(Direction::Auto).font(TextStyle::new(size, weight)).color(color)
}

fn count(content: String, color: Color) -> El {
    text(content).dir(Direction::Auto).font(TextStyle::new(12.0, REGULAR).features("'tnum' 1")).color(color).single_line()
}

fn mono(content: impl Into<String>, size: f32, color: Color) -> El {
    text(content.into()).dir(Direction::Auto).font(TextStyle::new(size, REGULAR).mono()).color(color)
}

fn fill(e: El, color: Option<Color>) -> El {
    match color {
        Some(color) => e.fill(color),
        None => e,
    }
}

fn button(p: &Pal, e: El) -> El {
    e.role("button").hover(p.hover).cursor(Cursor::Pointer)
}

fn segment(p: &Pal, name: &'static str, on: bool, set: fn(&mut Review)) -> El {
    let e = row()
        .key(name)
        .h(28.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .center()
        .radius(6.0)
        .motion(Spring::NONE)
        .fill(if on { p.bg_base } else { Color::TRANSPARENT })
        .box_shadow(Pal::ring_out(if on { p.q.border_strong } else { Color::TRANSPARENT }))
        .role("button")
        .checked(on)
        .label(name)
        .hover_group()
        .child(text(name).font(TextStyle::new(12.0, if on { 530.0 } else { 440.0 }).lh(16.0)).color(if on { p.text } else { p.muted }));
    if on { e } else { on_press(e, set) }
}

fn segmented(p: &Pal, key: &'static str, items: [El; 2]) -> El {
    row().key(key).h(28.0).center_y().radius(6.0).fill(p.layer1).box_shadow(Pal::ring_out(p.border)).children(items)
}

fn sidebar_width(panel: f32) -> f32 {
    (panel * 0.25).round().clamp(220.0, 380.0)
}

impl Ui<'_> {
    fn status(&self, file: &File) -> El {
        let (letter, color) = match file.status {
            Status::Added => ("A", self.p.success),
            Status::Deleted => ("D", self.p.danger),
            Status::Renamed => ("R", self.p.info),
            Status::Modified => ("M", self.p.warning),
        };
        text(letter).dir(Direction::Auto).font(TextStyle::new(12.0, BOLD).mono()).color(color)
    }

    fn header(&self) -> El {
        let (p, r) = (self.p, self.r);
        let files = || r.worktrees.iter().flat_map(|w| &w.files);
        let (title, subtitle) = match &r.task {
            Some(t) => (
                format!("Task Review · {}", t.topic),
                format!(
                    "{} · {} worktree(s) · {} file(s) · +{} -{}",
                    t.branch,
                    t.worktrees.len(),
                    files().count(),
                    files().map(|f| f.additions).sum::<usize>(),
                    files().map(|f| f.deletions).sum::<usize>()
                ),
            ),
            None => ("Task Review".to_owned(), "No tmt task selected for this session".to_owned()),
        };
        let modes = segmented(p, "mode-toggle", [
            segment(p, "Working", r.mode == Mode::Working, |r| r.set_mode(Mode::Working)),
            segment(p, "Branch", r.mode == Mode::Branch, |r| r.set_mode(Mode::Branch)),
        ]);
        let layouts = segmented(p, "layout-toggle", [
            segment(p, "Unified", !r.split, |r| r.split = false),
            segment(p, "Split", r.split, |r| r.split = true),
        ]);
        let name = if r.highlight { "Highlight" } else { "Plain" };
        let (weight, color) = if r.highlight { (MEDIUM, self.strong) } else { (REGULAR, p.text) };
        let chip = button(p, row().key("highlight-toggle").label(name).h(ROW_H).px(10.0).items_center().radius(6.0))
            .hover_motion(Anim::INSTANT, Anim::INSTANT)
            .child(label(name, 13.0, weight, color));
        let chip = on_press(fill(chip, r.highlight.then_some(p.row_active)), |r| r.highlight = !r.highlight);
        col()
            .border_layout()
            .key("task-review-header")
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(8.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], p.border)
            .fill(p.bg_base)
            .child(
                col()
                    .w_full()
                    .gap(2.0)
                    .child(label(title, 14.0, MEDIUM, self.strong).truncate())
                    .child(label(subtitle, 12.0, REGULAR, self.weak).truncate()),
            )
            .child(row().w_full().gap(8.0).items_center().flex_wrap().child(modes).child(layouts).child(chip))
            .children((!r.message.is_empty()).then(|| label(r.message.clone(), 12.0, REGULAR, self.weak).key("task-review-message").wrap()))
    }

    fn row_fill(&self, focused: bool, active: bool) -> Option<Color> {
        if focused { Some(self.p.selection) } else { active.then_some(self.p.row_active) }
    }

    fn chevron(&self, row: &Row) -> El {
        let glyph: &'static Icon = if row.collapsed { &ic::CHEVRON_RIGHT } else { &ic::CHEVRON_DOWN };
        el().w(16.0).h(ROW_H).center().children(row.expandable.then(|| icon(glyph, 12.0).color(self.p.icon_muted)))
    }

    fn row_button(&self, e: El, r: &Row) -> El {
        let name = match (r.expandable, r.collapsed) {
            (true, true) => format!("Expand {}", r.name),
            (true, false) => format!("Collapse {}", r.name),
            _ => r.name.clone(),
        };
        let target = r.clone();
        let e = button(self.p, e.key(r.key()).w_full().pr(8.0).radius(6.0).label(name)).hover_motion(Anim::INSTANT, Anim::INSTANT);
        on_press(e, move |review| review.press_row(&target))
    }

    fn repo_row(&self, r: &Row, worktree: &Worktree, focused: bool, first: bool) -> El {
        let p = self.p;
        let active = r.collapsed && self.r.selected.as_ref().is_some_and(|s| s.worktree == worktree.path);
        let files = worktree.files.len();
        self.row_button(col(), r)
            .py(4.0)
            .mt(if first { 0.0 } else { 10.0 })
            .mb(2.0)
            .fill(self.row_fill(focused, active).unwrap_or(p.layer2))
            .child(
                row()
                    .w_full()
                    .gap(4.0)
                    .items_center()
                    .child(self.chevron(r))
                    .child(icon(&ic::CUBE, 14.0).color(p.text))
                    .child(label(worktree.name.clone(), 14.0, SEMIBOLD, self.strong).grow(1.0).shrink().min_w(0.0).truncate())
                    .child(count(format!("{files} file{}", if files == 1 { "" } else { "s" }), self.weak)),
            )
            .children(worktree.branch.as_ref().map(|b| label(b.clone(), 12.0, REGULAR, self.weaker).pl(38.0).truncate()))
    }

    fn tree_row(&self, r: &Row, focused: bool) -> El {
        let p = self.p;
        let file = (r.kind == RowKind::File).then(|| self.r.worktree(&r.worktree)?.files.iter().find(|f| f.path == r.path)).flatten();
        let active = file.is_some() && self.r.selected.as_ref().is_some_and(|s| s.worktree == r.worktree && s.path == r.path);
        let guides = (0..r.depth).map(|i| {
            row().key(format!("guide-{i}")).w(INDENT).h(ROW_H).pl(8.0).child(el().w(1.0).h(ROW_H).fill(p.q.border_strong))
        });
        let mark = file.map_or_else(|| icon(&ic::FOLDER, 14.0).color(p.icon), |f| self.status(f));
        let ink = match file {
            _ if active || focused => self.strong,
            Some(_) => p.text,
            None => p.muted,
        };
        let e = self
            .row_button(row(), r)
            .h(ROW_H)
            .gap(0.0)
            .items_center()
            .children(guides)
            .children(file.is_none().then(|| self.chevron(r)))
            .child(el().w(18.0).h(ROW_H).center().child(mark))
            .child(label(r.name.clone(), 13.0, if file.is_some() { REGULAR } else { MEDIUM }, ink).pl(4.0).grow(1.0).shrink().min_w(0.0).truncate())
            .children(file.map(|f| {
                let comments = self.r.comment_count(&f.worktree, &f.path);
                row()
                    .gap(6.0)
                    .items_center()
                    .children((comments > 0).then(|| count(format!("●{comments}"), p.accent)))
                    .children((f.additions > 0).then(|| count(format!("+{}", f.additions), p.success)))
                    .children((f.deletions > 0).then(|| count(format!("-{}", f.deletions), p.danger)))
            }));
        fill(e, self.row_fill(focused, active))
    }

    fn sidebar(&self, width: f32) -> El {
        let p = self.p;
        let mut nodes = Vec::new();
        for (i, r) in self.r.rows().iter().enumerate() {
            let focused = self.r.focus == Focus::Files && i == self.r.file_cursor;
            if r.kind != RowKind::Repo {
                nodes.push(self.tree_row(r, focused));
                continue;
            }
            let Some(worktree) = self.r.worktree(&r.worktree) else { continue };
            nodes.push(self.repo_row(r, worktree, focused, i == 0));
            if let Some(error) = &worktree.error {
                nodes.push(label(error.clone(), 12.0, REGULAR, p.danger).px(8.0).py(6.0).wrap());
            } else if worktree.files.is_empty() {
                nodes.push(label("No changes", 12.0, REGULAR, self.weaker).pl(38.0).py(4.0));
            }
        }
        col()
            .border_layout()
            .key(SIDEBAR)
            .w(width)
            .h_full()
            .min_h(0.0)
            .scroll(rune::ScrollSpec::default())
            .border_sides([0.0, 1.0, 0.0, 0.0], if self.r.focus == Focus::Files { p.bg_accent } else { p.border })
            .fill(p.bg_deep)
            .px(6.0)
            .py(6.0)
            .children(nodes)
    }

    fn file_header(&self, file: &File) -> El {
        let p = self.p;
        let figure = |text: String, color: Color| count(text, color).w(42.0).align(Align::End);
        let figures = (file.additions + file.deletions > 0)
            .then(|| [figure(format!("+{}", file.additions), p.success), figure(format!("-{}", file.deletions), p.danger)]);
        row()
            .border_layout()
            .key("task-review-file-header")
            .w_full()
            .h(FILE_HEADER_H)
            .px(16.0)
            .gap(8.0)
            .items_center()
            .border_sides([0.0, 0.0, 1.0, 0.0], if self.r.focus == Focus::Diff { p.bg_accent } else { p.border })
            .fill(p.bg_base)
            .child(self.status(file).w(14.0).align(Align::Center))
            .child(label(file.path.clone(), 13.0, MEDIUM, self.strong).grow(1.0).shrink().min_w(0.0).truncate())
            .child(label(file.worktree_name.clone(), 12.0, REGULAR, self.weaker).truncate().shrink())
            .children(figures.into_iter().flatten())
    }

    fn card(&self, key: &str, width: f32, border: Color, title: String, buttons: Vec<El>, body: Vec<El>) -> El {
        let p = self.p;
        let head = row().w_full().min_w(0.0).gap(8.0).items_center();
        let card = col()
            .key(key.to_owned())
            .w_full()
            .min_w(0.0)
            .shrink()
            .px(12.0)
            .py(10.0)
            .gap(8.0)
            .radius(8.0)
            .fill(p.layer1)
            .border(1.0, border)
            .child(head.child(label(title, 12.0, REGULAR, self.weak).grow(1.0).shrink().min_w(0.0).truncate()).children(buttons))
            .children(body);
        col().key(format!("{key}-slot")).w_full().max_w(width).min_w(0.0).pl(100.0).pr(16.0).my(4.0).child(card)
    }

    fn editor(&self) -> Vec<El> {
        let p = self.p;
        let mode = self.r.vim.mode();
        let hint = if mode == VimMode::Insert { "Write feedback… (Esc: normal · Mod+Enter: save)" } else { "NORMAL · Enter: save · Esc: discard · i: edit" };
        let field = session_view::style::field(&self.r.field, TextStyle::new(13.0, 440.0).mono().lh(20.0))
            .key("review-field")
            .label("Comment editor")
            .placeholder(hint, p.faint)
            .selection_style(p.field_selection)
            .color(p.text)
            .w_full()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .return_inserts_newline(true)
            .line_home_end(true)
            .on_edit(|s: &mut App| &mut s.review.field)
            .on_input_key(keys::field_key);
        vec![mono(mode.label(), 12.0, self.weaker), field]
    }

    fn comment(&self, comment: &Comment, key: &str, width: f32) -> El {
        let p = self.p;
        let id = comment.id;
        let action = |name: &'static str, f: fn(&mut Review, usize)| {
            let e = button(p, el().px(8.0).py(3.0).radius(5.0)).child(label(name, 12.0, REGULAR, self.weak));
            on_press(e, move |r| f(r, id))
        };
        let body = if self.r.editing.as_ref().is_some_and(|e| e.comment == Some(id)) {
            self.editor()
        } else {
            let content = session_view::style::content_w();
            let style = session_view::style::markdown_style(p, p.text, content).body_font(TextStyle::new(13.0, session_view::style::MD.weight).lh(20.0));
            vec![
                crate::diagrams::width_scope(content, || {
                    session_view::style::markdown_plugin::<App>(p, &comment.body, false, style, &[], true, false, None)
                })
                .w_full(),
            ]
        };
        let buttons = vec![action("Edit", Review::edit_comment), action("Delete", Review::remove_comment)];
        self.card(key, width, p.border, format!("Comment {id} · {}", comment.at.label()), buttons, body)
    }

    fn new_comment(&self, at: &Anchor, key: &str, width: f32) -> El {
        self.card(key, width, self.p.bg_accent, format!("New comment · {}", at.label()), Vec::new(), self.editor())
    }

    fn line_fill(&self, line: &Line, selected: bool) -> Option<Color> {
        match line.kind {
            _ if selected => Some(self.p.row_active),
            LineKind::Add if self.r.highlight => Some(self.p.v2.success.bg),
            LineKind::Del if self.r.highlight => Some(self.p.v2.danger.bg),
            _ => None,
        }
    }

    fn number(&self, number: Option<usize>, width: f32) -> El {
        text(number.map(|n| n.to_string()).unwrap_or_default())
            .dir(Direction::Auto)
            .font(TextStyle::new(12.0, REGULAR).mono().features("'tnum' 1").lh(LINE_H))
            .color(self.weaker)
            .single_line()
            .align(Align::End)
            .w(width)
    }

    fn marker(&self, line: &Line, width: f32) -> El {
        let (mark, color) = match line.kind {
            LineKind::Add => ("+", self.p.success),
            LineKind::Del => ("-", self.p.danger),
            LineKind::Context => (" ", self.weaker),
        };
        mono(mark, 12.0, color).w(width)
    }

    fn pin(&self, file: &File, index: usize) -> El {
        let commented = self.r.comments_on(file, &file.lines[index]).next().is_some();
        let (mark, color) = if commented { ("●", self.p.accent) } else { ("+", self.weaker) };
        let e = button(self.p, el().w(22.0).h(22.0).center().radius(5.0).label("Add comment")).child(label(mark, 13.0, REGULAR, color));
        on_press(e, move |r| r.press_pin(index))
    }

    fn code(&self, file: &File, index: usize) -> El {
        let line = &file.lines[index];
        let spans = file.spans.get(index).filter(|_| self.r.highlight).into_iter().flatten().map(|(range, kind)| {
            let mut span = Span::new(range.start, range.end);
            span.color = Some(highlight::color(self.p, *kind));
            span
        });
        text(line.text.clone())
            .dir(Direction::Auto)
            .font(TextStyle::new(13.0, REGULAR).mono().lh(LINE_H))
            .color(self.p.text)
            .single_line()
            .spans(spans.collect::<Vec<_>>())
            .grow(1.0)
            .shrink()
            .min_w(0.0)
    }

    fn hunk(&self, file: &File, hunk: usize, key: String) -> El {
        let header = text(file.hunks.get(hunk).cloned().unwrap_or_default())
            .dir(Direction::Auto)
            .font(TextStyle::new(12.0, REGULAR).mono().lh(18.0))
            .color(self.weak)
            .truncate();
        row().key(key).w_full().h(LINE_H).px(12.0).items_center().fill(self.p.layer1).child(header)
    }

    fn line_button(&self, e: El, line: &Line, index: usize) -> El {
        let (from, to) = self.r.selected_range();
        let e = e.h(LINE_H).gap(6.0).items_center().hover(self.p.hover).hover_motion(Anim::INSTANT, Anim::INSTANT);
        on_press(fill(e, self.line_fill(line, (from..=to).contains(&index))), move |r| r.press_line(index))
    }

    fn unified(&self, file: &File, width: f32) -> El {
        let mut nodes = Vec::new();
        for (i, line) in file.lines.iter().enumerate() {
            if i == 0 || file.lines[i - 1].hunk != line.hunk {
                nodes.push(self.hunk(file, line.hunk, format!("hunk-{i}")));
            }
            nodes.push(
                self.line_button(row().key(format!("line-{i}")).w_full().px(4.0), line, i)
                    .child(self.number(line.old, 40.0))
                    .child(self.number(line.new, 40.0))
                    .child(self.marker(line, 16.0))
                    .child(self.pin(file, i))
                    .child(self.code(file, i).key(format!("code-{i}"))),
            );
            if let Some(comment) = self.r.comments_on(file, line).next_back() {
                nodes.push(self.comment(comment, &format!("comment-{}-{i}", comment.id), width));
            } else if let Some(editing) = self.r.new_comment_at(file, i) {
                nodes.push(self.new_comment(&editing.at, &format!("editor-inline-new-{i}"), width));
            }
        }
        col().key("review-file-lines").w_full().children(nodes)
    }

    fn cell(&self, file: &File, side: Side, index: Option<usize>, key: &str) -> El {
        let key = format!("{key}-{}", side.name());
        let Some(i) = index else { return row().key(format!("{key}-empty")).grow(1.0).min_w(0.0).h(LINE_H) };
        let line = &file.lines[i];
        self.line_button(row().key(key.clone()).grow(1.0).min_w(0.0).px(4.0), line, i)
            .child(self.number(line.number(side), 36.0))
            .child(self.pin(file, i))
            .child(self.marker(line, 14.0))
            .child(self.code(file, i).key(format!("{key}-code")))
    }

    fn split(&self, file: &File, width: f32) -> El {
        let mut nodes = Vec::new();
        let (from, to) = self.r.selected_range();
        let mut last = None;
        for (n, SplitRow { left, right }) in split_rows(file).into_iter().enumerate() {
            let mut indexes: Vec<usize> = left.into_iter().chain(right).collect();
            indexes.dedup();
            let hunk = file.lines[indexes[0]].hunk;
            if last.replace(hunk) != Some(hunk) {
                nodes.push(self.hunk(file, hunk, format!("split-hunk-{n}")));
            }
            let key = format!("split-{n}");
            let selected = indexes.iter().any(|i| (from..=to).contains(i));
            let line = row()
                .key(format!("split-row-{n}"))
                .w_full()
                .h(LINE_H)
                .items_center()
                .child(self.cell(file, Side::Old, left, &key))
                .child(el().key(format!("split-div-{n}")).w(1.0).h(LINE_H).fill(self.p.border))
                .child(self.cell(file, Side::New, right, &key));
            nodes.push(fill(line, selected.then_some(self.p.row_active)));
            for i in indexes {
                for comment in self.r.comments_on(file, &file.lines[i]) {
                    nodes.push(self.comment(comment, &format!("split-comment-{}-{n}", comment.id), width));
                }
                if let Some(editing) = self.r.new_comment_at(file, i) {
                    nodes.push(self.new_comment(&editing.at, &format!("split-editor-new-{n}-{i}"), width));
                }
            }
        }
        col().key("review-file-lines-split").w_full().children(nodes)
    }

    fn empty(&self) -> El {
        let message = match &self.r.task {
            None => "No tmt task selected for this session. Press leader shift G to select one.",
            Some(t) if t.worktrees.is_empty() => "This task has no git worktrees.",
            Some(_) if self.r.loaded.is_none() => "Loading task changes…",
            Some(_) if self.r.mode == Mode::Branch => "No changes on this task's branches.",
            Some(_) => "No uncommitted changes across this task's worktrees.",
        };
        col().key("task-review-empty").w_full().grow(1.0).center().px(24.0).child(label(message, 13.0, REGULAR, self.weak).wrap().align(Align::Center))
    }

    fn body(&self, width: f32) -> El {
        let Some(file) = self.r.current_file() else { return self.empty() };
        let lines = if self.r.split { self.split(file, width) } else { self.unified(file, width) };
        col()
            .key(format!("task-review-view-{}-{}", file.worktree, file.path))
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .min_w(0.0)
            .child(self.file_header(file))
            .child(col().key(DIFF).w_full().grow(1.0).min_h(0.0).scroll_xy().child(lines))
    }
}

pub fn panel(s: &App, p: &Pal) -> El {
    let token = |name: &str, fallback: Color| opencode_ui::palette::token(p.dark, name).unwrap_or(fallback);
    let ui = Ui {
        p,
        r: &s.review,
        strong: token("text-strong", p.text),
        weak: token("text-weak", p.faint),
        weaker: token("text-weaker", p.icon_faint),
    };
    let width = if s.window_w > 0.0 { s.window_w } else { s.panel_width() };
    let sidebar = sidebar_width(width);
    let root = col().key("task-review-root").w_full().grow(1.0).min_h(0.0).focusable(true).child(ui.header()).child(
        row()
            .key("task-review-body")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(ui.sidebar(sidebar))
            .child(col().key("task-review-diff").grow(1.0).min_h(0.0).min_w(0.0).child(ui.body((width - sidebar).max(0.0)))),
    );
    on_press(root, |_| {})
}
