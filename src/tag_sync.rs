use std::collections::{BTreeSet, HashMap};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use opencode_kit::client::Server;
use opencode_kit::model::SessionInfo;
use opencode_kit::wire_error::WireError;
use rune::{Tx, WakeKey};
use serde::Deserialize;
use serde_json::Value;

use crate::app::App;
use crate::tags::{self, Tags};
use crate::ui;

pub const KEY: &str = "cubby.tags";
const MAX_ACTIVE: usize = 4;
const RETRY_AFTER: f64 = 15.0;
const LIST_TIMEOUT: Duration = Duration::from_secs(60);
const WAKE_KEY: WakeKey = WakeKey::new(0x6375_6262_7974_6773);

#[derive(Default)]
pub struct Listing {
    pub sessions: Vec<SessionInfo>,
    pub tags: Vec<(String, Option<Vec<String>>)>,
}

#[derive(Default)]
pub struct State {
    hinted: BTreeSet<String>,
    unsynced: Vec<String>,
    scanned: Option<u64>,
    running: HashMap<String, Running>,
    blocked: HashMap<String, f64>,
}

struct Running {
    sent: Vec<String>,
    hinted: bool,
    rx: Receiver<Result<Vec<String>, Failure>>,
}

#[derive(Debug)]
enum Failure {
    Missing,
    Failed,
}

impl From<WireError> for Failure {
    fn from(e: WireError) -> Self {
        if e.status() == Some(404) { Self::Missing } else { Self::Failed }
    }
}

impl State {
    pub fn forget(&mut self, session: &str) {
        self.hinted.remove(session);
        self.running.remove(session);
        self.blocked.remove(session);
        self.scanned = None;
    }

    pub fn reconnected(&mut self) {
        self.blocked.clear();
    }

    pub fn checking(&self, session: &str) -> bool {
        self.hinted.contains(session) || self.running.contains_key(session)
    }

    fn hint(&mut self, session: &str) {
        self.blocked.remove(session);
        self.hinted.insert(session.to_owned());
    }
}

fn add(list: &mut Vec<String>, tag: &str) {
    if list.iter().any(|t| t == tag) {
        return;
    }
    if tags::value(tag).is_some() {
        list.retain(|t| tags::key(t) != tags::key(tag));
    }
    list.push(tag.to_owned());
}

fn normalize<'a>(raw: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out = Vec::new();
    for tag in raw {
        if tag == tags::VOICE || (!tags::structural(tag) && tags::validate(tag).is_ok_and(|valid| valid == tag)) {
            add(&mut out, tag);
        }
    }
    out
}

fn tags_in(value: &Value) -> Option<Vec<String>> {
    Some(normalize(value.as_array()?.iter().filter_map(Value::as_str)))
}

fn same(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().all(|tag| b.contains(tag))
}

pub fn merge(base: Option<&[String]>, local: &[String], remote: Option<&[String]>) -> Vec<String> {
    let Some(remote) = remote else { return local.to_vec() };
    let base = match base {
        Some(base) => base,
        None if remote.is_empty() => return Vec::new(),
        None => &[],
    };
    let mut next: Vec<String> = remote.iter().filter(|tag| !base.contains(tag) || local.contains(tag)).cloned().collect();
    for tag in local.iter().filter(|tag| !base.contains(tag)) {
        add(&mut next, tag);
    }
    if same(&next, local) { local.to_vec() } else { next }
}

fn unsynced(store: &Tags) -> Vec<String> {
    let mut edited = Vec::new();
    let mut backfill = Vec::new();
    for id in store.sessions.keys() {
        match store.synced.get(id) {
            Some(base) if !same(base, store.of(id)) => edited.push(id.clone()),
            Some(_) => {}
            None => backfill.push(id.clone()),
        }
    }
    edited.extend(store.synced.iter().filter(|(id, base)| !base.is_empty() && !store.sessions.contains_key(*id)).map(|(id, _)| id.clone()));
    edited.extend(backfill);
    edited
}

pub async fn fetch(server: &Server, path: &str) -> Result<Listing, WireError> {
    #[derive(Default, Deserialize)]
    struct Page {
        data: Vec<Row>,
    }
    #[derive(Deserialize)]
    struct Row {
        id: String,
        metadata: Option<Metadata>,
    }
    #[derive(Deserialize)]
    struct Metadata {
        #[serde(rename = "cubby.tags")]
        tags: Option<Value>,
    }
    server
        .get_json_within_with(path, LIST_TIMEOUT, |bytes| {
            let sessions = SessionInfo::parse_sessions_bytes(bytes)?;
            let page: Page = serde_json::from_slice(bytes).unwrap_or_default();
            let tags = page.data.into_iter().map(|row| (row.id, row.metadata.and_then(|m| m.tags).as_ref().and_then(tags_in))).collect();
            Ok(Listing { sessions, tags })
        })
        .await
}

fn compare(s: &mut App, session: &str, remote: Option<&[String]>) {
    if !same(s.tags.of(session), remote.unwrap_or_default()) {
        s.tag_sync.hint(session);
    }
}

pub fn listed(s: &mut App, sessions: &[(String, Option<Vec<String>>)]) {
    for (id, remote) in sessions {
        compare(s, id, remote.as_deref());
    }
}

pub fn heard(s: &mut App, session: &str, metadata: &Value) {
    if !session.is_empty() {
        compare(s, session, tags_in(&metadata[KEY]).as_deref());
    }
}

async fn reconcile(server: &Server, session: &str, base: Option<Vec<String>>, local: &[String]) -> Result<Vec<String>, Failure> {
    let reply = server.get(&format!("/api/session/{session}")).await?;
    let info = ui::data(&reply);
    let remote = tags_in(&info["metadata"][KEY]);
    if base.is_none() && local.is_empty() {
        let remote = remote.unwrap_or_default();
        if let Some(parent) = info["parentID"].as_str().filter(|_| !remote.is_empty()) {
            let reply = server.get(&format!("/api/session/{parent}")).await?;
            let above = tags_in(&ui::data(&reply)["metadata"][KEY]).unwrap_or_default();
            if remote.iter().all(|tag| above.contains(tag)) {
                return Ok(Vec::new());
            }
        }
        return Ok(remote);
    }
    let next = merge(base.as_deref(), local, remote.as_deref());
    if !same(&next, remote.as_deref().unwrap_or_default()) {
        let mut metadata = info["metadata"].as_object().cloned().unwrap_or_default();
        metadata.insert(KEY.into(), next.clone().into());
        server.set_metadata(session, Value::Object(metadata)).await?;
    }
    Ok(next)
}

fn launch(s: &mut App, server: &Server, session: &str) {
    let (server, id) = (server.clone(), session.to_owned());
    let base = s.tags.synced.get(session).cloned();
    let sent = s.tags.of(session).to_vec();
    let local = sent.clone();
    let hinted = s.tag_sync.hinted.remove(session);
    let rx = ui::background("cubby-tag-sync", s.waker.clone(), async move { reconcile(&server, &id, base, &local).await });
    s.tag_sync.running.insert(session.to_owned(), Running { sent, hinted, rx });
}

fn landed(s: &mut App, session: &str, sent: &[String], remote: Vec<String>) -> bool {
    let local = s.tags.of(session).to_vec();
    let next = merge(Some(sent), &local, Some(&remote));
    if remote.is_empty() && next.is_empty() {
        s.tags.synced.remove(session);
    } else {
        s.tags.synced.insert(session.to_owned(), remote);
    }
    s.tag_sync.scanned = None;
    if same(&next, &local) {
        return false;
    }
    for tag in next.iter().filter(|tag| tags::selectable(tag)) {
        s.tags.define(tag);
    }
    let moved = |a: &[String], b: &[String]| a.iter().any(|tag| tags::selectable(tag) && !b.contains(tag));
    if moved(&next, &local) || moved(&local, &next) {
        s.auto_tags.settle(session);
    }
    s.tags.replace(session, next);
    true
}

fn receive(s: &mut App) -> bool {
    let mut done = Vec::new();
    s.tag_sync.running.retain(|session, run| {
        let outcome = match run.rx.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => Err(Failure::Failed),
        };
        done.push((session.clone(), std::mem::take(&mut run.sent), run.hinted, outcome));
        false
    });
    let mut changed = false;
    let mut save = false;
    for (session, sent, hinted, outcome) in done {
        match outcome {
            Ok(remote) => {
                s.tag_sync.blocked.remove(&session);
                changed |= landed(s, &session, &sent, remote);
                save = true;
            }
            Err(Failure::Missing) if s.tag_sync.hinted.contains(&session) => {}
            Err(Failure::Missing) => {
                s.tag_sync.blocked.insert(session, f64::INFINITY);
            }
            Err(Failure::Failed) => {
                if hinted {
                    s.tag_sync.hinted.insert(session.clone());
                }
                s.tag_sync.blocked.insert(session, s.clock + RETRY_AFTER);
            }
        }
    }
    if save {
        s.save_tags();
    }
    changed
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let changed = receive(s);
    let Some(server) = s.server() else { return changed };
    if s.tag_sync.scanned != Some(s.tags.rev) {
        s.tag_sync.scanned = Some(s.tags.rev);
        s.tag_sync.unsynced = unsynced(&s.tags);
    }
    if s.tag_sync.hinted.is_empty() && s.tag_sync.unsynced.is_empty() {
        return changed;
    }
    let queue: Vec<String> = s.tag_sync.hinted.iter().chain(&s.tag_sync.unsynced).cloned().collect();
    let mut wake = f64::INFINITY;
    for session in queue {
        if s.tag_sync.running.len() >= MAX_ACTIVE {
            break;
        }
        if s.tag_sync.running.contains_key(&session) {
            continue;
        }
        let due = s.tag_sync.blocked.get(&session).copied().unwrap_or(0.0);
        if s.clock + 1e-6 < due {
            wake = wake.min(due);
            continue;
        }
        launch(s, &server, &session);
    }
    if wake.is_finite() {
        tx.wake_at_key(WAKE_KEY, wake);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::connect;
    use serde_json::{Map, json};
    use std::collections::BTreeMap;
    use std::io::{BufRead, BufReader, Read, Write as _};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    #[derive(Default)]
    struct Remote {
        sessions: BTreeMap<String, Value>,
        writes: usize,
        reads: usize,
        failing: bool,
    }

    type Shared = Arc<Mutex<Remote>>;

    fn answer(remote: &mut Remote, method: &str, path: &str, body: &[u8]) -> (&'static str, String) {
        if remote.failing {
            return ("500 Internal Server Error", "{}".into());
        }
        if path.starts_with("/api/session?") {
            let rows: Vec<&Value> = remote.sessions.values().filter(|info| info["parentID"].is_null()).collect();
            return ("200 OK", json!({ "data": rows, "cursor": {} }).to_string());
        }
        let id = path.trim_start_matches("/api/session/");
        let Some(info) = remote.sessions.get_mut(id) else {
            return ("404 Not Found", json!({ "_tag": "SessionNotFoundError", "sessionID": id, "message": "missing" }).to_string());
        };
        if method == "PATCH" {
            remote.writes += 1;
            info["metadata"] = serde_json::from_slice::<Value>(body).unwrap()["metadata"].clone();
            return ("200 OK", "{}".into());
        }
        remote.reads += 1;
        ("200 OK", json!({ "data": info }).to_string())
    }

    fn serve(remote: Shared) -> Server {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                while reader.read_line(&mut head).is_ok_and(|n| n > 2) {}
                let length = head
                    .lines()
                    .find_map(|line| line.to_lowercase().strip_prefix("content-length:").and_then(|n| n.trim().parse().ok()))
                    .unwrap_or(0);
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                let mut words = head.split_whitespace();
                let (Some(method), Some(path)) = (words.next(), words.next()) else { continue };
                let (status, body) = answer(&mut remote.lock().unwrap(), method, path, &body);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Server::anonymous(&url)
    }

    fn put_session(remote: &Shared, id: &str, parent: Option<&str>, metadata: Value) {
        let info = json!({ "id": id, "parentID": parent, "title": id, "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": 1 }, "metadata": metadata });
        remote.lock().unwrap().sessions.insert(id.into(), info);
    }

    fn metadata(remote: &Shared, id: &str) -> Value {
        remote.lock().unwrap().sessions[id]["metadata"].clone()
    }

    fn setup() -> (App, Shared) {
        let remote = Shared::default();
        let mut s = crate::testing::app();
        s.auto_tags = Default::default();
        connect(&mut s, serve(remote.clone()));
        (s, remote)
    }

    fn settle(s: &mut App) {
        let deadline = Instant::now() + Duration::from_secs(10);
        poll(s, &mut Tx::default());
        while !s.tag_sync.running.is_empty() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
            poll(s, &mut Tx::default());
        }
    }

    fn list(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| (*tag).to_owned()).collect()
    }

    fn settled(s: &App, id: &str) -> bool {
        s.auto_tags.settled(id)
    }

    fn refresh(s: &mut App) {
        let server = s.server().unwrap();
        let listing = opencode_kit::async_task::block_on_fast(fetch(&server, "/api/session?limit=500")).unwrap();
        listed(s, &listing.tags);
        settle(s);
    }

    #[test]
    fn merge_keeps_both_sides_changes() {
        let m = |base: Option<&[&str]>, local: &[&str], remote: Option<&[&str]>| {
            merge(base.map(list).as_deref(), &list(local), remote.map(list).as_deref())
        };
        assert_eq!(m(None, &["spike"], None), list(&["spike"]));
        assert_eq!(m(None, &["spike"], Some(&[])), list(&[]));
        assert_eq!(m(None, &["spike"], Some(&["voice"])), list(&["voice", "spike"]));
        assert_eq!(m(Some(&["a", "b"]), &["a", "c"], Some(&["a", "b", "d"])), list(&["a", "d", "c"]));
        assert_eq!(m(Some(&["prio=low"]), &["prio=high"], Some(&["prio=mid"])), list(&["prio=high"]));
        assert_eq!(m(Some(&["prio=low"]), &[], Some(&["prio=mid"])), list(&["prio=mid"]));
        assert_eq!(m(Some(&["a", "b"]), &["b", "a"], Some(&["a", "b"])), list(&["b", "a"]));
    }

    #[test]
    fn unusable_remote_tags_are_ignored() {
        let raw = json!(["spike", "two words", "archived", "voice", "voice=x", "parent=ses_a", "spike", "prio=low", "prio=high", 3]);
        assert_eq!(tags_in(&raw), Some(list(&["spike", "voice", "prio=high"])));
        assert_eq!(tags_in(&Value::Null), None);
    }

    #[test]
    fn saved_tags_are_backfilled_and_an_empty_list_wins() {
        let (mut s, remote) = setup();
        put_session(&remote, "ses_a", None, json!({ "other": 1 }));
        put_session(&remote, "ses_b", None, json!({ KEY: [] }));
        s.tags = toml::from_str("[sessions]\nses_a = [\"spike\"]\nses_b = [\"docs\"]\nses_gone = [\"kept\"]").unwrap();
        settle(&mut s);
        assert_eq!(metadata(&remote, "ses_a"), json!({ "other": 1, KEY: ["spike"] }));
        assert_eq!(metadata(&remote, "ses_b"), json!({ KEY: [] }));
        assert!(s.tags.of("ses_b").is_empty());
        assert_eq!(s.tags.of("ses_gone"), list(&["kept"]));
        assert_eq!(remote.lock().unwrap().writes, 1);
        let reads = remote.lock().unwrap().reads;
        settle(&mut s);
        assert_eq!(remote.lock().unwrap().reads, reads);
    }

    #[test]
    fn a_tool_edit_is_taken_in_defined_and_settles_auto_tagging() {
        let (mut s, remote) = setup();
        put_session(&remote, "ses_a", None, json!({ KEY: ["spike"] }));
        heard(&mut s, "ses_a", &json!({ KEY: ["spike"] }));
        settle(&mut s);
        assert_eq!(s.tags.of("ses_a"), list(&["spike"]));
        assert!(s.tags.defined.contains(&"spike".to_owned()));
        assert!(settled(&s, "ses_a"));
        assert_eq!(remote.lock().unwrap().writes, 0);
    }

    #[test]
    fn a_remote_voice_tag_leaves_auto_tagging_open() {
        let (mut s, remote) = setup();
        put_session(&remote, "ses_a", None, json!({ KEY: ["voice"] }));
        refresh(&mut s);
        assert_eq!(s.tags.of("ses_a"), list(&["voice"]));
        assert!(!s.tags.defined.contains(&"voice".to_owned()));
        assert!(!settled(&s, "ses_a"));
    }

    #[test]
    fn own_writes_do_not_echo() {
        let (mut s, remote) = setup();
        put_session(&remote, "ses_a", None, Value::Null);
        s.tags.put("ses_a", "spike".into());
        settle(&mut s);
        let reads = remote.lock().unwrap().reads;
        heard(&mut s, "ses_a", &metadata(&remote, "ses_a"));
        refresh(&mut s);
        assert_eq!(remote.lock().unwrap().reads, reads);
        assert_eq!(remote.lock().unwrap().writes, 1);
        assert!(!settled(&s, "ses_a"));
    }

    #[test]
    fn a_stale_list_or_event_does_not_undo_a_newer_edit() {
        let (mut s, remote) = setup();
        put_session(&remote, "ses_a", None, json!({ KEY: ["old"] }));
        refresh(&mut s);
        let stale = metadata(&remote, "ses_a");
        s.tags.set("ses_a", list(&["new"]));
        settle(&mut s);
        heard(&mut s, "ses_a", &stale);
        listed(&mut s, &[("ses_a".into(), Some(list(&["old"])))]);
        settle(&mut s);
        assert_eq!(s.tags.of("ses_a"), list(&["new"]));
        assert_eq!(metadata(&remote, "ses_a"), json!({ KEY: ["new"] }));
    }

    #[test]
    fn an_edit_made_during_a_write_is_kept() {
        let (mut s, remote) = setup();
        put_session(&remote, "ses_a", None, json!({ KEY: ["tool"] }));
        s.tags.put("ses_a", "one".into());
        poll(&mut s, &mut Tx::default());
        s.tags.put("ses_a", "two".into());
        settle(&mut s);
        assert_eq!(s.tags.of("ses_a"), list(&["tool", "one", "two"]));
        assert_eq!(metadata(&remote, "ses_a"), json!({ KEY: ["tool", "one", "two"] }));
    }

    #[test]
    fn offline_edits_survive_a_restart_and_merge() {
        let (mut s, remote) = setup();
        put_session(&remote, "ses_a", None, json!({ KEY: ["a", "b"] }));
        refresh(&mut s);
        remote.lock().unwrap().failing = true;
        s.tags.set("ses_a", list(&["b", "c"]));
        settle(&mut s);
        assert_eq!(s.tags.of("ses_a"), list(&["b", "c"]));
        put_session(&remote, "ses_a", None, json!({ KEY: ["a", "b", "tool"] }));
        remote.lock().unwrap().failing = false;
        s.tags = toml::from_str(&toml::to_string_pretty(&s.tags).unwrap()).unwrap();
        s.tag_sync = State::default();
        settle(&mut s);
        assert_eq!(s.tags.of("ses_a"), list(&["b", "tool", "c"]));
        assert_eq!(metadata(&remote, "ses_a"), json!({ KEY: ["b", "tool", "c"] }));
    }

    #[test]
    fn deleting_a_tag_clears_it_on_the_server() {
        let (mut s, remote) = setup();
        put_session(&remote, "ses_a", None, json!({ KEY: ["spike"], "other": 1 }));
        refresh(&mut s);
        s.tags.undefine("spike");
        settle(&mut s);
        assert_eq!(metadata(&remote, "ses_a"), json!({ KEY: [], "other": 1 }));
        assert!(s.tags.synced.is_empty());
    }

    #[test]
    fn a_session_not_created_yet_is_tagged_once_it_exists() {
        let (mut s, remote) = setup();
        crate::events::mark_voice(&mut s, "ses_new");
        settle(&mut s);
        assert_eq!(s.tag_sync.blocked.get("ses_new"), Some(&f64::INFINITY));
        put_session(&remote, "ses_new", None, Value::Null);
        heard(&mut s, "ses_new", &Value::Null);
        settle(&mut s);
        assert_eq!(metadata(&remote, "ses_new"), json!({ KEY: ["voice"] }));
    }

    #[test]
    fn subagents_only_take_in_tags_of_their_own() {
        let (mut s, remote) = setup();
        put_session(&remote, "ses_parent", None, json!({ KEY: ["spike", "voice"] }));
        put_session(&remote, "ses_child", Some("ses_parent"), json!({ KEY: ["spike", "voice"] }));
        heard(&mut s, "ses_child", &metadata(&remote, "ses_child"));
        settle(&mut s);
        assert!(s.tags.of("ses_child").is_empty());
        put_session(&remote, "ses_child", Some("ses_parent"), json!({ KEY: ["spike", "voice", "mine"] }));
        heard(&mut s, "ses_child", &metadata(&remote, "ses_child"));
        settle(&mut s);
        assert_eq!(s.tags.of("ses_child"), list(&["spike", "voice", "mine"]));
    }

    #[test]
    fn list_without_metadata_still_yields_sessions() {
        let (s, remote) = setup();
        put_session(&remote, "ses_a", None, Value::Null);
        put_session(&remote, "ses_b", None, Value::Object(Map::new()));
        let server = s.server().unwrap();
        let listing = opencode_kit::async_task::block_on_fast(fetch(&server, "/api/session?limit=500")).unwrap();
        assert_eq!(listing.sessions.len(), 2);
        assert_eq!(listing.tags, vec![("ses_a".into(), None), ("ses_b".into(), None)]);
    }
}
