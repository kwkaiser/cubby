use std::collections::HashMap;
use std::sync::mpsc::{Receiver, TryRecvError};

use opencode_kit::client::Server;
use serde_json::{Map, Value, json};

use crate::app::App;
use crate::config::AutoTags;
use crate::tags;

const MAX_MESSAGE_CHARS: usize = 4000;
const DEFAULT_THRESHOLD: f64 = 0.5;

#[derive(Default)]
pub struct State {
    pending: HashMap<String, Receiver<Vec<String>>>,
}

impl State {
    pub fn forget(&mut self, session: &str) {
        self.pending.remove(session);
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
    let cfg = &s.cfg.auto_tags;
    if !cfg.enabled || session.is_empty() || text.trim().is_empty() {
        return;
    }
    let candidates = candidates(&s.tags);
    if candidates.is_empty() {
        return;
    }
    let Some(server) = s.link().map(|l| l.server.clone()) else { return };
    let cfg = cfg.clone();
    let text = text.trim().to_owned();
    let preferred = preferred_provider.map(str::to_owned);
    let rx = crate::ui::background("wyrda-autotags", s.waker.clone(), async move {
        classify(&server, &cfg, &text, &candidates, preferred.as_deref()).await
    });
    s.auto_tags.pending.insert(session.to_owned(), rx);
}

pub fn poll(s: &mut App) -> bool {
    let sessions: Vec<String> = s.auto_tags.pending.keys().cloned().collect();
    let mut changed = false;
    for session in sessions {
        let result = match s.auto_tags.pending.get(&session) {
            Some(rx) => match rx.try_recv() {
                Ok(tags) => Some(tags),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Vec::new()),
            },
            None => None,
        };
        let Some(picked) = result else { continue };
        s.auto_tags.pending.remove(&session);
        changed |= apply(s, &session, picked);
    }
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

async fn classify(
    server: &Server,
    cfg: &AutoTags,
    text: &str,
    candidates: &[String],
    preferred_provider: Option<&str>,
) -> Vec<String> {
    let model = match cfg.model.as_deref().map(str::trim).filter(|raw| !raw.is_empty()) {
        Some(raw) => match parse_model(raw) {
            Some(model) => model,
            None => return Vec::new(),
        },
        None => match pick_model(server, preferred_provider).await {
            Some(model) => model,
            None => return Vec::new(),
        },
    };
    let body = request_body(&model, text, candidates);
    let Ok(response) = server.write("POST", "/api/experimental/generate/decisions", Some(body)).await else {
        return Vec::new();
    };
    parse_answers(&response, threshold(cfg.threshold), candidates)
}

async fn pick_model(server: &Server, preferred_provider: Option<&str>) -> Option<DecisionModel> {
    let response = server.get("/api/model?types=decision").await.ok()?;
    let data = response.get("data").unwrap_or(&response);
    let models: Vec<DecisionModel> = data.as_array()?.iter().filter_map(parse_model_info).collect();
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

fn request_body(model: &DecisionModel, text: &str, candidates: &[String]) -> Value {
    let questions: Vec<Value> = candidates
        .iter()
        .enumerate()
        .map(|(i, tag)| {
            json!({
                "type": "predicate",
                "name": format!("tag_{i}"),
                "instructions": format!(
                    "The new session's first user message is about or calls for the tag `{tag}`. Would applying the tag `{tag}` to this session be accurate and useful? Tags can be topic words or key=value labels."
                ),
                "criteria": {
                    "true": format!("The message is clearly relevant to `{tag}` and tagging the session with `{tag}` would help categorize it."),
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
                "Here is the first user message of a newly created coding session. Decide which predefined tags apply to the session.\n\n<message>\n{}\n</message>",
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
        let body = request_body(&model, "Fix the flaky deploy", &candidates);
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
        assert!(!poll(&mut s));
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
}
