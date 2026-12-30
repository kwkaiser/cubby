use super::*;
use crate::testing::{app, session, temp_dir};
use app::Panel;
use rune::{Key, Mods};

fn escape() -> KeyEvent {
    KeyEvent { key: Key::Escape, mods: Mods::NONE }
}

fn text(name: &str) -> KeyEvent {
    KeyEvent { key: Key::Text(name.into()), mods: Mods::NONE }
}

fn press(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if on_key_capture(s, ev, tx) {
        return true;
    }
    on_key(s, ev, tx)
}

fn task_review_panel(s: &mut App) -> Panel {
    let disabled = s.cfg.disabled_plugins.clone();
    let options = s.cfg.plugins.clone();
    s.plugins.boot(&disabled, options, None);
    s.review_panel().expect("task review panel")
}

#[test]
fn escape_closes_side_panel_and_fullscreen_then_returns_to_session() {
    let mut s = app();
    let mut tx = Tx::default();
    s.panel = Some(Panel::Steps);
    s.panel_fullscreen = true;
    s.edit.focused = false;
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, None);
    assert!(!s.panel_fullscreen);
    assert!(s.edit.focused);
    assert!(!press(&mut s, &escape(), &mut tx));
}

fn leader_sequence(s: &mut App, keys: [&str; 2], tx: &mut Tx) {
    let leader = KeyEvent {
        key: Key::Text("a".into()),
        mods: Mods { ctrl: true, cmd: rune::KeyPlatform::current() != rune::KeyPlatform::Mac, ..Mods::NONE },
    };
    assert!(press(s, &leader, tx));
    for key in keys {
        assert!(press(s, &text(key), tx));
    }
}

#[test]
fn leader_d_sequences_toggle_panels_and_return_to_the_session() {
    let mut s = app();
    let mut tx = Tx::default();
    let review = task_review_panel(&mut s);
    let context = Panel::Plugin(s.plugins.find("context").expect("context plugin") as u16, 0);
    s.sessions.push(session("ses_a", "A", "/tmp", 100));
    s.active = Some("ses_a".into());
    s.edit.focused = true;
    for (key, panel, fullscreen) in [("r", review, true), ("s", Panel::Steps, false), ("c", context, false)] {
        leader_sequence(&mut s, ["d", key], &mut tx);
        assert_eq!(s.panel, Some(panel), "{key}");
        assert_eq!(s.panel_fullscreen(), fullscreen, "{key}");
        leader_sequence(&mut s, ["d", key], &mut tx);
        assert_eq!(s.panel, None, "{key}");
        assert!(s.edit.focused, "{key}");
    }
    leader_sequence(&mut s, ["d", "r"], &mut tx);
    leader_sequence(&mut s, ["d", "c"], &mut tx);
    assert_eq!(s.panel, Some(context));
    leader_sequence(&mut s, ["d", "r"], &mut tx);
    assert_eq!(s.panel, Some(review));
    assert!(s.panel_fullscreen());
}

#[test]
fn leader_d_voice_toggles_the_voice_panel() {
    let mut s = app();
    let mut tx = Tx::default();
    s.sessions.push(session("ses_a", "A", "/tmp", 100));
    s.active = Some("ses_a".into());
    s.edit.focused = true;
    leader_sequence(&mut s, ["d", "v"], &mut tx);
    assert_eq!(s.panel, Some(Panel::Voice));
    assert!(!s.edit.focused);
    leader_sequence(&mut s, ["d", "v"], &mut tx);
    assert_eq!(s.panel, None);
    assert!(s.edit.focused);
    leader_sequence(&mut s, ["d", "v"], &mut tx);
    assert_eq!(s.panel, Some(Panel::Voice));
    s.panel = Some(Panel::Steps);
    leader_sequence(&mut s, ["d", "v"], &mut tx);
    assert_eq!(s.panel, Some(Panel::Voice));
}

#[test]
fn steps_toggle_follows_the_active_session() {
    let mut s = app();
    let mut tx = Tx::default();
    s.active = Some("ses_a".into());
    leader_sequence(&mut s, ["d", "s"], &mut tx);
    s.active = Some("ses_b".into());
    leader_sequence(&mut s, ["d", "s"], &mut tx);
    assert_eq!(s.panel, Some(Panel::Steps));
    assert_eq!(s.steps, Some(("ses_b".into(), None)));
    leader_sequence(&mut s, ["d", "s"], &mut tx);
    assert_eq!(s.panel, None);
}

#[test]
fn toggling_review_keeps_a_comment_in_progress() {
    let mut s = app();
    let mut tx = Tx::default();
    let panel = task_review_panel(&mut s);
    s.panel = Some(panel);
    s.edit.focused = false;
    s.plugin_field = rune::TextEdit::new("half a thought");
    s.plugin_field.focused = true;
    s.plugin_field_normal = true;
    leader_sequence(&mut s, ["d", "r"], &mut tx);
    assert!(!s.plugin_field.focused && !s.plugin_field_normal && s.edit.focused);
    leader_sequence(&mut s, ["d", "c"], &mut tx);
    assert!(!s.plugin_field.focused);
    leader_sequence(&mut s, ["d", "r"], &mut tx);
    assert!(s.plugin_field.focused && s.plugin_field_normal && !s.edit.focused);
    assert_eq!(s.plugin_field.text, "half a thought");
}

#[test]
fn escape_closes_plugin_dialog_before_panel() {
    let mut s = app();
    let mut tx = Tx::default();
    let panel = task_review_panel(&mut s);
    s.panel = Some(panel);
    s.panel_fullscreen = true;
    s.plugin_dialog = Some(("context:raw".into(), serde_json::Value::Null));
    s.edit.focused = false;
    assert!(press(&mut s, &escape(), &mut tx));
    assert!(s.plugin_dialog.is_none());
    assert_eq!(s.panel, Some(panel));
    assert!(s.panel_fullscreen);
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, None);
    assert!(!s.panel_fullscreen);
}

#[test]
fn task_review_escape_clears_inner_state_then_closes_drawer() {
    let mut s = app();
    let mut tx = Tx::default();
    let panel = task_review_panel(&mut s);
    s.panel = Some(panel);
    s.edit.focused = false;
    assert!(press(&mut s, &text("v"), &mut tx));
    assert_eq!(s.panel, Some(panel));
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, Some(panel));
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, None);
    assert!(s.edit.focused);
}

#[test]
fn task_review_escape_closes_drawer_when_nothing_inner_is_open() {
    let mut s = app();
    let mut tx = Tx::default();
    let panel = task_review_panel(&mut s);
    s.panel = Some(panel);
    s.panel_fullscreen = true;
    s.edit.focused = false;
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, None);
    assert!(!s.panel_fullscreen);
}

#[test]
fn inner_dialog_wins_over_task_review_escape_state() {
    let mut s = app();
    let mut tx = Tx::default();
    let panel = task_review_panel(&mut s);
    s.panel = Some(panel);
    s.edit.focused = false;
    assert!(press(&mut s, &text("v"), &mut tx));
    s.plugin_dialog = Some(("context:raw".into(), serde_json::Value::Null));
    assert!(press(&mut s, &escape(), &mut tx));
    assert!(s.plugin_dialog.is_none());
    assert_eq!(s.panel, Some(panel));
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, Some(panel));
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, None);
}

#[test]
fn nav_mode_consumes_escape_before_panel_close() {
    let mut s = app();
    let mut tx = Tx::default();
    s.sessions.push(session("ses_a", "A", "/tmp", 100));
    s.active = Some("ses_a".into());
    s.panel = Some(Panel::Steps);
    s.edit.focused = false;
    s.nav = s.current_item();
    assert!(press(&mut s, &escape(), &mut tx));
    assert!(s.nav.is_none());
    assert_eq!(s.panel, Some(Panel::Steps));
    assert!(press(&mut s, &escape(), &mut tx));
    assert_eq!(s.panel, None);
}

#[test]
fn focused_plugin_field_and_pickers_own_escape_before_panel_close() {
    let mut s = app();
    let mut tx = Tx::default();
    let panel = task_review_panel(&mut s);
    s.panel = Some(panel);
    s.edit.focused = false;
    s.plugin_field.focused = true;
    assert!(!on_key_capture(&mut s, &escape(), &mut tx));
    s.plugin_field.focused = false;

    s.open_tag_picker("", &mut tx);
    assert!(!on_key_capture(&mut s, &escape(), &mut tx));
}

fn tree_keys(el: &rune::El, out: &mut Vec<String>) {
    if let Some(k) = el.key_ref() {
        out.push(k.to_owned());
    }
    for c in &el.children {
        tree_keys(c, out);
    }
}

struct Review {
    s: App,
    tx: Tx,
    pi: u16,
    root: std::path::PathBuf,
}

impl Drop for Review {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Review {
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
        let panel = task_review_panel(&mut s);
        let Panel::Plugin(pi, _) = panel else { unreachable!() };
        s.panel = Some(panel);
        s.edit.focused = false;
        let mut review = Review { s, tx: Tx::default(), pi, root };
        for _ in 0..200 {
            if review.keys().iter().any(|k| k.starts_with("file-")) {
                return review;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("review did not load");
    }

    fn keys(&mut self) -> Vec<String> {
        render_tree(&mut self.s, self.pi, &mut self.tx)
    }

    fn el(&mut self) -> rune::El {
        self.s.sync_plugins(&mut self.tx);
        crate::bridge::plugin_panel(&self.s, self.pi)
    }

    fn press(&mut self, keys: &[&str]) {
        for key in keys {
            let ev = match *key {
                "Tab" => KeyEvent { key: Key::Tab, mods: Mods::NONE },
                "S-Tab" => KeyEvent { key: Key::Tab, mods: Mods { shift: true, ..Mods::NONE } },
                "Enter" => KeyEvent { key: Key::Enter, mods: Mods::NONE },
                "C-w" => KeyEvent { key: Key::Text("w".into()), mods: Mods { ctrl: true, ..Mods::NONE } },
                key => text(key),
            };
            assert!(self.s.plugin_panel_key(&ev, &mut self.tx), "{key}");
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
    let mut r = Review::open("collapse", REPOS);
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
    let mut r = Review::open("parents", REPOS);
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
    let mut r = Review::open("tab", REPOS);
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
    fn find<'a>(el: &'a rune::El, key: &str) -> Option<&'a rune::El> {
        if el.key_ref() == Some(key) {
            return Some(el);
        }
        el.children.iter().find_map(|c| find(c, key))
    }
    let mut r = Review::open("syntax", REPOS);
    r.press(&["Tab"]);
    let el = r.el();
    assert!(!find(&el, "code-0").expect("code line").text.as_ref().expect("text").spans.is_empty());
}

fn render_tree(s: &mut App, pi: u16, tx: &mut Tx) -> Vec<String> {
    s.sync_plugins(tx);
    let el = crate::bridge::plugin_panel(s, pi);
    let mut keys = Vec::new();
    tree_keys(&el, &mut keys);
    keys
}

#[test]
fn review_enter_toggles_directories_and_definitions_reveal_their_file() {
    let mut r = Review::open("tree", &[(
        "repo",
        &[("docs/c.md", "doc\n"), ("root.txt", "root\n"), ("src/a.ts", "nestedSymbol();\n"), ("src/nested/b.ts", "export const nestedSymbol = 2;\n")],
    )]);
    let has = |r: &mut Review, row: &str| r.rows().iter().any(|k| k == row);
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
