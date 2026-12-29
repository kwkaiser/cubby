mod app;
mod archive;
mod autotag;
mod bridge;
mod config;
mod connect;
mod costs;
mod dictation;
mod keymap;
mod keys;
mod dock;
mod events;
mod notices;
mod mcp;
mod mcp_json;
mod filter;
mod find;
mod recovery;
mod remote;
mod search;
mod plugins;
mod service;
mod session_poll;
mod steps;
mod tags;
mod tasks;
mod task_review;
mod suggest;
mod sync;
mod term;
mod theme;
mod tmt;
mod ui;
mod view;
mod voice;
mod workspace;

use rune::{App as Runtime, AppSpec, KeyEvent, TextEdit, Tx, Waker};

use app::App;

fn setup(s: &mut App, waker: Waker) {
    s.setup(waker);
}

fn poll(s: &mut App, now: f64, tx: &mut Tx) -> bool {
    s.clock = now;
    let mut changed = s.themes.poll(&s.directory, s.cfg.theme.as_deref(), now);
    let scheme = match s.forced_dark() {
        Some(true) => rune::ColorScheme::Dark,
        Some(false) => rune::ColorScheme::Light,
        None => rune::ColorScheme::System,
    };
    if s.scheme != Some(scheme) {
        s.scheme = Some(scheme);
        tx.set_color_scheme(scheme);
    }
    changed |= app::poll_conn(s, tx);
    changed |= recovery::poll(s, tx);
    changed |= app::poll_catalog(s);
    changed |= app::poll_prefetches(s, tx);
    changed |= app::poll_hover_prefetch(s, now, tx);
    changed |= events::poll(s, tx);
    changed |= session_poll::poll(s, now, tx);
    changed |= s.poll_unseen(tx);
    changed |= autotag::poll(s, tx);
    changed |= suggest::poll(s, tx);
    changed |= s.sync_plugins(tx);
    changed |= dock::sync(s, tx);
    changed |= term::poll(s, tx);
    changed |= workspace::poll_leader(s, tx);
    changed |= steps::poll(s, tx);
    changed |= find::poll(s, tx);
    changed |= view::poll_drawer(s, tx);
    changed |= remote::poll(s, tx);
    changed |= archive::poll(s);
    changed |= search::poll(s, tx);
    changed |= connect::poll(s, tx);
    changed |= mcp::poll(s, tx);
    changed |= mcp_json::poll(s);
    changed |= opencode_ui::popup::poll(s, tx);
    changed |= costs::poll(s, tx);
    changed |= dictation::poll(s, now, tx);
    let held = session_view::jump::held(s);
    changed |= s.arrivals.poll(&s.knobs, now, tx, held.as_ref());
    changed |= session_view::poll(s, now, tx);
    changed |= opencode_pickers::hover::poll(s, now, tx);
    changed
}

fn on_key_capture(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.costs.open {
        return costs::capture(s, ev, tx);
    }
    if search::capture(s, ev, tx) {
        return true;
    }
    if s.popup.is_open() {
        return opencode_ui::popup::key(s, ev, tx);
    }
    let close = s.keys.hit(keymap::Scope::Dialog, "close", ev);
    let leading = s.leader.is_some() || !s.strokes.is_empty();
    let panel_key = !leading && s.panel_is_plugin() && !s.edit.focused && !s.plugin_field.focused && s.task_picker.is_none() && !s.search.is_open();
    if panel_key && !close && s.plugin_panel_key(ev, tx) {
        return true;
    }
    if find::capture(s, ev, tx)
        || workspace::capture(s, ev, tx)
        || connect::key(s, ev, tx)
        || mcp::key(s, ev, tx)
        || dictation::key(s, ev, tx)
        || term::key(s, ev, tx)
    {
        return true;
    }
    panel_key && close && s.plugin_panel_key(ev, tx)
}

fn on_ime(s: &mut App, ime: &rune::Ime, _tx: &mut Tx) -> bool {
    term::ime(s, ime)
}

fn on_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.costs.open || s.search.is_open() || s.mcp_modal_open() {
        return false;
    }
    let close = s.keys.hit(keymap::Scope::Dialog, "close", ev);
    if close && s.view.diagram.is_open() {
        session_view::diagram::close(s, tx);
        return true;
    }
    if session_view::dock::shown(s).is_some() && session_view::dock::question_key(s, ev, tx) {
        return true;
    }
    if s.keys.hit(keymap::Scope::Global, "review", ev) {
        s.toggle_review(tx);
        return true;
    }
    if s.keys.hit(keymap::Scope::Global, "new-session", ev) {
        s.new_session(tx);
        return true;
    }
    if dictation::escape(s, ev, tx) {
        return true;
    }
    if close && s.confirm_delete.take().is_some() {
        tx.instant();
        return true;
    }
    if close && s.panel.is_some() {
        return s.close_panel(tx);
    }
    false
}

const FIXTURE: &str = "ses_fixture";

fn fixture(s: &mut App) {
    let now = s.now_ms();
    let page = serde_json::json!({"data": [
        {"id": "msg_u1", "type": "user", "time": {"created": now - 60_000}, "text": "Delete the build artifacts and rebuild."},
    ]});
    let messages = opencode_kit::model::parse_messages(&page);
    s.transcripts.insert(FIXTURE.into(), opencode_kit::model::Transcript::new(FIXTURE.into(), messages));
    s.active = Some(FIXTURE.into());
}

fn steps_scene(s: &mut App) {
    let now = s.now_ms();
    let thought = "**Planning the rebuild**\n\nThe user wants the build artifacts gone and a fresh build. Before deleting anything I should check what lives under `target/` and whether any of it is checked in, because a stray `rm -rf` on a tracked directory would be destructive and hard to undo. ".repeat(4)
        + "\n\n- list `target/`\n- run `cargo clean -p cubby`\n- rebuild with `cargo build`\n\n```rust\nfn main() {\n    println!(\"hello\");\n}\n```";
    let page = serde_json::json!({"data": [
        {"id": "msg_u1", "type": "user", "time": {"created": now - 60_000}, "text": "Delete the build artifacts and rebuild."},
        {"id": "msg_a1", "type": "assistant", "time": {"created": now - 58_000, "completed": now - 20_000}, "content": [
            {"type": "reasoning", "text": thought, "time": {"created": now - 58_000, "completed": now - 50_000}},
            {"type": "tool", "id": "t1", "name": "bash", "time": {"ran": now - 49_000}, "state": {"status": "completed", "input": {"command": "ls target && cargo clean -p cubby --release 2>&1 | tail -n 5", "description": "Clean"}, "content": [{"type": "text", "text": "debug\nrelease\n     Removed 1204 files, 2.1GiB total"}]}},
            {"type": "tool", "id": "t2", "name": "read", "time": {"ran": now - 40_000}, "state": {"status": "completed", "input": {"filePath": format!("{}/src/main.rs", s.directory)}, "content": [{"type": "text", "text": "use rune::Runtime;\n\nfn main() {\n    let spec = 42;\n}"}]}},
            {"type": "text", "text": "Cleaned and rebuilt."},
        ]},
    ]});
    let messages = opencode_kit::model::parse_messages(&page);
    s.transcripts.insert(FIXTURE.into(), opencode_kit::model::Transcript::new(FIXTURE.into(), messages));
    s.active = Some(FIXTURE.into());
    s.steps = Some((FIXTURE.into(), None));
    s.panel = Some(app::Panel::Steps);
    s.steps_open.extend(["msg_a1:0".to_owned(), "msg_a1:1".to_owned(), "msg_a1:2".to_owned()]);
}

fn permission(s: &mut App) {
    fixture(s);
    let p = opencode_kit::model::parse_permission(&serde_json::json!({
        "id": "per_1", "sessionID": FIXTURE, "action": "bash", "resources": ["rm -rf target"],
        "message": "Run rm -rf target", "save": ["rm *"],
    }));
    s.pending.extend(p);
    s.busy.insert(FIXTURE.into());
}

fn status(s: &mut App) {
    let dir = s.directory.clone();
    let now = s.now_ms();
    for (id, title) in [("ses_a", "Refactor the event loop"), ("ses_b", "Add leader timeout"), ("ses_c", "Write docs"), ("ses_d", "Fix terminal focus")] {
        let mut value = serde_json::json!({
            "id": id, "title": title, "location": {"directory": dir}, "time": {"created": now, "updated": now},
        });
        if id == "ses_c" {
            value["fork"] = serde_json::json!({ "sessionID": "ses_a" });
        }
        s.sessions.push(opencode_kit::model::parse_session(&value));
    }
    let mut kids = Vec::new();
    for (id, title) in [("ses_a_1", "Inspect callbacks"), ("ses_a_2", "Summarize diff")] {
        kids.push(opencode_kit::model::parse_session(&serde_json::json!({
            "id": id, "parentID": "ses_a", "title": title,
            "location": {"directory": dir}, "time": {"created": now, "updated": now},
        })));
    }
    s.children.insert("ses_a".into(), kids);
    s.active = Some("ses_a".into());
    s.busy.insert("ses_a".into());
    s.busy.insert("ses_a_1".into());
    s.unseen.insert("ses_b".into());
    s.pending.extend(opencode_kit::model::parse_permission(&serde_json::json!({
        "id": "per_1", "sessionID": "ses_d", "action": "bash", "resources": ["rm -rf target"], "message": "Run rm -rf target",
    })));
    s.tags = tags::Tags::default();
    s.tags.define("spike");
    s.tags.define("prio=high");
    s.tags.define("docs");
    s.tags.put("ses_a", "prio=high".into());
    s.tags.put("ses_b", "spike".into());
    s.tags.put("ses_c", "docs".into());
}

fn crowded(s: &mut App) {
    let dir = s.directory.clone();
    let now = s.now_ms();
    s.tags = tags::Tags::default();
    for i in 0..5 {
        let id = format!("ses_{i}");
        s.sessions.push(opencode_kit::model::parse_session(&serde_json::json!({
            "id": id, "title": format!("Orchestrator {i}"), "cost": 1.25 * f64::from(i + 1), "location": {"directory": dir}, "time": {"created": now, "updated": now - i64::from(i)},
        })));
        let mut kids = Vec::new();
        for j in 0..40 {
            kids.push(opencode_kit::model::parse_session(&serde_json::json!({
                "id": format!("{id}_{j}"), "parentID": id, "title": format!("Subagent {i}.{j}"), "cost": 0.05, "location": {"directory": dir}, "time": {"created": now, "updated": now - i64::from(j)},
            })));
        }
        s.children.insert(id, kids);
    }
    s.sessions.push(opencode_kit::model::parse_session(&serde_json::json!({
        "id": "ses_q", "title": "Lone session", "cost": 0.004, "location": {"directory": dir}, "time": {"created": now, "updated": now},
    })));
    s.active = Some("ses_2".into());
}

type Scene = (&'static str, fn(&mut App));

fn costs_scene(s: &mut App) {
    costs::scene(s);
}

fn mcp_scene(s: &mut App) {
    use opencode_feature_mcp::{Detail, Dialog};
    use opencode_kit::integration::{McpServer, McpStatus};
    use opencode_kit::servers::ServerKey;
    fixture(s);
    let dir = s.directory.clone();
    let server = ServerKey::sidecar();
    let mut search = TextEdit::new("");
    search.focused = true;
    let list = vec![
        McpServer { name: "playwright".into(), status: McpStatus::Connected, integration: None },
        McpServer { name: "linear".into(), status: McpStatus::NeedsAuth("Sign in to Linear".into()), integration: Some("linear".into()) },
        McpServer { name: "postgres".into(), status: McpStatus::Disabled, integration: None },
        McpServer { name: "github".into(), status: McpStatus::Failed("spawn ENOENT".into()), integration: None },
        McpServer { name: "notion".into(), status: McpStatus::Pending, integration: None },
    ];
    let mcp = opencode_feature_mcp::McpHost::mcp_mut(s);
    mcp.open = Some(Dialog { server: server.clone(), dir: dir.clone(), search, active: Some("linear".into()), detail: Detail::Closed });
    mcp.insert_list(&server, dir, list, &mut Tx::default());
}

const SCENES: &[Scene] = &[("status", status), ("crowded", crowded), ("empty", |_| {}), ("fixture", fixture), ("steps", steps_scene), ("costs", costs_scene), ("mcp", mcp_scene), ("permission", permission), ("permission-menu", |s| {
    permission(s);
    s.perm_menu = Some("per_1".into());
})];

static FONTS: &[&[u8]] = &[
    rune_theme_opencode::FONTS[0],
    rune_theme_opencode::FONTS[1],
    rune_theme_opencode::FONTS[2],
    include_bytes!("../assets/fonts/OpenMono-Regular.ttf"),
    include_bytes!("../assets/fonts/OpenMono-Bold.ttf"),
    include_bytes!("../assets/fonts/OpenMono-Italic.ttf"),
];

static ICON_FONTS: &[&[u8]] = &[include_bytes!("../assets/fonts/OpenMono-Icons.ttf")];

fn main() {
    if std::env::args().any(|a| a == "--print-keys") {
        print!("{}", keymap::defaults_toml());
        return;
    }
    let spec = AppSpec {
        scenes: SCENES,
        fonts: FONTS,
        families: ("Inter", "OpenMono"),
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        min_size: Some((640.0, 420.0)),
        ..AppSpec::new("cubby", (1280.0, 820.0), App::init, view::view)
    };
    Runtime::new(spec)
        .lazy_pua_fonts(ICON_FONTS)
        .on_key_capture(on_key_capture)
        .on_ime(on_ime)
        .on_visibility(dictation::visibility)
        .settle_ready(std::time::Duration::from_secs(30), App::settled)
        .run();
}

#[cfg(test)]
mod tests {
    use super::*;
    use app::Panel;
    use rune::{Key, Mods};

    fn app() -> App {
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        s.keys = crate::keymap::Keymap::new(&Default::default()).0;
        s
    }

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
        let pi = s.plugins.find("task-review").expect("task-review plugin");
        let si = s.plugins.list[pi].panels.iter().position(|p| p.id == "task").expect("task panel");
        Panel::Plugin(pi as u16, si as u16)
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

    fn session(id: &str, directory: &str) -> opencode_kit::model::SessionInfo {
        opencode_kit::model::parse_session(&serde_json::json!({
            "id": id,
            "title": id,
            "location": { "directory": directory },
            "time": { "created": 1, "updated": 100 },
        }))
    }

    #[test]
    fn leader_d_sequences_toggle_panels_and_return_to_the_session() {
        let mut s = app();
        let mut tx = Tx::default();
        let review = task_review_panel(&mut s);
        let context = Panel::Plugin(s.plugins.find("context").expect("context plugin") as u16, 0);
        s.sessions.push(session("ses_a", "/tmp"));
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
        s.sessions.push(opencode_kit::model::parse_session(&serde_json::json!({
            "id": "ses_a",
            "title": "A",
            "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 100 },
        })));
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
            let root = std::env::temp_dir().join(format!("cubby-task-review-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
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
            s.sessions.push(session("ses_a", &dir));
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
    fn task_review_file_tree_navigates_and_collapses_directories() {
        let root = std::env::temp_dir().join(format!("cubby-task-review-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let task = root.join("task");
        let repo = task.join("repo");
        std::fs::create_dir_all(repo.join("src").join("nested")).unwrap();
        std::fs::create_dir_all(repo.join("docs")).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git").arg("-C").arg(&repo).args(args).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        git(&["init", "-q"]);
        std::fs::write(task.join(".tmt"), "topic=t\nbase=main\nbranch=u/me/t-1\n").unwrap();
        std::fs::write(repo.join("root.txt"), "root\n").unwrap();
        std::fs::write(repo.join("docs").join("c.md"), "doc\n").unwrap();
        std::fs::write(repo.join("src").join("a.ts"), "nestedSymbol();\n").unwrap();
        std::fs::write(repo.join("src").join("nested").join("b.ts"), "export const nestedSymbol = 2;\n").unwrap();

        let mut s = app();
        s.sessions.push(opencode_kit::model::parse_session(&serde_json::json!({
            "id": "ses_a",
            "title": "A",
            "location": { "directory": repo.to_string_lossy() },
            "time": { "created": 1, "updated": 100 },
        })));
        s.active = Some("ses_a".into());
        s.directory = repo.to_string_lossy().into_owned();
        let panel = task_review_panel(&mut s);
        let pi = match panel {
            Panel::Plugin(pi, _) => pi,
            _ => unreachable!(),
        };
        s.panel = Some(panel);
        s.edit.focused = false;
        let mut tx = Tx::default();
        let mut keys = render_tree(&mut s, pi, &mut tx);
        for _ in 0..200 {
            if keys.iter().any(|k| k.starts_with("file-")) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            keys = render_tree(&mut s, pi, &mut tx);
        }
        assert!(keys.iter().any(|k| k.contains("dir-") && k.contains("docs")), "{keys:?}");
        assert!(keys.iter().any(|k| k.contains("file-") && k.contains("root.txt")), "{keys:?}");
        assert!(keys.iter().any(|k| k.contains("file-") && k.contains("src/nested/b.ts")), "{keys:?}");

        assert!(s.plugin_panel_key(&KeyEvent { key: Key::Text("w".into()), mods: Mods { ctrl: true, ..Mods::NONE } }, &mut tx));
        assert!(s.plugin_panel_key(&text("h"), &mut tx));
        assert!(s.plugin_panel_key(&KeyEvent { key: Key::Text("g".into()), mods: Mods::NONE }, &mut tx));
        assert!(s.plugin_panel_key(&KeyEvent { key: Key::Text("g".into()), mods: Mods::NONE }, &mut tx));
        assert!(s.plugin_panel_key(&text("j"), &mut tx));
        assert!(s.plugin_panel_key(&KeyEvent { key: Key::Enter, mods: Mods::NONE }, &mut tx));
        keys = render_tree(&mut s, pi, &mut tx);
        assert!(keys.iter().any(|k| k.contains("dir-") && k.contains("docs")), "{keys:?}");
        assert!(!keys.iter().any(|k| k.contains("file-") && k.contains("docs/c.md")), "{keys:?}");
        assert!(s.plugin_panel_key(&KeyEvent { key: Key::Enter, mods: Mods::NONE }, &mut tx));
        keys = render_tree(&mut s, pi, &mut tx);
        assert!(keys.iter().any(|k| k.contains("file-") && k.contains("docs/c.md")), "{keys:?}");

        for _ in 0..3 {
            assert!(s.plugin_panel_key(&KeyEvent { key: Key::Text("j".into()), mods: Mods::NONE }, &mut tx));
        }
        assert!(s.plugin_panel_key(&KeyEvent { key: Key::Enter, mods: Mods::NONE }, &mut tx));
        keys = render_tree(&mut s, pi, &mut tx);
        assert!(!keys.iter().any(|k| k.contains("file-") && k.contains("src/nested/b.ts")), "{keys:?}");
        assert!(keys.iter().any(|k| k.contains("file-") && k.contains("src/a.ts")), "{keys:?}");

        assert!(s.plugin_panel_key(&KeyEvent { key: Key::Text("j".into()), mods: Mods::NONE }, &mut tx));
        assert!(s.plugin_panel_key(&KeyEvent { key: Key::Enter, mods: Mods::NONE }, &mut tx));
        keys = render_tree(&mut s, pi, &mut tx);
        assert!(keys.iter().any(|k| k == "task-review-file-header"), "{keys:?}");
        assert!(s.plugin_panel_key(&KeyEvent { key: Key::Text("g".into()), mods: Mods::NONE }, &mut tx));
        assert!(s.plugin_panel_key(&KeyEvent { key: Key::Text("d".into()), mods: Mods::NONE }, &mut tx));
        for _ in 0..200 {
            keys = render_tree(&mut s, pi, &mut tx);
            if keys.iter().any(|k| k.contains("file-") && k.contains("src/nested/b.ts")) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(keys.iter().any(|k| k.contains("file-") && k.contains("src/nested/b.ts")), "{keys:?}");

        assert!(s.plugin_panel_key(&KeyEvent { key: Key::Text("w".into()), mods: Mods { ctrl: true, ..Mods::NONE } }, &mut tx));
        assert!(s.plugin_panel_key(&text("h"), &mut tx));
        assert!(s.plugin_panel_key(&KeyEvent { key: Key::Text("G".into()), mods: Mods::NONE }, &mut tx));
        assert!(s.plugin_panel_key(&KeyEvent { key: Key::Enter, mods: Mods::NONE }, &mut tx));
        keys = render_tree(&mut s, pi, &mut tx);
        assert!(keys.iter().any(|k| k == "task-review-file-header"), "{keys:?}");

        let _ = std::fs::remove_dir_all(&root);
    }
}
