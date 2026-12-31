use super::*;
use crate::testing::{app, session, temp_dir};
use rune::{El, Key, KeyEvent, Mods};

fn text(name: &str) -> KeyEvent {
    KeyEvent { key: Key::Text(name.into()), mods: Mods::NONE }
}

fn tree_keys(el: &El, out: &mut Vec<String>) {
    if let Some(k) = el.key_ref() {
        out.push(k.to_owned());
    }
    for c in &el.children {
        tree_keys(c, out);
    }
}

struct Fixture {
    s: App,
    tx: Tx,
    root: std::path::PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Fixture {
    fn open(name: &str, repos: &[(&str, &[(&str, &str)])]) -> Self {
        let root = temp_dir(&format!("review-{name}"));
        let task = root.join("task");
        for (repo, files) in repos {
            let repo = task.join(repo);
            for (path, body) in *files {
                let path = repo.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, body).unwrap();
            }
            let out = std::process::Command::new("git").arg("-C").arg(&repo).args(["init", "-q"]).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
        std::fs::write(task.join(".tmt"), "topic=t\nbase=main\nbranch=u/me/t-1\n").unwrap();
        let mut s = app();
        let dir = task.join(repos[0].0).to_string_lossy().into_owned();
        s.sessions.push(session("ses_a", "A", &dir, 100));
        s.active = Some("ses_a".into());
        s.directory = dir;
        s.panel = Some(Panel::Review);
        s.edit.focused = false;
        let mut review = Fixture { s, tx: Tx::default(), root };
        for _ in 0..200 {
            if review.keys().iter().any(|k| k.starts_with("file-")) {
                return review;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("review did not load");
    }

    fn keys(&mut self) -> Vec<String> {
        let mut keys = Vec::new();
        tree_keys(&self.el(), &mut keys);
        keys
    }

    fn el(&mut self) -> El {
        poll(&mut self.s, &mut self.tx);
        panel(&self.s, &session_view::palette::pal(true))
    }

    fn typed(&mut self, ev: &KeyEvent) {
        assert!(keys::field_key(&mut self.s, ev, &mut self.tx));
    }

    fn press(&mut self, keys: &[&str]) {
        for name in keys {
            let ev = match *name {
                "Tab" => KeyEvent { key: Key::Tab, mods: Mods::NONE },
                "S-Tab" => KeyEvent { key: Key::Tab, mods: Mods { shift: true, ..Mods::NONE } },
                "Enter" => KeyEvent { key: Key::Enter, mods: Mods::NONE },
                "C-w" => KeyEvent { key: Key::Text("w".into()), mods: Mods { ctrl: true, ..Mods::NONE } },
                name => text(name),
            };
            assert!(key(&mut self.s, &ev, &mut self.tx), "{name}");
        }
    }

    fn rows(&mut self) -> Vec<String> {
        let task = self.root.join("task").to_string_lossy().into_owned();
        self.keys()
            .into_iter()
            .filter(|k| ["wt-", "dir-", "file-"].iter().any(|p| k.starts_with(p)))
            .map(|k| k.split_once(&task).map_or(k.clone(), |(_, rest)| rest.trim_start_matches('/').to_owned()))
            .collect()
    }

    fn viewed(&mut self) -> String {
        let task = self.root.join("task").to_string_lossy().into_owned();
        let key = self.keys().into_iter().find(|k| k.starts_with("task-review-view-/")).expect("open file");
        key.split_once(&task).unwrap().1.trim_start_matches('/').to_owned()
    }
}

const REPOS: &[(&str, &[(&str, &str)])] = &[
    ("one", &[("docs/c.md", "doc\n"), ("src/a.rs", "fn a() {}\n"), ("src/nested/b.rs", "fn b() {}\n")]),
    ("two", &[("z.py", "def z(): pass\n")]),
];

#[test]
fn review_sidebar_collapses_with_h_and_expands_with_l() {
    let mut r = Fixture::open("collapse", REPOS);
    let all = ["one", "one-docs", "one-docs/c.md", "one-src", "one-src/nested", "one-src/nested/b.rs", "one-src/a.rs", "two", "two-z.py"];
    assert_eq!(r.rows(), all);
    r.press(&["C-w", "h", "g", "g", "j", "h"]);
    assert_eq!(r.rows(), ["one", "one-docs", "one-src", "one-src/nested", "one-src/nested/b.rs", "one-src/a.rs", "two", "two-z.py"]);
    r.press(&["j", "h"]);
    assert_eq!(r.rows(), ["one", "one-docs", "one-src", "two", "two-z.py"]);
    r.press(&["j", "j", "Enter"]);
    assert_eq!(r.viewed(), "two-z.py");
    r.press(&["C-w", "h", "k", "k", "l", "k", "l"]);
    assert_eq!(r.rows(), all);
}

#[test]
fn review_sidebar_h_on_a_file_collapses_its_directory_then_its_repo() {
    let mut r = Fixture::open("parents", REPOS);
    r.press(&["C-w", "h", "g", "g", "j", "j", "j", "j", "j", "h"]);
    assert_eq!(r.rows(), ["one", "one-docs", "one-docs/c.md", "one-src", "one-src/nested", "one-src/a.rs", "two", "two-z.py"]);
    r.press(&["h"]);
    assert_eq!(r.rows(), ["one", "one-docs", "one-docs/c.md", "one-src", "two", "two-z.py"]);
    r.press(&["h"]);
    assert_eq!(r.rows(), ["one", "two", "two-z.py"]);
    r.press(&["j", "j", "l"]);
    assert_eq!(r.viewed(), "two-z.py");
}

#[test]
fn review_tab_moves_the_viewed_file_and_keeps_the_pane() {
    let mut r = Fixture::open("tab", REPOS);
    let order = ["one-docs/c.md", "one-src/nested/b.rs", "one-src/a.rs", "two-z.py"];
    assert_eq!(r.viewed(), order[0]);
    for file in order[1..].iter().chain(&order[..1]) {
        r.press(&["Tab"]);
        assert_eq!(r.viewed(), *file);
    }
    r.press(&["S-Tab"]);
    assert_eq!(r.viewed(), order[3]);
    r.press(&["Tab", "C-w", "h", "Tab"]);
    assert_eq!(r.viewed(), order[1]);
    r.press(&["h"]);
    assert!(!r.rows().contains(&"one-src/nested/b.rs".to_owned()));
    r.press(&["S-Tab", "Tab"]);
    assert_eq!(r.viewed(), order[2]);
}

#[test]
fn review_highlights_code_by_language() {
    fn find<'a>(el: &'a El, key: &str) -> Option<&'a El> {
        if el.key_ref() == Some(key) {
            return Some(el);
        }
        el.children.iter().find_map(|c| find(c, key))
    }
    let mut r = Fixture::open("syntax", REPOS);
    r.press(&["Tab"]);
    let el = r.el();
    assert!(!find(&el, "code-0").expect("code line").text.as_ref().expect("text").spans.is_empty());
}

#[test]
fn review_enter_toggles_directories_and_definitions_reveal_their_file() {
    let mut r = Fixture::open("tree", &[(
        "repo",
        &[("docs/c.md", "doc\n"), ("root.txt", "root\n"), ("src/a.ts", "nestedSymbol();\n"), ("src/nested/b.ts", "export const nestedSymbol = 2;\n")],
    )]);
    let has = |r: &mut Fixture, row: &str| r.rows().iter().any(|k| k == row);
    r.press(&["C-w", "h", "g", "g", "j", "Enter"]);
    assert!(has(&mut r, "repo-docs") && !has(&mut r, "repo-docs/c.md"));
    r.press(&["Enter"]);
    assert!(has(&mut r, "repo-docs/c.md"));
    r.press(&["j", "j", "j", "Enter"]);
    assert!(!has(&mut r, "repo-src/nested/b.ts") && has(&mut r, "repo-src/a.ts"));
    r.press(&["j", "Enter"]);
    assert_eq!(r.viewed(), "repo-src/a.ts");
    r.press(&["g", "d"]);
    for _ in 0..200 {
        if has(&mut r, "repo-src/nested/b.ts") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(r.viewed(), "repo-src/nested/b.ts");
    r.press(&["C-w", "h", "G", "Enter"]);
    assert_eq!(r.viewed(), "repo-root.txt");
}

#[test]
fn comments_are_written_edited_and_copied() {
    let mut r = Fixture::open("comments", REPOS);
    r.press(&["Tab", "c"]);
    assert!(r.s.review.field.focused);
    r.s.review.field.insert("needs <docs>");
    let escape = KeyEvent { key: Key::Escape, mods: Mods::NONE };
    let enter = KeyEvent { key: Key::Enter, mods: Mods::NONE };
    r.typed(&escape);
    r.typed(&text("0"));
    r.typed(&text("x"));
    r.typed(&enter);
    assert!(!r.s.review.field.focused);
    assert_eq!(r.s.review.comments[0].body, "eeds <docs>");
    assert!(r.keys().contains(&"comment-1-0".to_owned()));
    r.press(&["c"]);
    assert_eq!(r.s.review.field.text, "eeds <docs>");
    r.typed(&escape);
    r.typed(&escape);
    r.press(&["r", "l"]);
    assert!(r.keys().contains(&"split-comment-1-0".to_owned()));
    let copied = r.s.review.flush().expect("feedback");
    assert!(copied.contains("path=\"src/nested/b.rs\"") && copied.contains("eeds &lt;docs&gt;"), "{copied}");
    assert!(r.s.review.comments.is_empty());
}

#[test]
fn a_changed_file_reloads_without_losing_the_line() {
    let mut r = Fixture::open("reload", &[("one", &[("a.txt", "one\ntwo\nthree\n")])]);
    r.press(&["j", "j"]);
    std::fs::write(r.root.join("task/one/a.txt"), "zero\none\ntwo\nthree\n").unwrap();
    r.press(&["R"]);
    for _ in 0..200 {
        if r.el().children.len() > 1 && r.s.review.current_file().is_some_and(|f| f.lines.len() == 4) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(r.s.review.current_file().map(|f| f.lines.len()), Some(4));
    assert_eq!(r.s.review.line, 2);
    assert!(r.s.review.message.is_empty());
}
