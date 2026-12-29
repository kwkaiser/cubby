use std::collections::HashMap;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use opencode_kit::client::Server;
use opencode_kit::model::Message;
use opencode_kit::wire_error::WireError;
use serde_json::{Map, Value, json};

use crate::app::App;
use crate::config::AutoTags;
use crate::tags;

const MAX_MESSAGE_CHARS: usize = 4000;
const DEFAULT_THRESHOLD: f64 = 0.5;
const DECISIONS_PATH: &str = "/api/experimental/generate/decisions";
const RETRY_DELAYS: [Duration; 5] = [
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(800),
    Duration::from_millis(1600),
];

const MAX_ATTEMPTS: u8 = 3;
const RETRY_AFTER: f64 = 5.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Picked(Vec<String>),
    NoMessage,
    Failed,
}

#[derive(Clone, Copy, Default)]
struct Attempt {
    count: u8,
    after: f64,
}

pub struct State {
    pub(crate) pending: HashMap<String, Receiver<Outcome>>,
    attempts: HashMap<String, Attempt>,
    since: i64,
}

impl Default for State {
    fn default() -> Self {
        Self { pending: HashMap::new(), attempts: HashMap::new(), since: crate::ui::now_ms() }
    }
}

impl State {
    pub fn forget(&mut self, session: &str) {
        self.pending.remove(session);
        self.attempts.remove(session);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DecisionModel {
    provider: String,
    id: String,
    variant: Option<String>,
}

impl DecisionModel {
    fn as_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("providerID".into(), Value::String(self.provider.clone()));
        out.insert("id".into(), Value::String(self.id.clone()));
        if let Some(variant) = self.variant.as_deref().filter(|v| !v.is_empty()) {
            out.insert("variant".into(), Value::String(variant.to_owned()));
        }
        Value::Object(out)
    }
}

pub fn start(s: &mut App, session: &str, text: &str, preferred_provider: Option<&str>) {
    if text.trim().is_empty() {
        return;
    }
    let directory = s.session(session).map_or_else(|| s.directory.clone(), |info| info.directory.to_string());
    launch(s, session, Some(text.trim().to_owned()), directory, preferred_provider.map(str::to_owned));
}

fn discover(s: &mut App) {
    let found: Vec<(String, String, Option<String>)> = s
        .sessions
        .iter()
        .filter(|info| {
            info.created >= s.auto_tags.since
                && info.parent.is_none()
                && !info.is_archived()
                && !s.auto_tags.pending.contains_key(&*info.id)
                && s.auto_tags.attempts.get(&*info.id).is_none_or(|a| a.count < MAX_ATTEMPTS && s.clock >= a.after)
                && !s.tags.of(&info.id).iter().any(|tag| tags::selectable(tag))
        })
        .map(|info| (info.id.to_string(), info.directory.to_string(), info.model.as_ref().map(|m| m.provider.to_string())))
        .collect();
    for (session, directory, provider) in found {
        launch(s, &session, None, directory, provider);
    }
}

fn launch(s: &mut App, session: &str, text: Option<String>, directory: String, preferred: Option<String>) {
    let cfg = &s.cfg.auto_tags;
    if !cfg.enabled || session.is_empty() {
        return;
    }
    let candidates = candidates(&s.tags);
    if candidates.is_empty() {
        return;
    }
    let Some(server) = s.link().map(|l| l.server.clone()) else { return };
    let cfg = cfg.clone();
    let id = session.to_owned();
    let rx = crate::ui::background("cubby-autotags", s.waker.clone(), async move {
        let text = match text {
            Some(text) => text,
            None => match first_message(&server, &id).await {
                Ok(Some(text)) => text,
                Ok(None) => return Outcome::NoMessage,
                Err(error) => {
                    eprintln!("cubby: auto-tags: couldn't read the first message of {id}: {error}");
                    return Outcome::Failed;
                }
            },
        };
        classify(&server, &cfg, &text, &directory, &candidates, preferred.as_deref()).await
    });
    s.auto_tags.attempts.entry(session.to_owned()).or_default().count += 1;
    s.auto_tags.pending.insert(session.to_owned(), rx);
}

async fn first_message(server: &Server, session: &str) -> Result<Option<String>, WireError> {
    let page = server.get(&format!("/api/session/{session}/message?type=user&limit=1&order=asc")).await?;
    Ok(opencode_kit::model::parse_messages(&page).iter().find_map(|message| match message {
        Message::User { text, .. } => text.with_str(|text| Some(text.trim().to_owned()).filter(|text| !text.is_empty())),
        _ => None,
    }))
}

pub fn poll(s: &mut App) -> bool {
    let sessions: Vec<String> = s.auto_tags.pending.keys().cloned().collect();
    let mut changed = false;
    for session in sessions {
        let result = match s.auto_tags.pending.get(&session) {
            Some(rx) => match rx.try_recv() {
                Ok(outcome) => Some(outcome),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Outcome::Failed),
            },
            None => None,
        };
        let Some(outcome) = result else { continue };
        s.auto_tags.pending.remove(&session);
        match outcome {
            Outcome::Picked(picked) => {
                s.auto_tags.attempts.entry(session.clone()).or_default().count = MAX_ATTEMPTS;
                changed |= apply(s, &session, picked);
            }
            Outcome::NoMessage => {
                let attempt = s.auto_tags.attempts.entry(session).or_default();
                attempt.count = attempt.count.saturating_sub(1);
                attempt.after = s.clock + RETRY_AFTER;
            }
            Outcome::Failed => {
                s.auto_tags.attempts.entry(session).or_default().after = s.clock + RETRY_AFTER;
                s.status = Some("Couldn't auto-tag the session".into());
                changed = true;
            }
        }
    }
    discover(s);
    changed
}

fn candidates(store: &tags::Tags) -> Vec<String> {
    store
        .defined
        .iter()
        .filter(|tag| !tags::structural(tag) && tags::selectable(tag) && tags::validate(tag).is_ok())
        .cloned()
        .collect()
}

fn apply(s: &mut App, session: &str, picked: Vec<String>) -> bool {
    let mut added = false;
    for tag in picked {
        if !s.tags.defined.iter().any(|defined| defined == &tag)
            || tags::structural(&tag)
            || !tags::selectable(&tag)
            || tags::validate(&tag).is_err()
        {
            continue;
        }
        let current = s.tags.of(session);
        if current.iter().any(|existing| existing == &tag) {
            continue;
        }
        let k = tags::key(&tag);
        if current.iter().any(|existing| tags::key(existing) == k) {
            continue;
        }
        s.tags.put(session, tag);
        added = true;
    }
    if added {
        s.save_tags();
    }
    added
}

fn retryable(error: &WireError) -> bool {
    matches!(error.status(), Some(404) | Some(500..=599)) || error.transient()
}

async fn classify(
    server: &Server,
    cfg: &AutoTags,
    text: &str,
    directory: &str,
    candidates: &[String],
    preferred_provider: Option<&str>,
) -> Outcome {
    classify_with_delays(server, cfg, text, directory, candidates, preferred_provider, &RETRY_DELAYS).await
}

async fn classify_with_delays(
    server: &Server,
    cfg: &AutoTags,
    text: &str,
    directory: &str,
    candidates: &[String],
    preferred_provider: Option<&str>,
    delays: &[Duration],
) -> Outcome {
    let model = match cfg.model.as_deref().map(str::trim).filter(|raw| !raw.is_empty()) {
        Some(raw) => match parse_model(raw) {
            Some(model) => model,
            None => {
                eprintln!("cubby: auto-tags: invalid decision model {raw:?}");
                return Outcome::Failed;
            }
        },
        None => match pick_model(server, preferred_provider, delays).await {
            Some(model) => model,
            None => return Outcome::Failed,
        },
    };
    let body = request_body(&model, text, directory, candidates);
    let mut retries = 0;
    let response = loop {
        match server.write("POST", DECISIONS_PATH, Some(body.clone())).await {
            Ok(response) => break response,
            Err(error) if retries < delays.len() && retryable(&error) => {
                opencode_kit::async_task::sleep_async(delays[retries]).await;
                retries += 1;
            }
            Err(error) => {
                eprintln!("cubby: auto-tags: decision request failed after {} attempt(s): {error}", retries + 1);
                return Outcome::Failed;
            }
        }
    };
    let data = response.get("data").unwrap_or(&response);
    let Some(answers) = data.get("answers").and_then(Value::as_array) else {
        eprintln!("cubby: auto-tags: decision response had no answers");
        return Outcome::Failed;
    };
    let errors = answers.iter().filter(|answer| answer["type"].as_str() == Some("error")).count();
    if errors > 0 {
        eprintln!("cubby: auto-tags: {errors} of {} decisions had no answer", answers.len());
        if errors == answers.len() {
            return Outcome::Failed;
        }
    }
    Outcome::Picked(parse_answers(&response, threshold(cfg.threshold), candidates))
}

async fn pick_model(
    server: &Server,
    preferred_provider: Option<&str>,
    delays: &[Duration],
) -> Option<DecisionModel> {
    let mut retries = 0;
    let response = loop {
        match server.get("/api/model?types=decision").await {
            Ok(response) => break response,
            Err(error) if retries < delays.len() && retryable(&error) => {
                opencode_kit::async_task::sleep_async(delays[retries]).await;
                retries += 1;
            }
            Err(error) => {
                eprintln!("cubby: auto-tags: couldn't list decision models after {} attempt(s): {error}", retries + 1);
                return None;
            }
        }
    };
    let data = response.get("data").unwrap_or(&response);
    let Some(rows) = data.as_array() else {
        eprintln!("cubby: auto-tags: model list response had an unexpected shape");
        return None;
    };
    let models: Vec<DecisionModel> = rows.iter().filter_map(parse_model_info).collect();
    if models.is_empty() {
        eprintln!("cubby: auto-tags: no decision model available");
        return None;
    }
    if let Some(provider) = preferred_provider
        && let Some(model) = models.iter().find(|model| model.provider == provider)
    {
        return Some(model.clone());
    }
    models.into_iter().next()
}

fn parse_model_info(value: &Value) -> Option<DecisionModel> {
    if value.get("enabled").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    let provider = value.get("providerID")?.as_str()?.trim();
    let id = value.get("id")?.as_str()?.trim();
    if provider.is_empty() || id.is_empty() {
        return None;
    }
    let variant = value
        .get("variant")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    Some(DecisionModel { provider: provider.to_owned(), id: id.to_owned(), variant })
}

fn parse_model(raw: &str) -> Option<DecisionModel> {
    let raw = raw.trim();
    let (provider, rest) = raw.split_once('/')?;
    let (id, variant) = rest.split_once('#').map_or((rest, None), |(id, variant)| (id, Some(variant)));
    let provider = provider.trim();
    let id = id.trim();
    if provider.is_empty() || provider.contains('#') || id.is_empty() {
        return None;
    }
    let variant = variant.map(str::trim).filter(|variant| !variant.is_empty()).map(str::to_owned);
    Some(DecisionModel { provider: provider.to_owned(), id: id.to_owned(), variant })
}

fn clip(text: &str) -> String {
    if text.chars().count() <= MAX_MESSAGE_CHARS {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(MAX_MESSAGE_CHARS).collect();
    out.push('…');
    out
}

fn request_body(model: &DecisionModel, text: &str, directory: &str, candidates: &[String]) -> Value {
    let questions: Vec<Value> = candidates
        .iter()
        .enumerate()
        .map(|(i, tag)| {
            json!({
                "type": "predicate",
                "name": format!("tag_{i}"),
                "instructions": format!(
                    "The new session's first user message is about or calls for the tag `{tag}`. Take the session's working directory into account. Would applying the tag `{tag}` to this session be accurate and useful? Tags can be topic words or key=value labels."
                ),
                "criteria": {
                    "true": format!("The message, or the project it asks to change given the working directory, is clearly relevant to `{tag}` and tagging the session with `{tag}` would help categorize it."),
                    "false": format!("The message is unrelated to `{tag}` or only mentions it incidentally."),
                },
            })
        })
        .collect();
    json!({
        "model": model.as_json(),
        "input": [{
            "type": "text",
            "text": format!(
                "Here is the first user message of a newly created coding session. Decide which predefined tags apply to the session.\n\n<directory>\n{directory}\n</directory>\n\n<message>\n{}\n</message>",
                clip(text)
            ),
        }],
        "questions": questions,
    })
}

fn threshold(value: f64) -> f64 {
    if value.is_finite() { value.clamp(0.0, 1.0) } else { DEFAULT_THRESHOLD }
}

fn parse_answers(response: &Value, threshold: f64, candidates: &[String]) -> Vec<String> {
    let data = response.get("data").unwrap_or(response);
    let Some(answers) = data.get("answers").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut best: HashMap<&str, (usize, f64)> = HashMap::new();
    for answer in answers {
        if answer.get("type").and_then(Value::as_str) != Some("predicate") {
            continue;
        }
        let Some(name) = answer.get("name").and_then(Value::as_str) else { continue };
        let Some(idx) = name.strip_prefix("tag_").and_then(|rest| rest.parse::<usize>().ok()) else { continue };
        let Some(probability) = answer.get("probability").and_then(Value::as_f64) else { continue };
        if probability < threshold || idx >= candidates.len() {
            continue;
        }
        let tag = &candidates[idx];
        let k = tags::key(tag);
        match best.get(k) {
            Some(&(_, seen)) if seen >= probability => {}
            _ => {
                best.insert(k, (idx, probability));
            }
        }
    }
    let mut chosen: Vec<(usize, String)> = best.values().map(|&(idx, _)| (idx, candidates[idx].clone())).collect();
    chosen.sort_by_key(|(idx, _)| *idx);
    chosen.into_iter().map(|(_, tag)| tag).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn app_with(defined: &[&str], auto_tags: AutoTags) -> App {
        let mut s = App::init();
        s.headless = true;
        s.tags = tags::Tags::default();
        for tag in defined {
            s.tags.define(tag);
        }
        s.cfg.auto_tags = auto_tags;
        s
    }

    fn default_cfg() -> AutoTags {
        Config::default().auto_tags
    }

    #[test]
    fn candidates_only_use_predefined_selectable_tags() {
        let mut store = tags::Tags::default();
        for tag in ["tmt", "spike", "prio=high", tags::VOICE, tags::ARCHIVED, "workspace=old", "bad tag"] {
            store.define(tag);
        }
        assert_eq!(candidates(&store), vec!["tmt", "spike", "prio=high"]);
    }

    #[test]
    fn request_asks_one_predicate_per_predefined_tag() {
        let model = parse_model("openrouter/google/gemini-decision-2").expect("model");
        let candidates = vec!["tmt".to_owned(), "prio=high".to_owned()];
        let body = request_body(&model, "Fix the flaky deploy", "/repos/tmt", &candidates);
        assert_eq!(body["model"]["providerID"], "openrouter");
        assert_eq!(body["model"]["id"], "google/gemini-decision-2");
        let questions = body["questions"].as_array().expect("questions");
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0]["type"], "predicate");
        assert_eq!(questions[0]["name"], "tag_0");
        assert!(questions[0]["instructions"].as_str().expect("instructions").contains("`tmt`"));
        assert_eq!(questions[1]["name"], "tag_1");
        assert!(questions[1]["instructions"].as_str().expect("instructions").contains("`prio=high`"));
        assert!(body["input"][0]["text"].as_str().expect("input").contains("Fix the flaky deploy"));
        assert!(body["input"][0]["text"].as_str().expect("input").contains("/repos/tmt"));
    }

    #[test]
    fn answers_at_or_above_threshold_are_picked_in_definition_order() {
        let candidates = vec!["tmt".to_owned(), "spike".to_owned(), "prio=high".to_owned()];
        let response = json!({"data": {"answers": [
            {"type": "predicate", "name": "tag_0", "probability": 0.49},
            {"type": "predicate", "name": "tag_1", "probability": 0.8},
            {"type": "predicate", "name": "tag_2", "probability": 0.5},
        ]}});
        let picked = parse_answers(&response, 0.5, &candidates);
        assert_eq!(picked, vec!["spike".to_owned(), "prio=high".to_owned()]);
    }

    #[test]
    fn errors_and_unknown_answers_are_ignored() {
        let candidates = vec!["tmt".to_owned(), "spike".to_owned()];
        let response = json!({"data": {"answers": [
            {"type": "error", "name": "tag_0", "reason": "refusal"},
            {"type": "predicate", "name": "tag_99", "probability": 0.99},
            {"type": "predicate", "name": "other", "probability": 0.99},
            {"type": "predicate", "name": "tag_1", "probability": 0.7},
        ]}});
        assert_eq!(parse_answers(&response, 0.5, &candidates), vec!["spike".to_owned()]);
        assert!(parse_answers(&json!({}), 0.5, &candidates).is_empty());
        assert!(parse_answers(&json!({"data": {"answers": []}}), 0.5, &candidates).is_empty());
    }

    #[test]
    fn shared_tag_keys_keep_the_highest_probability() {
        let candidates = vec!["prio=low".to_owned(), "prio=high".to_owned()];
        let response = json!({"data": {"answers": [
            {"type": "predicate", "name": "tag_0", "probability": 0.6},
            {"type": "predicate", "name": "tag_1", "probability": 0.9},
        ]}});
        assert_eq!(parse_answers(&response, 0.5, &candidates), vec!["prio=high".to_owned()]);
    }

    #[test]
    fn apply_preserves_manual_and_reserved_tags() {
        let mut s = app_with(&["spike", "tmt"], default_cfg());
        s.tags.put("ses_new", tags::VOICE.to_owned());
        s.tags.put("ses_new", "prio=high".to_owned());
        assert!(apply(
            &mut s,
            "ses_new",
            vec!["spike".to_owned(), "prio=low".to_owned(), "tmt".to_owned()]
        ));
        assert_eq!(s.tags.of("ses_new"), &[tags::VOICE.to_owned(), "prio=high".to_owned(), "spike".to_owned(), "tmt".to_owned()]);
    }

    #[test]
    fn apply_ignores_tags_no_longer_defined() {
        let mut s = app_with(&["spike"], default_cfg());
        assert!(apply(&mut s, "ses_new", vec!["spike".to_owned(), "removed".to_owned()]));
        assert_eq!(s.tags.of("ses_new"), &["spike".to_owned()]);
        assert!(!apply(&mut s, "ses_new", vec!["removed".to_owned()]));
    }

    fn mock_server(statuses: Vec<u16>) -> (Server, Receiver<String>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::{Duration, Instant};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for status in statuses {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            if Instant::now() >= deadline {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("accept: {error}"),
                    }
                };
                stream.set_nonblocking(false).expect("blocking");
                stream.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let n = stream.read(&mut tmp).expect("read");
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&buf[..pos]);
                        content_len = headers
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse().unwrap_or(0))
                            })
                            .unwrap_or(0);
                    }
                    if let Some(end) = header_end
                        && buf.len() >= end + content_len
                    {
                        break;
                    }
                }
                tx.send(String::from_utf8_lossy(&buf).into_owned()).ok();
                let body = if status == 200 {
                    r#"{"data":{"answers":[{"type":"predicate","name":"tag_0","probability":0.9}]}}"#
                } else {
                    r#"{"error":{"message":"cold boot"}}"#
                };
                let response = format!(
                    "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    if status == 200 { "OK" } else { "Error" },
                    body.len()
                );
                stream.write_all(response.as_bytes()).expect("write");
                stream.flush().expect("flush");
            }
        });
        (Server::anonymous(&format!("http://{addr}")), rx)
    }

    #[test]
    fn retries_transient_decision_errors_until_success() {
        let (server, requests) = mock_server(vec![404, 503, 200]);
        let cfg = AutoTags { model: Some("openrouter/decision-model".into()), ..default_cfg() };
        let candidates = vec!["spike".to_owned()];
        let picked = opencode_kit::async_task::block_on_fast(classify_with_delays(
            &server,
            &cfg,
            "Fix the flaky deploy",
            "/repos/spike",
            &candidates,
            None,
            &[Duration::ZERO, Duration::ZERO],
        ));
        assert_eq!(picked, Outcome::Picked(vec!["spike".to_owned()]));
        let requests: Vec<String> = requests.try_iter().collect();
        assert_eq!(requests.len(), 3);
        for request in requests {
            assert!(request.starts_with("POST /api/experimental/generate/decisions HTTP/1.1"));
            assert!(request.contains(r#""providerID":"openrouter""#));
            assert!(request.contains(r#""id":"decision-model""#));
        }
    }

    #[test]
    fn persistent_decision_errors_exhaust_retries_and_leave_session_untagged() {
        let (server, requests) = mock_server(vec![404, 500, 503, 404]);
        let cfg = AutoTags { model: Some("openrouter/decision-model".into()), ..default_cfg() };
        let candidates = vec!["spike".to_owned()];
        let picked = opencode_kit::async_task::block_on_fast(classify_with_delays(
            &server,
            &cfg,
            "Fix the flaky deploy",
            "/repos/spike",
            &candidates,
            None,
            &[Duration::ZERO, Duration::ZERO, Duration::ZERO],
        ));
        assert_eq!(picked, Outcome::Failed);
        assert_eq!(requests.try_iter().count(), 4);
    }

    #[test]
    fn non_transient_decision_errors_are_not_retried() {
        let (server, requests) = mock_server(vec![400]);
        let cfg = AutoTags { model: Some("openrouter/decision-model".into()), ..default_cfg() };
        let candidates = vec!["spike".to_owned()];
        let picked = opencode_kit::async_task::block_on_fast(classify_with_delays(
            &server,
            &cfg,
            "Fix the flaky deploy",
            "/repos/spike",
            &candidates,
            None,
            &[Duration::ZERO, Duration::ZERO],
        ));
        assert_eq!(picked, Outcome::Failed);
        assert_eq!(requests.try_iter().count(), 1);
    }

    #[test]
    fn disabled_or_empty_configuration_does_not_start_a_request() {
        let mut s = app_with(&["spike"], AutoTags { enabled: false, ..default_cfg() });
        start(&mut s, "ses_new", "Fix the flaky deploy", None);
        assert!(!s.auto_tags.pending.contains_key("ses_new"));
        let mut s = app_with(&[], default_cfg());
        start(&mut s, "ses_new", "Fix the flaky deploy", None);
        assert!(!s.auto_tags.pending.contains_key("ses_new"));
    }

    #[test]
    fn disconnected_request_leaves_session_untagged() {
        let mut s = app_with(&["spike"], default_cfg());
        let (tx, rx) = std::sync::mpsc::channel();
        s.auto_tags.pending.insert("ses_new".into(), rx);
        drop(tx);
        assert!(poll(&mut s));
        assert!(s.status.is_some());
        assert!(s.tags.of("ses_new").is_empty());
    }

    #[test]
    fn model_references_parse_provider_and_id() {
        assert_eq!(
            parse_model("openrouter/~google/gemini-decision-latest"),
            Some(DecisionModel {
                provider: "openrouter".into(),
                id: "~google/gemini-decision-latest".into(),
                variant: None,
            })
        );
        assert_eq!(parse_model("provider/model#fast").and_then(|m| m.variant), Some("fast".to_owned()));
        assert_eq!(parse_model("missing-provider"), None);
        assert_eq!(parse_model("/missing-provider"), None);
        assert_eq!(parse_model("provider/"), None);
    }

    fn live(s: &mut App, server: Server) {
        use std::ops::ControlFlow;
        let reads = opencode_kit::async_task::async_queue("test-reads", |_: opencode_kit::client::Request| async { ControlFlow::Continue(()) });
        let writes = opencode_kit::async_task::async_queue("test-writes", |_: opencode_kit::client::Write| async { ControlFlow::Continue(()) });
        let (_tx, inbox) = std::sync::mpsc::channel();
        s.conn = crate::app::Conn::Live(crate::app::Link { server, reads, writes, inbox });
    }

    fn session(id: &str, created: i64) -> opencode_kit::model::SessionInfo {
        opencode_kit::model::parse_session(&json!({
            "id": id,
            "title": "Remote",
            "location": { "directory": "/repos/spike" },
            "time": { "created": created, "updated": created },
        }))
    }

    #[test]
    fn discovers_only_new_untagged_sessions() {
        let mut s = app_with(&["spike"], AutoTags { model: Some("invalid".into()), ..default_cfg() });
        live(&mut s, Server::anonymous("http://127.0.0.1:1"));
        let since = s.auto_tags.since;
        s.sessions = vec![session("ses_old", since - 1), session("ses_new", since + 1), session("ses_tagged", since + 1)];
        s.tags.put("ses_tagged", "spike".to_owned());
        poll(&mut s);
        assert_eq!(s.auto_tags.pending.keys().collect::<Vec<_>>(), vec!["ses_new"]);
    }

    #[test]
    fn discovery_waits_between_attempts_and_stops_after_a_decision() {
        let mut s = app_with(&["spike"], AutoTags { model: Some("invalid".into()), ..default_cfg() });
        live(&mut s, Server::anonymous("http://127.0.0.1:1"));
        s.sessions = vec![session("ses_new", s.auto_tags.since + 1)];
        let settle = |s: &mut App, outcome: Outcome| {
            let (tx, rx) = std::sync::mpsc::channel();
            tx.send(outcome).expect("send");
            s.auto_tags.pending.insert("ses_new".into(), rx);
            poll(s);
            assert!(s.auto_tags.pending.is_empty());
            s.clock += RETRY_AFTER;
            discover(s);
            !s.auto_tags.pending.is_empty()
        };
        assert!(settle(&mut s, Outcome::NoMessage));
        assert!(settle(&mut s, Outcome::Failed));
        assert!(!settle(&mut s, Outcome::Picked(Vec::new())));
    }

    #[test]
    fn failed_sessions_are_retried_a_bounded_number_of_times() {
        let mut s = app_with(&["spike"], AutoTags { model: Some("invalid".into()), ..default_cfg() });
        live(&mut s, Server::anonymous("http://127.0.0.1:1"));
        s.sessions = vec![session("ses_new", s.auto_tags.since + 1)];
        let mut launched = 0;
        for _ in 0..10 {
            discover(&mut s);
            if s.auto_tags.pending.is_empty() {
                break;
            }
            launched += 1;
            let (tx, rx) = std::sync::mpsc::channel();
            tx.send(Outcome::Failed).expect("send");
            s.auto_tags.pending.insert("ses_new".into(), rx);
            poll(&mut s);
            assert!(s.status.is_some());
            s.clock += RETRY_AFTER;
        }
        assert_eq!(launched, usize::from(MAX_ATTEMPTS));
    }

    #[test]
    fn first_message_reads_the_oldest_prompt() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let request = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).expect("read");
            let body = r#"{"data":[{"id":"msg_1","type":"user","time":{"created":1},"text":" Fix cubby "}],"cursor":{}}"#;
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).expect("write");
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });
        let server = Server::anonymous(&format!("http://{addr}"));
        let text = opencode_kit::async_task::block_on_fast(first_message(&server, "ses_a")).expect("message");
        assert_eq!(text.as_deref(), Some("Fix cubby"));
        assert!(request.join().expect("request").starts_with("GET /api/session/ses_a/message?type=user&limit=1&order=asc"));
    }
}
