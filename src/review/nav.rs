use super::patch::{File, Line, Worktree, split_rows};
use super::tree::{self, Folded, Row, RowKind, parent};
use super::{Focus, Pending, Review};

const VISUAL: &str = "-- VISUAL --";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRef {
    pub worktree: String,
    pub path: String,
}

#[derive(Clone)]
pub struct Jump {
    file: FileRef,
    line: usize,
    col: usize,
}

pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$')
}

fn step(at: usize, delta: isize, len: usize) -> usize {
    at.saturating_add_signed(delta).min(len.saturating_sub(1))
}

impl Review {
    pub fn rows(&self) -> Vec<Row> {
        tree::rows(&self.worktrees, &self.folded)
    }

    pub fn worktree(&self, path: &str) -> Option<&Worktree> {
        self.worktrees.iter().find(|w| w.path == path)
    }

    pub fn file(&self, at: &FileRef) -> Option<&File> {
        self.worktree(&at.worktree)?.files.iter().find(|f| f.path == at.path)
    }

    pub fn current_file(&self) -> Option<&File> {
        self.file(self.selected.as_ref()?)
    }

    pub fn current_line(&self) -> Option<&Line> {
        self.current_file()?.lines.get(self.line)
    }

    fn line_count(&self) -> usize {
        self.current_file().map_or(0, |f| f.lines.len())
    }

    pub fn selected_range(&self) -> (usize, usize) {
        let anchor = self.visual.unwrap_or(self.line);
        (anchor.min(self.line), anchor.max(self.line))
    }

    fn reveal(&mut self, at: &FileRef) {
        let mut dir = at.path.as_str();
        while !dir.is_empty() {
            dir = parent(dir);
            self.folded.remove(&(at.worktree.clone(), dir.to_owned()));
        }
    }

    fn row_at_cursor(&self) -> Option<Row> {
        let mut rows = self.rows();
        let at = self.file_cursor.min(rows.len().checked_sub(1)?);
        Some(rows.swap_remove(at))
    }

    fn place_cursor(&mut self, kind: RowKind, worktree: &str, path: &str) {
        let rows = self.rows();
        let find = |kind: Option<RowKind>, path: &str| rows.iter().position(|r| kind.map_or(r.kind != RowKind::File, |k| k == r.kind) && r.worktree == worktree && r.path == path);
        let mut found = find(Some(kind), path);
        let mut dir = path;
        while found.is_none() && !dir.is_empty() {
            dir = parent(dir);
            found = find(None, dir);
        }
        self.file_cursor = found.unwrap_or_else(|| step(self.file_cursor, 0, rows.len()));
    }

    fn cursor_to_selected(&mut self) {
        match self.selected.clone() {
            Some(at) => self.place_cursor(RowKind::File, &at.worktree, &at.path),
            None => self.move_file_cursor(0),
        }
    }

    fn fold(&mut self, worktree: &str, dir: &str, collapse: bool) {
        let before = self.row_at_cursor();
        let key = (worktree.to_owned(), dir.to_owned());
        if collapse {
            self.folded.insert(key);
        } else {
            self.folded.remove(&key);
        }
        if let Some(row) = before {
            self.place_cursor(row.kind, &row.worktree, &row.path);
        }
    }

    fn view(&mut self, at: FileRef) {
        self.selected = Some(at);
        self.line = 0;
        self.col = 0;
        self.visual = None;
    }

    pub fn show(&mut self, worktrees: Vec<Worktree>) {
        let line = self.current_line().map(|l| (l.side(), l.number(l.side())));
        let row = self.row_at_cursor();
        self.worktrees = worktrees;
        let kept = self.current_file().filter(|f| !f.lines.is_empty()).map(|file| {
            let same = line.and_then(|(side, number)| {
                let exact = file.lines.iter().position(|l| l.side() == side && l.number(side) == number);
                exact.or_else(|| file.lines.iter().position(|l| l.new == number || l.old == number))
            });
            same.unwrap_or(self.line).min(file.lines.len() - 1)
        });
        if let Some(line) = kept {
            self.move_to(line);
            self.visual = None;
            if let Some(row) = row {
                self.place_cursor(row.kind, &row.worktree, &row.path);
            }
            return;
        }
        let first = |folded: &Folded| tree::rows(&self.worktrees, folded).into_iter().find(|r| r.kind == RowKind::File);
        match first(&self.folded).or_else(|| first(&Folded::new())) {
            Some(row) => {
                let at = FileRef { worktree: row.worktree, path: row.path };
                self.reveal(&at);
                self.view(at);
            }
            None => self.selected = None,
        }
        self.cursor_to_selected();
    }

    pub fn move_file_cursor(&mut self, delta: isize) {
        self.file_cursor = step(self.file_cursor, delta, self.rows().len());
    }

    pub fn last_file_row(&mut self) {
        self.file_cursor = self.rows().len().saturating_sub(1);
    }

    pub fn set_focus(&mut self, next: Focus) {
        self.pending = Pending::None;
        if self.focus != next {
            self.visual = None;
            if self.message == VISUAL {
                self.message.clear();
            }
        }
        self.focus = next;
        self.move_file_cursor(0);
    }

    pub fn toggle_focus(&mut self) {
        self.set_focus(if self.focus == Focus::Files { Focus::Diff } else { Focus::Files });
    }

    pub fn toggle_visual(&mut self) {
        self.visual = if self.visual.is_none() { Some(self.line) } else { None };
        self.message = if self.visual.is_some() { VISUAL.to_owned() } else { String::new() };
    }

    pub fn press_row(&mut self, row: &Row) {
        self.focus = Focus::Files;
        self.place_cursor(row.kind, &row.worktree, &row.path);
        if row.kind == RowKind::File {
            self.pending = Pending::None;
            self.view(FileRef { worktree: row.worktree.clone(), path: row.path.clone() });
        } else if row.expandable {
            self.fold(&row.worktree, &row.path, !row.collapsed);
        }
    }

    pub fn cycle_file(&mut self, delta: isize) {
        let files: Vec<Row> = tree::rows(&self.worktrees, &Folded::new()).into_iter().filter(|r| r.kind == RowKind::File).collect();
        let shown: std::collections::HashSet<String> = self.rows().iter().map(Row::key).collect();
        let is_selected = |r: &Row| self.selected.as_ref().is_some_and(|s| s.worktree == r.worktree && s.path == r.path);
        let len = files.len() as isize;
        let from = files.iter().position(is_selected).map_or(if delta < 0 { 0 } else { -1 }, |i| i as isize);
        let next = (1..=len).map(|n| &files[(from + delta * n).rem_euclid(len) as usize]).find(|r| shown.contains(&r.key()));
        if let Some(row) = next.filter(|r| !is_selected(r)) {
            self.view(FileRef { worktree: row.worktree.clone(), path: row.path.clone() });
            self.message.clear();
            self.cursor_to_selected();
        }
    }

    pub fn collapse_at_cursor(&mut self) {
        let Some(row) = self.row_at_cursor() else { return };
        if row.expandable && !row.collapsed {
            self.fold(&row.worktree, &row.path, true);
        } else if row.kind != RowKind::Repo {
            self.fold(&row.worktree, parent(&row.path), true);
        }
    }

    pub fn expand_at_cursor(&mut self) {
        let Some(row) = self.row_at_cursor() else { return };
        if row.kind == RowKind::File {
            self.open_at_cursor();
        } else if row.collapsed {
            self.fold(&row.worktree, &row.path, false);
        }
    }

    pub fn open_at_cursor(&mut self) {
        let Some(row) = self.row_at_cursor() else { return };
        self.visual = None;
        self.message.clear();
        if row.kind != RowKind::File {
            if row.expandable {
                self.fold(&row.worktree, &row.path, !row.collapsed);
            }
            return;
        }
        let at = FileRef { worktree: row.worktree, path: row.path };
        if self.selected.as_ref() != Some(&at) {
            self.view(at);
        }
        self.focus = Focus::Diff;
    }

    fn move_to(&mut self, line: usize) {
        self.line = line.min(self.line_count().saturating_sub(1));
        self.set_col(self.col);
    }

    pub fn set_col(&mut self, col: usize) {
        let len = self.current_line().map_or(0, |l| l.text.chars().count());
        self.col = col.min(len.saturating_sub(1));
    }

    pub fn move_line(&mut self, delta: isize) {
        self.move_to(step(self.line, delta, self.line_count()));
    }

    pub fn first_line(&mut self) {
        self.line = 0;
        self.col = 0;
    }

    pub fn last_line(&mut self) {
        self.line = self.line_count().saturating_sub(1);
        self.col = 0;
    }

    pub fn press_line(&mut self, line: usize) {
        self.move_to(line);
        self.col = 0;
        self.focus = Focus::Diff;
        self.pending = Pending::None;
    }

    pub fn press_pin(&mut self, line: usize) {
        self.move_to(line);
        self.visual = None;
        self.edit_or_create();
    }

    fn chars(&self) -> Vec<char> {
        self.current_line().map(|l| l.text.chars().collect()).unwrap_or_default()
    }

    pub fn next_word(&mut self) {
        let text = self.chars();
        let rest = text.iter().skip(self.col + 1).take_while(|c| !is_word(**c)).count();
        self.set_col(self.col + 1 + rest);
    }

    pub fn prev_word(&mut self) {
        let text = self.chars();
        let mut at = self.col.saturating_sub(1);
        while at > 0 && !is_word(text[at]) {
            at -= 1;
        }
        while at > 0 && is_word(text[at - 1]) {
            at -= 1;
        }
        self.set_col(at);
    }

    pub fn first_non_blank(&mut self) {
        self.set_col(self.chars().iter().position(|c| !c.is_whitespace()).unwrap_or(0));
    }

    pub fn next_hunk(&mut self, delta: isize) {
        let Some((file, line)) = self.current_file().zip(self.current_line()) else { return };
        let other = |i: &usize| file.lines[*i].hunk != line.hunk;
        let found = if delta > 0 { (self.line..file.lines.len()).find(other) } else { (0..self.line).rev().find(other) };
        if let Some(line) = found {
            self.line = line;
            self.col = 0;
        }
    }

    pub fn symbol(&self) -> Option<String> {
        let text = self.chars();
        let at = (self.col..text.len()).find(|i| is_word(text[*i])).or_else(|| (0..self.col.min(text.len())).rev().find(|i| is_word(text[*i])))?;
        let start = text[..at].iter().rposition(|c| !is_word(*c)).map_or(0, |i| i + 1);
        let word: String = text[start..].iter().take_while(|c| is_word(**c)).collect();
        if !super::DECLARATIONS.contains(&word.as_str()) {
            return Some(word);
        }
        let next: String = text[start + word.len()..].iter().skip_while(|c| !is_word(**c)).take_while(|c| is_word(**c)).collect();
        Some(if next.is_empty() { word } else { next })
    }

    pub fn push_jump(&mut self) {
        let (Some(file), Some(line)) = (self.selected.clone(), self.current_line()) else { return };
        let jump = Jump { file, line: line.shown_number().unwrap_or(1), col: self.col };
        self.jumps.truncate(self.jump_index.map_or(0, |i| i + 1));
        self.jumps.push(jump);
        if self.jumps.len() > 100 {
            self.jumps.remove(0);
        }
        self.jump_index = Some(self.jumps.len() - 1);
    }

    pub fn jump_history(&mut self, delta: isize) {
        let Some(index) = self.jump_index.and_then(|i| i.checked_add_signed(delta)).filter(|i| *i < self.jumps.len()) else { return };
        self.jump_index = Some(index);
        let jump = self.jumps[index].clone();
        self.go_to(jump.file, jump.line);
        self.set_col(jump.col);
    }

    pub fn go_to(&mut self, at: FileRef, number: usize) {
        let Some(file) = self.file(&at) else { return };
        let line = file.lines.iter().position(|l| l.shown_number() == Some(number)).unwrap_or(number.saturating_sub(1));
        self.reveal(&at);
        self.view(at);
        self.move_to(line);
        self.focus = Focus::Diff;
        self.pending = Pending::None;
        self.cursor_to_selected();
    }

    pub fn cursor(&self) -> (usize, Option<FileRef>, usize) {
        (self.file_cursor, self.selected.clone(), self.line)
    }

    pub fn row_key(&self) -> Option<String> {
        self.row_at_cursor().map(|r| r.key())
    }

    pub fn line_key(&self) -> Option<String> {
        let file = self.current_file()?;
        Some(match (self.split, self.line) {
            (true, 0) => "split-hunk-0".into(),
            (false, 0) => "hunk-0".into(),
            (false, line) => format!("line-{line}"),
            (true, line) => format!("split-row-{}", split_rows(file).iter().position(|r| r.left == Some(line) || r.right == Some(line))?),
        })
    }
}
