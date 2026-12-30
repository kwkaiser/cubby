use std::cmp::Reverse;
use std::collections::HashSet;

use opencode_kit::model::{Assistant, Message, Part, SessionInfo, SessionOutcome, Transcript};
use serde_json::{Value, json};

use crate::app::App;
use crate::workspace::{activity, title_of};

const LIST_LIMIT: usize = 20;
const CHOICES: usize = 5;
const PART_CHARS: usize = 3000;
const CERTAIN: f32 = 0.6;
const POSSIBLE: f32 = 0.5;
const RELATED: f32 = 0.3;
const LEAD: f32 = 0.15;
const IGNORED: &[&str] = &[
    "a", "about", "an", "and", "for", "in", "is", "my", "of", "on", "one", "our", "session", "sessions", "that", "the", "to", "which", "with",
];
const ATTACHED: &[&str] = &["", "active", "attached", "coding", "current", "default", "this", "currently attached"];

#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    Attached,
    Session(String),
    Unsure(Vec<String>),
    Missing,
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(str::to_owned).collect()
}

fn query_words(text: &str) -> Vec<String> {
    let all = words(text);
    let kept: Vec<_> = all.iter().filter(|word| !IGNORED.contains(&word.as_str())).cloned().collect();
    if kept.is_empty() { all } else { kept }
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let next = (corner + usize::from(x != *y)).min(row[j] + 1).min(row[j + 1] + 1);
            corner = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

fn likeness(a: &str, b: &str) -> f32 {
    if a == b { return 1.0; }
    if a.trim_end_matches('s') == b.trim_end_matches('s') { return 0.95; }
    let short = a.chars().count().min(b.chars().count());
    if short < 4 { return 0.0; }
    let long = a.chars().count().max(b.chars().count());
    if (a.starts_with(b) || b.starts_with(a)) && short * 5 >= long * 3 { return 0.85; }
    match distance(a, b) {
        1 if short == 4 => 0.5,
        1 => 0.75,
        2 if short >= 7 => 0.7,
        _ => 0.0,
    }
}

fn coverage(query: &[String], field: &[String]) -> Vec<f32> {
    let pairs: Vec<String> = field.windows(2).map(|pair| pair.concat()).collect();
    let best = |word: &str| field.iter().chain(&pairs).map(|other| likeness(word, other)).fold(0.0, f32::max);
    let mut out: Vec<f32> = query.iter().map(|word| best(word)).collect();
    for (i, pair) in query.windows(2).enumerate() {
        let score = best(&pair.concat());
        out[i] = out[i].max(score);
        out[i + 1] = out[i + 1].max(score);
    }
    out
}

fn score(s: &App, info: &SessionInfo, query: &[String]) -> f32 {
    if query.is_empty() { return 0.0; }
    let folders: Vec<&str> = info.directory.rsplit(['/', '\\']).filter(|part| !part.is_empty()).take(2).collect();
    let fields = [
        (coverage(query, &words(&info.title)), 1.0),
        (coverage(query, &words(&folders.join(" "))), 0.9),
        (coverage(query, &words(&s.tags.of(&info.id).join(" "))), 0.8),
    ];
    let total: f32 = (0..query.len()).map(|i| fields.iter().map(|(found, weight)| found[i] * weight).fold(0.0, f32::max)).sum();
    total / query.len() as f32
}

fn sessions(s: &App) -> Vec<&SessionInfo> {
    let mut seen = HashSet::new();
    let mut out: Vec<_> = s.sessions.iter().chain(&s.archive.sessions)
        .filter(|info| info.parent.is_none() && seen.insert(info.id.as_str()))
        .collect();
    out.sort_by_key(|info| (s.is_archived(&info.id), Reverse(activity(info))));
    out
}

fn ranked<'a>(s: &'a App, query: &[String]) -> Vec<(f32, &'a SessionInfo)> {
    let mut out: Vec<_> = sessions(s).into_iter().map(|info| (score(s, info, query), info)).filter(|(score, _)| *score >= RELATED).collect();
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    out
}

fn settle(s: &App, ids: Vec<String>) -> Target {
    let open: Vec<_> = ids.iter().filter(|id| !s.is_archived(id)).cloned().collect();
    match (ids.as_slice(), open.as_slice()) {
        ([only], _) | (_, [only]) => Target::Session(only.clone()),
        _ => Target::Unsure(ids.into_iter().take(CHOICES).collect()),
    }
}

pub fn resolve(s: &App, name: Option<&str>) -> Target {
    let name = name.unwrap_or_default().trim();
    if s.session(name).is_some() || s.active.as_deref() == Some(name) { return Target::Session(name.to_owned()); }
    let spoken = words(name);
    let exact: Vec<_> = sessions(s).into_iter().filter(|info| words(&title_of(info)) == spoken && !spoken.is_empty()).map(|info| info.id.to_string()).collect();
    if !exact.is_empty() { return settle(s, exact); }
    let bare: Vec<_> = spoken.iter().map(String::as_str).filter(|word| !["the", "session"].contains(word)).collect();
    if ATTACHED.contains(&bare.join(" ").as_str()) { return Target::Attached; }
    let found = ranked(s, &query_words(name));
    let Some((top, _)) = found.first() else { return Target::Missing };
    if *top < POSSIBLE { return Target::Missing; }
    let close: Vec<_> = found.iter().filter(|(score, _)| top - score < LEAD).map(|(_, info)| info.id.to_string()).collect();
    if *top >= CERTAIN { settle(s, close) } else { Target::Unsure(close.into_iter().take(CHOICES).collect()) }
}

pub fn name(s: &App, id: &str) -> String {
    s.session(id).map_or_else(|| "New session".into(), title_of)
}

pub fn ago(now: i64, then: i64) -> String {
    let minutes = (now - then).max(0) / 60_000;
    let (count, unit) = match minutes {
        0 => return "just now".into(),
        1..60 => (minutes, "minute"),
        60..1440 => (minutes / 60, "hour"),
        _ => (minutes / 1440, "day"),
    };
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

fn assistants(t: Option<&Transcript>) -> impl DoubleEndedIterator<Item = (usize, &Assistant)> {
    t.into_iter().flat_map(|t| t.messages.iter().enumerate()).filter_map(|(at, message)| match message {
        Message::Assistant(assistant) => Some((at, assistant)),
        _ => None,
    })
}

fn asked(t: Option<&Transcript>) -> Option<usize> {
    t?.messages.iter().rposition(|message| matches!(message, Message::User { .. }))
}

fn body(assistant: &Assistant) -> Option<String> {
    let parts: Vec<_> = assistant.parts.iter().filter_map(|part| match part {
        Part::Text { text } => Some(text.as_cow().into_owned()),
        _ => None,
    }).collect();
    let joined = parts.join("\n");
    (!joined.trim().is_empty()).then_some(joined)
}

pub struct Reply {
    pub text: String,
    pub at: i64,
    pub answers: bool,
}

pub fn reply(t: Option<&Transcript>) -> Option<Reply> {
    let asked = asked(t);
    assistants(t).rev().find_map(|(at, assistant)| {
        Some(Reply {
            text: body(assistant)?,
            at: assistant.completed.get().unwrap_or(assistant.created),
            answers: asked.is_none_or(|asked| at > asked),
        })
    })
}

pub fn failure(t: Option<&Transcript>) -> Option<String> {
    let (at, last) = assistants(t).next_back()?;
    asked(t).is_none_or(|asked| at > asked).then(|| last.error().map(str::to_owned))?
}

pub fn waiting(s: &App, id: &str) -> bool { s.pending.iter().any(|pending| pending.session() == id) }

fn status(s: &App, id: &str) -> &'static str {
    if waiting(s, id) { return "waiting for the user's input or permission"; }
    if s.busy.contains(id) { return "working"; }
    if failure(s.transcripts.get(id)).is_some() { return "failed"; }
    match s.session(id).map(|info| info.outcome) {
        Some(SessionOutcome::Failed) => "failed",
        Some(SessionOutcome::Interrupted) => "stopped before finishing",
        Some(SessionOutcome::Succeeded | SessionOutcome::Custom) => "finished",
        _ => "idle",
    }
}

fn entry(s: &App, info: &SessionInfo) -> Value {
    let mut out = json!({
        "name": title_of(info),
        "session_id": info.id.as_str(),
        "status": status(s, &info.id),
        "folder": opencode_kit::path::basename(info.directory.trim_end_matches(['/', '\\'])),
        "last_active": ago(s.now_ms(), activity(info)),
    });
    if s.active.as_deref() == Some(info.id.as_str()) { out["attached_to_this_call"] = true.into(); }
    if s.is_archived(&info.id) { out["archived"] = true.into(); }
    out
}

fn entries(s: &App, ids: &[String]) -> Vec<Value> {
    ids.iter().filter_map(|id| s.session(id)).map(|info| entry(s, info)).collect()
}

pub fn list(s: &App, query: Option<&str>) -> Value {
    if !s.sessions_loaded && s.sessions.is_empty() {
        return json!({"error": "The session list is still loading. Say so, and try again when the user asks."});
    }
    let all = sessions(s);
    let archived = all.iter().filter(|info| s.is_archived(&info.id)).count();
    let mut out = json!({"open_count": all.len() - archived, "archived_count": archived});
    if !s.archive.loaded { out["archived_note"] = "Archived sessions are still loading, so some may be missing.".into(); }
    let query = query.map(str::trim).filter(|query| !query.is_empty());
    if let Some(query) = query {
        let found = ranked(s, &query_words(query));
        out["matches"] = found.iter().take(CHOICES).map(|(_, info)| entry(s, info)).collect();
        if found.first().is_some_and(|(score, _)| *score >= CERTAIN) { return out; }
        out["note"] = "No name matches closely. The user may have described it in other words, so check the names in sessions for one that fits before saying it isn't there.".into();
    }
    out["sessions"] = all.iter().take(LIST_LIMIT).map(|info| entry(s, info)).collect();
    if all.len() > LIST_LIMIT { out["not_shown"] = (all.len() - LIST_LIMIT).into(); }
    out
}

pub fn unsure(s: &App, name: &str, ids: &[String]) -> Value {
    json!({
        "status": "unsure_which_session",
        "asked_for": name,
        "possible_sessions": entries(s, ids),
        "note": "If exactly one clearly fits what the user meant, call again with its exact name. Otherwise ask the user which one.",
    })
}

pub fn missing(s: &App, name: &str) -> Value {
    json!({
        "status": "no_close_name",
        "asked_for": name,
        "sessions": sessions(s).into_iter().take(LIST_LIMIT).map(|info| entry(s, info)).collect::<Vec<_>>(),
        "note": "The session may have a different name. If one here fits what the user meant, call again with its exact name. Otherwise say which names are closest and ask.",
    })
}

pub fn part(text: &str, part: usize, size: usize) -> (String, usize) {
    let count = text.chars().count().div_ceil(size).max(1);
    (text.chars().skip((part.clamp(1, count) - 1) * size).take(size).collect(), count)
}

pub fn read(s: &App, id: &str, wanted: usize) -> Value {
    let t = s.transcripts.get(id);
    let mut out = s.session(id).map_or_else(|| json!({"name": name(s, id), "status": status(s, id)}), |info| entry(s, info));
    out["attached_to_this_call"] = (s.active.as_deref() == Some(id)).into();
    if let Some(error) = failure(t) { out["error"] = part(&error, 1, 500).0.into(); }
    let Some(reply) = reply(t) else {
        out["latest_reply"] = Value::Null;
        out["note"] = "This session hasn't written a reply yet.".into();
        return out;
    };
    let (text, parts) = part(&reply.text, wanted, PART_CHARS);
    out["latest_reply"] = text.into();
    out["reply_written"] = ago(s.now_ms(), reply.at).into();
    if parts > 1 { out["reply_part"] = format!("{} of {parts}", wanted.clamp(1, parts)).into(); }
    if !reply.answers {
        out["note"] = "This reply is older than the latest request, which hasn't been answered yet. Don't present it as the answer.".into();
    } else if s.busy.contains(id) {
        out["note"] = "The session is still working, so this is progress and not the final result.".into();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{app, session};

    fn catalog() -> App {
        let mut s = app();
        s.sessions_loaded = true;
        s.sessions = vec![
            session("ses_tasks", "Clean up dead tasks", "/me/personal", 90),
            session("ses_tmt", "Clean up dead tmt tasks", "/me/personal", 80),
            session("ses_front", "Investigate frontend tool manifest work", "/me/tasks/lila-evals/lila-frontends", 70),
            session("ses_hammer", "Change Cubby activation word to hammer", "/me/personal", 60),
        ];
        s.archive.sessions = vec![session("ses_crow", "Cubby crow application icon", "/me/personal/cubby", 50)];
        s.archive.loaded = true;
        s.active = Some("ses_tasks".into());
        s
    }

    fn transcript(messages: Value) -> Transcript {
        Transcript::new("ses_a".into(), opencode_kit::model::parse_messages(&json!({ "data": messages })))
    }

    fn found(id: &str) -> Target { Target::Session(id.into()) }

    #[test]
    fn spoken_names_find_the_right_session() {
        let s = catalog();
        for (spoken, id) in [
            ("clean up dead tasks", "ses_tasks"),
            ("the dead TMT tasks session", "ses_tmt"),
            ("lilo front ends", "ses_front"),
            ("that lila front end session", "ses_front"),
            ("front end tool manifest", "ses_front"),
            ("activation word", "ses_hammer"),
            ("crow icon", "ses_crow"),
            ("ses_crow", "ses_crow"),
        ] {
            assert_eq!(resolve(&s, Some(spoken)), found(id), "{spoken}");
        }
        for spoken in [None, Some(""), Some("this session"), Some("the current session"), Some("the session"), Some("attached")] {
            assert_eq!(resolve(&s, spoken), Target::Attached, "{spoken:?}");
        }
    }

    #[test]
    fn unclear_names_offer_choices_instead_of_guessing() {
        let s = catalog();
        assert_eq!(resolve(&s, Some("wake word")), Target::Unsure(vec!["ses_hammer".into()]));
        assert_eq!(resolve(&s, Some("the clean up session")), Target::Unsure(vec!["ses_tasks".into(), "ses_tmt".into()]));
        assert_eq!(resolve(&s, Some("dual contracts")), Target::Missing);
        assert_eq!(missing(&s, "dual contracts")["sessions"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn an_open_session_wins_over_an_archived_one_with_the_same_name() {
        let mut s = catalog();
        s.sessions.push(session("ses_new_crow", "Cubby crow application icon", "/me/personal", 10));
        assert_eq!(resolve(&s, Some("cubby crow application icon")), found("ses_new_crow"));
        s.sessions.push(session("ses_other_crow", "Cubby crow application icon", "/me/personal", 11));
        assert!(matches!(resolve(&s, Some("cubby crow application icon")), Target::Unsure(ids) if ids.len() == 3));
    }

    #[test]
    fn listing_covers_open_and_archived_sessions_and_marks_the_attached_one() {
        let s = catalog();
        let all = list(&s, None);
        assert_eq!((all["open_count"].as_u64(), all["archived_count"].as_u64()), (Some(4), Some(1)));
        let rows = all["sessions"].as_array().unwrap();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows.iter().filter(|row| row["attached_to_this_call"] == true).count(), 1);
        assert_eq!(rows[4]["archived"], true);
        let close = list(&s, Some("lila front ends"));
        assert_eq!(close["matches"][0]["session_id"], "ses_front");
        assert!(close.get("sessions").is_none());
        let vague = list(&s, Some("wake word"));
        assert_eq!(vague["matches"][0]["session_id"], "ses_hammer");
        assert_eq!(vague["sessions"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn reading_marks_old_unfinished_and_failed_replies() {
        let mut s = catalog();
        let old = json!({"id": "a", "type": "assistant", "time": {"created": 1, "completed": 2}, "content": [{"type": "text", "text": "Old answer"}]});
        let user = json!({"id": "b", "type": "user", "time": {"created": 3}, "text": "Next request"});
        s.transcripts.insert("ses_front".into(), transcript(json!([old, user])));
        let stale = read(&s, "ses_front", 1);
        assert_eq!(stale["attached_to_this_call"], false);
        assert!(stale["note"].as_str().unwrap().contains("hasn't been answered"));
        let new = json!({"id": "c", "type": "assistant", "time": {"created": 4}, "content": [{"type": "text", "text": "x".repeat(PART_CHARS + 1)}]});
        s.transcripts.insert("ses_front".into(), transcript(json!([old, user, new])));
        s.busy.insert("ses_front".into());
        let running = read(&s, "ses_front", 2);
        assert_eq!((running["reply_part"].as_str(), running["latest_reply"].as_str()), (Some("2 of 2"), Some("x")));
        assert!(running["note"].as_str().unwrap().contains("still working"));
        s.busy.clear();
        let failed = json!({"id": "d", "type": "assistant", "time": {"created": 4}, "content": [], "error": {"type": "provider.auth", "message": "Not available in your country"}});
        s.transcripts.insert("ses_front".into(), transcript(json!([old, user, failed])));
        let failed = read(&s, "ses_front", 1);
        assert_eq!((failed["status"].as_str(), failed["error"].as_str()), (Some("failed"), Some("Not available in your country")));
    }

    #[test]
    fn ages_read_naturally() {
        assert_eq!(ago(59_000, 0), "just now");
        assert_eq!(ago(60_000, 0), "1 minute ago");
        assert_eq!(ago(7_200_000, 0), "2 hours ago");
        assert_eq!(ago(3 * 86_400_000, 0), "3 days ago");
    }
}
