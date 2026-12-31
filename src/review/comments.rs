use super::patch::{File, Line, Side};
use super::{Focus, Pending, Review};
use crate::tmt::TaskContext;
use crate::vim::Vim;

const PREAMBLE: &str = "This is a structured LOCAL review/question block. In your response:
  - Refer to each comment by its numeric id (e.g. \"Comment 1\")
  - Please address each of the specified items and describe the changes made for each item with no more than two bullets.
  - If multiple comments are roughly equivalent, consolidate the feedback into one response.
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub worktree: String,
    pub worktree_name: String,
    pub path: String,
    pub side: Side,
    pub start: usize,
    pub end: usize,
    pub code: Vec<String>,
}

impl Anchor {
    pub fn covers(&self, file: &File, line: &Line) -> bool {
        self.worktree == file.worktree
            && self.path == file.path
            && self.side == line.side()
            && line.number(self.side).is_some_and(|n| (self.start..=self.end).contains(&n))
    }

    fn lines(&self) -> String {
        if self.start == self.end { self.start.to_string() } else { format!("{}-{}", self.start, self.end) }
    }

    pub fn label(&self) -> String {
        format!("{}:{}", self.path, self.lines())
    }
}

#[derive(Clone, Debug)]
pub struct Comment {
    pub id: usize,
    pub at: Anchor,
    pub body: String,
}

pub struct Editing {
    pub at: Anchor,
    pub comment: Option<usize>,
}

fn escape(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn attr(value: &str) -> String {
    escape(value).replace('"', "&quot;")
}

pub fn format_review(task: Option<&TaskContext>, comments: &[Comment]) -> String {
    let mut out = match task {
        Some(t) => vec![format!("<review task=\"{}\" branch=\"{}\" base=\"{}\">", attr(&t.topic), attr(&t.branch), attr(&t.base))],
        None => vec!["<review>".to_owned()],
    };
    let mut groups: Vec<Vec<&Comment>> = Vec::new();
    for c in comments {
        match groups.iter_mut().find(|g| g[0].at.worktree == c.at.worktree && g[0].at.path == c.at.path) {
            Some(group) => group.push(c),
            None => groups.push(vec![c]),
        }
    }
    let mut id = 0;
    for mut group in groups {
        let at = &group[0].at;
        out.push(format!("  <file path=\"{}\" worktree=\"{}\" root=\"{}\">", attr(&at.path), attr(&at.worktree_name), attr(&at.worktree)));
        group.sort_by_key(|c| (c.at.side, c.at.start));
        for c in group {
            id += 1;
            out.push(format!("    <comment id=\"{id}\" lines=\"{}\" side=\"{}\">", c.at.lines(), c.at.side.name()));
            if !c.at.code.is_empty() {
                out.push("      <code>".into());
                out.extend(c.at.code.iter().map(|l| format!("        {}", escape(l))));
                out.push("      </code>".into());
            }
            out.push("      <feedback>".into());
            out.extend(c.body.split('\n').map(|l| format!("        {}", escape(l))));
            out.push("      </feedback>".into());
            out.push("    </comment>".into());
        }
        out.push("  </file>".into());
    }
    out.push("</review>".into());
    let body = out.join("\n");
    let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat((longest + 1).max(3));
    format!("{PREAMBLE}\n{fence}\n{body}\n{fence}\n")
}

impl Review {
    pub fn comments_on<'a>(&'a self, file: &'a File, line: &'a Line) -> impl DoubleEndedIterator<Item = &'a Comment> {
        self.comments.iter().filter(move |c| c.at.covers(file, line))
    }

    pub fn comment_count(&self, worktree: &str, path: &str) -> usize {
        self.comments.iter().filter(|c| c.at.worktree == worktree && c.at.path == path).count()
    }

    pub fn new_comment_at(&self, file: &File, index: usize) -> Option<&Editing> {
        self.editing.as_ref().filter(|e| e.comment.is_none() && index == self.line && e.at.covers(file, &file.lines[index]))
    }

    pub fn edit_or_create(&mut self) {
        let Some(file) = self.current_file() else { return };
        let (a, b) = self.selected_range();
        let Some(lines) = file.lines.get(a..=b) else { return };
        if let Some(id) = lines.iter().find_map(|line| self.comments_on(file, line).next_back()).map(|c| c.id) {
            self.edit_comment(id);
            return;
        }
        let side = lines[0].side();
        let number = |line: &Line| line.number(side).or(line.number(side.other()));
        let (Some(start), Some(end)) = (number(&lines[0]), number(&lines[lines.len() - 1])) else { return };
        let at = Anchor {
            worktree: file.worktree.clone(),
            worktree_name: file.worktree_name.clone(),
            path: file.path.clone(),
            side,
            start: start.min(end),
            end: start.max(end),
            code: lines.iter().map(|l| l.text.clone()).collect(),
        };
        self.start_editor(Editing { at, comment: None }, "");
    }

    pub fn edit_comment(&mut self, id: usize) {
        let Some(comment) = self.comments.iter().find(|c| c.id == id).cloned() else { return };
        self.start_editor(Editing { at: comment.at, comment: Some(id) }, &comment.body);
    }

    fn start_editor(&mut self, editing: Editing, text: &str) {
        self.editing = Some(editing);
        self.visual = None;
        self.pending = Pending::None;
        self.focus = Focus::Diff;
        self.vim = Vim::editing(text);
        self.field = rune::TextEdit::new(text);
        self.field.set_caret(text.len());
        self.field.focused = true;
    }

    pub fn commit_editor(&mut self) {
        let Some(editing) = self.editing.take() else { return };
        let body = self.field.text.trim().to_owned();
        match editing.comment {
            Some(id) if body.is_empty() => self.comments.retain(|c| c.id != id),
            Some(id) => {
                if let Some(comment) = self.comments.iter_mut().find(|c| c.id == id) {
                    comment.body = body;
                }
            }
            None if body.is_empty() => {}
            None => {
                self.message = format!("Comment added at {}:{}", editing.at.path, editing.at.start);
                self.next_id += 1;
                self.comments.push(Comment { id: self.next_id, at: editing.at, body });
            }
        }
        self.close_editor();
    }

    pub fn close_editor(&mut self) {
        self.editing = None;
        self.pending = Pending::None;
        self.focus = Focus::Diff;
        self.field.focused = false;
    }

    pub fn delete_at_cursor(&mut self) {
        let Some((file, line)) = self.current_file().zip(self.current_line()) else { return };
        let Some((id, at)) = self.comments_on(file, line).next_back().map(|c| (c.id, format!("{}:{}", c.at.path, c.at.start))) else {
            self.message = "No comment on this line".into();
            return;
        };
        self.remove_comment(id);
        self.message = format!("Comment deleted at {at}");
    }

    pub fn remove_comment(&mut self, id: usize) {
        self.comments.retain(|c| c.id != id);
        if self.editing.as_ref().is_some_and(|e| e.comment == Some(id)) {
            self.editing = None;
            self.field.focused = false;
        }
    }

    fn drop_comments(&mut self) -> usize {
        self.editing = None;
        self.visual = None;
        self.field.focused = false;
        std::mem::take(&mut self.comments).len()
    }

    pub fn flush(&mut self) -> Option<String> {
        if self.comments.is_empty() {
            self.message = "No comments to flush".into();
            return None;
        }
        let text = format_review(self.task.as_ref(), &self.comments);
        let count = self.drop_comments();
        self.message = format!("Flushed {count} comment(s) to clipboard");
        Some(text)
    }

    pub fn abort(&mut self) {
        let count = self.drop_comments();
        self.message = if count > 0 { format!("Discarded {count} comment(s)") } else { String::new() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(id: usize, path: &str, start: usize, end: usize, side: Side, code: &str, body: &str) -> Comment {
        let at = Anchor { worktree: "/w".into(), worktree_name: "w".into(), path: path.into(), side, start, end, code: vec![code.into()] };
        Comment { id, at, body: body.into() }
    }

    #[test]
    fn feedback_is_grouped_by_file_escaped_and_fenced() {
        let task = TaskContext { dir: "/t".into(), topic: "a&b".into(), base: "main".into(), branch: "u/x".into(), worktrees: Vec::new() };
        let comments = [
            comment(4, "a.rs", 9, 9, Side::New, "x < y", "why?\n```rust\n```"),
            comment(5, "b.rs", 1, 1, Side::New, "b", "b"),
            comment(6, "a.rs", 2, 3, Side::Old, "gone", "keep"),
        ];
        let out = format_review(Some(&task), &comments);
        let body = out.split_once("````\n").expect("fence").1;
        assert_eq!(
            body,
            "<review task=\"a&amp;b\" branch=\"u/x\" base=\"main\">
  <file path=\"a.rs\" worktree=\"w\" root=\"/w\">
    <comment id=\"1\" lines=\"2-3\" side=\"old\">
      <code>
        gone
      </code>
      <feedback>
        keep
      </feedback>
    </comment>
    <comment id=\"2\" lines=\"9\" side=\"new\">
      <code>
        x &lt; y
      </code>
      <feedback>
        why?
        ```rust
        ```
      </feedback>
    </comment>
  </file>
  <file path=\"b.rs\" worktree=\"w\" root=\"/w\">
    <comment id=\"3\" lines=\"1\" side=\"new\">
      <code>
        b
      </code>
      <feedback>
        b
      </feedback>
    </comment>
  </file>
</review>
````
"
        );
    }
}
