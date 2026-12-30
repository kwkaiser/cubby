use std::sync::mpsc::TryRecvError;

use opencode_kit::model::Message;
use rune::Tx;

use super::App;

const HOVER_PREFETCH_DELAY: f64 = 0.12;
const PREFETCH_PARALLEL: usize = 2;
pub(super) const PREFETCHED_MAX: usize = 6;
const HOVER_PREFETCH_WAKE_KEY: rune::WakeKey = rune::WakeKey::new(0x6375_6262_7970_6674);

pub type PrefetchResult = (String, Result<Vec<Message>, String>);

impl App {
    pub fn prefetch_session(&mut self, id: &str) {
        if self.transcripts.contains_key(id) || self.pending_sessions.contains(id) || self.prefetches.len() >= PREFETCH_PARALLEL {
            return;
        }
        let Some(server) = self.server() else { return };
        let Some(waker) = self.waker.clone() else { return };
        self.pending_sessions.insert(id.to_owned());
        let (tx, rx) = std::sync::mpsc::channel();
        self.prefetches.push(rx);
        let session = id.to_owned();
        let _ = opencode_kit::async_task::spawn_async("cubby-session-prefetch", async move {
            let path = format!("/api/session/{session}/message?limit=80&order=desc");
            let result = server.read_message_page(&path, false, false).await.map(|(page, _)| page.messages).map_err(|e| e.to_string());
            let _ = tx.send((session, result));
            waker();
        });
    }

    pub fn hover_prefetch_session(&mut self, id: &str, inside: bool, tx: &mut Tx) {
        if inside {
            if self.transcripts.contains_key(id) || self.pending_sessions.contains(id) {
                self.cancel_hover_prefetch(tx);
                return;
            }
            let due = self.clock + HOVER_PREFETCH_DELAY;
            self.hover_prefetch = Some((id.to_owned(), due));
            tx.wake_at_key(HOVER_PREFETCH_WAKE_KEY, due);
        } else if self.hover_prefetch.as_ref().is_some_and(|(pending, _)| pending == id) {
            self.cancel_hover_prefetch(tx);
        }
    }

    fn cancel_hover_prefetch(&mut self, tx: &mut Tx) {
        if self.hover_prefetch.take().is_some() {
            tx.cancel_wake(HOVER_PREFETCH_WAKE_KEY);
        }
    }
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let mut done = Vec::new();
    let mut i = 0;
    while i < s.prefetches.len() {
        match s.prefetches[i].try_recv() {
            Ok(v) => {
                s.prefetches.swap_remove(i);
                done.push(v);
            }
            Err(TryRecvError::Empty) => i += 1,
            Err(TryRecvError::Disconnected) => {
                s.prefetches.swap_remove(i);
            }
        }
    }
    let mut changed = false;
    for (session, result) in done {
        match result {
            Ok(messages) => {
                let known = s.transcripts.contains_key(&session);
                s.page_landed(&session, messages);
                if known {
                    changed = true;
                    continue;
                }
                if s.active.as_deref() == Some(session.as_str()) {
                    s.land_place(&session, tx);
                } else {
                    s.prefetched.push(session.clone());
                    while s.prefetched.len() > PREFETCHED_MAX {
                        let old = s.prefetched.remove(0);
                        if s.active.as_deref() != Some(old.as_str()) {
                            s.transcripts.remove(&old);
                        }
                    }
                }
                changed = true;
            }
            Err(_) => {
                s.page_failed(&session);
                if s.active.as_deref() == Some(session.as_str()) {
                    s.request_session(&session);
                }
            }
        }
    }
    changed
}

pub fn poll_hover(s: &mut App, now: f64, tx: &mut Tx) {
    let Some((id, due)) = s.hover_prefetch.clone() else { return };
    if now + 1e-6 < due {
        tx.wake_at_key(HOVER_PREFETCH_WAKE_KEY, due);
        return;
    }
    s.hover_prefetch = None;
    s.prefetch_session(&id);
}
