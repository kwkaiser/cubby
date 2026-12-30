use rune_kit::{Select, SelectOption};

pub const DEFAULT_MODEL: &str = "gpt-realtime-2.1";
pub const DEFAULT_VOICE: &str = "alloy";

pub const MODELS: &[&str] = &["gpt-realtime-2.1", "gpt-realtime-2", "gpt-realtime", "gpt-realtime-mini"];
pub const VOICES: &[&str] = &["alloy", "ash", "ballad", "coral", "echo", "sage", "shimmer", "verse", "marin", "cedar"];

pub fn resolve_model(model: &str) -> String {
    let model = model.trim();
    if model.is_empty() { DEFAULT_MODEL.to_owned() } else { model.to_owned() }
}

pub fn resolve_voice(voice: Option<&str>) -> String {
    voice.map(str::trim).filter(|voice| !voice.is_empty()).unwrap_or(DEFAULT_VOICE).to_owned()
}

pub fn model_options(current: &str) -> Vec<SelectOption> {
    let current = current.trim();
    let mut options: Vec<SelectOption> = MODELS.iter().map(|model| SelectOption::new(*model, *model)).collect();
    if !current.is_empty() && !MODELS.contains(&current) {
        options.push(SelectOption::new(current, format!("{current} (custom)")));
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

pub fn model_select(key: &str, current: &str) -> Select {
    let current = resolve_model(current);
    Select::options(key, model_options(&current))
        .label("Realtime model")
        .placeholder("Realtime model")
        .current(Some(current.as_str()))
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
}
