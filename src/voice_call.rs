use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use opencode_kit::client::{Prompt, Write};
use opencode_kit::model::{CompactionStatus, Message, Part, Transcript};
use opencode_pickers::PickerHost;
use opencode_ui::widgets::{BODY, LABEL};
use rune::{Align, Cursor, El, Key, KeyEvent, SecretInput, Side, TextEdit, Tx, col, el, row, secret_input, text};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use session_view::palette::{Elevate, Pal};

use crate::app::App;
use crate::voice_audio::{AudioEngine, AudioEvent};
use crate::voice_realtime::{RealtimeClient, RealtimeCommand as Command, RealtimeEvent as Event, ToolDef};

const DEFAULT_MODEL: &str = "gpt-realtime-2.1";
const TICK: Duration = Duration::from_millis(25);

fn default_model() -> String { DEFAULT_MODEL.into() }

#[derive(Clone, Serialize, Deserialize)]
struct Settings {
    #[serde(default = "default_model")]
    model: String,
    #[serde(default)]
    api_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    voice: Option<String>,
}

impl Default for Settings {
    fn default() -> Self { Self { model: default_model(), api_key: String::new(), voice: None } }
}

impl Settings {
    fn load() -> Result<Self, String> {
        let path = crate::paths::state_dir().ok_or("No state directory")?.join("voice.toml");
        Self::load_from(&path)
    }

    fn load_from(path: &std::path::Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(body) => toml::from_str(&body).map_err(|_| "Couldn't read voice settings: invalid TOML".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("Couldn't read voice settings: {e}")),
        }
    }

    fn save(&self) -> Result<(), String> {
        let path = crate::paths::state_dir().ok_or("No state directory")?.join("voice.toml");
        self.save_to(&path)
    }

    fn save_to(&self, path: &std::path::Path) -> Result<(), String> {
        let body = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::paths::write_private(path, &body).map_err(|e| format!("Couldn't save voice settings: {e}"))
    }

    fn configured(&self) -> bool { !self.model.trim().is_empty() && !self.api_key.trim().is_empty() }
}

struct Setup {
    model: TextEdit,
    key: SecretInput,
    saved: Settings,
    error: Option<String>,
}

impl Setup {
    fn settings(&self) -> Result<Settings, String> {
        let model = self.model.text.trim().to_owned();
        if model.is_empty() { return Err("Enter a model.".into()); }
        let key = self.key.expose_secret(|v| v.trim().to_owned());
        let api_key = if key.is_empty() { self.saved.api_key.clone() } else { key };
        if api_key.trim().is_empty() { return Err("Enter an OpenAI API key.".into()); }
        Ok(Settings { model, api_key, voice: self.saved.voice.clone() })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status { Connecting, Live, Ended, Error }

struct Pending {
    session: String,
    call_id: String,
    baseline: usize,
    waiting_notified: bool,
}

struct Call {
    status: Status,
    error: Option<String>,
    audio: Option<AudioEngine>,
    audio_rx: Receiver<AudioEvent>,
    client: Option<RealtimeClient>,
    events: Receiver<Event>,
    muted: bool,
    user: String,
    speaking: bool,
    assistant: String,
    assistant_framing: Option<String>,
    new_assistant: bool,
    transcript_delta: Vec<String>,
    handoffs: crate::voice::Handoffs,
    pending: Vec<Pending>,
    instructions: String,
}

#[derive(Default)]
pub struct State {
    setup: Option<Setup>,
    call: Option<Call>,
}

impl State {
    pub fn setup_open(&self) -> bool { self.setup.is_some() }
    pub fn active(&self) -> bool { self.call.as_ref().is_some_and(|call| call.client.is_some()) }
}

fn focus_setup(s: &mut App, key: bool, tx: &mut Tx) {
    if let Some(setup) = &mut s.voice_call.setup {
        setup.model.focused = !key;
        setup.key.set_focused(key);
        tx.focus(if key { "voice-key" } else { "voice-model" }, tx.focus_visible());
        tx.instant();
    }
}

fn close_setup(s: &mut App, tx: &mut Tx) {
    s.voice_call.setup = None;
    s.focus_prompt(tx);
    tx.animated();
}

fn open_setup(s: &mut App, settings: Settings, tx: &mut Tx) {
    let model = if settings.model.trim().is_empty() { DEFAULT_MODEL } else { &settings.model };
    let mut edit = TextEdit::new(model);
    edit.focused = true;
    edit.set_caret(model.len());
    s.edit.focused = false;
    s.voice_call.setup = Some(Setup { model: edit, key: SecretInput::empty(), saved: settings, error: None });
    tx.focus("voice-model", tx.focus_visible());
    tx.animated();
}

fn submit_setup(s: &mut App, tx: &mut Tx) {
    let Some(setup) = &mut s.voice_call.setup else { return };
    let settings = match setup.settings() {
        Ok(settings) => settings,
        Err(error) => { setup.error = Some(error); tx.instant(); return; }
    };
    if let Err(e) = settings.save() {
        setup.error = Some(e);
        tx.instant();
        return;
    }
    close_setup(s, tx);
    start(s, settings, tx);
}

fn toggle(s: &mut App, tx: &mut Tx) {
    if s.voice_call.call.is_some() {
        end(s, tx);
        return;
    }
    match Settings::load() {
        Ok(settings) if settings.configured() => start(s, settings, tx),
        Ok(settings) => open_setup(s, settings, tx),
        Err(e) => {
            s.fail("Voice call settings unavailable", e);
            tx.instant();
        }
    }
}

fn configure(s: &mut App, tx: &mut Tx) {
    match Settings::load() {
        Ok(settings) => { end(s, tx); open_setup(s, settings, tx); }
        Err(e) => { s.fail("Voice call settings unavailable", e); tx.instant(); }
    }
}

fn start(s: &mut App, settings: Settings, tx: &mut Tx) {
    crate::dictation::cancel(s);
    let (audio, audio_rx) = match AudioEngine::start() {
        Ok(result) => result,
        Err(e) => {
            let (_, audio_rx) = channel();
            let (_, events) = channel();
            s.voice_call.call = Some(Call {
                status: Status::Error, error: Some(e), audio: None, audio_rx, client: None, events,
                muted: false, user: String::new(), speaking: false, assistant: String::new(), assistant_framing: None,
                new_assistant: true, transcript_delta: Vec::new(), handoffs: Default::default(),
                pending: Vec::new(), instructions: String::new(),
            });
            tx.instant();
            return;
        }
    };
    let instructions = instructions(s);
    let (event_tx, events) = channel();
    let client = RealtimeClient::connect(settings.api_key, settings.model, instructions.clone(), tools(), event_tx);
    s.voice_call.call = Some(Call {
        status: Status::Connecting, error: None, audio: Some(audio), audio_rx, client: Some(client), events,
        muted: false, user: String::new(), speaking: false, assistant: String::new(), assistant_framing: None,
        new_assistant: true, transcript_delta: Vec::new(), handoffs: Default::default(),
        pending: Vec::new(), instructions,
    });
    tx.request_poll();
    tx.instant();
}

fn stop(call: &mut Call) {
    if let Some(client) = call.client.take() { client.close(); }
    if let Some(audio) = call.audio.take() { audio.stop(); }
}

fn end(s: &mut App, tx: &mut Tx) {
    if let Some(mut call) = s.voice_call.call.take() { stop(&mut call); }
    tx.instant();
}

fn mute(s: &mut App, tx: &mut Tx) {
    if let Some(call) = &mut s.voice_call.call {
        call.muted = !call.muted;
        if let Some(audio) = &call.audio { audio.set_muted(call.muted); }
        tx.instant();
    }
}

fn overlay_open(s: &App) -> bool {
    s.search.is_open()
        || s.popup.is_open()
        || s.find.is_focused()
        || s.find.is_open()
        || s.help
        || s.plugin_dialog.is_some()
        || s.plugin_field.focused
        || s.pair.is_some()
        || s.tag_picker.is_some()
        || s.task_picker.is_some()
        || s.dir_prompt.is_some()
        || s.rename.is_some()
        || s.filter_ui.is_some()
        || s.servers_dialog.is_some()
        || s.providers.connect.is_open()
        || s.mcp_modal_open()
        || s.pickers.open().is_some()
        || s.perm_menu.is_some()
        || s.view.diagram.is_open()
        || s.confirm.is_some()
        || s.dictation.active()
}

pub fn key_capture(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.voice_call.setup.is_some() {
        match ev.key {
            Key::Escape if !s.voice_call.setup.as_ref().is_some_and(|setup| setup.model.is_composing()) => close_setup(s, tx),
            Key::Enter if !s.voice_call.setup.as_ref().is_some_and(|setup| setup.model.is_composing()) => submit_setup(s, tx),
            Key::Tab if !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd => {
                let next_key = tx.focused() != Some("voice-key");
                focus_setup(s, next_key, tx);
            }
            _ => return false,
        }
        return true;
    }
    if s.voice_call.call.is_some() && ev.key == Key::Escape && !overlay_open(s) {
        end(s, tx);
        return true;
    }
    false
}

fn session_title(s: &App, id: &str) -> String {
    s.session(id).map(|info| info.title.to_string()).unwrap_or_else(|| "New session".into())
}

fn context_summary(s: &App, session: Option<&str>) -> String {
    let project = Path::new(&s.directory).file_name().and_then(|name| name.to_str()).filter(|name| !name.is_empty()).unwrap_or(&s.directory);
    let Some(id) = session else { return format!("New session draft in project \"{project}\"."); };
    let mut summary = format!("Session \"{}\" in project \"{project}\".", session_title(s, id));
    if s.pending.iter().any(|p| p.session() == id) {
        summary.push_str(" Waiting on user input in the app.");
    }
    summary
}

fn compaction_mark(t: Option<&Transcript>) -> Option<String> {
    t?.messages.iter().rev().find_map(|message| match message {
        Message::Compaction(compaction) if compaction.status == CompactionStatus::Completed => Some(compaction.id.clone()),
        _ => None,
    })
}

fn instructions(s: &App) -> String {
    let context = s.active.as_deref().map(|id| format!("Active session: {} ({}), {}.", session_title(s, id), id,
        if s.pending.iter().any(|p| p.session() == id) { "waiting for input" } else if s.busy.contains(id) { "working" } else { "idle" }))
        .unwrap_or_else(|| "No active session; a new session will be created when work is delegated.".into());
    format!("You are the OpenCode voice assistant. Speak naturally and concisely in one to three sentences. Do not speak markdown, code, paths, or IDs. Delegate requests for work with delegate, then briefly acknowledge that work started without claiming it is done. Never claim work is done until a [Session update] reports the result. Use read_session for status questions. Ignore side chatter not addressed to you. Do not speak until the user speaks. {context}")
}

fn tools() -> Vec<ToolDef> {
    vec![
        ToolDef { name: "delegate".into(), description: "Send the user's work request to the coding session.".into(), parameters: json!({
            "type":"object", "properties":{"instruction":{"type":"string","description":"The user's request, written as clear instructions for the coding session"}},
            "required":["instruction"], "additionalProperties":false
        }) },
        ToolDef { name: "read_session".into(), description: "Read the current coding session's status and latest reply.".into(), parameters: json!({
            "type":"object", "properties":{"session_id":{"type":"string"}}, "additionalProperties":false
        }) },
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DelegateArgs { instruction: String }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs { session_id: Option<String> }

fn assistant_count(t: Option<&Transcript>) -> usize {
    t.map_or(0, |t| t.messages.iter().filter(|m| matches!(m, Message::Assistant(_))).count())
}

fn last_assistant_since(t: Option<&Transcript>, baseline: usize) -> Option<String> {
    let t = t?;
    t.messages.iter().filter_map(|message| match message { Message::Assistant(a) => Some(a), _ => None })
        .skip(baseline).filter_map(|a| {
        let parts: Vec<_> = a.parts.iter().filter_map(|p| match p {
            Part::Text { text } => Some(text.as_cow().into_owned()),
            _ => None,
        }).collect();
        let joined = parts.join("\n");
        (!joined.trim().is_empty()).then_some(joined)
    }).last()
}

fn last_assistant(t: Option<&Transcript>) -> Option<String> { last_assistant_since(t, 0) }

fn truncated(text: &str) -> String { text.chars().take(1000).collect() }

fn read_session(s: &mut App, id: Option<&str>) -> Value {
    let Some(id) = id.map(str::to_owned).or_else(|| s.active.clone()) else { return json!({"status":"no active session"}) };
    if s.session(&id).is_none() && s.active.as_deref() != Some(id.as_str()) {
        return json!({"error":"session not found"});
    }
    if !s.transcripts.contains_key(&id) {
        if s.link().is_none() { return json!({"error":"OpenCode is not connected"}); }
        s.request_session(&id);
        return json!({"error":"session is loading; try again shortly"});
    }
    let pending = s.pending.iter().filter(|p| p.session() == id.as_str()).count();
    json!({"id":id, "title":session_title(s, &id), "busy":s.busy.contains(&id), "waiting":pending > 0,
        "pending_requests":pending, "last_assistant":last_assistant(s.transcripts.get(&id)).map(|v| truncated(&v))})
}

fn delegate(s: &mut App, call: &mut Call, call_id: &str, instruction: &str, tx: &mut Tx) -> Value {
    let instruction = instruction.trim();
    if instruction.is_empty() { return json!({"error":"instruction is required"}); }
    if let Some(pending) = call.pending.iter().find(|p| p.call_id == call_id) {
        return json!({"status":"sent", "session":session_title(s, &pending.session)});
    }
    if s.link().is_none() { return json!({"error":"OpenCode is not connected"}); }
    if let Some(id) = s.active.clone() && !s.transcripts.contains_key(&id) {
        s.request_session(&id);
        return json!({"error":"session is loading; try again shortly"});
    }
    let mid = opencode_kit::client::message_id();
    let sel = s.selection();
    let variant = s.pickers.resolve_variant_ref(&sel.agent, &sel.model.provider, &sel.model.id, &sel.model.variant, sel.effort, || false).to_owned();
    let active = s.active.clone();
    let target = active.clone().unwrap_or_else(opencode_kit::client::session_id);
    let compaction = compaction_mark(s.transcripts.get(&target));
    let header = call.handoffs.header(&target, compaction.as_deref(), Instant::now());
    let context = context_summary(s, active.as_deref());
    let framed = crate::voice::format_handoff(&crate::voice::Handoff {
        instruction,
        transcript_delta: &call.transcript_delta,
        voice: call.assistant_framing.as_deref(),
        context: Some(&context),
        header,
        call_log_attached: false,
    });
    let mut prompt = Prompt { id: Some(mid.clone()), text: framed, ..Prompt::default() };
    if !sel.agent.is_empty() { prompt.agent = Some(sel.agent.clone()); }
    if !sel.model.id.is_empty() {
        let mut model = sel.model.clone();
        model.variant = variant;
        prompt.model = Some(model);
    }
    let session = match active {
        Some(session) => {
            if s.is_archived(&session) { s.restore_session(&session, tx); }
            s.write(Write::Send { session: session.clone(), prompt: prompt.clone() });
            session
        }
        None => {
            s.write(Write::StartAs { session: target.clone(), directory: s.directory.clone(), prompt: prompt.clone() });
            s.transcripts.insert(target.clone(), Transcript::new(target.clone(), Vec::new()));
            s.note_transcript_changed(&target);
            s.active = Some(target.clone());
            s.drafts.remove(crate::app::DRAFT_KEY);
            target
        }
    };
    let baseline = assistant_count(s.transcripts.get(&session));
    if let Some(t) = s.transcripts.get_mut(&session) {
        t.messages.push(Message::User { id: mid, text: prompt.text.into() });
        s.note_transcript_changed(&session);
    }
    s.set_busy(&session, true);
    call.pending.push(Pending { session: session.clone(), call_id: call_id.into(), baseline, waiting_notified: false });
    call.transcript_delta.clear();
    call.assistant_framing = None;
    tx.instant();
    json!({"status":"sent", "session":session_title(s, &session)})
}

fn tool_call(s: &mut App, call: &mut Call, call_id: String, name: &str, arguments: &str, tx: &mut Tx) {
    let result = match name {
        "delegate" => match serde_json::from_str::<DelegateArgs>(arguments) {
            Ok(args) => delegate(s, call, &call_id, &args.instruction, tx),
            Err(_) => json!({"error":"invalid delegate arguments"}),
        },
        "read_session" => match serde_json::from_str::<ReadArgs>(arguments) {
            Ok(args) => read_session(s, args.session_id.as_deref()),
            Err(_) => json!({"error":"invalid read_session arguments"}),
        },
        _ => json!({"error":"unknown tool"}),
    };
    if let Some(client) = &call.client {
        client.send(Command::FunctionOutput { call_id, output: result.to_string() });
        client.send(Command::CreateResponse);
    }
}

fn delegation_result(s: &App, pending: &Pending) -> Option<String> {
    if s.busy.contains(&pending.session) || s.pending.iter().any(|p| p.session() == pending.session) {
        return None;
    }
    last_assistant_since(s.transcripts.get(&pending.session), pending.baseline)
}

fn notify_pending(s: &App, call: &mut Call) {
    let Some(client) = &call.client else { return };
    let mut completed = Vec::new();
    let mut notified: Vec<String> = call.pending.iter().filter(|p| p.waiting_notified).map(|p| p.session.clone()).collect();
    for pending in &mut call.pending {
        let session = &pending.session;
        let waiting = s.pending.iter().any(|p| p.session() == session);
        if waiting && !pending.waiting_notified {
            if !notified.contains(session) {
                client.send(Command::Context(format!("[Session update] {} is waiting for the user's input or permission. Tell the user briefly.", session_title(s, session))));
                client.send(Command::CreateResponse);
                notified.push(session.clone());
            }
            pending.waiting_notified = true;
        }
        if let Some(reply) = delegation_result(s, pending) && !completed.contains(session) {
            client.send(Command::Context(format!("[Session update] {} replied: {}. Speak a brief summary without markdown, code, paths or IDs.", session_title(s, session), truncated(&reply))));
            client.send(Command::CreateResponse);
            completed.push(session.clone());
        }
    }
    call.pending.retain(|p| !completed.contains(&p.session) && (s.transcripts.contains_key(&p.session) || s.session(&p.session).is_some()));
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let Some(mut call) = s.voice_call.call.take() else { return false };
    if call.client.is_none() {
        s.voice_call.call = Some(call);
        return false;
    }
    let mut changed = false;
    let mut failure = None;
    for _ in 0..128 {
        match call.audio_rx.try_recv() {
            Ok(AudioEvent::Mic(pcm)) => if !call.muted && let Some(client) = &call.client { client.send(Command::AppendAudio(pcm)); },
            Ok(AudioEvent::Error(e)) => { failure = Some((Status::Error, e)); break; }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => { failure = Some((Status::Error, "Audio stopped unexpectedly".into())); break; }
        }
    }
    for _ in 0..128 {
        if failure.is_some() { break; }
        let event = match call.events.try_recv() {
            Ok(event) => event,
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => { failure = Some((Status::Error, "Voice connection stopped unexpectedly".into())); break; }
        };
        changed = true;
        match event {
            Event::Connected => call.status = Status::Live,
            Event::Disconnected(e) => failure = Some((Status::Ended, e)),
            Event::Error(e) => failure = Some((Status::Error, e)),
            Event::SpeechStarted => {
                if let Some(audio) = &call.audio { audio.clear(); }
                call.user.clear();
                call.speaking = true;
                call.assistant_framing = None;
            }
            Event::SpeechStopped => call.speaking = false,
            Event::InputTranscriptDelta(delta) => call.user.push_str(&delta),
            Event::InputTranscriptDone(text) => { call.user = text.clone(); if !text.trim().is_empty() { call.transcript_delta.push(format!("user: {text}")); } }
            Event::OutputTranscriptDelta(delta) => {
                if call.new_assistant { call.assistant.clear(); call.new_assistant = false; call.assistant_framing = None; }
                call.assistant.push_str(&delta);
            }
            Event::OutputTranscriptDone(text) => {
                call.assistant = text.clone();
                call.new_assistant = true;
                if text.trim().is_empty() {
                    call.assistant_framing = None;
                } else {
                    call.transcript_delta.push(format!("assistant: {text}"));
                    call.assistant_framing = Some(text);
                }
            }
            Event::OutputAudio(pcm) => if let Some(audio) = &call.audio { audio.play(&pcm); },
            Event::FunctionCall { call_id, name, arguments } => tool_call(s, &mut call, call_id, &name, &arguments, tx),
            Event::ResponseDone => call.assistant_framing = None,
        }
    }
    if let Some((status, error)) = failure {
        stop(&mut call);
        call.status = status;
        call.error = (!error.is_empty()).then_some(error);
        changed = true;
    } else {
        let current = instructions(s);
        if current != call.instructions {
            if let Some(client) = &call.client { client.send(Command::UpdateInstructions(current.clone())); }
            call.instructions = current;
        }
        notify_pending(s, &mut call);
        tx.wake_after(TICK);
    }
    s.voice_call.call = Some(call);
    changed
}

pub fn toolbar(s: &App, p: &Pal) -> El {
    let active = s.voice_call.call.is_some();
    row().key("voice-call-button").role("button").label(if active { "End voice call" } else { "Start voice call" })
        .size(28.0, 28.0).center().radius(6.0).fill(if active { p.row_active } else { p.bg_base })
        .hover_fill(p.hover).cursor(Cursor::Pointer).on_press(toggle)
        .child(text("☎").font(BODY).color(if active { p.accent } else { p.icon }))
}

fn button(p: &Pal, key: &'static str, label: &'static str, action: fn(&mut App, &mut Tx)) -> El {
    row().key(key).role("button").label(label).px(10.0).h(28.0).center_y().radius(6.0)
        .fill(p.row_active).hover_fill(p.hover).cursor(Cursor::Pointer).on_press(action)
        .child(text(label).font(LABEL).color(p.text))
}

fn call_card(s: &App, p: &Pal, call: &Call) -> El {
    let status = match call.status { Status::Connecting => "Connecting…", Status::Live => "Live", Status::Ended => "Ended", Status::Error => "Error" };
    let title = s.active.as_deref().map(|id| session_title(s, id)).unwrap_or_else(|| "New session".into());
    let mut card = col().key("voice-call-card").w(340.0).padding(12.0).gap(8.0).radius(8.0).fill(p.layer1).elevate(p.floating)
        .child(row().w_full().center_y().child(text("Voice call").font(BODY).color(p.text))
            .child(el().grow(1.0)).child(text(status).font(LABEL).color(if call.status == Status::Error { p.danger } else { p.muted })))
        .child(text(title).font(LABEL).color(p.muted).max_lines(1));
    if let Some(e) = &call.error { card = card.child(text(e.clone()).font(LABEL).color(p.danger).wrap()); }
    if call.speaking && call.user.is_empty() { card = card.child(text("Listening…").font(LABEL).color(p.muted)); }
    if !call.user.is_empty() { card = card.child(text(format!("You: {}", call.user)).font(LABEL).color(p.text).max_lines(3)); }
    if !call.assistant.is_empty() { card = card.child(text(format!("Assistant: {}", call.assistant)).font(LABEL).color(p.text).max_lines(3)); }
    let mut actions = row().gap(8.0);
    if call.client.is_some() { actions = actions.child(button(p, "voice-mute", if call.muted { "Unmute" } else { "Mute" }, mute)); }
    if call.client.is_none() { actions = actions.child(button(p, "voice-settings", "Settings", configure)); }
    actions = actions.child(button(p, "voice-end", if call.client.is_some() { "End" } else { "Dismiss" }, end));
    let card = card.child(actions);
    if s.panel_fullscreen() || crate::term::shown(s).is_some() {
        card.absolute((s.window_w - 356.0).max(8.0), 52.0)
    } else {
        card.anchored_fit("voice-call-button".to_owned(), Side::Top, Align::End, 8.0)
    }
}

fn setup_card(p: &Pal, setup: &Setup) -> El {
    let model = opencode_ui::popover::search_field(p, "voice-model", &setup.model, "Realtime model")
        .on_edit(|s: &mut App| &mut s.voice_call.setup.as_mut().expect("voice setup").model);
    let placeholder = if setup.saved.api_key.is_empty() { "OpenAI API key" } else { "Saved key — leave blank to keep" };
    let key = secret_input(&setup.key, BODY).key("voice-key").single_line().grow(1.0).shrink().min_w(0.0)
        .label("OpenAI API key").placeholder(placeholder, p.faint).color(p.text).caret(p.text, p.selection)
        .selection_style(p.field_selection).on_secret_edit(|s: &mut App| &mut s.voice_call.setup.as_mut().expect("voice setup").key);
    let mut card = col().key("voice-setup-body").w(440.0).px(16.0).py(14.0).gap(10.0)
        .child(text("Voice call").font(opencode_ui::dialog::TITLE).color(p.text))
        .child(text("Model").font(LABEL).color(p.text))
        .child(row().w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(model))
        .child(text("OpenAI API key").font(LABEL).color(p.text))
        .child(row().w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(key));
    if let Some(error) = &setup.error { card = card.child(text(error.clone()).font(LABEL).color(p.danger).wrap()); }
    card.child(row().gap(8.0).child(button(p, "voice-cancel", "Cancel", close_setup)).child(button(p, "voice-start", "Save & start", submit_setup)))
}

pub fn overlays(s: &App, p: &Pal) -> Vec<El> {
    let mut out = Vec::new();
    if let Some(call) = &s.voice_call.call { out.push(call_card(s, p, call)); }
    if let Some(setup) = &s.voice_call.setup { out.extend(crate::ui::dialog("voice-setup", p, setup_card(p, setup), Some(120.0), close_setup)); }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    fn escape() -> KeyEvent { KeyEvent { key: Key::Escape, mods: Mods::NONE } }

    fn call(client: Option<RealtimeClient>) -> Call {
        let (_, audio_rx) = channel();
        let (_, events) = channel();
        Call {
            status: if client.is_some() { Status::Live } else { Status::Ended },
            error: None, audio: None, audio_rx, client, events, muted: false, user: String::new(), speaking: false,
            assistant: String::new(), assistant_framing: None, new_assistant: true, transcript_delta: Vec::new(),
            handoffs: Default::default(), pending: Vec::new(), instructions: String::new(),
        }
    }

    #[test]
    fn settings_defaults_and_round_trip() {
        let settings: Settings = toml::from_str("api_key = 'secret'").unwrap();
        assert_eq!(settings.model, DEFAULT_MODEL);
        let loaded: Settings = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        assert_eq!(loaded.api_key, "secret");
        assert!(loaded.configured());
    }

    #[test]
    fn settings_file_is_private_and_preserves_voice() {
        let dir = crate::testing::temp_dir("voice-settings");
        let path = dir.join("voice.toml");
        let settings = Settings { model: "model".into(), api_key: "key".into(), voice: Some("voice".into()) };
        settings.save_to(&path).unwrap();
        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!(loaded.model, "model");
        assert_eq!(loaded.api_key, "key");
        assert_eq!(loaded.voice.as_deref(), Some("voice"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn invalid_settings_error_does_not_expose_key() {
        let dir = crate::testing::temp_dir("voice-settings-invalid");
        let path = dir.join("voice.toml");
        std::fs::write(&path, "api_key = 'secret-value' extra").unwrap();
        let error = Settings::load_from(&path).err().unwrap();
        assert!(!error.contains("secret-value"));
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn blank_key_keeps_saved_key_and_missing_key_is_rejected() {
        let mut setup = Setup { model: TextEdit::new("model"), key: SecretInput::empty(),
            saved: Settings { api_key: "saved".into(), ..Settings::default() }, error: None };
        assert_eq!(setup.settings().unwrap().api_key, "saved");
        setup.saved.api_key.clear();
        assert!(setup.settings().is_err());
        setup.key.replace_str("replacement");
        assert_eq!(setup.settings().unwrap().api_key, "replacement");
    }

    #[test]
    fn tool_arguments_reject_unexpected_fields() {
        assert!(serde_json::from_str::<DelegateArgs>(r#"{"instruction":"test"}"#).is_ok());
        assert!(serde_json::from_str::<DelegateArgs>(r#"{"instruction":"test","extra":1}"#).is_err());
        assert!(serde_json::from_str::<ReadArgs>("{}").is_ok());
    }

    #[test]
    fn read_session_loads_missing_transcript_without_reporting_idle() {
        let mut s = crate::testing::app_with(&["ses_a"]);
        s.active = Some("ses_a".into());
        assert_eq!(read_session(&mut s, None)["error"], "OpenCode is not connected");
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        assert_eq!(read_session(&mut s, None)["error"], "session is loading; try again shortly");
        assert!(s.pending_sessions.contains("ses_a"));
    }

    #[test]
    fn assistant_replies_respect_the_delegation_baseline() {
        let messages = opencode_kit::model::parse_messages(&json!({"data": [
            {"id":"a", "type":"assistant", "time":{"created":1}, "content":[{"type":"text","text":"Old reply"}]},
            {"id":"b", "type":"assistant", "time":{"created":2}, "content":[]}
        ]}));
        let mut transcript = Transcript::new("ses_a".into(), messages);
        assert_eq!(assistant_count(Some(&transcript)), 2);
        assert_eq!(last_assistant_since(Some(&transcript), 1), None);
        transcript.messages.extend(opencode_kit::model::parse_messages(&json!({"data": [
            {"id":"c", "type":"assistant", "time":{"created":3}, "content":[{"type":"text","text":"New reply"}]}
        ]})));
        assert_eq!(last_assistant_since(Some(&transcript), 2).as_deref(), Some("New reply"));
    }

    #[test]
    fn completion_waits_for_session_to_finish_and_not_be_waiting() {
        let mut s = crate::testing::app_with(&["ses_a"]);
        let messages = opencode_kit::model::parse_messages(&json!({"data": [
            {"id":"a", "type":"assistant", "time":{"created":1}, "content":[{"type":"text","text":"Done"}]}
        ]}));
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), messages));
        let pending = Pending { session: "ses_a".into(), call_id: "call_1".into(), baseline: 0, waiting_notified: false };
        s.busy.insert("ses_a".into());
        assert_eq!(delegation_result(&s, &pending), None);
        s.busy.clear();
        let permission = opencode_kit::model::parse_permission(&json!({"id":"per_1", "sessionID":"ses_a", "action":"bash", "resources":[], "message":"Allow?", "save":[]}));
        s.pending.extend(permission);
        assert_eq!(delegation_result(&s, &pending), None);
        s.pending.clear();
        assert_eq!(delegation_result(&s, &pending).as_deref(), Some("Done"));
        s.transcripts.clear();
        assert_eq!(delegation_result(&s, &pending), None);
    }

    #[test]
    fn delegation_preserves_draft_and_reports_session_status() {
        let mut s = crate::testing::app_with(&["ses_a"]);
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        s.active = Some("ses_a".into());
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
        s.edit = TextEdit::new("keep my draft");
        let (_, audio_rx) = channel();
        let (_, events) = channel();
        let mut call = Call { status: Status::Live, error: None, audio: None, audio_rx, client: None, events, muted: false,
            user: String::new(), speaking: false, assistant: String::new(), assistant_framing: None, new_assistant: true,
            transcript_delta: Vec::new(), handoffs: Default::default(), pending: Vec::new(), instructions: String::new() };
        let result = delegate(&mut s, &mut call, "call_1", "Fix the test", &mut Tx::default());
        assert_eq!(result["status"], "sent");
        assert_eq!(s.edit.text, "keep my draft");
        assert_eq!(read_session(&mut s, None)["busy"], true);
        assert_eq!(call.pending.len(), 1);
        assert!(matches!(&s.transcripts["ses_a"].messages[0], Message::User { text, .. } if text.with_str(crate::voice::is_delegation)));
        assert_eq!(delegate(&mut s, &mut call, "call_1", "Fix the test", &mut Tx::default())["status"], "sent");
        assert_eq!(s.transcripts["ses_a"].messages.len(), 1);
    }

    #[test]
    fn delegation_creates_a_session_without_clearing_the_draft() {
        let mut s = crate::testing::app_with(&[]);
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        s.edit = TextEdit::new("keep my draft");
        let (_, audio_rx) = channel();
        let (_, events) = channel();
        let mut call = Call { status: Status::Live, error: None, audio: None, audio_rx, client: None, events, muted: false,
            user: String::new(), speaking: false, assistant: String::new(), assistant_framing: None, new_assistant: true,
            transcript_delta: Vec::new(), handoffs: Default::default(), pending: Vec::new(), instructions: String::new() };
        assert_eq!(delegate(&mut s, &mut call, "call_1", "Fix the test", &mut Tx::default())["status"], "sent");
        let id = s.active.as_deref().unwrap();
        assert!(s.busy.contains(id));
        assert_eq!(s.edit.text, "keep my draft");
        assert_eq!(call.pending[0].session, id);
    }

    #[test]
    fn escape_ends_an_active_voice_call() {
        let mut s = crate::testing::app();
        let mut tx = Tx::default();
        s.voice_call.call = Some(call(Some(RealtimeClient::stub())));
        assert!(s.voice_call.active());
        assert!(key_capture(&mut s, &escape(), &mut tx));
        assert!(s.voice_call.call.is_none());
        assert!(!s.voice_call.active());
    }

    #[test]
    fn escape_dismisses_an_ended_call_card() {
        let mut s = crate::testing::app();
        let mut tx = Tx::default();
        s.voice_call.call = Some(call(None));
        assert!(!s.voice_call.active());
        assert!(key_capture(&mut s, &escape(), &mut tx));
        assert!(s.voice_call.call.is_none());
    }

    #[test]
    fn escape_closes_voice_setup_without_starting_a_call() {
        let mut s = crate::testing::app();
        let mut tx = Tx::default();
        open_setup(&mut s, Settings::default(), &mut tx);
        assert!(key_capture(&mut s, &escape(), &mut tx));
        assert!(!s.voice_call.setup_open());
        assert!(s.voice_call.call.is_none());
    }

    #[test]
    fn non_escape_keys_do_not_end_an_active_voice_call() {
        let mut s = crate::testing::app();
        let mut tx = Tx::default();
        s.voice_call.call = Some(call(Some(RealtimeClient::stub())));
        assert!(!key_capture(&mut s, &KeyEvent { key: Key::Enter, mods: Mods::NONE }, &mut tx));
        assert!(!key_capture(&mut s, &KeyEvent { key: Key::Text("a".into()), mods: Mods::NONE }, &mut tx));
        assert!(s.voice_call.call.is_some());
    }

    #[test]
    fn open_overlay_keeps_escape_during_a_voice_call() {
        let mut s = crate::testing::app();
        let mut tx = Tx::default();
        s.voice_call.call = Some(call(Some(RealtimeClient::stub())));
        s.help = true;
        assert!(!key_capture(&mut s, &escape(), &mut tx));
        assert!(s.voice_call.call.is_some());
    }

    fn live_call() -> Call {
        let (_, audio_rx) = channel();
        let (_, events) = channel();
        Call { status: Status::Live, error: None, audio: None, audio_rx, client: None, events, muted: false,
            user: String::new(), speaking: false, assistant: String::new(), assistant_framing: None, new_assistant: true,
            transcript_delta: Vec::new(), handoffs: Default::default(), pending: Vec::new(), instructions: String::new() }
    }

    fn last_user_prompt(s: &App, session: &str) -> String {
        s.transcripts[session].messages.iter().rev().find_map(|m| match m {
            Message::User { text, .. } => Some(text.with_str(str::to_owned)),
            _ => None,
        }).unwrap()
    }

    fn handoff_body(text: &str) -> Value {
        serde_json::from_str(text.split_once('\n').unwrap().1).unwrap()
    }

    #[test]
    fn delegations_use_full_then_continued_headers_and_reset_after_compaction() {
        let mut s = crate::testing::app_with(&["ses_a"]);
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        s.active = Some("ses_a".into());
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
        let mut call = live_call();
        call.assistant_framing = Some("Checking the upload test.".into());
        call.transcript_delta.push("user: check the upload test".into());
        let context = context_summary(&s, Some("ses_a"));
        assert_eq!(delegate(&mut s, &mut call, "call_1", "Fix the test", &mut Tx::default())["status"], "sent");
        let first = last_user_prompt(&s, "ses_a");
        assert!(first.starts_with(&format!("{}\n{{", crate::voice::HEADER)));
        let body = handoff_body(&first);
        assert_eq!(body["instruction"], "Fix the test");
        assert_eq!(body["voice"], "Checking the upload test.");
        assert_eq!(body["transcript_delta"], json!(["user: check the upload test"]));
        assert_eq!(body["context"], context);
        assert!(call.transcript_delta.is_empty());
        assert!(call.assistant_framing.is_none());
        assert_eq!(delegate(&mut s, &mut call, "call_2", "and open a PR", &mut Tx::default())["status"], "sent");
        let second = last_user_prompt(&s, "ses_a");
        assert!(second.starts_with(&format!("{}\n{{", crate::voice::CONTINUED_HEADER)));
        let body = handoff_body(&second);
        assert_eq!(body["instruction"], "and open a PR");
        assert_eq!(body["transcript_delta"], json!([]));
        assert!(body.get("voice").is_none());
        s.transcripts.get_mut("ses_a").unwrap().messages.push(Message::Compaction(opencode_kit::model::Compaction {
            id: "cmp_1".into(), status: CompactionStatus::Completed, ..Default::default()
        }));
        assert_eq!(delegate(&mut s, &mut call, "call_3", "Run the suite", &mut Tx::default())["status"], "sent");
        assert!(last_user_prompt(&s, "ses_a").starts_with(&format!("{}\n{{", crate::voice::HEADER)));
        assert_eq!(delegate(&mut s, &mut call, "call_4", "Retry the suite", &mut Tx::default())["status"], "sent");
        assert!(last_user_prompt(&s, "ses_a").starts_with(&format!("{}\n{{", crate::voice::CONTINUED_HEADER)));
    }

    #[test]
    fn new_session_delegation_uses_full_then_continued_header() {
        let mut s = crate::testing::app_with(&[]);
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        let mut call = live_call();
        let draft_context = context_summary(&s, None);
        assert_eq!(delegate(&mut s, &mut call, "call_1", "Fix the test", &mut Tx::default())["status"], "sent");
        let session = s.active.clone().unwrap();
        let first = last_user_prompt(&s, &session);
        assert!(first.starts_with(&format!("{}\n{{", crate::voice::HEADER)));
        assert_eq!(handoff_body(&first)["context"], draft_context);
        assert_eq!(delegate(&mut s, &mut call, "call_2", "Retry the test", &mut Tx::default())["status"], "sent");
        let second = last_user_prompt(&s, &session);
        assert!(second.starts_with(&format!("{}\n{{", crate::voice::CONTINUED_HEADER)));
        assert_eq!(handoff_body(&second)["transcript_delta"], json!([]));
    }

    #[test]
    fn generic_assistant_framing_is_omitted() {
        let mut s = crate::testing::app_with(&["ses_a"]);
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        s.active = Some("ses_a".into());
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
        let mut call = live_call();
        call.assistant_framing = Some("On it.".into());
        assert_eq!(delegate(&mut s, &mut call, "call_1", "Fix the test", &mut Tx::default())["status"], "sent");
        let body = handoff_body(&last_user_prompt(&s, "ses_a"));
        assert!(body.get("voice").is_none());
        assert_eq!(body["transcript_delta"], json!([]));
    }

    #[test]
    fn compaction_mark_uses_newest_completed_compaction() {
        let compaction = |id: &str, status| Message::Compaction(opencode_kit::model::Compaction {
            id: id.into(), status, ..Default::default()
        });
        let mut transcript = Transcript::new("ses_a".into(), vec![
            compaction("cmp_old", CompactionStatus::Completed),
            compaction("cmp_failed", CompactionStatus::Failed),
            compaction("cmp_new", CompactionStatus::Completed),
            compaction("cmp_running", CompactionStatus::Running),
        ]);
        assert_eq!(compaction_mark(Some(&transcript)).as_deref(), Some("cmp_new"));
        transcript.messages.clear();
        assert_eq!(compaction_mark(Some(&transcript)), None);
        assert_eq!(compaction_mark(None), None);
    }
}
