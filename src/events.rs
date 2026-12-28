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
    let changed = s.transcripts.get_mut(session).is_some_and(|t| f(t, now));
    if changed {
        s.note_transcript_changed(session);
    }
    changed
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
            s.pending_sessions.remove(&session);
            let changed = messages_loaded(s, session.clone(), messages);
            if s.active.as_deref() == Some(session.as_str()) {
                s.land_place(&session, tx);
            }
            changed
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
            crate::mcp_json::invalidate(s);
            s.refresh_sessions();
            if s.archive.shown {
                s.fetch_archived();
            }
            s.read(Request::Active { epoch: 0 });
            if let Some(id) = s.active.clone() {
                s.refresh_session(&id);
                s.load_pending(&id);
            }
            true
        }
        Incoming::StreamDown(e) | Incoming::Unanswered(e) | Incoming::Failed(e) => {
            s.pending_sessions.clear();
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

pub(crate) fn messages_loaded(s: &mut App, session: String, messages: Vec<opencode_kit::model::Message>) -> bool {
    let active = s.active.as_deref() == Some(session.as_str());
    let messages: Vec<_> = messages.into_iter().filter(|m| !crate::notices::hidden(m)).collect();
    let prepared = if active { session_view::images::prepare_images(&messages, &s.view.media.image_cache()) } else { Vec::new() };
    let t = match Transcript::prepare_page(session.clone(), messages) {
        Ok(t) => t,
        Err(messages) => Transcript::new(session.clone(), messages),
    };
    let voice = transcript_voice(&t);
    if !prepared.is_empty() {
        s.view.media.adopt(&prepared);
    }
    if active {
        s.view.media.transcript_ready(&t);
    }
    s.transcripts.insert(session.clone(), t);
    s.note_transcript_changed(&session);
    if voice { mark_voice(s, &session) } else { false }
}

fn transcript_voice(t: &Transcript) -> bool {
    t.messages.iter().any(|m| match m {
        opencode_kit::model::Message::User { text, .. } => text.with_str(crate::voice::is_delegation),
        _ => false,
    })
}

fn mark_voice(s: &mut App, session: &str) -> bool {
    if session.is_empty() || s.tags.get(session, crate::tags::VOICE).is_some() {
        return false;
    }
    s.tags.put(session, crate::tags::VOICE.to_owned());
    s.save_tags();
    true
}

fn voice_prompt(s: &mut App, session: &str, text: &str) -> bool {
    crate::voice::is_delegation(text) && mark_voice(s, session)
}

fn prompt_text<'a>(ty: &str, data: &'a Value) -> Option<&'a str> {
    match ty {
        "session.prompted" | "session.user.message" => data["text"].as_str(),
        "session.inbox.enqueued" if data["item"]["type"].as_str() == Some("user") => data["item"]["payload"]["text"].as_str(),
        _ => None,
    }
}

fn event(s: &mut App, ty: &str, data: &Value) -> bool {
    let session = data["sessionID"].as_str().unwrap_or("").to_owned();
    let mut changed = if crate::notices::hidden_event(ty) { false } else { with_transcript(s, &session, |t, now| t.apply(ty, data, now)) };
    if let Some(text) = prompt_text(ty, data) {
        changed |= voice_prompt(s, &session, text);
    }
    changed |= s.pending_event(ty, data);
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
                s.pending_sessions.remove(&session);
                s.prefetched.retain(|s| s != &session);
                s.drafts.remove(&session);
                s.view.ends.forget(&session);
                s.tags.forget(&session);
                s.auto_tags.forget(&session);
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
            changed = true;
        }
        "mcp.status.changed" => {
            crate::mcp::resync_loaded(s, data["eventLocation"]["directory"].as_str());
        }
        "location.shutdown" => {
            if let Some(dir) = data["eventLocation"]["directory"].as_str() {
                crate::mcp_json::location_shutdown(s, dir);
            }
            changed = true;
        }
        _ => {}
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn app() -> App {
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        s
    }

    fn delegation(instruction: &str) -> String {
        format!("Voice delegation. Header.\n{}", json!({ "instruction": instruction, "transcript_delta": [] }))
    }

    #[test]
    fn prompted_voice_delegation_tags_session() {
        let mut s = app();
        let data = json!({
            "sessionID": "ses_voice",
            "messageID": "msg_1",
            "text": delegation("Check the upload test."),
        });
        assert!(event(&mut s, "session.prompted", &data));
        assert!(s.tags.of("ses_voice").iter().any(|t| t == crate::tags::VOICE));
    }

    #[test]
    fn enqueued_voice_delegation_tags_session() {
        let mut s = app();
        let data = json!({
            "sessionID": "ses_voice",
            "inboxID": "msg_1",
            "item": {
                "type": "user",
                "delivery": "steer",
                "payload": { "text": delegation("Check the upload test.") },
            },
        });
        assert!(event(&mut s, "session.inbox.enqueued", &data));
        assert_eq!(s.tags.get("ses_voice", crate::tags::VOICE), Some(""));
    }

    #[test]
    fn normal_prompt_does_not_tag_session() {
        let mut s = app();
        let data = json!({
            "sessionID": "ses_typed",
            "inboxID": "msg_1",
            "item": {
                "type": "user",
                "delivery": "steer",
                "payload": { "text": "What does a Voice delegation. prompt look like?" },
            },
        });
        event(&mut s, "session.inbox.enqueued", &data);
        let data = json!({
            "sessionID": "ses_typed",
            "messageID": "msg_2",
            "text": "A normal typed prompt",
        });
        event(&mut s, "session.prompted", &data);
        assert!(s.tags.of("ses_typed").is_empty());
    }

    #[test]
    fn loaded_transcript_tags_voice_delegated_session() {
        let mut s = app();
        let now = s.now_ms();
        let page = json!({ "data": [
            { "id": "msg_1", "type": "user", "time": { "created": now - 1000 }, "text": delegation("Check the upload test.") },
            { "id": "msg_2", "type": "assistant", "time": { "created": now }, "content": [] },
        ] });
        let messages = opencode_kit::model::parse_messages(&page);
        assert!(messages_loaded(&mut s, "ses_voice".into(), messages));
        assert_eq!(s.tags.get("ses_voice", crate::tags::VOICE), Some(""));
        assert!(s.transcripts.contains_key("ses_voice"));
    }

    #[test]
    fn loaded_normal_transcript_does_not_tag_session() {
        let mut s = app();
        let now = s.now_ms();
        let page = json!({ "data": [
            { "id": "msg_1", "type": "user", "time": { "created": now - 1000 }, "text": "A normal typed prompt" },
        ] });
        let messages = opencode_kit::model::parse_messages(&page);
        assert!(!messages_loaded(&mut s, "ses_typed".into(), messages));
        assert!(s.tags.of("ses_typed").is_empty());
    }

    #[test]
    fn tagging_is_idempotent() {
        let mut s = app();
        assert!(voice_prompt(&mut s, "ses_voice", &delegation("First")));
        assert!(!voice_prompt(&mut s, "ses_voice", &delegation("Continued")));
        assert_eq!(s.tags.of("ses_voice"), &[crate::tags::VOICE.to_owned()]);
    }

    #[test]
    fn loaded_transcript_hides_switch_notices() {
        let mut s = app();
        let page = json!({ "data": [
            { "id": "msg_1", "type": "user", "text": "go" },
            { "id": "msg_2", "type": "model-switched", "model": { "id": "m", "providerID": "p" } },
            { "id": "msg_3", "type": "location-switched", "location": { "directory": "/b" }, "previous": { "location": { "directory": "/a" } } },
            { "id": "msg_4", "type": "agent-switched", "agent": "build" },
            { "id": "msg_5", "type": "idle" },
        ] });
        let messages = opencode_kit::model::parse_messages(&page);
        messages_loaded(&mut s, "ses_notices".into(), messages);
        let t = &s.transcripts["ses_notices"];
        assert_eq!(t.messages.len(), 2);
        assert!(matches!(t.messages[0], opencode_kit::model::Message::User { .. }));
        assert!(matches!(&t.messages[1], opencode_kit::model::Message::Notice(n) if matches!(n.kind, opencode_kit::model::NoticeKind::Idle(_))));
    }

    #[test]
    fn switch_notice_events_are_not_added() {
        let mut s = app();
        messages_loaded(&mut s, "ses_notices".into(), Vec::new());
        for (ty, data) in [
            ("session.model.selected", json!({ "sessionID": "ses_notices", "eventID": "evt_1", "model": { "id": "m", "providerID": "p" } })),
            ("session.moved", json!({ "sessionID": "ses_notices", "eventID": "evt_2", "location": { "directory": "/b" } })),
            ("session.agent.selected", json!({ "sessionID": "ses_notices", "eventID": "evt_3", "agent": "build" })),
        ] {
            event(&mut s, ty, &data);
        }
        let t = &s.transcripts["ses_notices"];
        assert!(t.messages.is_empty());
    }
}
