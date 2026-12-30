use std::fs;
use std::path::{Component, Path, PathBuf};

use opencode_kit::model::{Message, NoticeKind, Part, ToolPart, ToolStatus};
use serde_json::Value;

use crate::app::App;

pub fn focus_directory(s: &App, location: &str) -> String {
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
        crate::paths::home().unwrap_or_else(|| PathBuf::from(raw))
    } else if let Some(rest) = raw.strip_prefix("~/") {
        crate::paths::home().map(|home| home.join(rest)).unwrap_or_else(|| PathBuf::from(raw))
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
