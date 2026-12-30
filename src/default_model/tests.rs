use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use opencode_kit::async_task::block_on_fast;
use opencode_kit::client::Server;
use opencode_pickers::{Effort, PickerHost, Selection};
use serde_json::{Value, json};

use super::*;
use crate::testing::{app, temp_dir};

fn with_catalog(s: &mut App) {
    s.cfg.default_model = None;
    s.pickers.load_providers(&json!([{ "id": "amazon-bedrock", "name": "Bedrock" }, { "id": "openai", "name": "OpenAI" }]));
    s.pickers.load_models(&json!([
        { "providerID": "amazon-bedrock", "id": "in.claude", "name": "Claude (India)" },
        { "providerID": "amazon-bedrock", "id": "us.claude", "name": "Claude (US)", "variants": [{ "id": "low" }, { "id": "high" }] },
        { "providerID": "openai", "id": "gpt", "name": "GPT" },
    ]));
}

fn model(s: &App) -> String {
    let model = s.selection().model;
    let variant = if model.variant.is_empty() { String::new() } else { format!("#{}", model.variant) };
    format!("{}/{}{variant}", model.provider, model.id)
}

#[test]
fn settings_beat_config_which_beats_the_picker_fallback() {
    let mut s = app();
    with_catalog(&mut s);
    assert_eq!(model(&s), "amazon-bedrock/in.claude");
    s.cfg.default_model = Some("openai/gpt".into());
    assert_eq!(model(&s), "openai/gpt");
    assert_eq!(s.default_model.source(&s.cfg), Source::Config);
    choose(&mut s, Some("amazon-bedrock/us.claude".into())).unwrap();
    assert_eq!(model(&s), "amazon-bedrock/us.claude");
    assert_eq!(s.default_model.source(&s.cfg), Source::Settings);
    choose(&mut s, Some(String::new())).unwrap();
    assert_eq!(model(&s), "amazon-bedrock/in.claude");
    assert_eq!(s.default_model.source(&s.cfg), Source::Automatic);
    choose(&mut s, None).unwrap();
    assert_eq!(model(&s), "openai/gpt");
}

#[test]
fn variant_survives_and_an_explicit_pick_wins() {
    let mut s = app();
    with_catalog(&mut s);
    s.cfg.default_model = Some("amazon-bedrock/us.claude#high".into());
    assert_eq!(model(&s), "amazon-bedrock/us.claude#high");
    let sel = s.selection();
    assert_eq!(sel.effort, Effort::Chosen);
    let pick = Selection { model: parse("openai/gpt").unwrap(), agent: sel.agent, effort: Effort::Chosen };
    let scope = s.picker_scope();
    s.pickers.selections.insert(scope, pick);
    assert_eq!(model(&s), "openai/gpt");
}

#[test]
fn an_agents_own_model_outranks_the_default() {
    let mut s = app();
    with_catalog(&mut s);
    s.pickers.load_agents(&json!([{ "id": "build", "mode": "primary", "model": { "providerID": "openai", "id": "gpt" } }]));
    s.cfg.default_model = Some("amazon-bedrock/us.claude".into());
    assert_eq!(model(&s), "openai/gpt");
}

#[test]
fn existing_sessions_keep_their_model() {
    let mut s = app();
    with_catalog(&mut s);
    s.cfg.default_model = Some("openai/gpt".into());
    s.sessions = vec![opencode_kit::model::parse_session(&json!({
        "id": "ses_a", "title": "a", "location": { "directory": "/tmp" },
        "model": { "providerID": "amazon-bedrock", "id": "us.claude" },
        "time": { "created": 1, "updated": 1 },
    }))];
    s.active = Some("ses_a".into());
    assert_eq!(model(&s), "amazon-bedrock/us.claude");
}

#[test]
fn references_parse() {
    let parsed = parse(" openrouter/google/gemini#high ").unwrap();
    assert_eq!((parsed.provider.as_str(), parsed.id.as_str(), parsed.variant.as_str()), ("openrouter", "google/gemini", "high"));
    for bad in ["", "provider", "/model", "provider/", "provider/model#", "provider/model#a#b", "pro#vider/model"] {
        assert!(parse(bad).is_none(), "{bad}");
    }
    let cfg: Config = toml::from_str("default_model = \"openai/gpt#low\"").unwrap();
    assert_eq!(cfg.default_model.as_deref(), Some("openai/gpt#low"));
}

#[test]
fn choice_persists_and_read_only_state_leaves_the_file_alone() {
    let dir = temp_dir("default-model");
    let path = dir.join("default_model.toml");
    let cfg = Config { default_model: Some("openai/gpt".into()), ..Config::default() };
    assert_eq!(State::open(path.clone()).effective(&cfg), Some("openai/gpt"));
    State::open(path.clone()).set_choice(Some("amazon-bedrock/us.claude".into())).unwrap();
    assert_eq!(State::open(path.clone()).effective(&cfg), Some("amazon-bedrock/us.claude"));
    State::open(path.clone()).set_choice(Some(String::new())).unwrap();
    assert_eq!(State::open(path.clone()).effective(&cfg), None);
    State::open(path.clone()).read_only().set_choice(None).unwrap();
    assert_eq!(State::open(path.clone()).choice(), Some(""));
    State::open(path.clone()).set_choice(None).unwrap();
    assert_eq!(State::open(path).effective(&cfg), Some("openai/gpt"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn unavailable_default_falls_back_and_says_so_once() {
    let mut s = app();
    with_catalog(&mut s);
    s.cfg.default_model = Some("openai/missing".into());
    assert_eq!(model(&s), "amazon-bedrock/in.claude");
    catalog_landed(&mut s);
    catalog_landed(&mut s);
    let shown = s.toasts.shown();
    assert_eq!(shown.len(), 1);
    assert!(shown[0].contains("openai/missing isn't available"), "{shown:?}");
    s.cfg.default_model = Some("amazon-bedrock/us.claude#max".into());
    assert_eq!(model(&s), "amazon-bedrock/us.claude");
    assert!(problem(&s, "amazon-bedrock/us.claude#max").unwrap().contains("no \"max\" variant"));
    assert!(problem(&s, "nonsense").is_some());
    assert!(problem(&s, "openai/gpt").is_none());
}

struct Fake {
    url: String,
    patches: Arc<Mutex<Vec<Value>>>,
}

fn fake(current: Option<&'static str>, supported: bool) -> Fake {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let patches = Arc::new(Mutex::new(Vec::new()));
    let seen = patches.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut raw = Vec::new();
            let mut buf = [0; 4096];
            let (head, body) = loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break (String::new(), String::new());
                }
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).into_owned();
                let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                let length = head
                    .lines()
                    .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                    .unwrap_or(0);
                if body.len() >= length {
                    break (head.to_owned(), body.to_owned());
                }
            };
            let reply = if head.starts_with("GET /api/config") {
                match current {
                    Some(model) => json!([{ "type": "document", "info": { "experimental": { SERVER_KEY: model } } }]),
                    None => json!([{ "type": "document", "info": {} }]),
                }
                .to_string()
            } else if head.starts_with("GET /openapi.json") {
                json!({ "fields": [if supported { SERVER_KEY } else { "mcp_apps" }] }).to_string()
            } else {
                if head.starts_with("PATCH ") {
                    seen.lock().unwrap().push(serde_json::from_str(&body).unwrap());
                }
                "{}".into()
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
    });
    Fake { url, patches }
}

fn run(fake: &Fake, wanted: Option<&str>, pushed: Option<&str>, clear: bool) -> (Synced, Vec<Value>) {
    let server = Server::anonymous(&fake.url);
    let synced = block_on_fast(push(&server, wanted.map(str::to_owned), pushed.map(str::to_owned), clear)).unwrap();
    (synced, std::mem::take(&mut *fake.patches.lock().unwrap()))
}

fn patch(value: Value) -> Vec<Value> {
    vec![json!({ "experimental": { SERVER_KEY: value } })]
}

#[test]
fn server_is_patched_only_when_it_needs_to_be() {
    let empty = fake(None, true);
    assert_eq!(run(&empty, Some("openai/gpt"), None, false), (Synced::Holds(Some("openai/gpt".into())), patch(json!("openai/gpt"))));
    assert_eq!(run(&empty, None, None, true), (Synced::Untouched, vec![]));
    let held = fake(Some("openai/gpt"), true);
    assert_eq!(run(&held, Some("openai/gpt"), None, false), (Synced::Holds(Some("openai/gpt".into())), vec![]));
    assert_eq!(run(&held, None, None, false), (Synced::Untouched, vec![]));
    assert_eq!(run(&held, None, Some("openai/other"), false), (Synced::Untouched, vec![]));
    assert_eq!(run(&held, None, Some("openai/gpt"), false), (Synced::Holds(None), patch(Value::Null)));
    assert_eq!(run(&held, None, None, true), (Synced::Holds(None), patch(Value::Null)));
    let stock = fake(None, false);
    assert_eq!(run(&stock, Some("openai/gpt"), None, false), (Synced::Unsupported, vec![]));
}

#[test]
fn paired_servers_are_left_alone() {
    let mut s = app();
    s.remote = Default::default();
    s.cfg.server = None;
    assert!(syncs(&s));
    s.remote.servers = vec![crate::remote::Paired { name: "box".into(), url: "https://box.example".into(), token: "t".into() }];
    s.remote.current = Some("box".into());
    assert!(!syncs(&s));
    s.cfg.server = Some("http://10.0.0.2:4096".into());
    assert!(syncs(&s));
}

#[test]
fn sync_records_what_it_pushed() {
    let mut s = app();
    s.remote = Default::default();
    s.cfg.server = None;
    s.cfg.default_model = None;
    let server = fake(None, true);
    crate::testing::connect(&mut s, Server::anonymous(&server.url));
    choose(&mut s, Some("openai/gpt".into())).unwrap();
    for _ in 0..500 {
        if poll(&mut s) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(s.default_model.saved.pushed.as_deref(), Some("openai/gpt"));
    assert_eq!(*server.patches.lock().unwrap(), patch(json!("openai/gpt")));
}
