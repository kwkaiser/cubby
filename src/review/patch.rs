use std::hash::{Hash, Hasher};

use super::Mode;
use super::git::Diff;
use super::highlight::{self, Spans};
use crate::tmt::TaskContext;

const MAX_LINE_SPANS: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Side {
    Old,
    New,
}

impl Side {
    pub fn name(self) -> &'static str {
        match self {
            Side::Old => "old",
            Side::New => "new",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Side::Old => Side::New,
            Side::New => Side::Old,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LineKind {
    Context,
    Add,
    Del,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Modified,
    Added,
    Deleted,
    Renamed,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Line {
    pub kind: LineKind,
    pub old: Option<usize>,
    pub new: Option<usize>,
    pub text: String,
    pub hunk: usize,
}

impl Line {
    pub fn number(&self, side: Side) -> Option<usize> {
        match side {
            Side::Old => self.old,
            Side::New => self.new,
        }
    }

    pub fn side(&self) -> Side {
        if self.kind == LineKind::Del { Side::Old } else { Side::New }
    }

    pub fn shown_number(&self) -> Option<usize> {
        self.new.or(self.old)
    }
}

#[derive(Clone, Debug)]
pub struct File {
    pub worktree: String,
    pub worktree_name: String,
    pub path: String,
    pub status: Status,
    pub additions: usize,
    pub deletions: usize,
    pub lines: Vec<Line>,
    pub hunks: Vec<String>,
    pub spans: Vec<Spans>,
}

impl File {
    fn new(worktree: &str, worktree_name: &str) -> Self {
        File {
            worktree: worktree.to_owned(),
            worktree_name: worktree_name.to_owned(),
            path: String::new(),
            status: Status::Modified,
            additions: 0,
            deletions: 0,
            lines: Vec::new(),
            hunks: Vec::new(),
            spans: Vec::new(),
        }
    }

    pub fn whole(worktree: &str, worktree_name: &str, path: &str, text: &str) -> Self {
        let lines = text.lines().enumerate().map(|(i, text)| Line { kind: LineKind::Context, old: None, new: Some(i + 1), text: text.to_owned(), hunk: 0 });
        let mut file = File { path: path.to_owned(), lines: lines.collect(), hunks: vec!["@@ file @@".into()], ..File::new(worktree, worktree_name) };
        file.highlight();
        file
    }

    fn highlight(&mut self) {
        let mut blocks = vec![Vec::new(); self.hunks.len() * 2];
        let places: Vec<(usize, usize)> = self
            .lines
            .iter()
            .map(|line| {
                let old = line.hunk * 2;
                if line.kind != LineKind::Add {
                    blocks[old].push(line.text.as_str());
                }
                if line.kind != LineKind::Del {
                    blocks[old + 1].push(line.text.as_str());
                }
                let block = old + usize::from(line.kind != LineKind::Del);
                (block, blocks[block].len() - 1)
            })
            .collect();
        let sources: Vec<String> = blocks.iter().map(|block| block.join("\n")).collect();
        let mut spans = highlight::blocks(&self.path, &sources);
        self.spans = places
            .into_iter()
            .map(|(block, row)| spans.get_mut(block).and_then(|rows| rows.get_mut(row)).map(std::mem::take).filter(|s| s.len() <= MAX_LINE_SPANS).unwrap_or_default())
            .collect();
    }
}

#[derive(Clone, Debug)]
pub struct Worktree {
    pub path: String,
    pub name: String,
    pub error: Option<String>,
    pub branch: Option<String>,
    pub files: Vec<File>,
}

fn header_path(line: &str, prefix: &str) -> Option<String> {
    let path = line.split('\t').next().unwrap_or_default().trim();
    (path != "/dev/null").then(|| path.strip_prefix(prefix).unwrap_or(path).to_owned())
}

fn hunk_start(line: &str) -> Option<(usize, usize)> {
    let (ranges, _) = line.strip_prefix("@@ -")?.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let start = |range: &str| range.split(',').next()?.parse().ok();
    Some((start(old)?, start(new)?))
}

pub fn parse(worktree: &str, worktree_name: &str, patch: &str) -> Vec<File> {
    let mut files: Vec<File> = Vec::new();
    let mut old_path = None;
    let (mut old, mut new) = (0, 0);
    for line in patch.lines() {
        if line.starts_with("diff --git ") {
            files.push(File::new(worktree, worktree_name));
            old_path = None;
            continue;
        }
        let Some(file) = files.last_mut() else { continue };
        if line.starts_with("@@")
            && let Some(start) = hunk_start(line)
        {
            (old, new) = start;
            file.hunks.push(line.to_owned());
            continue;
        }
        if file.hunks.is_empty() {
            if line.starts_with("new file mode") {
                file.status = Status::Added;
            } else if line.starts_with("deleted file mode") {
                file.status = Status::Deleted;
            } else if line.starts_with("rename from ") {
                file.status = Status::Renamed;
            } else if let Some(path) = line.strip_prefix("--- ") {
                old_path = header_path(path, "a/");
            } else if let Some(path) = line.strip_prefix("+++ ") {
                file.path = header_path(path, "b/").or_else(|| old_path.take()).unwrap_or_default();
            }
            continue;
        }
        let hunk = file.hunks.len() - 1;
        let (kind, text) = match line.split_at_checked(1) {
            Some(("+", text)) => (LineKind::Add, text),
            Some(("-", text)) => (LineKind::Del, text),
            Some((" ", text)) => (LineKind::Context, text),
            _ => continue,
        };
        let numbered = |on: bool, at: &mut usize| {
            on.then(|| {
                *at += 1;
                *at - 1
            })
        };
        file.additions += usize::from(kind == LineKind::Add);
        file.deletions += usize::from(kind == LineKind::Del);
        file.lines.push(Line {
            kind,
            old: numbered(kind != LineKind::Add, &mut old),
            new: numbered(kind != LineKind::Del, &mut new),
            text: text.to_owned(),
            hunk,
        });
    }
    files.retain(|f| !f.path.is_empty() && !f.hunks.is_empty());
    for file in &mut files {
        file.highlight();
    }
    files
}

pub fn load(task: &TaskContext, mode: Mode) -> (Vec<Worktree>, u64) {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let worktrees = task
        .worktrees
        .iter()
        .map(|worktree| {
            let Diff { path, branch, patch } = super::git::diff(&worktree.path, mode);
            (&path, &branch, &patch).hash(&mut h);
            let files = parse(&path, &worktree.name, patch.as_deref().unwrap_or_default());
            Worktree { path, name: worktree.name.clone(), error: patch.err(), branch, files }
        })
        .collect();
    (worktrees, h.finish())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitRow {
    pub left: Option<usize>,
    pub right: Option<usize>,
}

pub fn split_rows(file: &File) -> Vec<SplitRow> {
    let run = |from: usize, kind: LineKind| from + file.lines[from..].iter().take_while(|l| l.kind == kind).count();
    let mut rows = Vec::new();
    let mut i = 0;
    while i < file.lines.len() {
        if file.lines[i].kind == LineKind::Context {
            rows.push(SplitRow { left: Some(i), right: Some(i) });
            i += 1;
            continue;
        }
        let adds = run(i, LineKind::Del);
        let end = run(adds, LineKind::Add);
        for k in 0..(adds - i).max(end - adds) {
            rows.push(SplitRow { left: (i + k < adds).then_some(i + k), right: (adds + k < end).then_some(adds + k) });
        }
        i = end;
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,3 +1,4 @@ fn x\n one\n--- two\n+++ three\n+four\n five\n@@ -9 +10 @@\n-x\n\\ No newline at end of file\n+y\ndiff --git a/old.md b/old.md\ndeleted file mode 100644\n--- a/old.md\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\ndiff --git a/n b/m\nrename from n\nrename to m\n--- a/n\n+++ b/m\n@@ -1 +1 @@\n-a\n+b\n";

    #[test]
    fn parses_files_hunks_and_line_numbers() {
        let files = parse("/w", "w", PATCH);
        let named: Vec<_> = files.iter().map(|f| (f.path.as_str(), f.status, f.additions, f.deletions)).collect();
        assert_eq!(named, [("a.rs", Status::Modified, 3, 2), ("old.md", Status::Deleted, 0, 1), ("m", Status::Renamed, 1, 1)]);
        let lines: Vec<_> = files[0].lines.iter().map(|l| (l.old, l.new, l.text.as_str(), l.hunk)).collect();
        assert_eq!(
            lines,
            [
                (Some(1), Some(1), "one", 0),
                (Some(2), None, "-- two", 0),
                (None, Some(2), "++ three", 0),
                (None, Some(3), "four", 0),
                (Some(3), Some(4), "five", 0),
                (Some(9), None, "x", 1),
                (None, Some(10), "y", 1),
            ]
        );
    }

    #[test]
    fn split_rows_pair_removed_and_added_lines() {
        let rows = split_rows(&parse("/w", "w", PATCH)[0]);
        let pairs: Vec<_> = rows.iter().map(|r| (r.left, r.right)).collect();
        assert_eq!(pairs, [(Some(0), Some(0)), (Some(1), Some(2)), (None, Some(3)), (Some(4), Some(4)), (Some(5), Some(6))]);
    }
}
