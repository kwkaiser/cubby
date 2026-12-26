use opencode_kit::client::{Incoming, Request};
use opencode_kit::model::Transcript;
use rune::Tx;
use serde_json::Value;

use crate::app::App;

const MAX_PER_FRAME: usize = 512;

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let mut batch = Vec::new();
    if let Some(link) = s.link() {
        while batch.len() < MAX_PER_FRAME {
            match link.inbox.try_recv() {
                Ok(m) => batch.push(m),
                Err(_) => break,
            }
        }
    }
    if batch.len() == MAX_PER_FRAME {
        tx.wake_after(std::time::Duration::ZERO);
    }
    let mut changed = false;
    for m in batch {
        changed |= handle(s, m, tx);
    }
    changed
}

fn with_transcript(s: &mut App, session: &str, f: impl FnOnce(&mut Transcript, i64) -> bool) -> bool {
    let now = s.now_ms();
    s.transcripts.get_mut(session).is_some_and(|t| f(t, now))
}

fn handle(s: &mut App, m: Incoming, tx: &mut Tx) -> bool {
    match m {
        Incoming::Sessions { sessions, epoch } => {
            if epoch < s.sessions_epoch {
                return false;
            }
            s.sessions = sessions.into_iter().filter(|i| i.parent.is_none()).collect();
            s.sessions.sort_by_key(|i| std::cmp::Reverse(crate::workspace::activity(i)));
            s.sessions_loaded = true;
            s.want_children();
            if let Some(want) = s.pending_open.take() {
                let id = if want == "latest" { s.sessions.first().map(|i| i.id.to_string()) } else { Some(want) };
                if let Some(id) = id {
                    s.open_session(&id, tx);
                }
            }
            true
        }
        Incoming::Messages { session, messages } => {
            let t = Transcript::new(session.clone(), messages);
            s.transcripts.insert(session.clone(), t);
            if s.active.as_deref() == Some(session.as_str()) {
                tx.scroll_to_bottom(crate::app::scroll_key(&session));
            }
            true
        }
        Incoming::Children { parent, sessions } => {
            s.children.insert(parent, sessions);
            s.want_children();
            true
        }
        Incoming::Info(info) => {
            for list in s.children.values_mut() {
                if let Some(slot) = list.iter_mut().find(|i| i.id == info.id) {
                    *slot = info.clone();
                }
            }
            if info.is_archived() {
                s.sessions.retain(|i| i.id != info.id);
            } else if let Some(slot) = s.sessions.iter_mut().find(|i| i.id == info.id) {
                *slot = info;
            }
            true
        }
        Incoming::Created(info, _) => {
            if !s.sessions.iter().any(|i| i.id == info.id) {
                s.sessions.insert(0, info);
            }
            true
        }
        Incoming::Active { ids, .. } => {
            s.busy = ids.into_iter().collect();
            true
        }
        Incoming::Opened | Incoming::Reconnected => {
            s.status = None;
            s.refresh_sessions();
            if s.archive.shown {
                s.fetch_archived();
            }
            s.read(Request::Active { epoch: 0 });
            if let Some(id) = s.active.clone() {
                s.read(Request::Session(id.clone()));
                s.load_pending(&id);
            }
            true
        }
        Incoming::StreamDown(e) | Incoming::Unanswered(e) | Incoming::Failed(e) => {
            s.status = Some(format!("{e:?}"));
            true
        }
        Incoming::SendFailed { session, error, .. } => {
            s.busy.remove(&session);
            s.status = Some(format!("Send failed: {error:?}"));
            true
        }
        Incoming::Event { ty, data } => crate::term::event(s, &ty, &data) | event(s, &ty, &data),
        Incoming::Pending { session, permissions, forms, .. } => {
            let mut items = permissions.unwrap_or_default();
            items.extend(forms.unwrap_or_default());
            s.set_pending(&session, items)
        }
        Incoming::RequestReplied(id) => {
            s.replying.remove(&id);
            s.pending.retain(|p| p.id() != id);
            true
        }
        Incoming::Delta(d) => with_transcript(s, &d.session_id.clone(), |t, now| {
            t.apply_delta_direct(&d.session_id, &d.assistant_message_id, d.kind.is_text(), d.ordinal.map(|o| o as usize), &d.delta, now)
                .is_some()
        }),
        Incoming::StepStreamed(st) => with_transcript(s, &st.session_id.clone(), |t, now| {
            t.apply_step_streamed_direct(&st.session_id, &st.assistant_message_id, now).is_some()
        }),
        Incoming::PartLifecycle(p) => {
            with_transcript(s, &p.session_id.clone(), |t, now| t.apply(p.event_type(), &p.to_value(), now))
        }
        Incoming::UsageUpdated(u) => {
            with_transcript(s, &u.session_id.clone(), |t, now| t.apply(u.event_type(), &u.to_value(), now))
        }
        Incoming::ToolProgress { session_id, assistant_message_id, id, raw_metadata, mut prepared, .. } => {
            with_transcript(s, &session_id.clone(), |t, _| {
                if prepared.is_some() {
                    t.apply_tool_progress_prepared(&session_id, &assistant_message_id, &id, raw_metadata.as_deref(), &mut prepared)
                        .is_some()
                } else if let Some(raw) = raw_metadata.as_deref() {
                    t.apply_tool_progress_raw(&session_id, &assistant_message_id, &id, raw).is_some()
                } else {
                    false
                }
            })
        }
        Incoming::ToolEvent(ev) => with_transcript(s, &ev.session_id.clone(), |t, now| {
            if let Some(payload) = &ev.payload {
                return t.apply_tool_event_prepared(&ev.session_id, &ev.assistant_message_id, &ev.id, payload, now).is_some();
            }
            let data = ev.materialize_full_data().unwrap_or_else(|| ev.lightweight_event_data());
            t.apply(ev.event_type(), &data, now)
        }),
        _ => false,
    }
}

fn event(s: &mut App, ty: &str, data: &Value) -> bool {
    let session = data["sessionID"].as_str().unwrap_or("").to_owned();
    let mut changed = with_transcript(s, &session, |t, now| t.apply(ty, data, now));
    changed |= s.pending_event(ty, data);
    changed |= crate::review::note_event(s, ty, data);
    match ty {
        "session.created" | "session.updated" | "session.deleted" | "session.archived" | "session.unarchived"
        | "session.moved" | "session.renamed" | "session.title.updated" => {
            if ty == "session.deleted" {
                s.unseen.remove(&session);
                s.sessions.retain(|i| *i.id != *session);
                for list in s.children.values_mut() {
                    list.retain(|i| *i.id != *session);
                }
                s.transcripts.remove(&session);
                s.tags.forget(&session);
                s.save_tags();
            }
            let mut parents: Vec<String> = data["parentID"].as_str().map(str::to_owned).into_iter().collect();
            parents.extend(s.children.iter().filter(|(_, l)| l.iter().any(|i| *i.id == *session)).map(|(p, _)| p.clone()));
            parents.dedup();
            for p in parents {
                s.read(Request::Children(p));
            }
            s.refresh_sessions();
            if s.archive.shown && matches!(ty, "session.archived" | "session.unarchived" | "session.deleted") {
                s.fetch_archived();
            }
            changed = true;
        }
        "session.prompted" | "session.step.started" => {
            changed |= s.busy.insert(session);
        }
        "session.execution.succeeded" | "session.execution.failed" | "session.execution.interrupted" => {
            changed |= s.busy.remove(&session);
            if s.active.as_deref() != Some(session.as_str()) || s.terms.shown.contains_key(&session) {
                s.unseen.insert(session.clone());
            }
            s.read(Request::Info(session));
        }
        "session.agent.selected" | "session.model.selected" => {
            s.read(Request::Info(session));
        }
        _ => {}
    }
    changed
}
