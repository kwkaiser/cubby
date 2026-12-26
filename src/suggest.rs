use std::borrow::Cow;
use std::sync::mpsc::{Receiver, TryRecvError};

use opencode_feature_composer_input::prompt_history::PromptHistory;
use opencode_feature_composer_input::slash::{self, BuiltinSlashCommand, Slash, SlashHost};
use opencode_feature_composer_input::suggestions::{self, Suggest, SuggestionsHost};
use opencode_kit::client::{Prompt, Server};
use opencode_kit::prompt::{AgentInput, Mention, PathAttachment};
use opencode_ui::popover::{ComposerPopupRowRef, ComposerPopupSpec, ComposerPopupStyle, ComposerRowTrailRef, composer_popup_with};
use rune::{Cx, El, TextEdit, Tx};
use session_view::palette::Pal;

use crate::app::{App, Panel};

const FILE: &str = "file:";
const AGENT: &str = "agent:";
const LIMIT: usize = 50;

#[derive(Default)]
pub struct Mentions {
    query: Option<String>,
    answered: Option<String>,
    files: Vec<String>,
    inflight: Option<(String, Receiver<Vec<String>>)>,
}

impl Mentions {
    pub fn searching(&self) -> bool {
        self.inflight.is_some()
    }
}

pub struct Row {
    pub id: String,
    pub label: String,
    pub description: String,
}

impl App {
    fn mention_directory(&self) -> String {
        self.active
            .as_deref()
            .and_then(|id| self.session(id))
            .map(|i| i.directory.to_string())
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| self.directory.clone())
    }

    pub fn mention_rows(&self, query: &str) -> Vec<Row> {
        let q = query.to_lowercase();
        let mut rows: Vec<Row> = self
            .pickers
            .catalog
            .agents
            .iter()
            .filter(|a| q.is_empty() || a.to_lowercase().contains(&q))
            .map(|a| Row { id: format!("{AGENT}{a}"), label: format!("@{a}"), description: "Agent".into() })
            .collect();
        if self.mentions.answered.as_deref() == Some(query) {
            rows.extend(self.mentions.files.iter().map(|f| {
                let name = opencode_kit::path::basename(f.trim_end_matches('/'));
                let dir = f.trim_end_matches('/').rsplit_once('/').map(|(d, _)| d.to_owned()).unwrap_or_default();
                Row { id: format!("{FILE}{f}"), label: name.to_owned(), description: dir }
            }));
        }
        rows
    }
}

fn find(server: Server, directory: String, query: String, waker: Option<rune::Waker>) -> Receiver<Vec<String>> {
    crate::ui::background("wyrda-mentions", waker, async move {
        opencode_kit::servers::fs::find_paths(&server, &directory, &query, false, Some(LIMIT)).await.unwrap_or_default()
    })
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let mut changed = suggestions::poll_suggestions(s, tx);
    changed |= slash::poll_commands(s, tx);
    if let Some((query, rx)) = &s.mentions.inflight {
        match rx.try_recv() {
            Ok(files) => {
                let query = query.clone();
                s.mentions.files = files;
                s.mentions.answered = Some(query);
                s.mentions.inflight = None;
                suggestions::refresh_suggestions(s, tx);
                changed = true;
            }
            Err(TryRecvError::Disconnected) => s.mentions.inflight = None,
            Err(TryRecvError::Empty) => {}
        }
    }
    changed
}

pub fn wire(s: &App, prompt: &mut Prompt) {
    let directory = s.mention_directory();
    let mut refs: Vec<PathAttachment> = Vec::new();
    for (range, id) in s.edit.pills() {
        let label = s.edit.text[range.clone()].to_owned();
        let mention = Mention { start: range.start, end: range.end, text: label };
        if let Some(path) = id.strip_prefix(FILE) {
            let abs = std::path::Path::new(&directory).join(path).to_string_lossy().into_owned();
            let name = opencode_kit::path::basename(path.trim_end_matches('/')).to_owned();
            refs.push(PathAttachment { name, mime: "text/plain".into(), path: abs, mentions: vec![mention] });
        } else if let Some(name) = id.strip_prefix(AGENT) {
            prompt.agents.push(AgentInput { name: name.to_owned(), mention: Some(mention) });
        }
    }
    if !refs.is_empty() {
        prompt.display_text = Some(prompt.text.clone());
        prompt.text = opencode_kit::prompt::path_lines(&prompt.text, &refs);
        prompt.attachments = refs;
    }
}

pub fn command(s: &App, prompt: &mut Prompt) {
    if let Some((name, args)) = slash::slash_command(s, &prompt.text) {
        prompt.command = Some(name);
        prompt.text = args;
    }
}

pub fn mentions_view(s: &App, p: &Pal, cx: &Cx<App>) -> Option<El> {
    let list = s.suggest.state.context()?;
    let query = list.query.clone();
    let active = list.active.id().map(str::to_owned);
    let rows = s.mention_rows(&query);
    let width = cx.layout_with("composer", |r| if r[2].is_finite() && r[2] > 0.0 { r[2].round().to_bits() } else { 0 }).map_or(0.0, f32::from_bits);
    let spec = ComposerPopupSpec {
        key: "mentions",
        label: "Mentions",
        empty: if s.mentions.inflight.is_some() { "Searching…" } else { "No matches" },
        width,
        boundary: suggestions::boundary(cx),
        search: None,
        section: None,
        style: ComposerPopupStyle::ListSurface,
    };
    Some(composer_popup_with(
        p,
        spec,
        rows.len(),
        |i| active.as_deref() == Some(rows[i].id.as_str()),
        |i| {
            let r = &rows[i];
            ComposerPopupRowRef {
                id: &r.id,
                key: Cow::Owned(format!("mention-{}", r.id)),
                label: Cow::Borrowed(&r.label),
                lead: None,
                description: Cow::Borrowed(&r.description),
                trail: ComposerRowTrailRef::None,
            }
        },
        |s: &mut App, id: &str, tx: &mut Tx| suggestions::suggest_pointed(s, id, tx),
        |s: &mut App, id: &str, tx: &mut Tx| suggestions::suggest_pick(s, id, tx),
    ))
}

pub fn overlays(s: &App, p: &Pal, cx: &Cx<App>) -> Vec<El> {
    let mut out: Vec<El> = slash::commands_view(s, p, cx).into_iter().collect();
    out.extend(mentions_view(s, p, cx));
    out
}

impl SuggestionsHost for App {
    fn suggest(&self) -> &Suggest {
        &self.suggest
    }
    fn suggest_mut(&mut self) -> &mut Suggest {
        &mut self.suggest
    }
    fn composer(&self) -> &TextEdit {
        &self.edit
    }
    fn composer_mut(&mut self) -> &mut TextEdit {
        &mut self.edit
    }
    fn prompts(&self) -> &PromptHistory {
        &self.history
    }
    fn history_key_blocked(&self) -> bool {
        self.pickers.open().is_some() || self.perm_menu.is_some()
    }
    fn mention_suggestion_ids(&self, query: &str) -> Vec<String> {
        self.mention_rows(query).into_iter().map(|r| r.id).collect()
    }
    fn slash_suggestion_ids(&self) -> Vec<String> {
        slash::slash_item_ids(self)
    }
    fn mention_whitespace_empty(&self, query: &str) -> bool {
        self.mentions.inflight.is_none() && self.mention_rows(query).is_empty()
    }
    fn pick_mention(&mut self, key: &str) {
        let label = if let Some(path) = key.strip_prefix(FILE) {
            format!("@{path}")
        } else if let Some(name) = key.strip_prefix(AGENT) {
            format!("@{name}")
        } else {
            return;
        };
        let caret = self.edit.range().1;
        let before = &self.edit.text[..caret];
        let Some((at, _)) = suggestions::mention_trigger(before, true) else { return };
        self.edit.replace_with_pill(at..caret, key.to_owned(), &label);
        self.edit.insert(" ");
    }
    fn pick_command(&mut self, id: &str, menu: bool, tx: &mut Tx) {
        slash::pick_command(self, id, menu, tx);
    }
    fn sync_mention_search(&mut self, _tx: &mut Tx) {
        let query = self.suggest.state.context().map(|l| l.query.clone());
        self.mentions.query = query.clone();
        let Some(query) = query else {
            self.mentions.inflight = None;
            return;
        };
        if self.mentions.answered.as_deref() == Some(query.as_str())
            || self.mentions.inflight.as_ref().is_some_and(|(q, _)| *q == query)
        {
            return;
        }
        let Some(server) = self.link().map(|l| l.server.clone()) else { return };
        let rx = find(server, self.mention_directory(), query.clone(), self.waker.clone());
        self.mentions.inflight = Some((query, rx));
    }
    fn close_mention_search(&mut self) {
        self.mentions = Mentions::default();
    }
}

impl SlashHost for App {
    fn slash(&self) -> &Slash {
        &self.slash
    }
    fn slash_mut(&mut self) -> &mut Slash {
        &mut self.slash
    }
    fn slash_suggest(&self) -> &Suggest {
        &self.suggest
    }
    fn slash_composer_mut(&mut self) -> &mut TextEdit {
        &mut self.edit
    }
    fn slash_directory(&self) -> String {
        self.mention_directory()
    }
    fn slash_prefetch_ready(&self) -> bool {
        self.link().is_some()
    }
    fn slash_live_server(&self) -> Option<Server> {
        self.link().map(|l| l.server.clone())
    }
    fn builtin_slash_stamp(&self) -> u64 {
        1 + self.plugins.list.iter().map(|p| p.commands.len() as u64).sum::<u64>()
    }
    fn builtin_slash_commands(&self) -> Vec<BuiltinSlashCommand> {
        let cmd = |id: &'static str, name: &str, title: &str, description: &str| BuiltinSlashCommand {
            id,
            name: name.into(),
            title: title.into(),
            description: description.into(),
            keys: Vec::new(),
            args: false,
            complete: None,
        };
        let mut out = vec![
            cmd("wyrda.new", "new", "New session", "Start a new session"),
            cmd("wyrda.review", "changes", "Toggle review", "Show or hide the review panel"),
            cmd("wyrda.pair", "pair", "Pair a device", "Show a one-time link and QR code to connect another device to this server"),
            cmd("wyrda.servers", "servers", "Servers", "Switch servers, or paste a pairing link to add one"),
            cmd("wyrda.steps", "steps", "Show steps", "Open the latest run's thoughts and tool calls"),
            cmd("wyrda.archive", "archive", "Archive session", "Archive this session; restore it from the archived list"),
            cmd("wyrda.archived", "archived", "Show archived", "Toggle the archived sessions and workspaces list"),
            cmd("wyrda.connect", "connect", "Connect provider", "Sign in to an inference provider or manage its accounts"),
            cmd("wyrda.tasks", "tasks", "Find task", "Search tmt tasks and their repos, with a preview"),
            cmd("wyrda.task-new", "task-new", "New task", "Create a tmt task: pick a base, a topic and repos"),
            cmd("wyrda.task-done", "task-done", "Close task", "Run tmt done on the task this workspace is in"),
        ];
        for id in &self.providers.shortcuts {
            let provider = id.trim_start_matches(crate::connect::PREFIX);
            let title = self.provider_title(provider);
            out.push(cmd(id, &format!("connect-{provider}"), &format!("Connect {title}"), &format!("Sign in to {title} or manage its accounts")));
        }
        out.extend(self.plugin_slash_commands());
        out
    }
    fn run_builtin_command(&mut self, id: &str, tx: &mut Tx) {
        if self.run_plugin_command(id) {
            tx.instant();
            return;
        }
        match id {
            "wyrda.new" => self.new_session(tx),
            "wyrda.review" => self.toggle_panel(Panel::Review, tx),
            "wyrda.pair" => self.open_pair(tx),
            "wyrda.servers" => self.open_servers(tx),
            "wyrda.steps" => crate::steps::open_latest(self, tx),
            "wyrda.archive" => match self.active.clone() {
                Some(id) => self.archive_session(&id, tx),
                None => self.status = Some("No session to archive".into()),
            },
            "wyrda.archived" => self.toggle_archived(tx),
            "wyrda.connect" => self.open_connect(None, tx),
            "wyrda.tasks" => self.open_tasks(tx),
            "wyrda.task-new" => self.open_task_create(tx),
            "wyrda.task-done" => self.open_task_close(tx),
            other if self.run_connect_command(other, tx) => {}
            _ => {}
        }
    }
    fn refresh_slash_suggestions(&mut self, tx: &mut Tx) {
        suggestions::refresh_suggestions(self, tx);
    }
}
