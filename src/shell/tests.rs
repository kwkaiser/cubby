use std::io::{Read, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use session_view::composer::ComposerHost as _;

use super::*;
use crate::testing::{app_with, connect};

type Seen = Arc<Mutex<Vec<String>>>;

fn answer(mut stream: TcpStream, seen: &Seen, state: &str, conflict: bool) {
    let mut raw = Vec::new();
    let mut chunk = [0; 4096];
    let (head, body) = loop {
        let n = stream.read(&mut chunk).unwrap_or(0);
        if n == 0 {
            return;
        }
        raw.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&raw).into_owned();
        let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
        let length = head
            .lines()
            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()))
            .unwrap_or(0);
        if body.len() >= length {
            break (head.to_owned(), body.to_owned());
        }
    };
    let line = head.lines().next().unwrap_or("").trim_end_matches(" HTTP/1.1").to_owned();
    let (status, reply) = if line == "POST /api/session" {
        let id = serde_json::from_str::<Value>(&body).unwrap()["id"].clone();
        ("200 OK", json!({ "data": { "id": id, "location": { "directory": "/tmp" }, "time": { "created": 1, "updated": 1 } } }).to_string())
    } else if line.contains("/message/") {
        ("200 OK", json!({ "data": { "type": "shell", "shellID": "sh_1" } }).to_string())
    } else if line.starts_with("GET") && line.ends_with("/inbox") {
        let item = |id: &str, shell: &str| json!({ "id": id, "type": "synthetic", "payload": { "metadata": { "shellID": shell, "state": state } } });
        ("200 OK", json!({ "data": [item("msg_other", "sh_0"), item("msg_out", "sh_1")] }).to_string())
    } else if line.starts_with("PATCH") && conflict {
        ("409 Conflict", json!({ "_tag": "ConflictError", "message": "gone" }).to_string())
    } else {
        ("204 No Content", String::new())
    };
    seen.lock().unwrap().push(format!("{line} {body}").trim_end().to_owned());
    let _ = write!(stream, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len());
}

fn serve(state: &'static str, conflict: bool) -> (Server, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Seen::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            answer(stream, &log, state, conflict);
        }
    });
    (Server::anonymous(&url), seen)
}

fn submit(s: &mut App, text: &str) {
    s.edit = TextEdit::new(text);
    s.send_from("prompt", &mut Tx::default());
}

fn finish(s: &mut App) {
    let start = Instant::now();
    while !s.shell.jobs.is_empty() {
        assert!(start.elapsed() < Duration::from_secs(5));
        poll(s);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn opened(server: Server) -> App {
    let mut s = app_with(&["ses_a"]);
    connect(&mut s, server);
    s.active = Some("ses_a".into());
    s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
    s
}

#[test]
fn only_a_leading_bang_is_a_command() {
    assert_eq!(command("! git status "), Some("git status"));
    assert_eq!(command("!"), Some(""));
    assert_eq!(command(" !important"), None);
    assert_eq!(command("run it!"), None);
}

#[test]
fn runs_the_command_then_starts_the_agent_on_its_output() {
    let (server, seen) = serve("completed", false);
    let mut s = opened(server);
    submit(&mut s, "!git status");
    assert_eq!(s.edit.text, "");
    assert!(s.composer_busy());
    assert!(s.transcripts["ses_a"].messages.is_empty());
    finish(&mut s);
    assert!(!s.composer_busy());
    assert!(s.toasts.shown().is_empty());
    let seen = seen.lock().unwrap();
    let run = seen.iter().position(|r| r.starts_with("POST /api/session/ses_a/shell") && r.contains("\"command\":\"git status\"")).unwrap();
    let woken: Vec<&str> = seen[run..].iter().filter(|r| r.starts_with("PATCH")).map(String::as_str).collect();
    assert_eq!(
        woken,
        [r#"PATCH /api/session/ses_a/inbox/msg_out {"delivery":"queue"}"#, r#"PATCH /api/session/ses_a/inbox/msg_out {"delivery":"steer"}"#]
    );
    assert!(!seen.iter().any(|r| r.contains("/prompt")));
}

#[test]
fn a_stopped_command_does_not_start_the_agent() {
    let (server, seen) = serve("cancelled", false);
    let mut s = opened(server);
    submit(&mut s, "!sleep 60");
    finish(&mut s);
    assert!(!seen.lock().unwrap().iter().any(|r| r.starts_with("PATCH")));
}

#[test]
fn output_a_running_agent_already_took_is_not_an_error() {
    let (server, seen) = serve("completed", true);
    let mut s = opened(server);
    submit(&mut s, "!ls");
    finish(&mut s);
    assert_eq!(seen.lock().unwrap().iter().filter(|r| r.starts_with("PATCH")).count(), 1);
    assert!(s.toasts.shown().is_empty());
}

#[test]
fn a_command_in_a_new_session_creates_it_first() {
    let (server, seen) = serve("completed", false);
    let mut s = app_with(&[]);
    connect(&mut s, server);
    submit(&mut s, "!ls");
    let id = s.active.clone().expect("active session");
    assert!(s.shell_starting(&id));
    submit(&mut s, "what is that?");
    assert_eq!(s.edit.text, "what is that?");
    finish(&mut s);
    let seen = seen.lock().unwrap();
    assert!(seen[0].starts_with("POST /api/session {") && seen[0].contains(&id));
    assert!(seen[1].starts_with(&format!("POST /api/session/{id}/shell")));
}

#[test]
fn stop_interrupts_the_agent_before_the_command() {
    let (server, seen) = serve("completed", false);
    let mut s = opened(server);
    let (_running, rx) = channel();
    s.shell.jobs.push(Job { session: "ses_a".into(), message: "msg_1".into(), creates: false, rx });
    s.set_busy("ses_a", true);
    s.composer_stop(&mut Tx::default());
    s.set_busy("ses_a", false);
    s.composer_stop(&mut Tx::default());
    let start = Instant::now();
    while !seen.lock().unwrap().iter().any(|r| r.starts_with("DELETE /api/shell/sh_1?location")) {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(seen.lock().unwrap().iter().filter(|r| r.starts_with("DELETE")).count(), 1);
}

#[test]
fn a_bare_bang_and_a_missing_server_keep_the_draft() {
    let mut s = app_with(&["ses_a"]);
    s.active = Some("ses_a".into());
    submit(&mut s, "!ls");
    assert_eq!(s.edit.text, "!ls");
    assert_eq!(s.toasts.shown().len(), 1);
    let (server, seen) = serve("completed", false);
    connect(&mut s, server);
    submit(&mut s, "! ");
    assert_eq!(s.edit.text, "! ");
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn commands_are_recalled_and_do_not_open_mentions() {
    let (server, _seen) = serve("completed", false);
    let mut s = opened(server);
    submit(&mut s, "!ls");
    assert_eq!(s.history.entries(false)[0].text, "!ls");
    s.edit = TextEdit::new("!git log @");
    s.edit.set_selection(10, 10);
    s.composer_on_change(&mut Tx::default());
    assert!(s.composer_shell_mode());
    assert!(!s.suggest.state.is_open());
    s.edit = TextEdit::new("look at @");
    s.edit.set_selection(9, 9);
    s.composer_on_change(&mut Tx::default());
    assert!(s.suggest.state.is_open());
}

#[test]
fn commands_show_unfolded_until_folded_by_hand() {
    let mut s = app_with(&["ses_a", "ses_b"]);
    let page = json!({ "data": [{ "id": "msg_1", "type": "shell", "shellID": "sh_1", "command": "ls", "status": "exited", "exit": 0, "time": { "created": 1 } }] });
    s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), opencode_kit::model::parse_messages(&page)));
    s.active = Some("ses_a".into());
    assert!(poll(&mut s));
    assert!(s.view.expanded.contains("c-msg_1") && s.view.expanded.contains("tool:msg_1"));
    s.view.expanded.remove("c-msg_1");
    s.note_transcript_changed("ses_a");
    assert!(!poll(&mut s));
    assert!(!s.view.expanded.contains("c-msg_1"));
    s.open_session("ses_b", &mut Tx::default());
    s.open_session("ses_a", &mut Tx::default());
    poll(&mut s);
    assert!(s.view.expanded.contains("c-msg_1"));
}
