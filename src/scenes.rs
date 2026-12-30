use rune::{TextEdit, Tx};

use crate::app::{App, Panel};
use crate::tags::Tags;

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
    s.panel = Some(Panel::Steps);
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
    s.tags = Tags::default();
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
    s.tags = Tags::default();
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

fn tags_scene(s: &mut App) {
    status(s);
    s.open_tag_picker("p", &mut Tx::default());
}

fn remove_scene(s: &mut App) {
    status(s);
    s.nav = Some("ses_a".into());
    s.press_confirm("ses_a", crate::keymap::Scope::Nav, "remove");
}

fn tasks_scene(s: &mut App) {
    status(s);
    s.open_task_picker(&mut Tx::default());
}

fn filter_scene(s: &mut App) {
    status(s);
    s.filter = vec!["spike".into()];
    s.toggle_filter(&mut Tx::default());
}

fn permission_menu(s: &mut App) {
    permission(s);
    s.perm_menu = Some("per_1".into());
}

fn notices_scene(s: &mut App) {
    status(s);
    s.startup_errors(
        Some("~/.config/cubby/config.toml, line 12: invalid type: string \"wide\", expected f32".into()),
        &["keys.leader.sidebarr: unknown action".into(), "keys.nav: down and up are both bound to j".into()],
    );
}

fn send_failed_scene(s: &mut App) {
    use opencode_kit::wire_error::{WireError, WireKind};
    fixture(s);
    s.send_failed(&WireError::new("POST", "/api/session/ses_fixture/prompt", WireKind::TimedOut));
}

type Scene = (&'static str, fn(&mut App));

pub const SCENES: &[Scene] = &[
    ("status", status),
    ("crowded", crowded),
    ("empty", |_| {}),
    ("fixture", fixture),
    ("steps", steps_scene),
    ("mcp", mcp_scene),
    ("permission", permission),
    ("permission-menu", permission_menu),
    ("tags", tags_scene),
    ("tasks", tasks_scene),
    ("remove", remove_scene),
    ("filter", filter_scene),
    ("search", |s| crate::search::open(s, &mut Tx::default())),
    ("directory", |s| s.open_directory_prompt(&mut Tx::default())),
    ("servers", |s| s.open_servers(&mut Tx::default())),
    ("notices", notices_scene),
    ("send-failed", send_failed_scene),
    ("help", |s| s.toggle_help(&mut Tx::default())),
];
