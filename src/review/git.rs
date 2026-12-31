use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use super::Mode;

pub struct Diff {
    pub path: String,
    pub branch: Option<String>,
    pub patch: Result<String, String>,
}

pub struct Definition {
    pub worktree: String,
    pub path: String,
    pub line: usize,
    score: i32,
}

const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_READ_BYTES: u64 = 4 * 1024 * 1024;

fn git(dir: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if err.is_empty() { format!("git exited with {}", out.status) } else { err })
    }
}

fn git_raw(dir: &str, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().ok()?;
    out.status.success().then_some(out.stdout)
}

fn branch_for(dir: &str) -> Option<String> {
    let out = git(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).ok()?;
    let name = out.trim();
    (!name.is_empty() && name != "HEAD").then(|| name.to_owned())
}

fn base_branch(dir: &str) -> Option<String> {
    if let Ok(out) = git(dir, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]) {
        let name = out.trim();
        if let Some(short) = name.strip_prefix("origin/") {
            return Some(short.to_owned());
        }
        if !name.is_empty() {
            return Some(name.to_owned());
        }
    }
    for candidate in ["main", "master", "trunk"] {
        if git(dir, &["rev-parse", "--verify", "--quiet", &format!("{candidate}^{{commit}}")]).is_ok() {
            return Some(candidate.to_owned());
        }
    }
    None
}

fn untracked_patch(dir: &str) -> String {
    let Some(raw) = git_raw(dir, &["ls-files", "--others", "--exclude-standard", "-z"]) else {
        return String::new();
    };
    let mut patch = String::new();
    let root = Path::new(dir);
    for item in raw.split(|&b| b == 0).filter(|item| !item.is_empty()) {
        let Ok(rel) = std::str::from_utf8(item) else { continue };
        let path = root.join(rel);
        let Ok(meta) = fs::metadata(&path) else { continue };
        if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else { continue };
        if bytes.contains(&0) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else { continue };
        let line_count = text.lines().count();
        patch.push_str(&format!(
            "diff --git a/{rel} b/{rel}\nnew file mode 100644\n--- /dev/null\n+++ b/{rel}\n@@ -0,0 +1,{line_count} @@\n"
        ));
        for line in text.split_inclusive('\n') {
            let line = line.strip_suffix('\n').unwrap_or(line);
            let line = line.strip_suffix('\r').unwrap_or(line);
            patch.push('+');
            patch.push_str(line);
            patch.push('\n');
        }
    }
    patch
}

fn working_patch(dir: &str) -> String {
    let mut patch = git(dir, &["diff", "--no-color", "--unified=3", "HEAD", "--"])
        .or_else(|_| git(dir, &["diff", "--no-color", "--unified=3", "--"]))
        .unwrap_or_default();
    patch.push_str(&untracked_patch(dir));
    patch
}

fn branch_patch(dir: &str) -> Result<String, String> {
    let base = base_branch(dir).ok_or("No base branch (main/master) found")?;
    let merge_base = git(dir, &["merge-base", &base, "HEAD"])?;
    let merge_base = merge_base.trim();
    if merge_base.is_empty() {
        return Err(format!("No merge base with {base}"));
    }
    git(dir, &["diff", "--no-color", "--unified=3", merge_base, "HEAD", "--"])
}

pub fn diff(dir: &str, mode: Mode) -> Diff {
    if git(dir, &["rev-parse", "--is-inside-work-tree"]).is_err() {
        return Diff { path: dir.to_owned(), branch: None, patch: Err("Not a git worktree".into()) };
    }
    let patch = match mode {
        Mode::Branch => branch_patch(dir),
        Mode::Working => Ok(working_patch(dir)),
    };
    Diff { path: dir.to_owned(), branch: branch_for(dir), patch }
}

fn safe_join(dir: &str, rel: &str) -> Option<PathBuf> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        return None;
    }
    for component in rel_path.components() {
        if matches!(component, Component::ParentDir | Component::RootDir | Component::Prefix(_)) {
            return None;
        }
    }
    let root = fs::canonicalize(dir).ok()?;
    let joined = root.join(rel_path);
    let canonical = fs::canonicalize(&joined).ok()?;
    canonical.starts_with(&root).then_some(canonical)
}

pub fn read_file(dir: &str, rel: &str) -> Result<String, String> {
    let path = safe_join(dir, rel).ok_or("Path is outside the worktree")?;
    let meta = fs::metadata(&path).map_err(|_| "File not found")?;
    if !meta.is_file() {
        return Err("Not a file".into());
    }
    if meta.len() > MAX_READ_BYTES {
        return Err("File is too large".into());
    }
    let bytes = fs::read(&path).map_err(|e| e.to_string())?;
    if bytes.contains(&0) {
        return Err("Binary file".into());
    }
    String::from_utf8(bytes).map_err(|_| "File is not UTF-8".into())
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$')
}

fn contains_ident(line: &str, word: &str) -> bool {
    let mut start = 0;
    while let Some(at) = line[start..].find(word) {
        let i = start + at;
        let before = line[..i].chars().next_back();
        let after = line[i + word.len()..].chars().next();
        if !before.is_some_and(is_ident_char) && !after.is_some_and(is_ident_char) {
            return true;
        }
        start = i + word.len();
        if start >= line.len() {
            break;
        }
    }
    false
}

fn first_ident(text: &str) -> &str {
    let mut rest = text.trim_start();
    for prefix in ["*", "&", "mut ", "const ", "async ", "unsafe ", "extern "] {
        if let Some(after) = rest.strip_prefix(prefix) {
            rest = after.trim_start();
        }
    }
    let end = rest.find(|c: char| !is_ident_char(c)).unwrap_or(rest.len());
    &rest[..end]
}

fn definition_score(line: &str, word: &str) -> i32 {
    if !contains_ident(line, word) {
        return 0;
    }
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') || (trimmed.starts_with('#') && !trimmed.starts_with("#[")) {
        return 0;
    }
    let keywords = [
        "func ", "fn ", "def ", "class ", "struct ", "enum ", "interface ", "type ", "trait ",
        "impl ", "const ", "static ", "let ", "var ", "function ", "macro_rules!",
    ];
    let mut probe = trimmed;
    loop {
        let mut stripped = false;
        for modifier in ["pub ", "pub(crate) ", "pub(super) ", "export ", "default ", "async ", "unsafe ", "extern ", "public ", "private ", "protected ", "override ", "readonly ", "declare "] {
            if let Some(rest) = probe.strip_prefix(modifier) {
                probe = rest.trim_start();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    for keyword in keywords {
        if let Some(rest) = probe.strip_prefix(keyword)
            && first_ident(rest) == word
        {
            return 3;
        }
    }
    if let Some(stripped) = trimmed.strip_prefix(word) {
        let rest = stripped.trim_start();
        if rest.starts_with('=') || rest.starts_with(':') || rest.starts_with('(') {
            return 2;
        }
    }
    if trimmed.starts_with("module.exports") && contains_ident(trimmed, word) {
        return 2;
    }
    0
}

pub fn definition(dirs: &[String], word: &str) -> Option<Definition> {
    let word = word.trim();
    if word.is_empty() || word.len() > 128 || !word.chars().all(is_ident_char) {
        return None;
    }
    let mut best: Option<Definition> = None;
    let mut offer = |worktree: &str, path: &str, line: usize, code: &str| {
        let score = definition_score(code, word);
        if score > best.as_ref().map_or(0, |b| b.score) {
            best = Some(Definition { worktree: worktree.to_owned(), path: path.to_owned(), line, score });
        }
    };
    for dir in dirs {
        if let Some(raw) = git_raw(dir, &["grep", "-n", "-I", "-F", "--", word]) {
            for line in String::from_utf8_lossy(&raw).lines() {
                let mut parts = line.splitn(3, ':');
                let (Some(path), Some(number), Some(code)) = (parts.next(), parts.next(), parts.next()) else { continue };
                if let Ok(number) = number.parse() {
                    offer(dir, path, number, code);
                }
            }
        }
        let Some(raw) = git_raw(dir, &["ls-files", "--others", "--exclude-standard", "-z"]) else { continue };
        for item in raw.split(|&b| b == 0).filter(|item| !item.is_empty()) {
            let Ok(rel) = std::str::from_utf8(item) else { continue };
            let Ok(text) = read_file(dir, rel) else { continue };
            for (i, code) in text.lines().enumerate() {
                offer(dir, rel, i + 1, code);
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::temp_dir;

    #[test]
    fn scores_common_declarations() {
        assert!(definition_score("fn main() {", "main") > 0);
        assert!(definition_score("pub struct Foo {", "Foo") > 0);
        assert!(definition_score("export function render() {}", "render") > 0);
        assert!(definition_score("const value = compute();", "value") > 0);
        assert_eq!(definition_score("compute(value);", "value"), 0);
        assert_eq!(definition_score("// fn main() {", "main"), 0);
    }

    #[test]
    fn ident_matching_respects_boundaries() {
        assert!(contains_ident("foo bar", "bar"));
        assert!(!contains_ident("foobar", "bar"));
        assert!(!contains_ident("bar_baz", "bar"));
    }

    #[test]
    fn read_file_stays_inside_worktree() {
        let dir = temp_dir("read");
        fs::write(dir.join("a.txt"), "hello").unwrap();
        assert_eq!(read_file(&dir.to_string_lossy(), "a.txt").as_deref(), Ok("hello"));
        assert!(read_file(&dir.to_string_lossy(), "../a.txt").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn definitions_search_untracked_files() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let dir = temp_dir("defs");
        let init = Command::new("git").arg("-C").arg(&dir).args(["init", "-q"]).status();
        if !init.is_ok_and(|s| s.success()) {
            let _ = fs::remove_dir_all(&dir);
            return;
        }
        fs::write(dir.join("main.rs"), "fn helper() {}\n\npub fn target() {}\n").unwrap();
        let found = definition(&[dir.to_string_lossy().into_owned()], "target").unwrap();
        assert_eq!((found.path.as_str(), found.line), ("main.rs", 3));
        let _ = fs::remove_dir_all(&dir);
    }
}
