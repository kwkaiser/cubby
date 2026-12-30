use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::dotenv::{Env, expand, parse_dotenv};

pub type Configs = BTreeMap<String, Value>;

pub struct Loaded {
    pub configs: Configs,
    pub local: BTreeSet<String>,
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn load_focus(dir: &str, global: Option<&Path>, profile: Option<&str>) -> Result<Loaded, String> {
    let base = std::env::vars().collect();
    load_focus_with_env(dir, &base, global, profile)
}

pub fn load_focus_with_env(dir: &str, base: &Env, global: Option<&Path>, profile: Option<&str>) -> Result<Loaded, String> {
    let root = Path::new(dir);
    if !root.is_dir() {
        return Ok(Loaded { configs: Configs::new(), local: BTreeSet::new() });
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
    let mut local = BTreeSet::new();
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
            local.extend(entries.keys().cloned());
            repo.extend(entries);
        }
    }
    let mut configs = match global {
        Some(path) if path.is_file() => parse_global_file(path, root, &env, &file_env, profile)?,
        _ => Configs::new(),
    };
    configs.extend(repo);
    Ok(Loaded { configs, local })
}

pub fn profile_names(path: &Path) -> Result<Vec<String>, String> {
    if !path.try_exists().map_err(|e| format!("{}: {e}", path.display()))? {
        return Ok(Vec::new());
    }
    let root = read_json(path)?;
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
        out.insert(name.clone(), config);
    }
    Ok(())
}

fn parse_global_file(path: &Path, dir: &Path, env: &Env, file_env: &Env, profile: Option<&str>) -> Result<Configs, String> {
    let root = read_json(path)?;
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
    let root = read_json(path)?;
    let servers = root
        .get("mcpServers")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{}: missing mcpServers", path.display()))?;
    let mut out = Configs::new();
    parse_servers(servers, path, dir, env, file_env, &mut out)?;
    Ok(out)
}

pub(super) fn convert_server(raw: &Value, env: &Env, file_env: &Env, dir: &Path) -> Result<Value, String> {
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
    Ok(Value::Object(cfg))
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
