use std::collections::HashSet;

use opencode_kit::client::{Incoming, Request};
use opencode_kit::model::{Message, Transcript};
use rune::Tx;
use serde_json::Value;

use crate::app::App;

const MAX_PER_FRAME: usize = 512;

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    s.poll_active_retry(tx);
    s.poll_probe(tx);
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
    s.note_heard(session);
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
            crate::session_poll::apply(s, sessions, tx);
            true
        }
        Incoming::Messages { session, messages } => {
            let changed = s.page_landed(&session, messages);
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
            s.probe_landed(&info);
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
        Incoming::Active { ids, epoch } => s.active_landed(ids, epoch),
        Incoming::ActiveFailed(e) => {
            s.active_failed(&e, tx);
            false
        }
        m @ (Incoming::Opened | Incoming::Reconnected) => {
            s.release(crate::toasts::CONNECTION);
            s.release(crate::toasts::RECOVERY);
            crate::mcp_json::invalidate(s);
            s.skills.invalidate();
            s.tag_sync.reconnected();
            s.refresh_sessions();
            if s.archive.shown {
                s.fetch_archived();
            }
            s.stream_opened(matches!(m, Incoming::Reconnected));
            if let Some(id) = s.active.clone() {
                s.refresh_session(&id);
                s.load_pending(&id);
            }
            true
        }
        Incoming::StreamDown(_) | Incoming::Unanswered(_) => {
            s.hold(crate::toasts::CONNECTION, "Lost the connection to opencode", "Trying to reconnect");
            s.stream_closed();
            crate::recovery::start(s);
            true
        }
        Incoming::Failed(e) => {
            if let Some(session) = crate::sync::failed_page(&e) {
                s.page_failed(session);
            }
            s.request_failed(&e);
            true
        }
        Incoming::SendFailed { session, error, .. } => {
            s.set_busy(&session, false);
            s.voice_call.watch.ended(&session, crate::voice_watch::Outcome::Failed(Some("The message couldn't be delivered.".into())));
            s.send_failed(&error);
            true
        }
        Incoming::SessionWrite { error: Some(e), .. } => {
            s.request_failed(&e);
            true
        }
        Incoming::Event { ty, data } => crate::term::event(s, &ty, &data) | event(s, &ty, &data),
        Incoming::Pending { session, epoch, permissions, forms, .. } => s.pending_landed(&session, epoch, permissions, forms),
        Incoming::RequestReplied(id) => {
            s.note_request(&id, false);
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
            s.note_transcript_event(&p.session_id);
            with_transcript(s, &p.session_id.clone(), |t, now| t.apply(p.event_type(), &p.to_value(), now))
        }
        Incoming::UsageUpdated(u) => {
            let priced = u.cost.as_ref().and_then(|c| c.as_f64()).is_some_and(|cost| s.set_cost(&u.session_id, cost));
            priced | with_transcript(s, &u.session_id.clone(), |t, now| t.apply(u.event_type(), &u.to_value(), now))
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
        Incoming::ToolEvent(ev) => {
            s.note_transcript_event(&ev.session_id);
            with_transcript(s, &ev.session_id.clone(), |t, now| {
                if let Some(payload) = &ev.payload {
                    return t.apply_tool_event_prepared(&ev.session_id, &ev.assistant_message_id, &ev.id, payload, now).is_some();
                }
                let data = ev.materialize_full_data().unwrap_or_else(|| ev.lightweight_event_data());
                t.apply(ev.event_type(), &data, now)
            })
        }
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

pub(crate) fn messages_merged(s: &mut App, session: &str, messages: Vec<Message>) -> bool {
    let active = s.active.as_deref() == Some(session);
    let Some(t) = s.transcripts.get_mut(session) else { return false };
    let settled: HashSet<String> = t
        .messages
        .iter()
        .filter(|m| matches!(m, Message::Assistant(a) if a.completed.is_some()))
        .map(|m| m.id().to_owned())
        .collect();
    let messages: Vec<_> = messages
        .into_iter()
        .filter(|m| !crate::notices::hidden(m))
        .filter(|m| !matches!(m, Message::Assistant(a) if a.completed.is_none() && settled.contains(&a.id)))
        .collect();
    let changed = t.merge_from(messages) != usize::MAX;
    let voice = transcript_voice(t);
    if active {
        s.view.media.transcript_ready(t);
    }
    if changed {
        s.note_transcript_changed(session);
    }
    changed | (voice && mark_voice(s, session))
}

fn transcript_voice(t: &Transcript) -> bool {
    t.messages.iter().any(|m| match m {
        opencode_kit::model::Message::User { text, .. } => text.with_str(crate::voice::is_delegation),
        _ => false,
    })
}

pub(crate) fn mark_voice(s: &mut App, session: &str) -> bool {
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
    if crate::sync::affects_transcript(ty) {
        s.note_transcript_event(&session);
    }
    let mut changed = if crate::notices::hidden_event(ty) { false } else { with_transcript(s, &session, |t, now| t.apply(ty, data, now)) };
    if let Some(text) = prompt_text(ty, data) {
        changed |= voice_prompt(s, &session, text);
        s.voice_call.watch.prompted(&session, crate::voice_watch::origin(data), crate::voice::is_delegation(text));
    }
    changed |= s.pending_event(ty, data);
    match ty {
        "session.metadata.updated" => crate::tag_sync::heard(s, &session, &data["metadata"]),
        "session.created" if data["parentID"].is_null() => crate::tag_sync::heard(s, &session, &data["metadata"]),
        _ => {}
    }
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
                s.tag_sync.forget(&session);
                s.save_tags();
                crate::voice_call::forget_session(s, &session);
            }
            let mut parents: Vec<String> = data["parentID"].as_str().map(str::to_owned).into_iter().collect();
            parents.extend(s.children.iter().filter(|(_, l)| l.iter().any(|i| *i.id == *session)).map(|(p, _)| p.clone()));
            parents.dedup();
            for p in parents {
                s.read(Request::Children(p));
            }
            s.refresh_sessions();
            if (s.archive.shown || s.voice_call.active()) && matches!(ty, "session.archived" | "session.unarchived" | "session.deleted") {
                s.fetch_archived();
            }
            changed = true;
        }
        "session.prompted" | "session.step.started" => {
            changed |= s.set_busy(&session, true);
            if ty == "session.step.started" {
                s.voice_call.watch.started(&session);
                s.refresh_stale(&session);
            }
        }
        "session.execution.succeeded" | "session.execution.failed" | "session.execution.interrupted" => {
            changed |= s.set_busy(&session, false);
            s.voice_call.watch.ended(&session, crate::voice_watch::outcome(ty, data));
            s.refresh_stale(&session);
            if s.pending.iter().any(|p| p.session() == session) {
                s.load_pending(&session);
            }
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
        "skill.updated" => s.skills.updated(data["eventLocation"]["directory"].as_str()),
        "location.shutdown" => {
            if let Some(dir) = data["eventLocation"]["directory"].as_str() {
                crate::mcp_json::location_shutdown(s, dir);
                s.skills.location_shutdown(dir);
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
    use crate::testing::app;
    use serde_json::json;

    fn delegation(instruction: &str) -> String {
        format!("Voice delegation. Header.\n{}", json!({ "instruction": instruction, "transcript_delta": [] }))
    }

    #[test]
    fn subagent_usage_updates_parent_cost() {
        let mut s = crate::testing::app_with(&["ses_root"]);
        s.children.insert("ses_root".into(), vec![crate::testing::session("ses_child", "Child", "/tmp", 1)]);
        let usage = |cost: f64| {
            Incoming::UsageUpdated(opencode_kit::client::StreamUsageUpdated {
                session_id: "ses_child".into(),
                cost: serde_json::Number::from_f64(cost),
                tokens: None,
                location: None,
                hub_at_us: None,
            })
        };
        assert!(handle(&mut s, usage(0.5), &mut Tx::default()));
        assert_eq!(s.session_cost("ses_root"), 0.5);
        assert!(!handle(&mut s, usage(0.5), &mut Tx::default()));
        assert!(handle(&mut s, usage(0.75), &mut Tx::default()));
        assert_eq!(s.session_cost("ses_root"), 0.75);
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

    fn tool_page(status: &str, done: bool) -> Vec<opencode_kit::model::Message> {
        let time = if done { json!({ "created": 1000, "completed": 2000 }) } else { json!({ "created": 1000 }) };
        opencode_kit::model::parse_messages(&json!({ "data": [
            { "id": "msg_1", "type": "user", "time": { "created": 900 }, "text": "go" },
            { "id": "msg_2", "type": "assistant", "agent": "build", "time": time, "content": [
                { "type": "tool", "id": "call_1", "name": "bash", "time": { "created": 1000 },
                  "state": { "status": status, "input": { "command": "ls" }, "content": [] } },
            ] },
        ] }))
    }

    fn tool_done() -> Value {
        json!({ "sessionID": "ses_a", "assistantMessageID": "msg_2", "id": "call_1", "content": [], "metadata": {} })
    }

    fn step_done() -> Value {
        json!({ "sessionID": "ses_a", "assistantMessageID": "msg_2", "eventCreated": 2000 })
    }

    fn assistant(s: &App) -> (String, bool) {
        match &s.transcripts["ses_a"].messages[1] {
            opencode_kit::model::Message::Assistant(a) => {
                let status = a.parts.iter().find_map(|p| match p {
                    opencode_kit::model::Part::Tool(t) => Some(format!("{:?}", t.status)),
                    _ => None,
                });
                (status.unwrap_or_default(), a.completed.is_some())
            }
            _ => panic!("assistant expected"),
        }
    }

    fn feed(s: &mut App, m: Incoming) {
        handle(s, m, &mut Tx::default());
    }

    fn sse(s: &mut App, ty: &str, data: Value) {
        feed(s, Incoming::Event { ty: ty.into(), data });
    }

    fn page(s: &mut App, status: &str, done: bool) {
        feed(s, Incoming::Messages { session: "ses_a".into(), messages: tool_page(status, done) });
    }

    #[test]
    fn older_page_does_not_rewind_live_progress() {
        let mut s = app();
        page(&mut s, "running", false);
        s.refresh_session("ses_a");
        sse(&mut s, "session.tool.success", tool_done());
        sse(&mut s, "session.step.ended", step_done());
        assert_eq!(assistant(&s), ("Completed".into(), true));
        page(&mut s, "running", false);
        assert_eq!(assistant(&s), ("Completed".into(), true));
    }

    #[test]
    fn events_during_first_load_trigger_another_read() {
        let mut s = app();
        s.request_session("ses_a");
        sse(&mut s, "session.tool.success", tool_done());
        page(&mut s, "running", false);
        assert!(s.pending_sessions.contains("ses_a"));
        page(&mut s, "completed", true);
        assert!(!s.pending_sessions.contains("ses_a"));
        assert_eq!(assistant(&s), ("Completed".into(), true));
    }

    #[test]
    fn cached_session_is_read_again_after_reconnect() {
        let mut s = app();
        page(&mut s, "running", false);
        s.active = Some("ses_b".into());
        feed(&mut s, Incoming::Reconnected);
        s.open_session("ses_a", &mut Tx::default());
        assert!(s.pending_sessions.contains("ses_a"));
    }

    #[test]
    fn failed_pending_read_keeps_known_requests() {
        let mut s = app();
        sse(&mut s, "permission.asked", json!({ "id": "per_1", "sessionID": "ses_a", "action": "bash", "resources": ["ls"] }));
        assert_eq!(s.pending.len(), 1);
        s.load_pending("ses_a");
        let epoch = s.sync.pending_epoch;
        let error = opencode_kit::wire_error::WireError::new("GET", "/api/session/ses_a/permission", opencode_kit::wire_error::WireKind::TimedOut);
        feed(&mut s, Incoming::Pending { session: "ses_a".into(), directory: None, epoch, permissions: Err(error), forms: Ok(Vec::new()) });
        assert_eq!(s.pending.len(), 1);
    }

    #[test]
    fn active_snapshot_keeps_newer_execution_events() {
        let mut s = app();
        s.busy.insert("ses_child".into());
        feed(&mut s, Incoming::Reconnected);
        sse(&mut s, "session.execution.succeeded", json!({ "sessionID": "ses_child" }));
        sse(&mut s, "session.step.started", json!({ "sessionID": "ses_new", "assistantMessageID": "msg_9" }));
        let epoch = s.sync.active_epoch;
        feed(&mut s, Incoming::Active { ids: vec!["ses_child".into()], epoch });
        assert!(!s.busy.contains("ses_child"));
        assert!(s.busy.contains("ses_new"));
    }

    fn info(updated: i64, busy: Option<i64>) -> opencode_kit::model::SessionInfo {
        opencode_kit::model::parse_session(&json!({ "id": "ses_a", "title": "a", "location": { "directory": "/tmp" },
            "time": { "created": 1, "updated": updated, "busy": busy } }))
    }

    fn probe(s: &mut App, at: f64, info: opencode_kit::model::SessionInfo) -> bool {
        s.clock = at;
        poll(s, &mut Tx::default());
        feed(s, Incoming::Info(info));
        s.pending_sessions.contains("ses_a")
    }

    #[test]
    fn silent_session_run_by_another_server_is_read_again() {
        let mut s = app();
        feed(&mut s, Incoming::Opened);
        page(&mut s, "running", false);
        s.active = Some("ses_a".into());
        assert!(probe(&mut s, 0.0, info(10, None)));
        page(&mut s, "running", false);
        assert!(!probe(&mut s, 3.0, info(10, None)));
        assert!(probe(&mut s, 6.0, info(20, None)));
        page(&mut s, "completed", true);
        assert_eq!(assistant(&s), ("Completed".into(), true));
        assert!(probe(&mut s, 9.0, info(20, Some(15))));
        page(&mut s, "completed", true);
        s.set_busy("ses_a", true);
        assert!(!probe(&mut s, 12.0, info(20, Some(15))));
    }

    #[test]
    fn streaming_session_is_not_probed() {
        let mut s = app();
        feed(&mut s, Incoming::Opened);
        page(&mut s, "running", false);
        s.active = Some("ses_a".into());
        probe(&mut s, 0.0, info(10, None));
        page(&mut s, "running", false);
        s.clock = 2.0;
        sse(&mut s, "session.tool.success", tool_done());
        assert!(!probe(&mut s, 3.0, info(20, None)));
    }

    #[test]
    fn settled_reads_stop_and_reconnect_replaces_stale_pages() {
        let mut s = app();
        page(&mut s, "running", false);
        feed(&mut s, Incoming::Reconnected);
        s.open_session("ses_a", &mut Tx::default());
        feed(&mut s, Incoming::Messages { session: "ses_a".into(), messages: tool_page("running", false).into_iter().take(1).collect() });
        assert_eq!(s.transcripts["ses_a"].messages.len(), 1);
        assert!(!s.pending_sessions.contains("ses_a"));
        assert!(s.sync.stale.is_empty());
    }

    #[test]
    fn failed_page_read_is_retried_on_next_step() {
        let mut s = app();
        page(&mut s, "running", false);
        s.refresh_session("ses_a");
        let path = "/api/session/ses_a/message?limit=80&order=desc";
        feed(&mut s, Incoming::Failed(opencode_kit::wire_error::WireError::new("GET", path, opencode_kit::wire_error::WireKind::TimedOut)));
        assert!(!s.pending_sessions.contains("ses_a"));
        sse(&mut s, "session.step.started", json!({ "sessionID": "ses_a", "assistantMessageID": "msg_3" }));
        assert!(s.pending_sessions.contains("ses_a"));
    }

    #[test]
    fn older_pending_read_does_not_undo_events() {
        let mut s = app();
        let ask = |id: &str| json!({ "id": id, "sessionID": "ses_a", "action": "bash", "resources": ["ls"] });
        let old = opencode_kit::model::parse_permission(&ask("per_old")).unwrap();
        sse(&mut s, "permission.asked", ask("per_old"));
        s.load_pending("ses_a");
        let epoch = s.sync.pending_epoch;
        sse(&mut s, "permission.replied", json!({ "sessionID": "ses_a", "requestID": "per_old" }));
        sse(&mut s, "permission.asked", ask("per_new"));
        feed(&mut s, Incoming::Pending { session: "ses_a".into(), directory: None, epoch, permissions: Ok(vec![old]), forms: Ok(Vec::new()) });
        assert_eq!(s.pending.iter().map(|p| p.id()).collect::<Vec<_>>(), ["per_new"]);
    }
}
