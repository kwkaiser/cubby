use std::collections::{BTreeMap, HashSet};

use super::patch::{File, Worktree};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Repo,
    Dir,
    File,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub kind: RowKind,
    pub worktree: String,
    pub path: String,
    pub name: String,
    pub depth: usize,
    pub collapsed: bool,
    pub expandable: bool,
}

impl Row {
    pub fn key(&self) -> String {
        match self.kind {
            RowKind::Repo => format!("wt-{}", self.worktree),
            RowKind::Dir => format!("dir-{}-{}", self.worktree, self.path),
            RowKind::File => format!("file-{}-{}", self.worktree, self.path),
        }
    }
}

pub type Folded = HashSet<(String, String)>;

#[derive(Default)]
struct Dir<'a> {
    dirs: BTreeMap<&'a str, Dir<'a>>,
    files: BTreeMap<&'a str, &'a File>,
}

pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn append(rows: &mut Vec<Row>, worktree: &str, path: &str, dir: &Dir<'_>, depth: usize, folded: &Folded) {
    for (name, child) in &dir.dirs {
        let path = if path.is_empty() { (*name).to_owned() } else { format!("{path}/{name}") };
        let collapsed = folded.contains(&(worktree.to_owned(), path.clone()));
        rows.push(Row { kind: RowKind::Dir, worktree: worktree.to_owned(), path: path.clone(), name: (*name).to_owned(), depth, collapsed, expandable: true });
        if !collapsed {
            append(rows, worktree, &path, child, depth + 1, folded);
        }
    }
    for (name, file) in &dir.files {
        rows.push(Row {
            kind: RowKind::File,
            worktree: worktree.to_owned(),
            path: file.path.clone(),
            name: (*name).to_owned(),
            depth,
            collapsed: false,
            expandable: false,
        });
    }
}

pub fn rows(worktrees: &[Worktree], folded: &Folded) -> Vec<Row> {
    let mut rows = Vec::new();
    for worktree in worktrees {
        let expandable = !worktree.files.is_empty();
        let collapsed = expandable && folded.contains(&(worktree.path.clone(), String::new()));
        rows.push(Row {
            kind: RowKind::Repo,
            worktree: worktree.path.clone(),
            path: String::new(),
            name: worktree.name.clone(),
            depth: 0,
            collapsed,
            expandable,
        });
        if collapsed {
            continue;
        }
        let mut root = Dir::default();
        for file in &worktree.files {
            let (dirs, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
            let dir = dirs.split('/').filter(|d| !d.is_empty()).fold(&mut root, |dir, name| dir.dirs.entry(name).or_default());
            dir.files.insert(name, file);
        }
        append(&mut rows, &worktree.path, "", &root, 1, folded);
    }
    rows
}
