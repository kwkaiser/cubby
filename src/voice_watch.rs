use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::app::App;
use crate::voice_sessions::{self, ago, name, part, waiting};

const SETTLE: Duration = Duration::from_millis(500);
const LOAD_WAIT: Duration = Duration::from_secs(5);
const TOLD_AT_ONCE: usize = 5;
const UPDATE_CHARS: usize = 3000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Finished,
    Failed(Option<String>),
    Interrupted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    Finished,
    Failed(Option<String>),
    Waiting,
}

#[derive(Clone, Debug)]
struct News {
    session: String,
    kind: Kind,
    at: i64,
    between_calls: bool,
}

#[derive(Default)]
struct Watched {
    open: bool,
    waiting: bool,
    ended: Option<(Outcome, Instant)>,
}

#[derive(Default)]
pub struct Watch {
    sessions: BTreeMap<String, Watched>,
    news: Vec<News>,
}

impl Watch {
    pub fn sent(&mut self, session: &str) {
        let watched = self.sessions.entry(session.to_owned()).or_default();
        watched.open = true;
        watched.ended = None;
    }

    pub fn prompted(&mut self, session: &str, origin: Option<&str>, voice: bool) {
        if voice || origin.is_some_and(|origin| self.sessions.contains_key(origin)) {
            self.sent(session);
        } else if origin.is_none() && self.sessions.get(session).is_some_and(|watched| !watched.open) {
            self.sessions.remove(session);
        }
    }

    pub fn started(&mut self, session: &str) {
        if let Some(watched) = self.sessions.get_mut(session) {
            watched.open = true;
            watched.ended = None;
        }
    }

    pub fn ended(&mut self, session: &str, outcome: Outcome) {
        if let Some(watched) = self.sessions.get_mut(session) { watched.ended = Some((outcome, Instant::now())); }
    }

    pub fn told(&mut self, session: &str) { self.news.retain(|news| news.session != session); }

    pub fn forget(&mut self, session: &str) {
        self.sessions.remove(session);
        self.told(session);
    }

    #[cfg(test)]
    pub fn has_news(&self) -> bool { !self.news.is_empty() }

    #[cfg(test)]
    pub fn watches(&self, session: &str) -> bool { self.sessions.contains_key(session) }

    fn push(&mut self, news: News) {
        self.told(&news.session);
        self.news.push(news);
    }
}

pub fn origin(data: &Value) -> Option<&str> {
    [&data["metadata"], &data["item"]["payload"]["metadata"]].into_iter().find_map(|metadata| metadata["sessionOrigin"]["sessionID"].as_str())
}

pub fn outcome(ty: &str, data: &Value) -> Outcome {
    match ty {
        "session.execution.failed" => Outcome::Failed(data["error"]["message"].as_str().map(str::to_owned)),
        "session.execution.interrupted" => Outcome::Interrupted,
        _ => Outcome::Finished,
    }
}

pub fn collect(s: &mut App, now: Instant, in_call: bool) -> bool {
    let mut watch = std::mem::take(&mut s.voice_call.watch);
    let mut unsettled = false;
    let mut found = Vec::new();
    let mut load = Vec::new();
    for (id, watched) in &mut watch.sessions {
        let news = |kind| News { session: id.clone(), kind, at: s.now_ms(), between_calls: !in_call };
        let asks = waiting(s, id);
        if asks && !watched.waiting { found.push(news(Kind::Waiting)); }
        watched.waiting = asks;
        if asks || s.busy.contains(id) { continue; }
        let t = s.transcripts.get(id);
        let outcome = match &watched.ended {
            Some((outcome, at)) => {
                let since = now.saturating_duration_since(*at);
                let loading = t.is_none() || s.pending_sessions.contains(id);
                if since < SETTLE || loading && since < LOAD_WAIT && s.link().is_some() {
                    unsettled = true;
                    if t.is_none() { load.push(id.clone()); }
                    continue;
                }
                outcome.clone()
            }
            None if watched.open => match (voice_sessions::failure(t), voice_sessions::reply(t)) {
                (Some(error), _) => Outcome::Failed(Some(error)),
                (None, Some(reply)) if reply.answers => Outcome::Finished,
                _ => continue,
            },
            None => continue,
        };
        watched.open = false;
        watched.ended = None;
        match outcome {
            Outcome::Finished => found.push(news(Kind::Finished)),
            Outcome::Failed(error) => found.push(news(Kind::Failed(error.or_else(|| voice_sessions::failure(t))))),
            Outcome::Interrupted => {}
        }
    }
    for news in found { watch.push(news); }
    s.voice_call.watch = watch;
    for id in load { s.request_session(&id); }
    unsettled
}

fn describe(s: &App, news: &News, size: usize) -> String {
    let id = news.session.as_str();
    let which = if s.active.as_deref() == Some(id) { "The attached session" } else { "Another session" };
    let when = if news.between_calls { format!(" {} while no call was on", ago(s.now_ms(), news.at)) } else { String::new() };
    let title = name(s, id);
    match &news.kind {
        Kind::Waiting => format!("{which}, \"{title}\", is waiting for the user's input or permission in the app."),
        Kind::Failed(error) => {
            let error = error.as_deref().map_or_else(|| "no reason given".into(), |error| part(error, 1, 500).0);
            format!("{which}, \"{title}\", failed{when} and did not do the work. Reason: {error}")
        }
        Kind::Finished => match voice_sessions::reply(s.transcripts.get(id)).filter(|reply| reply.answers) {
            Some(reply) => {
                let (text, parts) = part(&reply.text, 1, size);
                let more = if parts > 1 { " (cut short; read_session has the rest)" } else { "" };
                format!("{which}, \"{title}\", finished its turn{when} and replied: {text}{more}")
            }
            None => format!("{which}, \"{title}\", finished its turn{when} without a written reply."),
        },
    }
}

pub fn take_update(s: &mut App) -> Option<String> {
    let mut news = std::mem::take(&mut s.voice_call.watch.news);
    news.retain(|news| s.session(&news.session).is_some() || s.transcripts.contains_key(&news.session));
    if news.is_empty() { return None; }
    let extra = news.len().saturating_sub(TOLD_AT_ONCE);
    let recent = &news[extra..];
    let size = UPDATE_CHARS / recent.len();
    let mut lines: Vec<_> = recent.iter().map(|news| describe(s, news, size)).collect();
    if extra > 0 { lines.push(format!("{extra} earlier updates are not shown; use list_sessions.")); }
    Some(format!("[Session update] {}\nTell the user this news now, briefly, saying which session it is from. No markdown, code, paths or IDs. Do not call any tool for it.", lines.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::app_with;
    use opencode_kit::model::{Transcript, parse_messages};
    use serde_json::json;

    fn answer(s: &mut App, id: &str, text: &str) {
        let messages = parse_messages(&json!({"data": [
            {"id": "u", "type": "user", "time": {"created": 1}, "text": "Do it"},
            {"id": "a", "type": "assistant", "time": {"created": 2, "completed": 3}, "content": [{"type": "text", "text": text}]},
        ]}));
        s.transcripts.insert(id.into(), Transcript::new(id.into(), messages));
    }

    fn settle(s: &mut App, in_call: bool) -> Option<String> {
        collect(s, Instant::now() + LOAD_WAIT, in_call);
        take_update(s)
    }

    #[test]
    fn sessions_started_by_a_watched_session_report_back() {
        let mut s = app_with(&["ses_a", "ses_b", "ses_c"]);
        s.active = Some("ses_a".into());
        s.voice_call.watch.sent("ses_a");
        s.voice_call.watch.prompted("ses_b", Some("ses_a"), false);
        s.voice_call.watch.prompted("ses_c", Some("ses_unknown"), false);
        assert!(!s.voice_call.watch.watches("ses_c"));
        answer(&mut s, "ses_a", "Started it");
        answer(&mut s, "ses_b", "All cleaned up");
        s.busy.insert("ses_b".into());
        let first = settle(&mut s, true).unwrap();
        assert!(first.contains("The attached session, \"ses_a\"") && first.contains("Started it") && !first.contains("ses_b"));
        s.busy.clear();
        s.voice_call.watch.ended("ses_b", Outcome::Finished);
        let second = settle(&mut s, true).unwrap();
        assert!(second.contains("Another session, \"ses_b\"") && second.contains("All cleaned up"));
        assert_eq!(settle(&mut s, true), None);
    }

    #[test]
    fn later_turns_report_again_until_the_user_types() {
        let mut s = app_with(&["ses_a"]);
        s.voice_call.watch.sent("ses_a");
        answer(&mut s, "ses_a", "Waiting for checks");
        assert!(settle(&mut s, true).is_some());
        s.voice_call.watch.started("ses_a");
        answer(&mut s, "ses_a", "Checks passed");
        s.voice_call.watch.ended("ses_a", Outcome::Finished);
        assert!(settle(&mut s, true).unwrap().contains("Checks passed"));
        s.voice_call.watch.prompted("ses_a", None, false);
        assert!(!s.voice_call.watch.watches("ses_a"));
    }

    #[test]
    fn typing_during_a_voice_request_keeps_its_answer() {
        let mut s = app_with(&["ses_a"]);
        s.voice_call.watch.sent("ses_a");
        s.voice_call.watch.prompted("ses_a", None, false);
        answer(&mut s, "ses_a", "Done");
        assert!(settle(&mut s, true).is_some());
    }

    #[test]
    fn failures_are_reported_and_interruptions_are_not() {
        let mut s = app_with(&["ses_a", "ses_b"]);
        s.voice_call.watch.sent("ses_a");
        s.voice_call.watch.sent("ses_b");
        s.voice_call.watch.ended("ses_a", outcome("session.execution.failed", &json!({"error": {"message": "Not available in your country"}})));
        s.voice_call.watch.ended("ses_b", outcome("session.execution.interrupted", &json!({})));
        let update = settle(&mut s, true).unwrap();
        assert!(update.contains("failed and did not do the work. Reason: Not available in your country"));
        assert!(!update.contains("ses_b"));
    }

    #[test]
    fn news_between_calls_waits_for_the_next_call() {
        let mut s = app_with(&["ses_a"]);
        s.voice_call.watch.sent("ses_a");
        answer(&mut s, "ses_a", "Done");
        collect(&mut s, Instant::now(), false);
        assert!(s.voice_call.watch.has_news());
        assert!(take_update(&mut s).unwrap().contains("while no call was on"));
    }

    #[test]
    fn a_finished_turn_waits_for_its_reply_to_load() {
        let mut s = app_with(&["ses_a"]);
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        s.voice_call.watch.sent("ses_a");
        s.voice_call.watch.ended("ses_a", Outcome::Finished);
        assert!(collect(&mut s, Instant::now() + SETTLE, true));
        assert!(!s.voice_call.watch.has_news());
        assert!(s.pending_sessions.contains("ses_a"));
        s.pending_sessions.clear();
        answer(&mut s, "ses_a", "Here it is");
        assert!(!collect(&mut s, Instant::now() + SETTLE, true));
        assert!(take_update(&mut s).unwrap().contains("Here it is"));
    }

    #[test]
    fn waiting_is_reported_once_per_request() {
        let mut s = app_with(&["ses_a"]);
        s.voice_call.watch.sent("ses_a");
        s.busy.insert("ses_a".into());
        s.pending.extend(opencode_kit::model::parse_permission(&json!({"id": "per_1", "sessionID": "ses_a", "action": "bash", "resources": [], "message": "Allow?", "save": []})));
        assert!(settle(&mut s, true).unwrap().contains("waiting for the user's input"));
        assert_eq!(settle(&mut s, true), None);
    }

    #[test]
    fn origin_is_read_from_prompts_and_queued_prompts() {
        assert_eq!(origin(&json!({"metadata": {"sessionOrigin": {"sessionID": "ses_a"}}})), Some("ses_a"));
        assert_eq!(origin(&json!({"item": {"payload": {"metadata": {"sessionOrigin": {"sessionID": "ses_b"}}}}})), Some("ses_b"));
        assert_eq!(origin(&json!({"text": "typed"})), None);
    }
}
