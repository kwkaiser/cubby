mod config;
mod dotenv;
mod focus;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use opencode_kit::client::Server;
use opencode_kit::integration::with_location_query;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::app::App;
use crate::toasts::{MCP_FILE, MCP_SERVER};
use config::{Configs, load_focus, profile_names};
pub use focus::focus_directory;

const PROFILE_SETTLE: f64 = 2.0;

struct Reply {
    dir: String,
    old: Configs,
    target: Configs,
    error: Option<String>,
}

enum Op {
    Put { name: String, config: Value },
    Delete(String),
}

#[derive(Default, Serialize, Deserialize)]
struct Overrides {
    #[serde(default)]
    disabled: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
}

pub struct State {
    applied: HashMap<String, Configs>,
    in_flight: HashSet<String>,
    active: Option<String>,
    live: bool,
    next_scan: f64,
    disabled: BTreeSet<String>,
    discovered: HashSet<String>,
    local: BTreeSet<String>,
    profile: Option<String>,
    profile_due: Option<f64>,
    profiles: Vec<String>,
    global: Option<PathBuf>,
    replies: (Sender<Reply>, Receiver<Reply>),
}

impl Default for State {
    fn default() -> Self {
        Self {
            applied: HashMap::new(),
            in_flight: HashSet::new(),
            active: None,
            live: false,
            next_scan: 0.0,
            disabled: BTreeSet::new(),
            discovered: HashSet::new(),
            local: BTreeSet::new(),
            profile: None,
            profile_due: None,
            profiles: Vec::new(),
            global: None,
            replies: channel(),
        }
    }
}

impl State {
    pub fn load() -> Self {
        let mut state = Self { global: global_path(), ..Self::default() };
        if let Some(path) = state_path() {
            state.load_from(&path);
        }
        state.refresh_profiles();
        state
    }

    fn load_from(&mut self, path: &Path) {
        if let Ok(text) = fs::read_to_string(path)
            && let Ok(file) = toml::from_str::<Overrides>(&text)
        {
            self.disabled = file.disabled.into_iter().collect();
            self.profile = file.profile;
        }
    }

    pub fn save(&self) {
        if let Some(path) = state_path() {
            self.save_to(&path);
        }
    }

    fn save_to(&self, path: &Path) {
        let file = Overrides {
            disabled: self.disabled.iter().cloned().collect(),
            profile: self.profile.clone(),
        };
        let Ok(body) = toml::to_string_pretty(&file) else { return };
        let _ = crate::paths::write_private(path, &body);
    }

    fn set_disabled(&mut self, name: &str, disabled: bool) {
        let changed = if disabled { self.disabled.insert(name.to_owned()) } else { self.disabled.remove(name) };
        if changed {
            self.save();
        }
    }

    fn refresh_profiles(&mut self) -> bool {
        let names = match self.global.as_deref() {
            Some(path) => match profile_names(path) {
                Ok(names) => names,
                Err(_) => return false,
            },
            None => Vec::new(),
        };
        if names == self.profiles {
            return false;
        }
        self.profiles = names;
        true
    }

    pub fn profiles(&self) -> &[String] {
        &self.profiles
    }

    pub fn is_local(&self, name: &str) -> bool {
        self.local.contains(name)
    }

    pub fn discovering(&self, dir: &str) -> bool {
        self.live && (self.profile_due.is_some() || self.in_flight.contains(dir) || !self.discovered.contains(dir))
    }

    pub fn settling(&self) -> bool {
        self.profile_due.is_some()
    }

    pub fn active_profile(&self, declared: Option<&str>) -> Option<String> {
        if self.profiles.is_empty() {
            return None;
        }
        self.profile
            .as_deref()
            .filter(|name| self.profiles.iter().any(|p| p == name))
            .or_else(|| declared.filter(|name| self.profiles.iter().any(|p| p == name)))
            .map(str::to_owned)
            .or_else(|| self.profiles.first().cloned())
    }

    pub fn select_profile(&mut self, name: &str, now: f64) -> bool {
        if !self.profiles.iter().any(|p| p == name) {
            return false;
        }
        if self.profile.as_deref() == Some(name) {
            return true;
        }
        self.profile = Some(name.to_owned());
        self.profile_due = Some(now + PROFILE_SETTLE);
        self.next_scan = 0.0;
        true
    }

    #[cfg(test)]
    pub fn set_profiles(&mut self, profiles: Vec<String>) {
        self.profiles = profiles;
    }

    #[cfg(test)]
    pub fn set_local(&mut self, names: impl IntoIterator<Item = String>) {
        self.local = names.into_iter().collect();
    }
}

fn state_path() -> Option<PathBuf> {
    Some(crate::paths::state_dir()?.join("mcp.toml"))
}

fn global_path() -> Option<PathBuf> {
    Some(crate::paths::config_dir()?.join("mcp.json"))
}

fn override_from_reply(reply: &opencode_feature_mcp::McpReply) -> Option<(String, bool)> {
    use opencode_feature_mcp::{McpReply, ToggleOutcome};
    let McpReply::ToggleSettled { toggle, outcome: ToggleOutcome::Listed { list, .. } } = reply else { return None };
    if toggle.sign_out {
        return None;
    }
    let server = list.iter().find(|s| s.name == toggle.name)?;
    let disabled = matches!(server.status, opencode_kit::integration::McpStatus::Disabled);
    Some((toggle.name.clone(), disabled))
}

pub fn observe_reply(s: &mut App, reply: &opencode_feature_mcp::McpReply) {
    if let Some((name, disabled)) = override_from_reply(reply) {
        s.mcp_json.set_disabled(&name, disabled);
    }
}

fn apply_overrides(configs: &mut Configs, disabled: &BTreeSet<String>) {
    for (name, config) in configs.iter_mut() {
        if disabled.contains(name)
            && let Some(obj) = config.as_object_mut()
        {
            obj.insert("disabled".into(), json!(true));
        }
    }
}

fn reset(state: &mut State) {
    state.applied.clear();
    state.in_flight.clear();
    state.active = None;
    state.live = false;
    state.discovered.clear();
    state.local.clear();
    state.next_scan = 0.0;
}

pub fn invalidate(s: &mut App) {
    reset(&mut s.mcp_json);
}

pub fn location_shutdown(s: &mut App, dir: &str) {
    s.mcp_json.applied.remove(dir);
    s.mcp_json.discovered.remove(dir);
    if s.mcp_json.active.as_deref() == Some(dir) {
        s.mcp_json.active = None;
        s.mcp_json.next_scan = 0.0;
    }
}

pub fn poll(s: &mut App) -> bool {
    let mut changed = false;
    while let Ok(reply) = s.mcp_json.replies.1.try_recv() {
        let Reply { dir, old, target, error } = reply;
        s.mcp_json.in_flight.remove(&dir);
        if let Some(error) = error {
            if s.mcp_json.applied.get(&dir) == Some(&target) {
                s.mcp_json.applied.insert(dir.clone(), old);
            }
            s.mcp_json.next_scan = s.mcp_json.next_scan.max(s.clock + 2.0);
            s.hold(MCP_SERVER, "Couldn't set up an MCP server", error);
            changed = true;
        } else {
            s.mcp_json.next_scan = 0.0;
            changed |= s.release(MCP_SERVER);
            crate::mcp::resync(s, &dir);
        }
    }

    let Some(server) = s.server().filter(Server::is_local) else {
        if s.mcp_json.live {
            reset(&mut s.mcp_json);
            changed |= s.release(MCP_SERVER) | s.release(MCP_FILE);
        }
        return changed;
    };
    if !s.mcp_json.live {
        reset(&mut s.mcp_json);
        s.mcp_json.live = true;
    }

    if s.mcp_json.refresh_profiles() {
        changed = true;
    }

    let dir = s.active_directory();
    if dir.is_empty() {
        return changed;
    }
    if let Some(due) = s.mcp_json.profile_due {
        if s.mcp_modal_open() && s.clock < due {
            return changed;
        }
        s.mcp_json.profile_due = None;
        s.mcp_json.next_scan = 0.0;
    }
    let switched = s.mcp_json.active.as_deref() != Some(dir.as_str());
    if !switched && s.clock < s.mcp_json.next_scan {
        return changed;
    }
    s.mcp_json.active = Some(dir.clone());
    s.mcp_json.next_scan = s.clock + 1.0;
    if s.mcp_json.in_flight.contains(&dir) {
        return changed;
    }

    let profile = s.mcp_json.active_profile(s.cfg.mcp_profile.as_deref());
    let focus = focus_directory(s, &dir);
    s.mcp_json.discovered.insert(dir.clone());
    let loaded = match load_focus(&focus, s.mcp_json.global.as_deref(), profile.as_deref()) {
        Ok(loaded) => loaded,
        Err(e) => return s.hold(MCP_FILE, "Couldn't read the MCP config", e) || changed,
    };
    s.mcp_json.local = loaded.local;
    let mut target = loaded.configs;
    changed |= s.release(MCP_FILE);
    apply_overrides(&mut target, &s.mcp_json.disabled);
    let old = s.mcp_json.applied.get(&dir).cloned().unwrap_or_default();
    if old == target {
        return s.release(MCP_SERVER) || changed;
    }
    let ops = diff(&old, &target);
    s.mcp_json.applied.insert(dir.clone(), target.clone());
    if ops.is_empty() {
        return changed;
    }
    s.mcp_json.in_flight.insert(dir.clone());
    push(s, server, dir, old, target, ops);
    changed
}

fn push(s: &App, server: Server, dir: String, old: Configs, target: Configs, ops: Vec<Op>) {
    let replies = s.mcp_json.replies.0.clone();
    let waker = s.waker.clone();
    let _ = opencode_kit::async_task::spawn_async("cubby-mcp-json", async move {
        let mut error = None;
        for op in ops {
            match op {
                Op::Delete(name) => {
                    let path = mcp_path(&name, &dir);
                    let _ = server.call_within("DELETE", &path, None, Duration::from_secs(15)).await;
                }
                Op::Put { name, config } => {
                    let path = mcp_path(&name, &dir);
                    let body = json!({ "config": config });
                    if let Err(e) = server.call_within("PUT", &path, Some(body), Duration::from_secs(30)).await {
                        error = Some(format!("{name}: {e}"));
                        break;
                    }
                }
            }
        }
        let _ = replies.send(Reply { dir, old, target, error });
        if let Some(w) = waker {
            w();
        }
    });
}

fn mcp_path(name: &str, dir: &str) -> String {
    let path = format!("/api/experimental/mcp/{}", encode_component(name));
    with_location_query(&path, Some(dir))
}

fn encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn diff(old: &Configs, target: &Configs) -> Vec<Op> {
    let mut ops = Vec::new();
    for name in old.keys() {
        if !target.contains_key(name) {
            ops.push(Op::Delete(name.clone()));
        }
    }
    for (name, config) in target {
        if old.get(name) != Some(config) {
            ops.push(Op::Put { name: name.clone(), config: config.clone() });
        }
    }
    ops
}

#[cfg(test)]
mod tests;
