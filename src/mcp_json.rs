use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use opencode_kit::integration::with_location_query;
use opencode_kit::model::{Message, NoticeKind, Part, ToolPart, ToolStatus};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::app::App;

type Env = BTreeMap<String, String>;
type Configs = BTreeMap<String, Value>;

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
    last_error: Option<String>,
    disabled: BTreeSet<String>,
    profile: Option<String>,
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
            last_error: None,
            disabled: BTreeSet::new(),
            profile: None,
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
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(path, body);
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

    pub fn select_profile(&mut self, name: &str) -> bool {
        if !self.profiles.iter().any(|p| p == name) {
            return false;
        }
        if self.profile.as_deref() == Some(name) {
            return true;
        }
        self.profile = Some(name.to_owned());
        self.next_scan = 0.0;
        true
    }

    #[cfg(test)]
    pub fn set_profiles(&mut self, profiles: Vec<String>) {
        self.profiles = profiles;
    }
}

fn state_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("cubby/mcp.toml"))
}

fn global_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("cubby/mcp.json"))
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
    state.next_scan = 0.0;
}

pub fn invalidate(s: &mut App) {
    reset(&mut s.mcp_json);
}

pub fn location_shutdown(s: &mut App, dir: &str) {
    s.mcp_json.applied.remove(dir);
    if s.mcp_json.active.as_deref() == Some(dir) {
        s.mcp_json.active = None;
        s.mcp_json.next_scan = 0.0;
    }
}

fn active_directory(s: &App) -> String {
    s.active.as_deref().and_then(|id| s.session_dir(id)).unwrap_or_else(|| s.directory.clone())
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
            if s.mcp_json.last_error.as_deref() != Some(error.as_str()) {
                s.status = Some(format!("MCP .mcp.json: {error}"));
                s.mcp_json.last_error = Some(error);
                changed = true;
            }
        } else {
            s.mcp_json.next_scan = 0.0;
            crate::mcp::resync(s, &dir);
        }
    }

    let link = s.link().map(|l| (l.server.clone(), l.server.is_local()));
    let Some((server, local)) = link else {
        if s.mcp_json.live {
            reset(&mut s.mcp_json);
        }
        return changed;
    };
    if !local {
        if s.mcp_json.live {
            reset(&mut s.mcp_json);
        }
        return changed;
    }
    if !s.mcp_json.live {
        reset(&mut s.mcp_json);
        s.mcp_json.live = true;
    }

    if s.mcp_json.refresh_profiles() {
        changed = true;
    }

    let dir = active_directory(s);
    if dir.is_empty() {
        return changed;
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
    let mut target = match load_focus(&focus, s.mcp_json.global.as_deref(), profile.as_deref()) {
        Ok(target) => target,
        Err(error) => {
            if s.mcp_json.last_error.as_deref() != Some(error.as_str()) {
                s.status = Some(format!("MCP: {error}"));
                s.mcp_json.last_error = Some(error);
                changed = true;
            }
            return changed;
        }
    };
    apply_overrides(&mut target, &s.mcp_json.disabled);
    s.mcp_json.last_error = None;
    let old = s.mcp_json.applied.get(&dir).cloned().unwrap_or_default();
    if old == target {
        return changed;
    }
    let ops = diff(&old, &target);
    s.mcp_json.applied.insert(dir.clone(), target.clone());
    if ops.is_empty() {
        return changed;
    }
    s.mcp_json.in_flight.insert(dir.clone());
    let replies = s.mcp_json.replies.0.clone();
    let waker = s.waker.clone();
    let job_dir = dir.clone();
    let job_old = old;
    let job_target = target;
    let _ = opencode_kit::async_task::spawn_async("cubby-mcp-json", async move {
        let mut error = None;
        for op in ops {
            match op {
                Op::Delete(name) => {
                    let path = mcp_path(&name, &job_dir);
                    let _ = server.call_within("DELETE", &path, None, Duration::from_secs(15)).await;
                }
                Op::Put { name, config } => {
                    let path = mcp_path(&name, &job_dir);
                    let body = json!({ "config": config });
                    if let Err(e) = server.call_within("PUT", &path, Some(body), Duration::from_secs(30)).await {
                        error = Some(format!("{name}: {e}"));
                        break;
                    }
                }
            }
        }
        let _ = replies.send(Reply { dir: job_dir, old: job_old, target: job_target, error });
        if let Some(w) = waker {
            w();
        }
    });
    changed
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

fn focus_directory(s: &App, location: &str) -> String {
    let Some(session) = s.active.as_deref() else { return location.to_owned() };
    let Some(transcript) = s.transcripts.get(session) else { return location.to_owned() };
    for message in transcript.messages.iter().rev() {
        match message {
            Message::Notice(notice) if matches!(notice.kind, NoticeKind::Moved { .. }) => break,
            Message::Assistant(assistant) => {
                if let Some(focus) = focus_in_parts(&assistant.parts, location) {
                    return focus;
                }
            }
            Message::Note { step, .. } => {
                if let Some(focus) = focus_in_parts(&step.parts, location) {
                    return focus;
                }
            }
            _ => {}
        }
    }
    location.to_owned()
}

fn focus_in_parts(parts: &[Part], location: &str) -> Option<String> {
    for part in parts.iter().rev() {
        let Part::Tool(tool) = part else { continue };
        if matches!(tool.status, ToolStatus::Error) {
            continue;
        }
        if let Some(focus) = focus_from_tool(tool, location) {
            return Some(focus);
        }
    }
    None
}

fn focus_from_tool(tool: &ToolPart, location: &str) -> Option<String> {
    let name = tool.name.as_str();
    let input = tool.payload.input();
    if name == "cd" {
        return match input.get("path") {
            Some(Value::Null) => Some(location.to_owned()),
            Some(Value::String(path)) => focus_from_dir(location, path),
            _ => None,
        };
    }
    if name == "shell" {
        let workdir = input.get("workdir").and_then(Value::as_str)?.trim();
        if workdir.is_empty() {
            return None;
        }
        return focus_from_dir(location, workdir);
    }
    let (field, is_dir) = match name {
        "read" | "edit" | "write" | "patch" => ("path", false),
        "glob" | "grep" | "list" => ("path", true),
        _ => return None,
    };
    let raw = input.get(field).and_then(Value::as_str)?.trim();
    if raw.is_empty() {
        return None;
    }
    let path = resolve_path(location, raw);
    let start = if is_dir { path } else { path.parent().map(Path::to_path_buf).unwrap_or(path) };
    normalize_focus(&start)
}

fn focus_from_dir(location: &str, raw: &str) -> Option<String> {
    let path = resolve_path(location, raw);
    if let Some(root) = normalize_focus(&path) {
        return Some(root);
    }
    same_path(&path, Path::new(location)).then(|| location.to_owned())
}

fn resolve_path(base: &str, raw: &str) -> PathBuf {
    let raw = raw.trim();
    let raw = raw.strip_prefix("local:").unwrap_or(raw);
    let path = if raw == "~" {
        std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(raw))
    } else if let Some(rest) = raw.strip_prefix("~/") {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join(rest)).unwrap_or_else(|| PathBuf::from(raw))
    } else {
        let path = PathBuf::from(raw);
        if path.is_absolute() { path } else { Path::new(base).join(path) }
    };
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            other => clean.push(other.as_os_str()),
        }
    }
    clean
}

fn normalize_focus(path: &Path) -> Option<String> {
    let mut current = Some(path);
    while let Some(dir) = current {
        if dir.join(".git").exists() || dir.join(".tmt").is_file() || dir.join(".mcp.json").is_file() {
            return Some(dir.to_string_lossy().into_owned());
        }
        current = dir.parent();
    }
    None
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || fs::canonicalize(a).ok().is_some_and(|a| fs::canonicalize(b).ok().is_some_and(|b| a == b))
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

fn load_focus(dir: &str, global: Option<&Path>, profile: Option<&str>) -> Result<Configs, String> {
    let base = std::env::vars().collect();
    load_focus_with_env(dir, &base, global, profile)
}

fn load_focus_with_env(dir: &str, base: &Env, global: Option<&Path>, profile: Option<&str>) -> Result<Configs, String> {
    let root = Path::new(dir);
    if !root.is_dir() {
        return Ok(Configs::new());
    }
    let mut chain = Vec::new();
    let mut current = Some(root.to_path_buf());
    while let Some(path) = current {
        chain.push(path.clone());
        current = path.parent().map(Path::to_path_buf);
    }
    chain.reverse();
    let mut env = base.clone();
    let mut file_env = Env::new();
    let mut repo = Configs::new();
    for dir in chain {
        for name in [".env", ".env.mcp"] {
            if let Ok(text) = fs::read_to_string(dir.join(name)) {
                for (key, value) in parse_dotenv(&text, &mut env) {
                    file_env.insert(key, value);
                }
            }
        }
        if dir.join(".mcp.json").is_file() {
            let entries = parse_mcp_file(&dir.join(".mcp.json"), &dir, &env, &file_env)?;
            repo.extend(entries);
        }
    }
    let mut configs = match global {
        Some(path) if path.is_file() => parse_global_file(path, root, &env, &file_env, profile)?,
        _ => Configs::new(),
    };
    configs.extend(repo);
    Ok(configs)
}

fn profile_names(path: &Path) -> Result<Vec<String>, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let root: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let Some(profiles) = root.get("profiles") else { return Ok(Vec::new()) };
    if profiles.is_null() {
        return Ok(Vec::new());
    }
    let profiles = profiles.as_object().ok_or_else(|| format!("{}: profiles must be an object", path.display()))?;
    Ok(profiles.keys().cloned().collect())
}

fn parse_servers(
    servers: &Map<String, Value>,
    path: &Path,
    dir: &Path,
    env: &Env,
    file_env: &Env,
    out: &mut Configs,
) -> Result<(), String> {
    for (name, raw) in servers {
        if name.is_empty() {
            continue;
        }
        let config = convert_server(raw, env, file_env, dir).map_err(|e| format!("{}: {name}: {e}", path.display()))?;
        if let Some(config) = config {
            out.insert(name.clone(), config);
        }
    }
    Ok(())
}

fn parse_global_file(path: &Path, dir: &Path, env: &Env, file_env: &Env, profile: Option<&str>) -> Result<Configs, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let root: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let obj = root.as_object().ok_or_else(|| format!("{}: expected an object", path.display()))?;
    let mut out = Configs::new();
    if let Some(servers) = obj.get("mcpServers") {
        let servers = servers.as_object().ok_or_else(|| format!("{}: mcpServers must be an object", path.display()))?;
        parse_servers(servers, path, dir, env, file_env, &mut out)?;
    }
    if let Some(profiles) = obj.get("profiles") {
        let profiles = profiles.as_object().ok_or_else(|| format!("{}: profiles must be an object", path.display()))?;
        if let Some(name) = profile {
            let entry = profiles
                .get(name)
                .ok_or_else(|| format!("{}: unknown MCP profile {name}", path.display()))?;
            let servers = entry
                .get("mcpServers")
                .and_then(Value::as_object)
                .ok_or_else(|| format!("{}: profile {name} is missing mcpServers", path.display()))?;
            parse_servers(servers, path, dir, env, file_env, &mut out)?;
        }
    }
    Ok(out)
}

fn parse_mcp_file(path: &Path, dir: &Path, env: &Env, file_env: &Env) -> Result<Configs, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let root: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let servers = root
        .get("mcpServers")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{}: missing mcpServers", path.display()))?;
    let mut out = Configs::new();
    parse_servers(servers, path, dir, env, file_env, &mut out)?;
    Ok(out)
}

fn convert_server(raw: &Value, env: &Env, file_env: &Env, dir: &Path) -> Result<Option<Value>, String> {
    let obj = raw.as_object().ok_or("server config must be an object")?;
    let mut cfg = Map::new();
    if let Some(url) = obj.get("url").and_then(Value::as_str) {
        cfg.insert("type".into(), json!("remote"));
        cfg.insert("url".into(), json!(expand(url, env)));
        if let Some(headers) = obj.get("headers") {
            let headers = headers.as_object().ok_or("headers must be an object")?;
            let mut out = Map::new();
            for (key, value) in headers {
                let value = value.as_str().ok_or("header values must be strings")?;
                out.insert(key.clone(), json!(expand(value, env)));
            }
            cfg.insert("headers".into(), Value::Object(out));
        }
        if let Some(oauth) = convert_oauth(obj.get("oauth"), env)? {
            cfg.insert("oauth".into(), oauth);
        }
    } else {
        let command = obj.get("command").and_then(Value::as_str).ok_or("missing command or url")?;
        let mut parts = vec![json!(expand(command, env))];
        if let Some(args) = obj.get("args") {
            let args = args.as_array().ok_or("args must be an array")?;
            for arg in args {
                let arg = arg.as_str().ok_or("args must contain strings")?;
                parts.push(json!(expand(arg, env)));
            }
        }
        cfg.insert("type".into(), json!("local"));
        cfg.insert("command".into(), Value::Array(parts));
        let cwd = obj.get("cwd").and_then(Value::as_str).map(|s| expand(s, env)).unwrap_or_default();
        let cwd = if cwd.is_empty() {
            dir.to_path_buf()
        } else {
            let path = PathBuf::from(&cwd);
            if path.is_absolute() { path } else { dir.join(path) }
        };
        cfg.insert("cwd".into(), json!(cwd.to_string_lossy()));
        let mut environment = Map::new();
        for (key, value) in file_env {
            environment.insert(key.clone(), json!(value));
        }
        if let Some(extra) = obj.get("env") {
            let extra = extra.as_object().ok_or("env must be an object")?;
            for (key, value) in extra {
                let value = value.as_str().ok_or("env values must be strings")?;
                environment.insert(key.clone(), json!(expand(value, env)));
            }
        }
        if !environment.is_empty() {
            cfg.insert("environment".into(), Value::Object(environment));
        }
    }
    if let Some(disabled) = obj.get("disabled").and_then(Value::as_bool) {
        cfg.insert("disabled".into(), json!(disabled));
    }
    Ok(Some(Value::Object(cfg)))
}

fn convert_oauth(raw: Option<&Value>, env: &Env) -> Result<Option<Value>, String> {
    let Some(raw) = raw else { return Ok(None) };
    if let Some(false) = raw.as_bool() {
        return Ok(Some(json!(false)));
    }
    let obj = raw.as_object().ok_or("oauth must be an object or false")?;
    let mut out = Map::new();
    for (input, output) in [
        ("clientId", "client_id"),
        ("client_id", "client_id"),
        ("clientSecret", "client_secret"),
        ("client_secret", "client_secret"),
        ("scope", "scope"),
        ("redirectUri", "redirect_uri"),
        ("redirect_uri", "redirect_uri"),
        ("authServerMetadataUrl", "auth_server_metadata_url"),
        ("auth_server_metadata_url", "auth_server_metadata_url"),
    ] {
        if let Some(value) = obj.get(input) {
            let value = value.as_str().ok_or_else(|| format!("oauth {input} must be a string"))?;
            out.entry(output.to_owned()).or_insert_with(|| json!(expand(value, env)));
        }
    }
    for input in ["callbackPort", "callback_port"] {
        if let Some(value) = obj.get(input) {
            let port = match value {
                Value::Number(number) => number.as_u64(),
                Value::String(text) => text.parse().ok(),
                _ => None,
            }
            .filter(|port| (1..=65535).contains(port))
            .ok_or_else(|| format!("oauth {input} must be a port number"))?;
            out.entry("callback_port".to_owned()).or_insert_with(|| json!(port));
        }
    }
    if out.is_empty() {
        return Ok(None);
    }
    Ok(Some(Value::Object(out)))
}

fn parse_dotenv(text: &str, env: &mut Env) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        let raw = lines[index];
        index += 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map(str::trim_start).unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.') {
            continue;
        }
        let mut value = value.trim_start();
        let parsed = if let Some(rest) = value.strip_prefix('\'') {
            let mut body = String::new();
            let mut rest = rest;
            loop {
                if let Some(end) = rest.find('\'') {
                    body.push_str(&rest[..end]);
                    break;
                }
                body.push_str(rest);
                if index >= lines.len() {
                    break;
                }
                body.push('\n');
                rest = lines[index];
                index += 1;
            }
            body
        } else if let Some(mut rest) = value.strip_prefix('"') {
            let mut body = String::new();
            loop {
                let mut chars = rest.chars().peekable();
                let mut closed = false;
                while let Some(ch) = chars.next() {
                    if ch == '\\' {
                        match chars.next() {
                            Some('n') => body.push('\n'),
                            Some('r') => body.push('\r'),
                            Some('t') => body.push('\t'),
                            Some('\\') => body.push('\\'),
                            Some('"') => body.push('"'),
                            Some('$') => {
                                body.push('\\');
                                body.push('$');
                            }
                            Some(other) => body.push(other),
                            None => body.push('\\'),
                        }
                    } else if ch == '"' {
                        closed = true;
                        break;
                    } else {
                        body.push(ch);
                    }
                }
                if closed || index >= lines.len() {
                    break;
                }
                body.push('\n');
                rest = lines[index];
                index += 1;
            }
            expand_vars(&body, env, true)
        } else {
            value = value.trim();
            let mut cut = value.len();
            for (i, ch) in value.char_indices() {
                if ch == '#' && (i == 0 || value[..i].ends_with(|c: char| c.is_whitespace())) {
                    cut = i;
                    break;
                }
            }
            let body = value[..cut].trim_end();
            expand_vars(body, env, true)
        };
        env.insert(key.to_owned(), parsed.clone());
        out.push((key.to_owned(), parsed));
    }
    out
}

fn expand(input: &str, env: &Env) -> String {
    expand_vars(input, env, false)
}

fn expand_vars(input: &str, env: &Env, bare: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'$' {
            out.push('$');
            i += 2;
            continue;
        }
        if bytes[i] == b'$' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                if let Some(end) = closing_brace(input, i + 2) {
                    let inner = &input[i + 2..end];
                    if let Some(value) = eval_braced(inner, env) {
                        out.push_str(&value);
                        i = end + 1;
                        continue;
                    }
                }
            } else if bare && i + 1 < bytes.len() && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_') {
                let mut end = i + 2;
                while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                    end += 1;
                }
                let name = &input[i + 1..end];
                if let Some(value) = env.get(name) {
                    out.push_str(value);
                }
                i = end;
                continue;
            }
        }
        let ch = input[i..].chars().next().expect("char boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn closing_brace(input: &str, start: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut depth = 1usize;
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            depth += 1;
            i += 2;
            continue;
        }
        if bytes[i] == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn eval_braced(inner: &str, env: &Env) -> Option<String> {
    if let Some((name, default)) = inner.split_once(":-") {
        if !valid_name(name) {
            return None;
        }
        return Some(match env.get(name) {
            Some(value) if !value.is_empty() => value.clone(),
            _ => expand(default, env),
        });
    }
    if let Some((name, default)) = inner.split_once('-') {
        if !valid_name(name) {
            return None;
        }
        return Some(match env.get(name) {
            Some(value) => value.clone(),
            None => expand(default, env),
        });
    }
    if !valid_name(inner) {
        return None;
    }
    Some(env.get(inner).cloned().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("cubby-mcp-json-{name}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn env_map(pairs: &[(&str, &str)]) -> Env {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn substitutes_braced_variables_and_defaults() {
        let env = env_map(&[("TOKEN", "secret"), ("EMPTY", "")]);
        assert_eq!(expand("${TOKEN}", &env), "secret");
        assert_eq!(expand("${MISSING}", &env), "");
        assert_eq!(expand("${MISSING:-fallback}", &env), "fallback");
        assert_eq!(expand("${EMPTY:-fallback}", &env), "fallback");
        assert_eq!(expand("${EMPTY-fallback}", &env), "");
        assert_eq!(expand("${MISSING-fallback}", &env), "fallback");
        assert_eq!(expand("${TOKEN:-fallback}", &env), "secret");
        assert_eq!(expand("${A:-${TOKEN}}", &env_map(&[("TOKEN", "secret")])), "secret");
        assert_eq!(expand("\\${TOKEN}", &env), "${TOKEN}");
        assert_eq!(expand("$TOKEN", &env), "$TOKEN");
    }

    #[test]
    fn parses_dotenv_quotes_comments_and_references() {
        let mut env = env_map(&[("BASE", "root")]);
        let entries = parse_dotenv(
            "export A=one\nB=\"two words\" # ignored\nC='${A} literal'\nD=${A}-${BASE} # comment\n# comment\nEMPTY=\nE=\"line\\nbreak\"\nF='single # hash'\nG=hash#tag\nH=\"escaped \\$BASE\"\n",
            &mut env,
        );
        let map: Env = entries.into_iter().collect();
        assert_eq!(map["A"], "one");
        assert_eq!(map["B"], "two words");
        assert_eq!(map["C"], "${A} literal");
        assert_eq!(map["D"], "one-root");
        assert_eq!(map["EMPTY"], "");
        assert_eq!(map["E"], "line\nbreak");
        assert_eq!(map["F"], "single # hash");
        assert_eq!(map["G"], "hash#tag");
        assert_eq!(map["H"], "escaped $BASE");
        assert_eq!(env["A"], "one");
        assert_eq!(env["BASE"], "root");
    }

    #[test]
    fn loads_ancestor_configs_with_env_substitution() {
        let root = temp_dir("ancestors");
        let repo = root.join("repo");
        let sub = repo.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(root.join(".env"), "PARENT_ONLY=from-parent\nSHARED=parent\n").unwrap();
        fs::write(
            root.join(".mcp.json"),
            r#"{"mcpServers":{"shared":{"url":"${PARENT_ONLY}"},"gone":{"url":"http://old"}}}"#,
        )
        .unwrap();
        fs::write(repo.join(".env"), "SHARED=repo\n").unwrap();
        fs::write(repo.join(".env.mcp"), "SECRET=\"s3cr3t\"\nFALLBACK=unused\n").unwrap();
        fs::write(
            repo.join(".mcp.json"),
            r#"{
                "mcpServers": {
                    "shared": {
                        "type": "http",
                        "url": "${SHARED_URL:-http://127.0.0.1:8080/api/mcp}",
                        "headers": {"Authorization": "Bearer ${SECRET}", "X-Fallback": "${MISSING:-ok}"}
                    },
                    "local": {
                        "command": "tool",
                        "args": ["--token", "${SECRET}", "--shared", "${SHARED}"],
                        "env": {"TOKEN": "${SECRET}", "PARENT": "${PARENT_ONLY}", "LITERAL": "${SHARED}"}
                    },
                    "custom": {
                        "command": "run",
                        "cwd": "inner",
                        "args": ["${FALLBACK-fallback}"]
                    }
                }
            }"#,
        )
        .unwrap();
        let base = env_map(&[]);
        let configs = load_focus_with_env(sub.to_str().unwrap(), &base, None, None).unwrap();
        assert_eq!(configs.len(), 4);
        assert_eq!(configs["gone"]["url"], "http://old");
        assert_eq!(configs["shared"]["type"], "remote");
        assert_eq!(configs["shared"]["url"], "http://127.0.0.1:8080/api/mcp");
        assert_eq!(configs["shared"]["headers"]["Authorization"], "Bearer s3cr3t");
        assert_eq!(configs["shared"]["headers"]["X-Fallback"], "ok");
        assert_eq!(configs["local"]["type"], "local");
        assert_eq!(configs["local"]["command"], json!(["tool", "--token", "s3cr3t", "--shared", "repo"]));
        assert_eq!(configs["local"]["cwd"], json!(repo.to_string_lossy()));
        assert_eq!(configs["local"]["environment"]["TOKEN"], "s3cr3t");
        assert_eq!(configs["local"]["environment"]["PARENT"], "from-parent");
        assert_eq!(configs["local"]["environment"]["LITERAL"], "repo");
        assert_eq!(configs["local"]["environment"]["SHARED"], "repo");
        assert_eq!(configs["custom"]["command"], json!(["run", "unused"]));
        assert_eq!(configs["custom"]["cwd"], json!(repo.join("inner").to_string_lossy()));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn diffs_removed_changed_and_added_servers() {
        let mut old = Configs::new();
        old.insert("same".into(), json!({"type": "remote", "url": "a"}));
        old.insert("removed".into(), json!({"type": "remote", "url": "b"}));
        old.insert("changed".into(), json!({"type": "remote", "url": "c"}));
        let mut target = Configs::new();
        target.insert("same".into(), json!({"type": "remote", "url": "a"}));
        target.insert("changed".into(), json!({"type": "remote", "url": "d"}));
        target.insert("added".into(), json!({"type": "remote", "url": "e"}));
        let ops = diff(&old, &target);
        assert_eq!(ops.len(), 3);
        assert!(matches!(&ops[0], Op::Delete(name) if name == "removed"));
        let puts: Vec<&str> = ops
            .iter()
            .filter_map(|op| match op {
                Op::Put { name, .. } => Some(name.as_str()),
                Op::Delete(_) => None,
            })
            .collect();
        assert_eq!(puts, vec!["added", "changed"]);
        assert!(diff(&target, &target).is_empty());
    }

    #[test]
    fn encodes_path_segments_and_location_queries() {
        assert_eq!(encode_component("MCP Neovim Server"), "MCP%20Neovim%20Server");
        let path = mcp_path("a b", "/tmp/my dir");
        assert_eq!(path, "/api/experimental/mcp/a%20b?location%5Bdirectory%5D=%2Ftmp%2Fmy%20dir");
    }

    #[test]
    fn ignores_non_matching_servers_and_errors() {
        assert!(convert_server(&json!({"type": "http"}), &Env::new(), &Env::new(), Path::new("/tmp")).is_err());
        assert!(convert_server(&json!("nope"), &Env::new(), &Env::new(), Path::new("/tmp")).is_err());
    }

    #[test]
    fn load_directory_is_empty_without_file() {
        let root = temp_dir("empty");
        assert!(load_focus_with_env(root.to_str().unwrap(), &Env::new(), None, None).unwrap().is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    fn read_request(stream: &mut std::net::TcpStream) -> (String, String) {
        use std::io::Read;
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        let header_end = loop {
            let n = stream.read(&mut tmp).unwrap();
            if n == 0 {
                break buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4).unwrap_or(buf.len());
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let length: usize = headers
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case("content-length").then(|| value.trim().parse().ok()).flatten()
            })
            .unwrap_or(0);
        while buf.len() < header_end + length {
            let n = stream.read(&mut tmp).unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let body = String::from_utf8_lossy(&buf[header_end..buf.len().min(header_end + length)]).to_string();
        let line = headers.lines().next().unwrap_or("").to_owned();
        (line, body)
    }

    #[test]
    fn sync_puts_servers_for_active_directory() {
        use std::io::Write as _;
        let root = temp_dir("sync");
        fs::write(root.join(".env.mcp"), "TOKEN=s3cr3t\n").unwrap();
        fs::write(root.join(".mcp.json"), r#"{"mcpServers":{"docs":{"url":"https://example.test/${TOKEN}"}}}"#).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = channel();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (line, body) = read_request(&mut stream);
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            let _ = tx.send((line, body));
        });
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        s.mcp_json = State::default();
        s.mcp_json.disabled.insert("docs".into());
        let root_text = root.to_string_lossy().into_owned();
        s.directory = root_text.clone();
        let reads = opencode_kit::async_task::async_queue("test-reads", |_: opencode_kit::client::Request| async {
            std::ops::ControlFlow::Continue(())
        });
        let writes = opencode_kit::async_task::async_queue("test-writes", |_: opencode_kit::client::Write| async {
            std::ops::ControlFlow::Continue(())
        });
        let (_inbox_tx, inbox) = channel();
        s.conn = crate::app::Conn::Live(crate::app::Link {
            server: opencode_kit::client::Server::anonymous(&format!("http://{addr}")),
            reads,
            writes,
            inbox,
        });
        s.clock = 1.0;
        poll(&mut s);
        let (line, body) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        handle.join().unwrap();
        assert!(
            line.starts_with(&format!("PUT /api/experimental/mcp/docs?location%5Bdirectory%5D={}", encode_component(&root_text))),
            "{line}"
        );
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["config"]["type"], "remote");
        assert_eq!(body["config"]["url"], "https://example.test/s3cr3t");
        assert_eq!(body["config"]["disabled"], true);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn sync_puts_global_servers_with_overrides() {
        use std::io::Write as _;
        let root = temp_dir("global-sync");
        let config = temp_dir("global-config");
        let global = config.join("mcp.json");
        fs::write(&global, r#"{"mcpServers":{"docs":{"url":"https://example.test/global"}}}"#).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = channel();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (line, body) = read_request(&mut stream);
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            let _ = tx.send((line, body));
        });
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        s.mcp_json = State::default();
        s.mcp_json.global = Some(global);
        s.mcp_json.disabled.insert("docs".into());
        let root_text = root.to_string_lossy().into_owned();
        s.directory = root_text.clone();
        let reads = opencode_kit::async_task::async_queue("test-reads", |_: opencode_kit::client::Request| async {
            std::ops::ControlFlow::Continue(())
        });
        let writes = opencode_kit::async_task::async_queue("test-writes", |_: opencode_kit::client::Write| async {
            std::ops::ControlFlow::Continue(())
        });
        let (_inbox_tx, inbox) = channel();
        s.conn = crate::app::Conn::Live(crate::app::Link {
            server: opencode_kit::client::Server::anonymous(&format!("http://{addr}")),
            reads,
            writes,
            inbox,
        });
        s.clock = 1.0;
        poll(&mut s);
        let (line, body) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        handle.join().unwrap();
        assert!(
            line.starts_with(&format!("PUT /api/experimental/mcp/docs?location%5Bdirectory%5D={}", encode_component(&root_text))),
            "{line}"
        );
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["config"]["url"], "https://example.test/global");
        assert_eq!(body["config"]["disabled"], true);
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&config).unwrap();
    }

    #[test]
    fn manual_overrides_disable_matching_servers() {
        let mut configs = Configs::new();
        configs.insert("docs".into(), json!({"type": "remote", "url": "https://docs"}));
        configs.insert("local".into(), json!({"type": "local", "command": ["tool"]}));
        configs.insert("pinned".into(), json!({"type": "remote", "url": "https://pinned", "disabled": false}));
        let disabled: BTreeSet<String> = ["docs".to_owned(), "pinned".to_owned()].into_iter().collect();
        apply_overrides(&mut configs, &disabled);
        assert_eq!(configs["docs"]["disabled"], true);
        assert_eq!(configs["pinned"]["disabled"], true);
        assert!(configs["local"].get("disabled").is_none());
    }

    #[test]
    fn override_state_round_trips() {
        let root = temp_dir("overrides");
        let path = root.join("mcp.toml");
        let mut state = State::default();
        state.disabled.insert("docs".into());
        state.disabled.insert("grafana".into());
        state.profile = Some("work".into());
        state.save_to(&path);
        let mut loaded = State::default();
        loaded.load_from(&path);
        assert_eq!(loaded.disabled, state.disabled);
        assert_eq!(loaded.profile, state.profile);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn profiles_merge_common_and_override_by_name() {
        let root = temp_dir("profiles");
        let repo = root.join("repo");
        let config = root.join("config");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&config).unwrap();
        let global = config.join("mcp.json");
        fs::write(
            &global,
            r#"{
                "mcpServers": {
                    "shared": {"url": "https://shared.test"},
                    "notion": {"url": "https://personal.test"}
                },
                "profiles": {
                    "work": {
                        "mcpServers": {
                            "notion": {"url": "https://work.test"},
                            "slack": {"url": "https://slack.test"}
                        }
                    },
                    "personal": {"mcpServers": {}},
                    "empty": {"mcpServers": {}}
                }
            }"#,
        )
        .unwrap();
        assert_eq!(profile_names(&global).unwrap(), vec!["work", "personal", "empty"]);
        assert!(profile_names(&config.join("missing.json")).unwrap().is_empty());
        fs::write(repo.join(".mcp.json"), r#"{"mcpServers":{"shared":{"url":"https://repo.test"}}}"#).unwrap();
        let work = load_focus_with_env(repo.to_str().unwrap(), &Env::new(), Some(&global), Some("work")).unwrap();
        assert_eq!(work["shared"]["url"], "https://repo.test");
        assert_eq!(work["notion"]["url"], "https://work.test");
        assert_eq!(work["slack"]["url"], "https://slack.test");
        let personal = load_focus_with_env(repo.to_str().unwrap(), &Env::new(), Some(&global), Some("personal")).unwrap();
        assert_eq!(personal["shared"]["url"], "https://repo.test");
        assert_eq!(personal["notion"]["url"], "https://personal.test");
        assert!(!personal.contains_key("slack"));
        assert!(load_focus_with_env(repo.to_str().unwrap(), &Env::new(), Some(&global), Some("missing")).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn switching_profiles_diffs_out_old_profile_servers() {
        let root = temp_dir("profile-diff");
        let config = root.join("config");
        fs::create_dir_all(&config).unwrap();
        let global = config.join("mcp.json");
        fs::write(
            &global,
            r#"{
                "mcpServers": {"shared": {"url": "https://shared.test"}},
                "profiles": {
                    "work": {"mcpServers": {"notion": {"url": "https://notion.test"}}},
                    "personal": {"mcpServers": {}}
                }
            }"#,
        )
        .unwrap();
        let root_text = root.to_string_lossy().into_owned();
        let work = load_focus_with_env(&root_text, &Env::new(), Some(&global), Some("work")).unwrap();
        let personal = load_focus_with_env(&root_text, &Env::new(), Some(&global), Some("personal")).unwrap();
        let ops = diff(&work, &personal);
        assert_eq!(ops.len(), 1);
        assert!(matches!(&ops[0], Op::Delete(name) if name == "notion"));
        let mut state = State { profiles: vec!["work".into(), "personal".into()], ..State::default() };
        state.next_scan = 99.0;
        assert!(state.select_profile("personal"));
        assert_eq!(state.next_scan, 0.0);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn active_profile_prefers_selected_then_declared_then_first() {
        let mut state = State { profiles: vec!["work".into(), "personal".into()], ..State::default() };
        assert_eq!(state.active_profile(None).as_deref(), Some("work"));
        assert_eq!(state.active_profile(Some("personal")).as_deref(), Some("personal"));
        state.profile = Some("personal".into());
        assert_eq!(state.active_profile(Some("work")).as_deref(), Some("personal"));
        state.profile = Some("missing".into());
        assert_eq!(state.active_profile(Some("work")).as_deref(), Some("work"));
        assert!(state.select_profile("personal"));
        assert!(!state.select_profile("missing"));
        assert_eq!(state.profile.as_deref(), Some("personal"));
        state.profiles.clear();
        assert_eq!(state.active_profile(Some("personal")), None);
    }

    #[test]
    fn loads_global_servers_with_repo_overrides() {
        let root = temp_dir("global");
        let repo = root.join("repo");
        let config = root.join("config");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&config).unwrap();
        let global = config.join("mcp.json");
        fs::write(
            &global,
            r#"{
                "mcpServers": {
                    "global": {"url": "https://global.test/${GLOBAL_TOKEN}"},
                    "shared": {"url": "https://global.test/shared"},
                    "oauth": {
                        "type": "http",
                        "url": "https://oauth.test",
                        "oauth": {"clientId": "client", "callbackPort": 3118}
                    },
                    "local": {"command": "tool", "args": ["--flag"]},
                    "off": {"url": "https://off.test", "oauth": false}
                }
            }"#,
        )
        .unwrap();
        fs::write(repo.join(".env.mcp"), "GLOBAL_TOKEN=from-env\n").unwrap();
        fs::write(repo.join(".mcp.json"), r#"{"mcpServers":{"shared":{"url":"https://repo.test"}}}"#).unwrap();
        let configs = load_focus_with_env(repo.to_str().unwrap(), &Env::new(), Some(&global), None).unwrap();
        assert_eq!(configs["global"]["url"], "https://global.test/from-env");
        assert_eq!(configs["shared"]["url"], "https://repo.test");
        assert_eq!(configs["oauth"]["oauth"]["client_id"], "client");
        assert_eq!(configs["oauth"]["oauth"]["callback_port"], 3118);
        assert_eq!(configs["local"]["cwd"], json!(repo.to_string_lossy()));
        assert_eq!(configs["off"]["oauth"], false);
        assert!(load_focus_with_env(repo.to_str().unwrap(), &Env::new(), Some(&config.join("missing.json")), None).unwrap().len() == 1);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn focus_tracks_navigation_tools() {
        let root = temp_dir("focus");
        let repo = root.join("repo");
        let other = root.join("other");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join(".mcp.json"), "{}").unwrap();
        fs::create_dir_all(other.join(".git")).unwrap();
        let repo_text = repo.to_string_lossy().into_owned();
        let other_text = other.to_string_lossy().into_owned();
        let page = json!({"data": [
            {"id": "m1", "type": "assistant", "time": {"created": 1}, "content": [
                {"type": "tool", "id": "t1", "name": "shell", "time": {"ran": 1}, "state": {"status": "completed", "input": {"command": "ls", "workdir": repo_text}, "content": []}},
                {"type": "tool", "id": "t2", "name": "read", "time": {"ran": 2}, "state": {"status": "completed", "input": {"path": format!("{other_text}/file.txt")}, "content": []}}
            ]}
        ]});
        let transcript = opencode_kit::model::Transcript::new("ses_focus".into(), opencode_kit::model::parse_messages(&page));
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        s.mcp_json = State::default();
        let location = root.to_string_lossy().into_owned();
        s.directory = location.clone();
        s.active = Some("ses_focus".into());
        s.transcripts.insert("ses_focus".into(), transcript);
        assert_eq!(focus_directory(&s, &location), other_text);
        let page = json!({"data": [
            {"id": "m2", "type": "assistant", "time": {"created": 2}, "content": [
                {"type": "tool", "id": "t3", "name": "shell", "time": {"ran": 3}, "state": {"status": "completed", "input": {"command": "ls", "workdir": repo_text}, "content": []}}
            ]}
        ]});
        let extra = opencode_kit::model::parse_messages(&page);
        s.transcripts.get_mut("ses_focus").unwrap().messages.extend(extra);
        assert_eq!(focus_directory(&s, &location), repo_text);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn sync_loads_focused_repo_into_session_location() {
        use std::io::Write as _;
        let root = temp_dir("focus-sync");
        let repo = root.join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join(".env.mcp"), "TOKEN=from-repo\n").unwrap();
        fs::write(repo.join(".mcp.json"), r#"{"mcpServers":{"docs":{"url":"https://example.test/${TOKEN}"}}}"#).unwrap();
        let location_text = root.to_string_lossy().into_owned();
        let repo_text = repo.to_string_lossy().into_owned();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = channel();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (line, body) = read_request(&mut stream);
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            let _ = tx.send((line, body));
        });
        let mut s = App::init();
        s.headless = true;
        s.tags = crate::tags::Tags::default();
        s.mcp_json = State::default();
        s.directory = location_text.clone();
        s.active = Some("ses_focus".into());
        let page = json!({"data": [
            {"id": "m1", "type": "assistant", "time": {"created": 1}, "content": [
                {"type": "tool", "id": "t1", "name": "shell", "time": {"ran": 1}, "state": {"status": "completed", "input": {"command": "ls", "workdir": repo_text}, "content": []}}
            ]}
        ]});
        let transcript = opencode_kit::model::Transcript::new("ses_focus".into(), opencode_kit::model::parse_messages(&page));
        s.transcripts.insert("ses_focus".into(), transcript);
        let reads = opencode_kit::async_task::async_queue("test-reads", |_: opencode_kit::client::Request| async {
            std::ops::ControlFlow::Continue(())
        });
        let writes = opencode_kit::async_task::async_queue("test-writes", |_: opencode_kit::client::Write| async {
            std::ops::ControlFlow::Continue(())
        });
        let (_inbox_tx, inbox) = channel();
        s.conn = crate::app::Conn::Live(crate::app::Link {
            server: opencode_kit::client::Server::anonymous(&format!("http://{addr}")),
            reads,
            writes,
            inbox,
        });
        s.clock = 1.0;
        poll(&mut s);
        let (line, body) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        handle.join().unwrap();
        assert!(
            line.starts_with(&format!(
                "PUT /api/experimental/mcp/docs?location%5Bdirectory%5D={}",
                encode_component(&location_text)
            )),
            "{line}"
        );
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["config"]["url"], "https://example.test/from-repo");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn toggle_replies_update_manual_overrides() {
        use opencode_feature_mcp::{McpReply, Toggle, ToggleOutcome};
        use opencode_kit::integration::{McpServer, McpStatus};
        use opencode_kit::servers::ServerKey;
        use rune::machine::Attempt;
        let reply = |status: McpStatus| McpReply::ToggleSettled {
            toggle: Toggle {
                sign_out: false,
                server: ServerKey::sidecar(),
                dir: "/tmp".into(),
                name: "docs".into(),
                attempt: Attempt(0),
            },
            outcome: ToggleOutcome::Listed {
                list: vec![McpServer { name: "docs".into(), status, integration: None }],
                started: None,
            },
        };
        assert_eq!(override_from_reply(&reply(McpStatus::Disabled)), Some(("docs".into(), true)));
        assert_eq!(override_from_reply(&reply(McpStatus::Connected)), Some(("docs".into(), false)));
        assert_eq!(override_from_reply(&reply(McpStatus::Pending)), Some(("docs".into(), false)));
    }
}
