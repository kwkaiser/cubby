use std::collections::{HashMap, HashSet};
use std::time::Duration;

use opencode_kit::client::Request;
use opencode_kit::model::{Message, Pending, SessionInfo, Transcript};
use opencode_kit::wire_error::WireError;
use rune::{Tx, WakeKey};

use crate::app::App;

const ACTIVE_RETRY: f64 = 1.0;
const PROBE_EVERY: f64 = 3.0;
const PROBE_WAKE_KEY: WakeKey = WakeKey::new(0x6375_6262_7970_7262);

#[derive(Default)]
pub struct State {
    pub stale: HashSet<String>,
    missed: HashSet<String>,
    catch_up: bool,
    pub active_epoch: u64,
    executions: HashMap<String, bool>,
    active_retry: Option<f64>,
    pub pending_epoch: u64,
    requests: HashMap<String, (u64, bool)>,
    stream_up: bool,
    probe: Probe,
}

#[derive(Default)]
struct Probe {
    session: Option<String>,
    due: f64,
    heard: f64,
    asked: bool,
    updated: Option<i64>,
}

pub fn affects_transcript(ty: &str) -> bool {
    Transcript::may_apply(ty)
        && !matches!(
            ty,
            "session.text.delta" | "session.reasoning.delta" | "session.tool.progress" | "session.step.streamed" | "session.step.first-token"
        )
}

pub fn failed_page(e: &WireError) -> Option<&str> {
    let (session, rest) = e.path.strip_prefix("/api/session/")?.split_once('/')?;
    (e.method == "GET" && rest.starts_with("message?")).then_some(session)
}

impl App {
    pub fn request_active(&mut self) {
        self.sync.active_epoch += 1;
        self.sync.executions.clear();
        self.sync.active_retry = None;
        self.read(Request::Active { epoch: self.sync.active_epoch });
    }

    pub fn set_busy(&mut self, session: &str, busy: bool) -> bool {
        self.sync.executions.insert(session.to_owned(), busy);
        if busy { self.busy.insert(session.to_owned()) } else { self.busy.remove(session) }
    }

    pub fn active_landed(&mut self, ids: Vec<String>, epoch: u64) -> bool {
        if epoch != self.sync.active_epoch {
            return false;
        }
        self.busy = ids.into_iter().collect();
        for (id, busy) in std::mem::take(&mut self.sync.executions) {
            if busy {
                self.busy.insert(id);
            } else {
                self.busy.remove(&id);
            }
        }
        if std::mem::take(&mut self.sync.catch_up) {
            for id in self.busy.clone() {
                self.read(Request::Children(id.clone()));
                self.load_pending(&id);
                self.refresh_stale(&id);
            }
        }
        true
    }

    pub fn active_failed(&mut self, e: &WireError, tx: &mut Tx) {
        if e.transient() {
            self.sync.active_retry = Some(self.clock + ACTIVE_RETRY);
            tx.wake_after(Duration::from_secs_f64(ACTIVE_RETRY));
        }
    }

    pub fn poll_active_retry(&mut self, tx: &mut Tx) {
        let Some(due) = self.sync.active_retry else { return };
        if self.clock + 1e-6 >= due {
            self.request_active();
        } else {
            tx.wake_after(Duration::from_secs_f64(due - self.clock));
        }
    }

    pub fn stream_opened(&mut self, reconnected: bool) {
        self.sync.catch_up = true;
        self.sync.stream_up = true;
        if reconnected {
            self.sync.stale.extend(self.transcripts.keys().cloned());
            self.sync.missed.extend(self.pending_sessions.iter().cloned());
            let waiting: HashSet<String> = self.pending.iter().map(|p| p.session().to_owned()).collect();
            for id in waiting {
                self.load_pending(&id);
            }
            for id in self.busy.clone() {
                self.refresh_stale(&id);
            }
        }
        self.request_active();
    }

    pub fn refresh_stale(&mut self, session: &str) {
        if self.sync.stale.contains(session) && !self.pending_sessions.contains(session) && self.transcripts.contains_key(session) {
            self.refresh_session(session);
        }
    }

    pub fn note_transcript_event(&mut self, session: &str) {
        if self.pending_sessions.contains(session) {
            self.sync.missed.insert(session.to_owned());
        }
    }

    pub fn page_failed(&mut self, session: &str) {
        self.pending_sessions.remove(session);
        self.sync.missed.remove(session);
        self.sync.stale.insert(session.to_owned());
    }

    pub fn page_landed(&mut self, session: &str, messages: Vec<Message>) -> bool {
        self.pending_sessions.remove(session);
        let missed = self.sync.missed.remove(session);
        let stale = self.sync.stale.contains(session);
        let changed = if self.transcripts.contains_key(session) && (missed || !stale) {
            crate::events::messages_merged(self, session, messages)
        } else {
            crate::events::messages_loaded(self, session.to_owned(), messages)
        };
        if missed {
            self.refresh_session(session);
        } else {
            self.sync.stale.remove(session);
        }
        changed
    }

    pub fn server_replaced(&mut self) {
        self.sync.stale.extend(self.transcripts.keys().cloned());
        self.sync.missed.clear();
        self.pending_sessions.clear();
        self.sync.stream_up = false;
    }

    pub fn stream_closed(&mut self) {
        self.sync.stream_up = false;
    }

    pub fn note_heard(&mut self, session: &str) {
        if self.sync.probe.session.as_deref() == Some(session) {
            self.sync.probe.heard = self.clock;
        }
    }

    pub fn poll_probe(&mut self, tx: &mut Tx) {
        if !self.sync.stream_up {
            return;
        }
        let Some(active) = self.active.clone() else {
            self.sync.probe = Probe::default();
            return;
        };
        let now = self.clock;
        let probe = &mut self.sync.probe;
        if probe.session.as_ref() != Some(&active) {
            *probe = Probe { session: Some(active.clone()), due: now, heard: now - PROBE_EVERY, ..Probe::default() };
        }
        if now + 1e-6 >= probe.due {
            probe.due = now + PROBE_EVERY;
            if now + 1e-6 >= probe.heard + PROBE_EVERY {
                probe.asked = true;
                self.read(Request::Lookup(active));
            }
        }
        tx.wake_at_key(PROBE_WAKE_KEY, self.sync.probe.due);
    }

    pub fn probe_landed(&mut self, info: &SessionInfo) {
        let id = info.id.as_str();
        let probe = &mut self.sync.probe;
        if probe.session.as_deref() != Some(id) || !std::mem::take(&mut probe.asked) {
            return;
        }
        let moved = probe.updated.replace(info.updated) != Some(info.updated);
        let elsewhere = info.busy.get() > info.idle.get() && !self.busy.contains(id);
        if (moved || elsewhere) && self.transcripts.contains_key(id) && !self.pending_sessions.contains(id) {
            self.refresh_session(id);
            self.read(Request::Children(id.to_owned()));
        }
    }

    pub fn note_request(&mut self, id: &str, open: bool) {
        self.sync.requests.insert(id.to_owned(), (self.sync.pending_epoch, open));
    }

    pub fn pending_landed(
        &mut self,
        session: &str,
        epoch: u64,
        permissions: Result<Vec<Pending>, WireError>,
        forms: Result<Vec<Pending>, WireError>,
    ) -> bool {
        self.sync.requests.retain(|_, (seen, _)| *seen >= epoch);
        let (read_permissions, read_forms) = (permissions.is_ok(), forms.is_ok());
        let requests = &self.sync.requests;
        self.pending.retain(|p| {
            let read = if matches!(p, Pending::Form { .. }) { read_forms } else { read_permissions };
            p.session() != session || !read || requests.get(p.id()).is_some_and(|(_, open)| *open)
        });
        for p in permissions.unwrap_or_default().into_iter().chain(forms.unwrap_or_default()) {
            let answered = requests.get(p.id()).is_some_and(|(_, open)| !*open);
            if !answered && !self.pending.iter().any(|q| q.id() == p.id()) {
                self.pending.push(p);
            }
        }
        true
    }
}
