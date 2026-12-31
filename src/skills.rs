mod discover;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};

use opencode_feature_composer_input::slash::{self, BuiltinSlashCommand, CommandRead, SlashHost};
use opencode_feature_composer_input::suggestions;
use opencode_kit::client::{Server, SkillInput};
use opencode_kit::integration::with_location_query;
use opencode_kit::prompt::Mention;
use opencode_kit::wire_error::{WireError, WireKind};
use rune::Tx;
use serde::Deserialize;
use serde_json::json;

use crate::app::App;
use crate::toasts::SKILLS;
use discover::{Source, discover};

const LIST_PATH: &str = "/api/skill";
const PUSH_PATH: &str = "/api/experimental/client-skill";
const COMMAND: &str = "cubby.skill:";
const SCAN_EVERY: f64 = 1.0;
const RETRY: f64 = 5.0;

struct Skill {
    id: String,
    description: String,
    command: &'static str,
}

#[derive(Deserialize)]
struct Listed {
    data: Vec<ListedSkill>,
}

#[derive(Default, Deserialize)]
struct ListedSkill {
    id: String,
    #[serde(default)]
    description: Option<String>,
}

type Sources = BTreeMap<String, Source>;

struct Push {
    dir: String,
    sources: Sources,
    outdated: bool,
    rx: Receiver<Result<bool, String>>,
}

struct Fetch {
    dir: String,
    rx: Receiver<Result<Vec<ListedSkill>, String>>,
}

#[derive(Default)]
pub struct State {
    root: Option<PathBuf>,
    lists: HashMap<String, Vec<Skill>>,
    stale: HashSet<String>,
    applied: HashMap<String, Sources>,
    wanted: Sources,
    push: Option<Push>,
    fetch: Option<Fetch>,
    active: Option<String>,
    next_scan: f64,
    next_fetch: f64,
    unsupported: bool,
    revision: u64,
    commands: HashMap<String, &'static str>,
}

impl State {
    pub fn load() -> Self {
        Self { root: crate::paths::config_dir(), ..Self::default() }
    }

    pub fn stamp(&self) -> u64 {
        self.revision << 32
    }

    fn command(&mut self, id: &str) -> &'static str {
        if let Some(command) = self.commands.get(id) {
            return command;
        }
        let command: &'static str = Box::leak(format!("{COMMAND}{id}").into_boxed_str());
        self.commands.insert(id.to_owned(), command);
        command
    }

    fn land(&mut self, dir: String, listed: Vec<ListedSkill>) {
        let mut skills: Vec<Skill> = listed
            .into_iter()
            .filter(|skill| !skill.id.is_empty() && !skill.id.contains(char::is_whitespace))
            .map(|skill| Skill { command: self.command(&skill.id), id: skill.id, description: skill.description.unwrap_or_default() })
            .collect();
        skills.sort_by(|a, b| a.id.cmp(&b.id));
        self.lists.insert(dir, skills);
        self.revision += 1;
    }

    fn is_local(&self, id: &str) -> bool {
        self.wanted.get(id).is_some_and(|source| source.local)
    }

    fn missing(&self, dir: &str) -> bool {
        self.lists.get(dir).is_some_and(|list| self.wanted.keys().any(|id| !list.iter().any(|skill| skill.id == *id)))
    }

    pub fn invalidate(&mut self) {
        self.applied.clear();
        self.stale.extend(self.lists.keys().cloned());
        self.unsupported = false;
        self.next_scan = 0.0;
        self.next_fetch = 0.0;
        if let Some(push) = &mut self.push {
            push.outdated = true;
        }
    }

    pub fn location_shutdown(&mut self, dir: &str) {
        self.applied.remove(dir);
        self.updated(Some(dir));
        self.next_scan = 0.0;
        if let Some(push) = self.push.as_mut().filter(|push| push.dir == dir) {
            push.outdated = true;
        }
    }

    pub fn updated(&mut self, dir: Option<&str>) {
        match dir {
            Some(dir) => {
                self.stale.insert(dir.to_owned());
            }
            None => self.stale.extend(self.lists.keys().cloned()),
        }
    }
}

impl App {
    pub fn skill_commands(&self, builtins: &[BuiltinSlashCommand]) -> Vec<BuiltinSlashCommand> {
        let dir = self.active_directory();
        let Some(list) = self.skills.lists.get(&dir) else { return Vec::new() };
        let server = match self.slash.command_read(&self.slash_server_key(), &dir) {
            CommandRead::Loaded(commands) => commands,
            _ => &[],
        };
        let taken: HashSet<&str> = builtins.iter().map(|c| c.name.as_str()).chain(server.iter().map(|c| c.name.as_str())).collect();
        let (local, global): (Vec<&Skill>, Vec<&Skill>) =
            list.iter().filter(|skill| !taken.contains(skill.id.as_str())).partition(|skill| self.skills.is_local(&skill.id));
        let row = |skill: &Skill, kind: &str| BuiltinSlashCommand {
            id: skill.command,
            name: skill.id.clone(),
            title: skill.id.clone(),
            description: if skill.description.is_empty() { kind.to_owned() } else { format!("{kind} · {}", skill.description) },
            keys: Vec::new(),
            args: true,
            complete: None,
        };
        local.into_iter().map(|skill| row(skill, "Local skill")).chain(global.into_iter().map(|skill| row(skill, "Skill"))).collect()
    }

    pub fn slash_skill(&self, text: &str) -> Option<SkillInput> {
        let (name, _) = slash::parse_slash(text)?;
        let command = self.skills.commands.get(name)?;
        slash::slash_list_shared(self).iter().any(|item| item.builtin == Some(*command)).then(|| SkillInput {
            id: name.to_owned(),
            name: name.to_owned(),
            mention: Some(Mention { start: 0, end: 1 + name.encode_utf16().count(), text: format!("/{name}") }),
        })
    }
}

async fn list(server: &Server, dir: &str) -> Result<Vec<ListedSkill>, WireError> {
    let path = with_location_query(LIST_PATH, Some(dir));
    server
        .get_ready_json_with(&path, |bytes| serde_json::from_slice::<Listed>(bytes).map(|listed| listed.data).map_err(|e| e.to_string()))
        .await
}

async fn push(server: &Server, dir: &str, files: Vec<String>) -> Result<bool, WireError> {
    let path = with_location_query(PUSH_PATH, Some(dir));
    match server.write("PUT", &path, Some(json!({ "files": files }))).await {
        Ok(_) => Ok(true),
        Err(e) if matches!(&e.kind, WireKind::Status { status: 404 | 405, tag: None, .. } | WireKind::NotOpenCode { status: 404 | 405, .. }) => Ok(false),
        Err(e) => Err(e),
    }
}

fn received<T>(rx: &Receiver<Result<T, String>>) -> Option<Result<T, String>> {
    match rx.try_recv() {
        Ok(result) => Some(result),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(Err("The request stopped".into())),
    }
}

fn take_push(s: &mut App) -> bool {
    let Some(result) = s.skills.push.as_ref().and_then(|push| received(&push.rx)) else { return false };
    let Some(push) = s.skills.push.take() else { return false };
    if push.outdated {
        s.skills.next_scan = 0.0;
        return false;
    }
    match result {
        Ok(true) => {
            s.skills.stale.insert(push.dir.clone());
            s.skills.applied.insert(push.dir, push.sources);
            s.release(SKILLS)
        }
        Ok(false) => {
            s.skills.unsupported = true;
            true
        }
        Err(error) => {
            s.skills.next_scan = s.clock + RETRY;
            s.hold(SKILLS, "Couldn't send skills to OpenCode", error)
        }
    }
}

fn take_fetch(s: &mut App, tx: &mut Tx) -> bool {
    let Some(result) = s.skills.fetch.as_ref().and_then(|fetch| received(&fetch.rx)) else { return false };
    let Some(fetch) = s.skills.fetch.take() else { return false };
    match result {
        Ok(listed) => {
            s.skills.land(fetch.dir, listed);
            if s.suggest.state.commands().is_some() {
                suggestions::refresh_suggestions(s, tx);
            }
            true
        }
        Err(error) => {
            eprintln!("cubby: couldn't list skills: {error}");
            s.skills.stale.insert(fetch.dir);
            s.skills.next_fetch = s.clock + RETRY;
            false
        }
    }
}

fn scan(s: &mut App, server: &Server, dir: &str) {
    s.skills.next_scan = s.clock + SCAN_EVERY;
    let profile = s.mcp_json.active_profile(s.cfg.mcp_profile.as_deref());
    let focus = crate::mcp_json::focus_directory(s, dir);
    let wanted = discover(s.skills.root.as_deref(), profile.as_deref(), &focus, crate::paths::home().as_deref());
    if wanted != s.skills.wanted {
        s.skills.wanted = wanted;
        s.skills.revision += 1;
    }
    let unchanged = match s.skills.applied.get(dir) {
        Some(applied) => *applied == s.skills.wanted,
        None => s.skills.wanted.is_empty(),
    };
    if s.skills.unsupported || unchanged {
        return;
    }
    let sources = s.skills.wanted.clone();
    let files = sources.values().map(|source| source.file.to_string_lossy().into_owned()).collect();
    let (server, target) = (server.clone(), dir.to_owned());
    let rx = crate::ui::background("cubby-skills-push", s.waker.clone(), async move {
        push(&server, &target, files).await.map_err(|e| e.to_string())
    });
    s.skills.push = Some(Push { dir: dir.to_owned(), sources, outdated: false, rx });
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let mut changed = take_push(s) | take_fetch(s, tx);
    let Some(server) = s.server() else { return changed };
    let dir = s.active_directory();
    if dir.is_empty() {
        return changed;
    }
    if s.skills.active.as_deref() != Some(dir.as_str()) {
        s.skills.active = Some(dir.clone());
        s.skills.revision += 1;
        s.skills.next_scan = 0.0;
    }
    if server.is_local() && s.skills.push.is_none() && s.clock >= s.skills.next_scan && !s.mcp_json.settling() {
        scan(s, &server, &dir);
    }
    if s.skills.unsupported {
        changed |= if s.skills.missing(&dir) {
            s.hold(
                SKILLS,
                "This OpenCode server can't load all of Cubby's skills",
                "It only finds skills in the session's own folder and OpenCode's global folders. Restart the server with Cubby's OpenCode build.",
            )
        } else {
            s.release(SKILLS)
        };
    }
    let due = s.skills.stale.contains(&dir) || !s.skills.lists.contains_key(&dir);
    if due && s.skills.fetch.is_none() && s.clock >= s.skills.next_fetch {
        s.skills.stale.remove(&dir);
        let target = dir.clone();
        let rx = crate::ui::background("cubby-skills-list", s.waker.clone(), async move {
            list(&server, &target).await.map_err(|e| e.to_string())
        });
        s.skills.fetch = Some(Fetch { dir, rx });
    }
    changed
}

#[cfg(test)]
mod tests;
