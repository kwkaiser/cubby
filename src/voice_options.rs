use std::collections::{HashMap, HashSet};

use opencode_kit::client::{VoiceModels, VoiceTransportType};
use rune_kit::{Select, SelectOption};
use serde_json::Value;

use crate::voice_audio::InputDevice;
use crate::voice_bedrock;
use crate::voice_call::BargeIn;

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

pub fn resolve_voice_for(nova: Option<&voice_bedrock::Model>, voice: Option<&str>) -> String {
    let Some(nova) = nova else { return resolve_voice(voice) };
    let voice = voice.map(str::trim).unwrap_or_default().to_lowercase();
    let offered = nova.voices.iter().any(|(id, _)| *id == voice);
    let foreign = VOICES.contains(&voice.as_str()) || voice_bedrock::known_voice(&voice);
    if voice.is_empty() || !offered && foreign { voice_bedrock::DEFAULT_VOICE.to_owned() } else { voice }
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
                let nova = voice_bedrock::model(Some(provider), id);
                if nova.is_none() && info.is_some_and(|info| !info.available) { continue; }
                let engine = nova.map(voice_bedrock::Model::detail)
                    .or_else(|| info.map(|info| info.engine.trim().to_owned()))
                    .filter(|engine| !engine.is_empty())
                    .or_else(|| item.get("realtime").and_then(|realtime| realtime.get("protocol")).and_then(Value::as_str).map(str::to_owned));
                let is_supported = nova.is_some() || info.is_some_and(|info| info.available && supported(&info.engine, &info.transports));
                let name = item.get("name").and_then(Value::as_str).map(str::trim).filter(|name| !name.is_empty()).unwrap_or(id);
                let session_model = info.filter(|_| nova.is_none()).map(|info| info.model.clone()).unwrap_or_else(|| id.to_owned());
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
            let provider = info.provider.trim();
            if provider.is_empty() { continue; }
            let id = voice_model_id(provider, &info.model);
            let nova = voice_bedrock::model(Some(provider), id);
            if nova.is_none() && !info.available { continue; }
            if id.is_empty() || !seen.insert((provider.to_owned(), id.to_owned())) { continue; }
            let name = info.name.trim();
            out.push(ProviderModel {
                provider: provider.to_owned(),
                provider_name: names.get(provider).cloned().unwrap_or_else(|| provider.to_owned()),
                id: id.to_owned(),
                name: if name.is_empty() { id.to_owned() } else { name.to_owned() },
                engine: nova.map(voice_bedrock::Model::detail).or_else(|| Some(info.engine.trim().to_owned())).filter(|engine| !engine.is_empty()),
                session_model: if nova.is_some() { id.to_owned() } else { info.model.clone() },
                supported: nova.is_some() || supported(&info.engine, &info.transports),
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

fn nova_voice_options(nova: &voice_bedrock::Model, current: &str) -> Vec<SelectOption> {
    let mut options: Vec<SelectOption> = nova.voices.iter().map(|(id, language)| SelectOption::new(*id, *id).detail(*language)).collect();
    if !nova.voices.iter().any(|(id, _)| *id == current) {
        options.push(SelectOption::new(current, format!("{current} (custom)")));
    }
    options
}

pub fn voice_select(key: &str, current: &str, nova: Option<&voice_bedrock::Model>) -> Select {
    let current = resolve_voice_for(nova, Some(current));
    let options = nova.map_or_else(|| voice_options(Some(&current)), |nova| nova_voice_options(nova, &current));
    Select::options(key, options)
        .label("Voice")
        .placeholder("Voice")
        .current(Some(current.as_str()))
}

const ALWAYS: &str = "always";
const OFF: &str = "off";

pub fn barge_in_choice(id: &str) -> BargeIn {
    match id {
        ALWAYS => BargeIn::Always,
        OFF => BargeIn::Off,
        _ => BargeIn::Auto,
    }
}

pub fn barge_in_select(key: &str, current: BargeIn) -> Select {
    let id = match current {
        BargeIn::Auto => AUTOMATIC,
        BargeIn::Always => ALWAYS,
        BargeIn::Off => OFF,
    };
    let options = vec![
        SelectOption::new(AUTOMATIC, "Automatic").detail("Interrupt by speaking; the assistant's echo is ignored"),
        SelectOption::new(ALWAYS, "Always").detail("Microphone stays open; use with headphones"),
        SelectOption::new(OFF, "Off").detail("Microphone is silenced while the assistant speaks"),
    ];
    Select::options(key, options)
        .label("Interruptions")
        .placeholder("Interruptions")
        .current(Some(id))
}

const PROFILE_PREFIX: &str = "profile:";
const AUTOMATIC: &str = "automatic";

pub fn aws_profile_choice(id: &str) -> Option<String> { id.strip_prefix(PROFILE_PREFIX).map(str::to_owned) }

pub fn aws_region_choice(id: &str) -> Option<String> { (id != AUTOMATIC).then(|| id.to_owned()) }

fn aws_profile_options(profiles: &[String], current: Option<&str>) -> Vec<SelectOption> {
    let mut options = vec![SelectOption::new(AUTOMATIC, "Automatic").detail("Environment, then the default AWS profile")];
    options.extend(profiles.iter().map(|name| SelectOption::new(format!("{PROFILE_PREFIX}{name}"), name.clone())));
    if let Some(current) = current && !profiles.iter().any(|name| name == current) {
        options.push(SelectOption::new(format!("{PROFILE_PREFIX}{current}"), format!("{current} (saved)")));
    }
    options
}

fn aws_region_options(current: Option<&str>) -> Vec<SelectOption> {
    let mut options = vec![SelectOption::new(AUTOMATIC, "Automatic").detail("AWS_REGION or the AWS profile's region")];
    options.extend(voice_bedrock::REGIONS.iter().map(|(id, name)| SelectOption::new(*id, *id).detail(*name)));
    if let Some(current) = current && !voice_bedrock::REGIONS.iter().any(|(id, _)| *id == current) {
        options.push(SelectOption::new(current, format!("{current} (saved)")));
    }
    options
}

pub fn aws_profile_select(key: &str, profiles: &[String], current: Option<&str>) -> Select {
    let id = current.map_or_else(|| AUTOMATIC.to_owned(), |name| format!("{PROFILE_PREFIX}{name}"));
    Select::options(key, aws_profile_options(profiles, current))
        .label("AWS profile")
        .placeholder("AWS profile")
        .current(Some(id.as_str()))
}

pub fn aws_region_select(key: &str, current: Option<&str>) -> Select {
    Select::options(key, aws_region_options(current))
        .label("AWS region")
        .placeholder("AWS region")
        .current(Some(current.unwrap_or(AUTOMATIC)))
}

fn microphone_id(selected: Option<&str>) -> Option<&str> {
    selected.filter(|id| !id.trim().is_empty())
}

fn active_microphone<'a>(devices: &[InputDevice], default_id: Option<&'a str>, selected: Option<&'a str>) -> Option<&'a str> {
    selected
        .filter(|id| devices.iter().any(|device| device.id == *id))
        .or(default_id)
}

pub fn microphone_choice(id: &str) -> Option<String> {
    (id != AUTOMATIC).then(|| id.to_owned())
}

pub fn microphone_options(
    devices: &[InputDevice],
    default_id: Option<&str>,
    selected: Option<&str>,
    saved_name: Option<&str>,
) -> Vec<SelectOption> {
    let selected = microphone_id(selected);
    let default_name = default_id
        .and_then(|id| devices.iter().find(|device| device.id == id))
        .map(|device| device.name.as_str());
    let automatic_detail = if selected.is_none() {
        match default_name {
            Some(name) => format!("In use · {name}"),
            None => "In use · No microphone found".to_owned(),
        }
    } else {
        match default_name {
            Some(name) => format!("Follows the system default · {name}"),
            None => "Follows the system default".to_owned(),
        }
    };
    let active = active_microphone(devices, default_id, selected);
    let mut options = vec![SelectOption::new(AUTOMATIC, "System Default").detail(automatic_detail)];
    for device in devices {
        let mut detail = Vec::new();
        if active == Some(device.id.as_str()) {
            detail.push("In use");
        }
        if default_id == Some(device.id.as_str()) {
            detail.push("System default");
        }
        let mut option = SelectOption::new(device.id.clone(), device.name.clone());
        if !detail.is_empty() {
            option = option.detail(detail.join(" · "));
        }
        options.push(option);
    }
    if let Some(selected) = selected.filter(|id| !devices.iter().any(|device| device.id == *id)) {
        let name = saved_name.map(str::trim).filter(|name| !name.is_empty()).unwrap_or(selected);
        let detail = if default_id.is_some() {
            "Unavailable · Using system default"
        } else {
            "Unavailable · No microphone found"
        };
        options.push(SelectOption::new(selected, format!("{name} (unavailable)")).detail(detail));
    }
    options
}

pub fn microphone_status(
    devices: &[InputDevice],
    default_id: Option<&str>,
    selected: Option<&str>,
    saved_name: Option<&str>,
) -> String {
    let selected = microphone_id(selected);
    let name_of = |id: &str| devices.iter().find(|device| device.id == id).map(|device| device.name.as_str());
    let default_name = default_id.and_then(name_of);
    match selected {
        Some(selected) => match name_of(selected) {
            Some(name) => format!("Microphone in use: {name} (selected)"),
            None => {
                let saved = saved_name.map(str::trim).filter(|name| !name.is_empty()).unwrap_or(selected);
                match default_name {
                    Some(default) => format!("Microphone in use: {default} (system default) · {saved} is unavailable"),
                    None => format!("No microphone found · {saved} is unavailable"),
                }
            }
        },
        None => match default_name {
            Some(default) => format!("Microphone in use: {default} (system default)"),
            None => "No microphone found".to_owned(),
        },
    }
}

pub fn microphone_select(
    key: &str,
    devices: &[InputDevice],
    default_id: Option<&str>,
    selected: Option<&str>,
    saved_name: Option<&str>,
) -> Select {
    let selected = microphone_id(selected);
    let current = selected.unwrap_or(AUTOMATIC);
    Select::options(key, microphone_options(devices, default_id, selected, saved_name))
        .label("Microphone")
        .placeholder("Microphone")
        .current(Some(current))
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
        assert!(bedrock.supported);
        assert_eq!(bedrock.engine.as_deref(), Some("bedrock-nova-sonic"));
        assert_eq!(bedrock.session_model, "amazon.nova-2-sonic-v1:0");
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
                engine: Some("bedrock-nova-sonic".into()),
                session_model: "amazon.nova-2-sonic-v1:0".into(),
                supported: true,
            },
            ProviderModel {
                provider: "google".into(),
                provider_name: "Google".into(),
                id: "gemini-4-live".into(),
                name: "Gemini 4 Live".into(),
                engine: Some("gemini-live".into()),
                session_model: "gemini-4-live".into(),
                supported: false,
            },
        ];
        let options = model_options_with("gpt-realtime-2.1", Some("openai"), &models);
        let provider = options.iter().find(|option| option.id() == "openai:gpt-realtime-2.1").unwrap();
        assert_eq!(provider.group_label(), Some("OpenAI"));
        assert!(!provider.is_disabled());
        let bedrock = options.iter().find(|option| option.id() == "amazon-bedrock:amazon.nova-2-sonic-v1:0").unwrap();
        assert_eq!(bedrock.group_label(), Some("Amazon Bedrock"));
        assert_eq!(bedrock.detail_text(), Some("bedrock-nova-sonic"));
        assert!(!bedrock.is_disabled());
        let google = options.iter().find(|option| option.id() == "google:gemini-4-live").unwrap();
        assert_eq!(google.detail_text(), Some("gemini-live · not supported in Cubby yet"));
        assert!(google.is_disabled());
        let _ = model_select_with("voice-model", "gpt-realtime-2.1", Some("openai"), &models);
    }

    #[test]
    fn bedrock_models_are_enabled_without_an_opencode_voice_engine() {
        let audio = json!({"tools": true, "input": ["audio/lpcm"], "output": ["audio/lpcm"]});
        let models = json!([
            {"providerID": "amazon-bedrock", "id": "amazon.nova-sonic-v1:0", "name": "Nova Sonic", "capabilities": audio},
            {"providerID": "amazon-bedrock", "id": "amazon.nova-2-5-sonic", "name": "Nova 2.5 Sonic", "capabilities": audio},
            {"providerID": "amazon-bedrock", "id": "amazon.nova-9-sonic", "name": "Nova 9 Sonic", "capabilities": audio},
        ]);
        let voice = VoiceModels {
            models: vec![voice_model("amazon-bedrock/amazon.nova-2-5-sonic", "Nova 2.5 Sonic", "", "amazon-bedrock", false)],
            default: None,
        };
        let parsed = parse_provider_models(Some(&voice), Some(&models), None);
        let find = |id: &str| parsed.iter().find(|model| model.id == id).unwrap();
        assert_eq!(parsed.len(), 3);
        assert!(find("amazon.nova-2-5-sonic").supported);
        assert_eq!(find("amazon.nova-2-5-sonic").session_model, "amazon.nova-2-5-sonic");
        assert!(find("amazon.nova-sonic-v1:0").supported);
        assert_eq!(find("amazon.nova-sonic-v1:0").engine.as_deref(), Some("bedrock-nova-sonic · retired by AWS"));
        assert!(!find("amazon.nova-9-sonic").supported);
    }

    #[test]
    fn bedrock_voices_replace_voices_the_model_lacks() {
        let nova = voice_bedrock::model(Some("amazon-bedrock"), "amazon.nova-2-sonic-v1:0");
        let first = voice_bedrock::model(Some("amazon-bedrock"), "amazon.nova-sonic-v1:0");
        assert_eq!(resolve_voice_for(nova, None), "tiffany");
        assert_eq!(resolve_voice_for(nova, Some("alloy")), "tiffany");
        assert_eq!(resolve_voice_for(nova, Some("greta")), "tiffany");
        assert_eq!(resolve_voice_for(first, Some("greta")), "greta");
        assert_eq!(resolve_voice_for(nova, Some(" Matthew ")), "matthew");
        assert_eq!(resolve_voice_for(nova, Some("future-voice")), "future-voice");
        assert_eq!(resolve_voice_for(None, Some("leo")), "leo");
        let options = nova_voice_options(nova.unwrap(), "future-voice");
        assert!(options.iter().any(|option| option.id() == "olivia" && option.detail_text() == Some("English (Australia)")));
        assert!(!options.iter().any(|option| option.id() == "alloy"));
        assert_eq!(options.last().unwrap().label(), "future-voice (custom)");
    }

    #[test]
    fn microphone_options_mark_active_and_fall_back_when_unavailable() {
        let devices = vec![
            InputDevice { id: "builtin".into(), name: "MacBook Pro Microphone".into() },
            InputDevice { id: "airpods".into(), name: "AirPods Pro".into() },
        ];
        let options = microphone_options(&devices, Some("builtin"), None, None);
        assert_eq!(options[0].id(), AUTOMATIC);
        assert_eq!(options[0].detail_text(), Some("In use · MacBook Pro Microphone"));
        let builtin = options.iter().find(|option| option.id() == "builtin").unwrap();
        assert_eq!(builtin.detail_text(), Some("In use · System default"));
        let airpods = options.iter().find(|option| option.id() == "airpods").unwrap();
        assert_eq!(airpods.detail_text(), None);
        assert_eq!(microphone_choice(AUTOMATIC), None);
        assert_eq!(microphone_choice("airpods").as_deref(), Some("airpods"));

        let options = microphone_options(&devices, Some("builtin"), Some("airpods"), Some("AirPods Pro"));
        let automatic = &options[0];
        assert_eq!(automatic.detail_text(), Some("Follows the system default · MacBook Pro Microphone"));
        let airpods = options.iter().find(|option| option.id() == "airpods").unwrap();
        assert_eq!(airpods.detail_text(), Some("In use"));
        let builtin = options.iter().find(|option| option.id() == "builtin").unwrap();
        assert_eq!(builtin.detail_text(), Some("System default"));

        let gone = microphone_options(&devices, Some("builtin"), Some("bluetooth"), Some("Buds"));
        let missing = gone.last().unwrap();
        assert_eq!(missing.id(), "bluetooth");
        assert_eq!(missing.label(), "Buds (unavailable)");
        assert_eq!(missing.detail_text(), Some("Unavailable · Using system default"));
        assert_eq!(
            microphone_status(&devices, Some("builtin"), Some("airpods"), Some("AirPods Pro")),
            "Microphone in use: AirPods Pro (selected)"
        );
        assert_eq!(
            microphone_status(&devices, Some("builtin"), Some("bluetooth"), Some("Buds")),
            "Microphone in use: MacBook Pro Microphone (system default) · Buds is unavailable"
        );
        assert_eq!(
            microphone_status(&devices, Some("builtin"), None, None),
            "Microphone in use: MacBook Pro Microphone (system default)"
        );
        assert_eq!(microphone_status(&[], None, None, None), "No microphone found");
        let _ = microphone_select("voice-microphone", &devices, Some("builtin"), Some("airpods"), Some("AirPods Pro"));
    }

    #[test]
    fn aws_choices_keep_saved_values_and_map_back() {
        let profiles = vec!["default".to_owned(), "automatic".to_owned()];
        let options = aws_profile_options(&profiles, Some("gone"));
        let ids: Vec<_> = options.iter().map(SelectOption::id).collect();
        assert_eq!(ids, ["automatic", "profile:default", "profile:automatic", "profile:gone"]);
        assert_eq!(aws_profile_choice("automatic"), None);
        assert_eq!(aws_profile_choice("profile:automatic").as_deref(), Some("automatic"));
        assert_eq!(aws_region_options(Some("us-west-2")).len(), voice_bedrock::REGIONS.len() + 1);
        assert_eq!(aws_region_options(Some("us-gov-west-1")).last().unwrap().id(), "us-gov-west-1");
        assert_eq!(aws_region_choice("automatic"), None);
        assert_eq!(aws_region_choice("us-west-2").as_deref(), Some("us-west-2"));
    }
}
