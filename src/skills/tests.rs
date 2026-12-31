use std::fs;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::sync::{Arc, Mutex};

use opencode_kit::async_task::async_queue;
use opencode_kit::client::{Prompt, Request, Write};
use rune::TextEdit;
use serde_json::Value;

use super::*;
use crate::testing::{app, connect, temp_dir};

fn skill(root: &Path, id: &str) {
    let dir = root.join(id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("SKILL.md"), format!("---\ndescription: {id}\n---\nbody\n")).unwrap();
}

fn listed(ids: &[&str]) -> Vec<ListedSkill> {
    ids.iter().map(|id| ListedSkill { id: (*id).to_owned(), description: Some(format!("About {id}")) }).collect()
}

fn rows(s: &App) -> Vec<(String, String)> {
    slash::slash_list(s)
        .into_iter()
        .filter(|item| item.builtin.is_some_and(|id| id.starts_with(COMMAND)))
        .map(|item| (item.name, item.description))
        .collect()
}

#[test]
fn nearer_definitions_win_and_home_is_not_local() {
    let base = temp_dir("skills-discover");
    let config = base.join("home/.config/cubby");
    let home = base.join("home");
    let repo = home.join("work/repo");
    let sub = repo.join("sub");
    fs::create_dir_all(&sub).unwrap();
    for id in ["shared", "profiled", "everywhere"] {
        skill(&config.join("skills"), id);
    }
    skill(&config.join("profiles/work/skills"), "profiled");
    skill(&config.join("profiles/personal/skills"), "private");
    skill(&home.join(".claude/skills"), "claude-global");
    skill(&home.join("work/.agents/skills"), "everywhere");
    skill(&repo.join(".claude/skills"), "everywhere");
    skill(&repo.join(".agent/skills"), "repo-only");
    fs::create_dir_all(repo.join(".claude/skills/empty")).unwrap();
    let found = discover(Some(&config), Some("work"), &sub.to_string_lossy(), Some(&home));
    let found: Vec<(&str, &Path, bool)> = found.iter().map(|(id, s)| (id.as_str(), s.file.strip_prefix(&home).unwrap(), s.local)).collect();
    assert_eq!(
        found,
        [
            ("everywhere", Path::new("work/repo/.claude/skills/everywhere/SKILL.md"), true),
            ("profiled", Path::new(".config/cubby/profiles/work/skills/profiled/SKILL.md"), false),
            ("repo-only", Path::new("work/repo/.agent/skills/repo-only/SKILL.md"), true),
            ("shared", Path::new(".config/cubby/skills/shared/SKILL.md"), false),
        ]
    );
    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn edits_and_removals_change_what_is_discovered() {
    let base = temp_dir("skills-edit");
    skill(&base.join("skills"), "one");
    let read = || discover(Some(&base), None, "", None);
    let before = read();
    assert_eq!(before, read());
    fs::write(base.join("skills/one/SKILL.md"), "---\ndescription: changed\n---\nlonger body\n").unwrap();
    assert_ne!(before, read());
    fs::remove_dir_all(base.join("skills/one")).unwrap();
    assert!(read().is_empty());
    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn skills_follow_the_built_in_commands_without_replacing_them() {
    let mut s = app();
    let dir = s.active_directory();
    let base = temp_dir("skills-rows");
    skill(&base.join("repo/.claude/skills"), "zeta");
    s.skills.wanted = discover(None, None, &base.join("repo").to_string_lossy(), None);
    s.skills.land(dir, listed(&["alpha", "zeta", "new", "has space"]));
    assert_eq!(rows(&s), [("zeta".into(), "Local skill · About zeta".into()), ("alpha".into(), "Skill · About alpha".into())]);
    assert!(s.slash_skill("/new").is_none());
    assert!(s.slash_skill("/missing").is_none());
    assert!(s.slash_skill("alpha").is_none());
    s.directory = "/elsewhere".into();
    s.skills.revision += 1;
    assert!(rows(&s).is_empty());
    assert!(s.slash_skill("/alpha").is_none());
    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn sending_a_skill_attaches_it_and_keeps_the_arguments() {
    let mut s = app();
    connect(&mut s, Server::anonymous("http://127.0.0.1:1"));
    let sent: Arc<Mutex<Vec<Prompt>>> = Default::default();
    let seen = sent.clone();
    if let crate::app::link::Conn::Live(link) = &mut s.conn {
        link.reads = async_queue("test-reads", |_: Request| async { std::ops::ControlFlow::Continue(()) });
        link.writes = async_queue("test-writes", move |write: Write| {
            if let Write::StartAs { prompt, .. } | Write::Send { prompt, .. } = write {
                seen.lock().unwrap().push(prompt);
            }
            async { std::ops::ControlFlow::Continue(()) }
        });
    }
    let dir = s.active_directory();
    s.skills.land(dir, listed(&["team:review"]));
    s.edit = TextEdit::new("  /team:review the last commit ");
    s.send_from("prompt", &mut Tx::default());
    assert_eq!(s.edit.text, "");
    for _ in 0..500 {
        if !sent.lock().unwrap().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let prompt = sent.lock().unwrap().pop().unwrap();
    assert_eq!(prompt.text, "/team:review the last commit");
    assert_eq!(prompt.command, None);
    let mention = Mention { start: 0, end: 12, text: "/team:review".into() };
    assert_eq!(prompt.skills, [SkillInput { id: "team:review".into(), name: "team:review".into(), mention: Some(mention) }]);
}

type Seen = Arc<Mutex<Vec<Vec<String>>>>;

fn serve(supported: bool) -> (Server, Seen) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let pushes = Seen::default();
    let seen = pushes.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut raw = Vec::new();
            let mut buf = [0; 4096];
            let (head, body) = loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).into_owned();
                let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
                let length = head
                    .lines()
                    .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                    .unwrap_or(0);
                if n == 0 || text.contains("\r\n\r\n") && body.len() >= length {
                    break (head.to_owned(), body.to_owned());
                }
            };
            let reply = if head.starts_with("PUT /api/experimental/client-skill?location%5Bdirectory%5D=") && supported {
                let body: Value = serde_json::from_str(&body).unwrap();
                let files = body["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap().to_owned()).collect();
                seen.lock().unwrap().push(files);
                "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
            } else if head.starts_with("GET /api/skill?") {
                let files = seen.lock().unwrap().last().cloned().unwrap_or_default();
                let data: Vec<Value> = files.iter().map(|f| json!({ "id": Path::new(f).parent().unwrap().file_name().unwrap().to_str() })).collect();
                let body = json!({ "data": data }).to_string();
                format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
            } else {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
            };
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    (Server::anonymous(&url), pushes)
}

fn poll_until(s: &mut App, done: impl Fn(&App) -> bool) {
    for _ in 0..500 {
        s.clock += 0.5;
        poll(s, &mut Tx::default());
        if done(s) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out");
}

fn skill_app(base: &Path) -> App {
    let mut s = app();
    s.mcp_json = Default::default();
    s.directory = base.join("repo").to_string_lossy().into_owned();
    s.skills.root = Some(base.join("config"));
    skill(&base.join("config/skills"), "global");
    skill(&base.join("repo/.claude/skills"), "local");
    s
}

fn names(s: &App) -> Vec<String> {
    rows(s).into_iter().map(|(name, _)| name).collect()
}

#[test]
fn skills_are_sent_once_and_again_after_a_change_or_reconnect() {
    let base = temp_dir("skills-sync");
    let mut s = skill_app(&base);
    let (server, pushes) = serve(true);
    connect(&mut s, server);
    poll_until(&mut s, |s| names(s) == ["local", "global"]);
    for _ in 0..10 {
        s.clock += 2.0;
        poll(&mut s, &mut Tx::default());
    }
    assert_eq!(pushes.lock().unwrap().len(), 1);
    skill(&base.join("repo/.agents/skills"), "added");
    poll_until(&mut s, |s| names(s) == ["added", "local", "global"]);
    assert_eq!(pushes.lock().unwrap().len(), 2);
    s.skills.invalidate();
    poll_until(&mut s, |_| pushes.lock().unwrap().len() == 3);
    let dir = s.active_directory();
    poll_until(&mut s, |s| s.skills.push.is_none());
    s.skills.location_shutdown(&dir);
    poll_until(&mut s, |_| pushes.lock().unwrap().len() == 4);
    assert!(s.toasts.shown().is_empty());
    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_server_without_the_route_is_reported_and_left_alone() {
    let base = temp_dir("skills-stock");
    let mut s = skill_app(&base);
    let (server, _) = serve(false);
    connect(&mut s, server);
    poll_until(&mut s, |s| !s.toasts.shown().is_empty());
    assert!(s.toasts.shown()[0].contains("can't load all of Cubby's skills"));
    assert!(s.skills.unsupported);
    assert!(s.skills.push.is_none());
    fs::remove_dir_all(&base).unwrap();
}
