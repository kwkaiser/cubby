use std::path::{Path, PathBuf};
use std::time::SystemTime;

use opencode_ui::themes::ThemeEntry;
use serde_json::{Map, Value};

pub const DEFAULT: &str = "stylix";

#[derive(serde::Deserialize)]
struct ThemeFile {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    light: opencode_plugin_spec::ThemeVariant,
    dark: opencode_plugin_spec::ThemeVariant,
}

#[derive(Default)]
pub struct Themes {
    stamp: Vec<(PathBuf, Option<SystemTime>)>,
    next_scan: f64,
    ids: Vec<String>,
    pub polarity: Option<bool>,
}

fn stylix_palette() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("stylix").join("palette.json"))
}

fn stylix_dark() -> Option<bool> {
    let raw = std::fs::read_to_string(stylix_palette()?).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let hex = v.get("base00")?.as_str()?.trim_start_matches('#');
    let c = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok().map(|x| x as f32 / 255.0);
    let luma = 0.2126 * c(0)? + 0.7152 * c(2)? + 0.0722 * c(4)?;
    Some(luma < 0.5)
}

pub fn user_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("OPENCODE_CONFIG_DIR") {
        return Some(PathBuf::from(dir).join("themes"));
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("opencode").join("themes"))
}

fn dirs(project: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = user_dir().into_iter().collect();
    out.push(Path::new(project).join(".opencode").join("themes"));
    out
}

fn files(dirs: &[PathBuf]) -> Vec<(PathBuf, Option<SystemTime>)> {
    let mut out = Vec::new();
    for dir in dirs {
        let Ok(read) = std::fs::read_dir(dir) else { continue };
        let mut paths: Vec<PathBuf> = read
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("json")))
            .collect();
        paths.sort();
        out.extend(paths.into_iter().map(|p| {
            let modified = std::fs::metadata(&p).and_then(|m| m.modified()).ok();
            (p, modified)
        }));
    }
    out
}

fn has_data(v: &opencode_plugin_spec::ThemeVariant) -> bool {
    v.seeds.is_some()
        || v.palette.is_some()
        || v.overrides.as_ref().is_some_and(|m| !m.is_empty())
        || v.v2_overrides.as_ref().is_some_and(|m| !m.is_empty())
}

type Parsed = (String, String, [Map<String, Value>; 2]);

fn parse(path: &Path) -> Option<Parsed> {
    let raw = std::fs::read_to_string(path).ok()?;
    let doc: ThemeFile = serde_json::from_str(&raw).ok()?;
    if !has_data(&doc.light) && !has_data(&doc.dark) {
        return None;
    }
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    let id = doc.id.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(stem).to_owned();
    if id.is_empty() || id.contains(':') || id == opencode_ui::themes::CONTRAST {
        return None;
    }
    let name = doc.name.as_deref().map(str::trim).filter(|s| !s.is_empty()).map_or_else(|| id.clone(), str::to_owned);
    let light = opencode_plugin_runtime::theme::resolve_theme_variant(&doc.light, false);
    let dark = opencode_plugin_runtime::theme::resolve_theme_variant(&doc.dark, true);
    Some((id, name, [light, dark]))
}

impl Themes {
    pub fn poll(&mut self, project: &str, wanted: Option<&str>, now: f64) -> bool {
        if now < self.next_scan && !self.stamp.is_empty() {
            return false;
        }
        self.next_scan = now + 2.0;
        let dirs = dirs(project);
        let mut stamp = files(&dirs);
        if let Some(p) = stylix_palette() {
            let modified = std::fs::metadata(&p).and_then(|m| m.modified()).ok();
            stamp.push((p, modified));
        }
        if stamp == self.stamp && !self.ids.is_empty() {
            return false;
        }
        let mut merged: std::collections::BTreeMap<String, (String, [Map<String, Value>; 2])> = Default::default();
        for (path, _) in &stamp {
            if let Some((id, name, tokens)) = parse(path) {
                merged.insert(id, (name, tokens));
            }
        }
        self.stamp = stamp;
        self.ids = merged.keys().cloned().collect();
        let entries: Vec<ThemeEntry> = merged.into_iter().map(|(id, (name, t))| (id, name, t)).collect();
        let changed = opencode_ui::themes::sync_custom_themes(entries);
        let id = match wanted {
            Some(id) => id,
            None if self.ids.iter().any(|i| i == DEFAULT) => DEFAULT,
            None => {
                self.polarity = None;
                return changed;
            }
        };
        self.polarity = if id == DEFAULT { stylix_dark() } else { None };
        opencode_ui::themes::set_active(id);
        true
    }
}
