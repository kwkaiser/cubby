use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};

use opencode_kit::async_task::async_queue;
use opencode_kit::client::{Request, Server, Write};
use opencode_kit::model::{SessionInfo, parse_session};
use rune::Waker;
use serde_json::json;

use crate::app::App;
use crate::app::link::{Conn, Link};
use crate::keymap::Keymap;
use crate::tags::Tags;

static NEXT: AtomicUsize = AtomicUsize::new(1);

pub fn app() -> App {
    let mut s = App::init();
    s.headless = true;
    s.tags = Tags::default();
    s.voice_call = Default::default();
    s.keys = Keymap::new(&Default::default()).0;
    s.toasts = Default::default();
    s.skills = Default::default();
    s
}

pub fn app_with(ids: &[&str]) -> App {
    let mut s = app();
    let dir = s.directory.clone();
    s.sessions = ids.iter().zip((1..=100).rev()).map(|(id, updated)| session(id, id, &dir, updated)).collect();
    s
}

pub fn session(id: &str, title: &str, directory: &str, updated: i64) -> SessionInfo {
    parse_session(&json!({
        "id": id,
        "title": title,
        "location": { "directory": directory },
        "time": { "created": 1, "updated": updated },
    }))
}

pub fn connect(s: &mut App, server: Server) {
    let reads = async_queue("test-reads", |_: Request| async { ControlFlow::Continue(()) });
    let writes = async_queue("test-writes", |_: Write| async { ControlFlow::Continue(()) });
    let (_tx, inbox) = channel();
    s.conn = Conn::Live(Link { server, reads, writes, inbox });
}

pub fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cubby-{name}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn wake_channel() -> (Waker, Receiver<()>) {
    let (tx, rx) = channel();
    let waker: Waker = Arc::new(move || {
        let _ = tx.send(());
    });
    (waker, rx)
}
