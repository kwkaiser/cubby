use std::cmp::Reverse;
use std::sync::mpsc::Receiver;

use opencode_kit::client::SESSION_INDEX_PATH;
use opencode_kit::model::SessionInfo;
use rune::{Tx, WakeKey};

use crate::app::App;
use crate::ui;

const REFRESH_EVERY: f64 = 5.0;
const WAKE_KEY: WakeKey = WakeKey::new(0x6375_6262_7973_706c);

type Reply = Result<(u64, Vec<SessionInfo>), String>;

#[derive(Default)]
pub struct State {
    rx: Option<Receiver<Reply>>,
    due: Option<f64>,
}

fn same(a: &SessionInfo, b: &SessionInfo) -> bool {
    a.id == b.id
        && a.title == b.title
        && a.updated == b.updated
        && a.directory == b.directory
        && a.cost == b.cost
        && a.busy.get() == b.busy.get()
        && a.idle.get() == b.idle.get()
}

pub fn apply(s: &mut App, sessions: Vec<SessionInfo>, tx: &mut Tx) -> bool {
    crate::autotag::listed(s, &sessions);
    let mut next: Vec<_> = sessions.into_iter().filter(|i| i.parent.is_none()).collect();
    next.sort_by_key(|i| Reverse(crate::workspace::activity(i)));
    let changed = !s.sessions_loaded
        || s.pending_open.is_some()
        || next.len() != s.sessions.len()
        || next.iter().zip(&s.sessions).any(|(a, b)| !same(a, b));
    s.sessions = next;
    s.sessions_loaded = true;
    s.want_children();
    if let Some(want) = s.pending_open.take() {
        let id = if want == "latest" { s.sessions.first().map(|i| i.id.to_string()) } else { Some(want) };
        if let Some(id) = id {
            s.open_session(&id, tx);
        }
    }
    changed
}

fn receive(s: &mut App, reply: Reply, tx: &mut Tx) -> bool {
    match reply {
        Ok((epoch, sessions)) if epoch == s.sessions_epoch => apply(s, sessions, tx),
        _ => false,
    }
}

pub fn poll(s: &mut App, now: f64, tx: &mut Tx) -> bool {
    let changed = match ui::take(&mut s.session_poll.rx) {
        Some(reply) => receive(s, reply, tx),
        None => false,
    };
    if s.session_poll.rx.is_some() {
        return changed;
    }
    let Some(server) = s.link().map(|l| l.server.clone()) else { return changed };
    let due = *s.session_poll.due.get_or_insert(now + REFRESH_EVERY);
    if now + 1e-6 < due {
        tx.wake_at_key(WAKE_KEY, due);
        return changed;
    }
    s.session_poll.due = Some(now + REFRESH_EVERY);
    let epoch = s.sessions_epoch;
    s.session_poll.rx = Some(ui::background("cubby-session-poll", s.waker.clone(), async move {
        server.fetch_sessions(SESSION_INDEX_PATH).await.map(|sessions| (epoch, sessions)).map_err(|e| format!("{e:?}"))
    }));
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write as _};
    use std::ops::ControlFlow;
    use std::time::{Duration, Instant};

    use opencode_kit::client::{Request, Server, Write};
    use serde_json::json;

    use crate::app::{Conn, Link};

    fn wire(id: &str, updated: i64) -> serde_json::Value {
        json!({ "id": id, "title": id, "location": { "directory": "/tmp" }, "time": { "created": 1, "updated": updated } })
    }

    fn info(id: &str, updated: i64) -> SessionInfo {
        opencode_kit::model::parse_session(&wire(id, updated))
    }

    fn app(sessions: Vec<SessionInfo>) -> App {
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        s.pending_open = None;
        s.sessions = sessions;
        s.sessions_loaded = true;
        s
    }

    fn connect(s: &mut App, server: Server) {
        let reads = opencode_kit::async_task::async_queue("test-reads", |_: Request| async { ControlFlow::Continue(()) });
        let writes = opencode_kit::async_task::async_queue("test-writes", |_: Write| async { ControlFlow::Continue(()) });
        let (_tx, inbox) = std::sync::mpsc::channel();
        s.conn = Conn::Live(Link { server, reads, writes, inbox });
    }

    fn settle(s: &mut App, now: f64, tx: &mut Tx) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while s.session_poll.rx.is_some() && Instant::now() < deadline {
            poll(s, now, tx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(s.session_poll.rx.is_none());
    }

    fn serve(status: &'static str, body: String) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut buf = [0; 4096];
                let _ = stream.read(&mut buf);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        url
    }

    #[test]
    fn finds_session_without_an_event() {
        let body = json!({ "data": [wire("ses_mobile", 200), wire("ses_desktop", 100)], "cursor": {} }).to_string();
        let mut s = app(vec![info("ses_desktop", 100)]);
        connect(&mut s, Server::anonymous(&serve("200 OK", body)));
        let mut tx = Tx::default();
        poll(&mut s, 0.0, &mut tx);
        assert!(s.session_poll.rx.is_none());
        poll(&mut s, REFRESH_EVERY, &mut tx);
        assert!(s.session_poll.rx.is_some());
        settle(&mut s, REFRESH_EVERY, &mut tx);
        assert_eq!(s.nav_items(), ["ses_mobile", "ses_desktop"]);
    }

    #[test]
    fn failed_poll_keeps_sessions_and_retries_quietly() {
        let mut s = app(vec![info("ses_desktop", 100)]);
        s.status = None;
        connect(&mut s, Server::anonymous(&serve("500 Internal Server Error", "{}".into())));
        let mut tx = Tx::default();
        poll(&mut s, 0.0, &mut tx);
        poll(&mut s, REFRESH_EVERY, &mut tx);
        settle(&mut s, REFRESH_EVERY, &mut tx);
        assert_eq!(s.nav_items(), ["ses_desktop"]);
        assert!(s.status.is_none());
        poll(&mut s, REFRESH_EVERY * 2.0, &mut tx);
        assert!(s.session_poll.rx.is_some());
    }

    #[test]
    fn drops_reply_older_than_an_event_refresh() {
        let mut s = app(vec![info("ses_new", 200)]);
        let epoch = s.sessions_epoch;
        s.refresh_sessions();
        assert!(!receive(&mut s, Ok((epoch, vec![info("ses_old", 100)])), &mut Tx::default()));
        assert_eq!(s.nav_items(), ["ses_new"]);
    }

    #[test]
    fn unchanged_list_does_not_repaint() {
        let mut s = app(vec![info("ses_a", 100)]);
        let epoch = s.sessions_epoch;
        assert!(!receive(&mut s, Ok((epoch, vec![info("ses_a", 100)])), &mut Tx::default()));
        assert!(receive(&mut s, Ok((epoch, vec![info("ses_a", 200)])), &mut Tx::default()));
    }
}
