use std::path::PathBuf;

use serde::Deserialize;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    Theme,
    System,
    Dark,
    Light,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Remove {
    #[default]
    Archive,
    Delete,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct AutoTags {
    pub enabled: bool,
    pub model: Option<String>,
    pub threshold: f64,
}

impl Default for AutoTags {
    fn default() -> Self {
        Self { enabled: true, model: None, threshold: 0.5 }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Config {
    pub server: Option<String>,
    pub password: Option<String>,
    pub opencode: String,
    pub directory: Option<String>,
    pub appearance: Appearance,
    pub theme: Option<String>,
    pub sidebar_width: f32,
    pub panel_width: f32,
    pub zoom: f32,
    pub reduced_motion: bool,
    pub disabled_plugins: Vec<String>,
    pub plugins: std::collections::HashMap<String, serde_json::Value>,
    pub leader_timeout: f64,
    pub remove: Remove,
    pub providers: Vec<String>,
    pub detail: String,
    pub timeline: std::collections::HashMap<String, String>,
    pub keys: crate::keymap::Overrides,
    pub auto_tags: AutoTags,
    pub mcp_profile: Option<String>,
    pub default_model: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server: None,
            password: None,
            opencode: "opencode".into(),
            directory: None,
            appearance: Appearance::Theme,
            theme: None,
            sidebar_width: 260.0,
            panel_width: 640.0,
            zoom: 1.0,
            reduced_motion: false,
            disabled_plugins: Vec::new(),
            plugins: Default::default(),
            leader_timeout: 1.5,
            remove: Remove::Archive,
            providers: vec!["openrouter".into(), "amazon-bedrock".into()],
            detail: "compact".into(),
            timeline: Default::default(),
            keys: Default::default(),
            auto_tags: AutoTags::default(),
            mcp_profile: None,
            default_model: None,
        }
    }
}

impl Config {
    pub fn detail_with(&self, preset: Option<usize>) -> session_view::detail::Detail {
        use session_view::detail::{Activity, Category, PRESETS, Placement};
        let base = preset
            .and_then(|i| PRESETS.get(i))
            .or_else(|| PRESETS.iter().find(|(id, _, _)| *id == self.detail))
            .map_or_else(Default::default, |(_, _, d)| *d);
        let mut d = base;
        if preset.is_some() {
            return d;
        }
        for c in Category::ALL {
            let Some(v) = self.timeline.get(c.id()) else { continue };
            let (place, open) = v.split_once('+').map_or((v.as_str(), false), |(a, b)| (a, b == "open"));
            if let Some(placement) = Placement::parse(Some(place)) {
                d.set(c, Activity { placement, expanded: open });
            }
        }
        d
    }
}

pub fn path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CUBBY_CONFIG") {
        return Some(PathBuf::from(p));
    }
    Some(crate::paths::config_dir()?.join("config.toml"))
}

fn parse_error(path: &std::path::Path, text: &str, error: &toml::de::Error) -> String {
    let path = crate::app::short_dir(&path.display().to_string());
    let line = error.span().and_then(|span| text.get(..span.start)).map(|before| before.matches('\n').count() + 1);
    match line {
        Some(line) => format!("{path}, line {line}: {}", error.message()),
        None => format!("{path}: {}", error.message()),
    }
}

pub fn load() -> (Config, Option<String>) {
    let Some(path) = path() else { return (Config::default(), None) };
    match std::fs::read_to_string(&path) {
        Ok(text) => match toml::from_str(&text) {
            Ok(cfg) => (cfg, None),
            Err(e) => (Config::default(), Some(parse_error(&path, &text, &e))),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Config::default(), None),
        Err(e) => (Config::default(), Some(format!("{}: {e}", path.display()))),
    }
}
