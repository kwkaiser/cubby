use std::collections::{HashMap, HashSet};

use opencode_kit::client::{VoiceModels, VoiceTransportType};
use rune_kit::{Select, SelectOption};
use serde_json::Value;

pub const DEFAULT_MODEL: &str = "gpt-realtime-2.1";
pub const DEFAULT_VOICE: &str = "alloy";

pub const MODELS: &[&str] = &["gpt-realtime-2.1", "gpt-realtime-2", "gpt-realtime", "gpt-realtime-mini"];
pub const VOICES: &[&str] = &["alloy", "ash", "ballad", "coral", "echo", "sage", "shimmer", "verse", "marin", "cedar"];

const SUPPORTED_ENGINES: &[&str] = &["openai-realtime", "xai-realtime"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderModel {
    pub provider: String,
    pub provider_name: String,
    pub id: String,
    pub name: String,
    pub engine: Option<String>,
    pub session_model: String,
    pub supported: bool,
}

impl ProviderModel {
    pub fn option_id(&self) -> String { format!("{}:{}", self.provider, self.id) }
}

pub fn resolve_model(model: &str) -> String {
    let model = model.trim();
    if model.is_empty() { DEFAULT_MODEL.to_owned() } else { model.to_owned() }
}

pub fn resolve_voice(voice: Option<&str>) -> String {
    voice.map(str::trim).filter(|voice| !voice.is_empty()).unwrap_or(DEFAULT_VOICE).to_owned()
}

fn provider_names(providers: Option<&Value>) -> HashMap<String, String> {
    let mut names: HashMap<String, String> = [
        ("openai", "OpenAI"),
        ("xai", "xAI"),
        ("google", "Google"),
        ("amazon-bedrock", "Amazon Bedrock"),
        ("openrouter", "OpenRouter"),
        ("opencode", "OpenCode"),
    ]
    .into_iter()
    .map(|(id, name)| (id.to_owned(), name.to_owned()))
    .collect();
    let Some(providers) = providers else { return names };
    let data = providers.get("data").unwrap_or(providers);
    let Some(list) = data.as_array() else { return names };
    for item in list {
        let Some(id) = item.get("id").and_then(Value::as_str).map(str::trim).filter(|id| !id.is_empty()) else { continue };
        let Some(name) = item.get("name").and_then(Value::as_str).map(str::trim).filter(|name| !name.is_empty()) else { continue };
        names.insert(id.to_owned(), name.to_owned());
    }
    names
}

fn voice_model_id<'a>(provider: &str, model: &'a str) -> &'a str {
    model.strip_prefix(&format!("{provider}/")).unwrap_or(model).trim()
}

fn has_audio(capabilities: Option<&Value>, field: &str) -> bool {
    capabilities
        .and_then(|caps| caps.get(field))
        .and_then(Value::as_array)
        .is_some_and(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .any(|kind| kind == "audio" || kind.starts_with("audio/"))
        })
}

fn supported(engine: &str, transports: &[VoiceTransportType]) -> bool {
    transports.contains(&VoiceTransportType::WebSocket) && SUPPORTED_ENGINES.contains(&engine)
}

pub fn parse_provider_models(
    voice: Option<&VoiceModels>,
    models: Option<&Value>,
    providers: Option<&Value>,
) -> Vec<ProviderModel> {
    let names = provider_names(providers);
    let mut voice_map: HashMap<(String, String), &opencode_kit::client::VoiceModelInfo> = HashMap::new();
    if let Some(voice) = voice {
        for info in &voice.models {
            let provider = info.provider.trim();
            if provider.is_empty() { continue; }
            let id = voice_model_id(provider, &info.model);
            if id.is_empty() { continue; }
            voice_map.insert((provider.to_owned(), id.to_owned()), info);
        }
    }

    let mut out = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    if let Some(models) = models {
        let data = models.get("data").unwrap_or(models);
        if let Some(list) = data.as_array() {
            for item in list {
                let Some(provider) = item.get("providerID").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()) else { continue };
                let Some(id) = item.get("id").and_then(Value::as_str).map(str::trim).filter(|id| !id.is_empty()) else { continue };
                if item.get("enabled").and_then(Value::as_bool) == Some(false) { continue; }
                if item.get("status").and_then(Value::as_str) == Some("deprecated") { continue; }
                let capabilities = item.get("capabilities");
                if !capabilities.and_then(|caps| caps.get("tools")).and_then(Value::as_bool).unwrap_or(true) { continue; }
                if !has_audio(capabilities, "input") || !has_audio(capabilities, "output") { continue; }
                let info = voice_map.get(&(provider.to_owned(), id.to_owned())).copied();
                if info.is_some_and(|info| !info.available) { continue; }
                let engine = info
                    .map(|info| info.engine.trim().to_owned())
                    .filter(|engine| !engine.is_empty())
                    .or_else(|| item.get("realtime").and_then(|realtime| realtime.get("protocol")).and_then(Value::as_str).map(str::to_owned));
                let is_supported = info.is_some_and(|info| info.available && supported(&info.engine, &info.transports));
                let name = item.get("name").and_then(Value::as_str).map(str::trim).filter(|name| !name.is_empty()).unwrap_or(id);
                let session_model = info.map(|info| info.model.clone()).unwrap_or_else(|| id.to_owned());
                if seen.insert((provider.to_owned(), id.to_owned())) {
                    out.push(ProviderModel {
                        provider: provider.to_owned(),
                        provider_name: names.get(provider).cloned().unwrap_or_else(|| provider.to_owned()),
                        id: id.to_owned(),
                        name: name.to_owned(),
                        engine,
                        session_model,
                        supported: is_supported,
                    });
                }
            }
        }
    }

    if let Some(voice) = voice {
        for info in &voice.models {
            if !info.available { continue; }
            let provider = info.provider.trim();
            if provider.is_empty() { continue; }
            let id = voice_model_id(provider, &info.model);
            if id.is_empty() || !seen.insert((provider.to_owned(), id.to_owned())) { continue; }
            let name = info.name.trim();
            out.push(ProviderModel {
                provider: provider.to_owned(),
                provider_name: names.get(provider).cloned().unwrap_or_else(|| provider.to_owned()),
                id: id.to_owned(),
                name: if name.is_empty() { id.to_owned() } else { name.to_owned() },
                engine: Some(info.engine.trim().to_owned()).filter(|engine| !engine.is_empty()),
                session_model: info.model.clone(),
                supported: supported(&info.engine, &info.transports),
            });
        }
    }

    out.sort_by(|left, right| {
        left.provider_name
            .to_lowercase()
            .cmp(&right.provider_name.to_lowercase())
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    out
}

#[cfg(test)]
pub fn model_options(current: &str) -> Vec<SelectOption> {
    model_options_with(current, None, &[])
}

pub fn model_options_with(current: &str, current_provider: Option<&str>, provider_models: &[ProviderModel]) -> Vec<SelectOption> {
    let current = current.trim();
    let mut options: Vec<SelectOption> = MODELS
        .iter()
        .map(|model| SelectOption::new(*model, *model).group("OpenAI (API key)"))
        .collect();
    let mut has_current = current_provider.is_none() && (current.is_empty() || MODELS.contains(&current));
    if current_provider.is_none() && !current.is_empty() && !MODELS.contains(&current) {
        options.push(SelectOption::new(current, format!("{current} (custom)")).group("OpenAI (API key)"));
        has_current = true;
    }
    for model in provider_models {
        let mut option = SelectOption::new(model.option_id(), model.name.clone()).group(model.provider_name.clone());
        if let Some(engine) = model.engine.as_deref().filter(|engine| !engine.is_empty()) {
            option = option.detail(if model.supported { engine.to_owned() } else { format!("{engine} · not supported in Cubby yet") });
        } else if !model.supported {
            option = option.detail("not supported by OpenCode voice yet");
        }
        if !model.supported {
            option = option.disabled(true);
        }
        if current_provider == Some(model.provider.as_str()) && current == model.id {
            has_current = true;
        }
        options.push(option);
    }
    if !has_current
        && let Some(provider) = current_provider.filter(|provider| !provider.is_empty())
        && !current.is_empty()
    {
        options.push(SelectOption::new(format!("{provider}:{current}"), format!("{current} (custom)")).group(provider));
    }
    options
}

pub fn voice_options(current: Option<&str>) -> Vec<SelectOption> {
    let mut options: Vec<SelectOption> = VOICES.iter().map(|voice| SelectOption::new(*voice, *voice)).collect();
    if let Some(current) = current.map(str::trim).filter(|voice| !voice.is_empty())
        && !VOICES.contains(&current)
    {
        options.push(SelectOption::new(current, format!("{current} (custom)")));
    }
    options
}

pub fn model_select_with(key: &str, current: &str, provider: Option<&str>, provider_models: &[ProviderModel]) -> Select {
    let current = resolve_model(current);
    let current_id = provider
        .filter(|provider| !provider.is_empty())
        .map(|provider| format!("{provider}:{current}"))
        .unwrap_or_else(|| current.clone());
    Select::options(key, model_options_with(&current, provider, provider_models))
        .label("Realtime model")
        .placeholder("Realtime model")
        .current(Some(current_id.as_str()))
}

pub fn voice_select(key: &str, current: &str) -> Select {
    let current = resolve_voice(Some(current));
    Select::options(key, voice_options(Some(&current)))
        .label("Voice")
        .placeholder("Voice")
        .current(Some(current.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_kit::client::VoiceModelInfo;
    use serde_json::json;

    fn voice_model(model: &str, name: &str, engine: &str, provider: &str, available: bool) -> VoiceModelInfo {
        VoiceModelInfo {
            model: model.into(),
            name: name.into(),
            engine: engine.into(),
            provider: provider.into(),
            transports: vec![VoiceTransportType::WebSocket],
            available,
        }
    }

    #[test]
    fn model_options_include_the_default_and_supported_models() {
        let options = model_options(DEFAULT_MODEL);
        let ids: Vec<&str> = options.iter().map(SelectOption::id).collect();
        assert_eq!(ids.first(), Some(&DEFAULT_MODEL));
        assert!(ids.contains(&"gpt-realtime"));
        assert!(ids.contains(&"gpt-realtime-mini"));
        assert_eq!(options.iter().filter(|option| option.id() == DEFAULT_MODEL).count(), 1);
    }

    #[test]
    fn model_options_preserve_a_saved_custom_model_once() {
        let options = model_options("custom-realtime");
        let custom: Vec<_> = options.iter().filter(|option| option.id() == "custom-realtime").collect();
        assert_eq!(custom.len(), 1);
        assert_eq!(custom[0].label(), "custom-realtime (custom)");
        assert!(options.iter().any(|option| option.id() == DEFAULT_MODEL));
    }

    #[test]
    fn voice_options_include_supported_voices_and_preserve_custom_values() {
        let options = voice_options(None);
        let ids: Vec<&str> = options.iter().map(SelectOption::id).collect();
        for voice in VOICES {
            assert!(ids.contains(voice), "{voice}");
        }
        assert_eq!(options.iter().filter(|option| option.id() == "alloy").count(), 1);
        let custom = voice_options(Some("custom-voice"));
        let custom: Vec<_> = custom.iter().filter(|option| option.id() == "custom-voice").collect();
        assert_eq!(custom.len(), 1);
        assert_eq!(custom[0].label(), "custom-voice (custom)");
        let saved = voice_options(Some("coral"));
        assert_eq!(saved.iter().filter(|option| option.id() == "coral").count(), 1);
        assert_eq!(saved.len(), VOICES.len());
    }

    #[test]
    fn voice_resolution_defaults_to_alloy() {
        assert_eq!(resolve_voice(None), DEFAULT_VOICE);
        assert_eq!(resolve_voice(Some("  ")), DEFAULT_VOICE);
        assert_eq!(resolve_voice(Some(" verse ")), "verse");
        assert_eq!(resolve_model(""), DEFAULT_MODEL);
        assert_eq!(resolve_model(" gpt-realtime "), "gpt-realtime");
    }

    #[test]
    fn parses_voice_capable_models_from_configured_providers() {
        let voice = VoiceModels {
            models: vec![
                voice_model("gpt-realtime-2.1", "GPT-Realtime-2.1", "openai-realtime", "openai", true),
                voice_model("grok-voice-3.0", "Grok Voice 3.0", "xai-realtime", "xai", true),
                voice_model("gemini-4-live", "Gemini 4 Live", "gemini-live", "google", true),
                voice_model("gpt-realtime-2", "GPT-Realtime-2", "openai-realtime", "openai", false),
            ],
            default: Some("gpt-realtime-2.1".into()),
        };
        let models = json!({"data": [
            {"providerID": "openai", "id": "gpt-realtime-2.1", "name": "GPT-Realtime-2.1", "enabled": true, "status": "active",
             "capabilities": {"tools": true, "input": ["text", "audio/pcm"], "output": ["text", "audio/pcm"]}},
            {"providerID": "xai", "id": "grok-voice-3.0", "name": "Grok Voice 3.0", "enabled": true, "status": "active",
             "capabilities": {"tools": true, "input": ["text", "audio/pcm"], "output": ["text", "audio/pcm"]}},
            {"providerID": "google", "id": "gemini-4-live", "name": "Gemini 4 Live", "enabled": true, "status": "active",
             "capabilities": {"tools": true, "input": ["text", "audio/pcm"], "output": ["text", "audio/pcm"]}},
            {"providerID": "amazon-bedrock", "id": "amazon.nova-2-sonic-v1:0", "name": "Nova 2 Sonic", "enabled": true, "status": "active",
             "capabilities": {"tools": true, "input": ["text", "audio/lpcm"], "output": ["text", "audio/lpcm"]}},
            {"providerID": "openrouter", "id": "text-only", "name": "Text Only", "enabled": true, "status": "active",
             "capabilities": {"tools": true, "input": ["text"], "output": ["text"]}},
            {"providerID": "openai", "id": "deprecated-voice", "name": "Deprecated", "enabled": true, "status": "deprecated",
             "capabilities": {"tools": true, "input": ["audio/pcm"], "output": ["audio/pcm"]}}
        ]});
        let providers = json!({"data": [{"id": "amazon-bedrock", "name": "Amazon Bedrock"}]});
        let parsed = parse_provider_models(Some(&voice), Some(&models), Some(&providers));
        let ids: Vec<(String, String)> = parsed.iter().map(|model| (model.provider.clone(), model.id.clone())).collect();
        assert!(ids.contains(&("openai".into(), "gpt-realtime-2.1".into())));
        assert!(ids.contains(&("xai".into(), "grok-voice-3.0".into())));
        assert!(ids.contains(&("google".into(), "gemini-4-live".into())));
        assert!(ids.contains(&("amazon-bedrock".into(), "amazon.nova-2-sonic-v1:0".into())));
        assert!(!ids.iter().any(|(_, id)| id == "text-only"));
        assert!(!ids.iter().any(|(_, id)| id == "deprecated-voice"));
        assert!(!ids.iter().any(|(_, id)| id == "gpt-realtime-2"));
        let bedrock = parsed.iter().find(|model| model.provider == "amazon-bedrock").unwrap();
        assert_eq!(bedrock.provider_name, "Amazon Bedrock");
        assert!(!bedrock.supported);
        let openai = parsed.iter().find(|model| model.provider == "openai").unwrap();
        assert!(openai.supported);
        let google = parsed.iter().find(|model| model.provider == "google").unwrap();
        assert!(!google.supported);
    }

    #[test]
    fn provider_model_options_are_grouped_and_unsupported_models_disabled() {
        let models = vec![
            ProviderModel {
                provider: "openai".into(),
                provider_name: "OpenAI".into(),
                id: "gpt-realtime-2.1".into(),
                name: "GPT-Realtime-2.1".into(),
                engine: Some("openai-realtime".into()),
                session_model: "gpt-realtime-2.1".into(),
                supported: true,
            },
            ProviderModel {
                provider: "amazon-bedrock".into(),
                provider_name: "Amazon Bedrock".into(),
                id: "amazon.nova-2-sonic-v1:0".into(),
                name: "Nova 2 Sonic".into(),
                engine: None,
                session_model: "amazon.nova-2-sonic-v1:0".into(),
                supported: false,
            },
        ];
        let options = model_options_with("gpt-realtime-2.1", Some("openai"), &models);
        let provider = options.iter().find(|option| option.id() == "openai:gpt-realtime-2.1").unwrap();
        assert_eq!(provider.group_label(), Some("OpenAI"));
        assert!(!provider.is_disabled());
        let bedrock = options.iter().find(|option| option.id() == "amazon-bedrock:amazon.nova-2-sonic-v1:0").unwrap();
        assert_eq!(bedrock.group_label(), Some("Amazon Bedrock"));
        assert!(bedrock.is_disabled());
        let _ = model_select_with("voice-model", "gpt-realtime-2.1", Some("openai"), &models);
    }
}
