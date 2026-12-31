use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use opencode_feature_dictation::DictationHost as _;
use opencode_kit::client::{Prompt, VoiceSessionRequest, VoiceTransport, VoiceTransportInput, Write};
use opencode_kit::model::{CompactionStatus, Message, Transcript};
use opencode_pickers::PickerHost;
use opencode_ui::widgets::{BODY, LABEL};
use rune::{Cursor, El, Key, KeyEvent, SecretInput, Tx, col, el, icon, row, secret_input, text};
use rune_kit::SelectState;
use rune_theme_opencode::icons::SETTINGS_GEAR;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use session_view::palette::Pal;

use crate::app::{App, Panel};
use crate::voice_audio::{AudioEngine, AudioEvent, CHUNK_MS, InputDevice, SAMPLE_RATE};
use crate::voice_bedrock;
use crate::voice_cues::{CONNECTING_DURATION, CONNECTING_REPEAT, DISCONNECTED_DURATION, CueSink, VoiceCue};
use crate::voice_options::{self, DEFAULT_MODEL, ProviderModel};
use crate::voice_log;
use crate::voice_realtime::{AudioItem, RealtimeClient, RealtimeCommand as Command, RealtimeEndpoint, RealtimeEvent as Event, ToolDef};
use crate::voice_sessions::{self, Target};
use crate::voice_wake::{self, Listener, Mode as WakeMode};
use crate::voice_watch;

const TICK: Duration = Duration::from_millis(25);
const SCREEN_TIMEOUT: Duration = Duration::from_millis(1500);
const SELF_ECHO_TAIL: Duration = Duration::from_millis(400);
const VOICE_HOLD: Duration = Duration::from_millis(800);
const DELEGATE_WAIT: Duration = Duration::from_millis(1000);
const LOAD_WAIT: Duration = Duration::from_secs(8);
const UPDATE_QUIET: Duration = Duration::from_secs(1);
const PREROLL_CHUNKS: usize = (300 / CHUNK_MS) as usize;
pub(crate) const MODEL_PICKER_KEY: &str = "voice-model";
pub(crate) const VOICE_PICKER_KEY: &str = "voice-voice";
pub(crate) const MICROPHONE_PICKER_KEY: &str = "voice-microphone";
pub(crate) const PROFILE_PICKER_KEY: &str = "voice-aws-profile";
pub(crate) const REGION_PICKER_KEY: &str = "voice-aws-region";
pub(crate) const BARGE_IN_PICKER_KEY: &str = "voice-barge-in";
pub(crate) const MODEL_TRIGGER: &str = "voice-model-trigger";
pub(crate) const VOICE_TRIGGER: &str = "voice-voice-trigger";
pub(crate) const MICROPHONE_TRIGGER: &str = "voice-microphone-trigger";
pub(crate) const PROFILE_TRIGGER: &str = "voice-aws-profile-trigger";
pub(crate) const REGION_TRIGGER: &str = "voice-aws-region-trigger";
pub(crate) const BARGE_IN_TRIGGER: &str = "voice-barge-in-trigger";
pub(crate) const PICKER_TRIGGERS: &[&str] = &[
    MODEL_TRIGGER, VOICE_TRIGGER, MICROPHONE_TRIGGER, BARGE_IN_TRIGGER, PROFILE_TRIGGER, REGION_TRIGGER,
];
pub(crate) const KEY_FIELD: &str = "voice-key";
pub(crate) const AWS_HINT: &str = "Connects straight to Amazon Bedrock with your AWS credentials: environment, ~/.aws profile or SSO. Bedrock API keys don't support voice.";

fn default_model() -> String { DEFAULT_MODEL.into() }

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AwsSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) region: Option<String>,
}

impl AwsSettings {
    fn is_default(&self) -> bool { *self == Self::default() }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum BargeIn {
    Always,
    Off,
    #[default]
    #[serde(other)]
    Auto,
}

impl BargeIn {
    fn is_default(&self) -> bool { *self == Self::default() }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Settings {
    #[serde(default = "default_model")]
    pub(crate) model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) provider: Option<String>,
    #[serde(default)]
    pub(crate) api_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) voice: Option<String>,
    #[serde(default)]
    pub(crate) wake_word: bool,
    #[serde(default, skip_serializing_if = "BargeIn::is_default")]
    pub(crate) barge_in: BargeIn,
    #[serde(default, skip_serializing_if = "AwsSettings::is_default")]
    pub(crate) aws: AwsSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) microphone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) microphone_name: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            model: default_model(),
            provider: None,
            api_key: String::new(),
            voice: None,
            wake_word: false,
            aws: AwsSettings::default(),
            barge_in: BargeIn::Auto,
            microphone: None,
            microphone_name: None,
        }
    }
}

impl Settings {
    pub(crate) fn load() -> Result<Self, String> {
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

    pub(crate) fn save(&self) -> Result<(), String> {
        let path = crate::paths::state_dir().ok_or("No state directory")?.join("voice.toml");
        self.save_to(&path)
    }

    fn save_to(&self, path: &std::path::Path) -> Result<(), String> {
        let body = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::paths::write_private(path, &body).map_err(|e| format!("Couldn't save voice settings: {e}"))
    }

    fn save_wake_word(path: &Path, enabled: bool) -> Result<(), String> {
        Self { wake_word: enabled, ..Self::load_from(path)? }.save_to(path)
    }

    fn configured(&self) -> bool {
        !self.model.trim().is_empty()
            && (!self.api_key.trim().is_empty()
                || self.provider.as_deref().is_some_and(|provider| !provider.trim().is_empty()))
    }

    fn resolved_model(&self) -> String { voice_options::resolve_model(&self.model) }

    fn nova(&self) -> Option<&'static voice_bedrock::Model> { voice_bedrock::model(self.provider.as_deref(), &self.model) }

    pub(crate) fn resolved_voice(&self) -> String { voice_options::resolve_voice_for(self.nova(), self.voice.as_deref()) }

    fn voice_or_default(&self) -> String { self.resolved_voice() }

    fn realtime_args(&self) -> RealtimeArgs {
        RealtimeArgs { api_key: self.api_key.clone(), model: self.resolved_model(), voice: self.resolved_voice() }
    }
}

struct RealtimeArgs {
    api_key: String,
    model: String,
    voice: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode { Setup, Settings }

pub(crate) struct Setup {
    pub(crate) mode: Mode,
    pub(crate) model: String,
    pub(crate) provider: Option<String>,
    pub(crate) voice: String,
    pub(crate) key: SecretInput,
    pub(crate) saved: Settings,
    pub(crate) aws: AwsSettings,
    pub(crate) barge_in: BargeIn,
    pub(crate) aws_profiles: Vec<String>,
    pub(crate) microphone: Option<String>,
    pub(crate) microphone_name: Option<String>,
    pub(crate) input_devices: Vec<InputDevice>,
    pub(crate) input_default: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) model_picker: SelectState,
    pub(crate) voice_picker: SelectState,
    pub(crate) microphone_picker: SelectState,
    pub(crate) profile_picker: SelectState,
    pub(crate) region_picker: SelectState,
    pub(crate) barge_in_picker: SelectState,
}

impl Setup {
    pub(crate) fn new(saved: Settings, mode: Mode) -> Self {
        let model = voice_options::resolve_model(&saved.model);
        let voice = saved.resolved_voice();
        Self {
            mode,
            model,
            provider: saved.provider.clone(),
            voice,
            key: SecretInput::empty(),
            aws: saved.aws.clone(),
            barge_in: saved.barge_in,
            aws_profiles: Vec::new(),
            microphone: saved.microphone.clone(),
            microphone_name: saved.microphone_name.clone(),
            input_devices: Vec::new(),
            input_default: None,
            saved,
            error: None,
            model_picker: SelectState::new(),
            voice_picker: SelectState::new(),
            microphone_picker: SelectState::new(),
            profile_picker: SelectState::new(),
            region_picker: SelectState::new(),
            barge_in_picker: SelectState::new(),
        }
    }

    pub(crate) fn nova(&self) -> Option<&'static voice_bedrock::Model> { voice_bedrock::model(self.provider.as_deref(), &self.model) }

    pub(crate) fn fields(&self) -> &'static [&'static str] {
        if self.nova().is_some() {
            &[MODEL_TRIGGER, VOICE_TRIGGER, MICROPHONE_TRIGGER, BARGE_IN_TRIGGER, PROFILE_TRIGGER, REGION_TRIGGER]
        } else if self.provider.is_some() {
            &[MODEL_TRIGGER, VOICE_TRIGGER, MICROPHONE_TRIGGER, BARGE_IN_TRIGGER]
        } else {
            &[MODEL_TRIGGER, VOICE_TRIGGER, MICROPHONE_TRIGGER, BARGE_IN_TRIGGER, KEY_FIELD]
        }
    }

    pub(crate) fn settings(&self) -> Result<Settings, String> {
        let model = voice_options::resolve_model(&self.model);
        let voice = voice_options::resolve_voice_for(self.nova(), Some(&self.voice));
        let key = self.key.expose_secret(|v| v.trim().to_owned());
        let api_key = if key.is_empty() { self.saved.api_key.clone() } else { key };
        let provider = self.provider.clone().filter(|provider| !provider.trim().is_empty());
        if provider.is_none() && api_key.trim().is_empty() {
            return Err("Enter an OpenAI API key or choose a configured provider model.".into());
        }
        Ok(Settings {
            model,
            provider,
            api_key,
            voice: Some(voice),
            wake_word: self.saved.wake_word,
            aws: self.aws.clone(),
            barge_in: self.barge_in,
            microphone: self.microphone.clone(),
            microphone_name: self.microphone_name.clone(),
        })
    }

    pub(crate) fn choose_model(&mut self, model: &str) {
        let model = model.trim();
        if !model.is_empty() { self.select(model.to_owned(), None); }
    }

    fn select(&mut self, model: String, provider: Option<String>) {
        let was_nova = self.nova().is_some();
        self.model = model;
        self.provider = provider;
        let nova = self.nova();
        let voice = if was_nova == nova.is_some() {
            Some(self.voice.clone())
        } else if self.saved.nova().is_some() == nova.is_some() {
            self.saved.voice.clone()
        } else {
            None
        };
        self.voice = voice_options::resolve_voice_for(nova, voice.as_deref());
    }

    pub(crate) fn choose_option(&mut self, id: &str, models: &[ProviderModel]) {
        if let Some(model) = models.iter().find(|model| model.option_id() == id) {
            self.select(model.id.clone(), Some(model.provider.clone()));
        } else {
            self.choose_model(id);
        }
    }

    pub(crate) fn choose_voice(&mut self, voice: &str) {
        let voice = voice.trim();
        if !voice.is_empty() { self.voice = voice.to_owned(); }
    }

    pub(crate) fn refresh_input_devices(&mut self) -> bool {
        let inputs = crate::voice_audio::input_devices();
        let changed = self.input_devices != inputs.devices || self.input_default != inputs.default_id;
        self.input_devices = inputs.devices;
        self.input_default = inputs.default_id;
        changed
    }

    pub(crate) fn choose_microphone(&mut self, id: &str) {
        let Some(id) = voice_options::microphone_choice(id) else {
            self.microphone = None;
            self.microphone_name = None;
            return;
        };
        let name = self.input_devices.iter().find(|device| device.id == id).map(|device| device.name.clone()).or_else(|| {
            (self.microphone.as_deref() == Some(id.as_str())).then(|| self.microphone_name.clone()).flatten()
        });
        self.microphone = Some(id);
        self.microphone_name = name;
    }

    pub(crate) fn picker_open(&self) -> bool {
        [&self.model_picker, &self.voice_picker, &self.microphone_picker, &self.profile_picker, &self.region_picker, &self.barge_in_picker]
            .into_iter()
            .any(SelectState::is_open)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status { Connecting, Live, Ended, Error }

fn active_status(status: Status) -> bool { matches!(status, Status::Connecting | Status::Live) }

struct DeferredRead {
    call_id: String,
    session: String,
    part: usize,
    due: Instant,
}

struct DeferredDelegate {
    call_id: String,
    arguments: String,
    due: Instant,
    spoke: bool,
    repeat: bool,
}

const TRANSCRIPTS_FILE: &str = "voice_transcripts.toml";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Role {
    #[serde(rename = "You")]
    You,
    #[serde(rename = "Assistant")]
    Assistant,
}

impl Role {
    fn label(self) -> &'static str {
        match self {
            Self::You => "You",
            Self::Assistant => "Assistant",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    role: Role,
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at: Option<i64>,
}

impl Entry {
    fn from_line(line: &str) -> Option<Self> {
        if let Some(text) = line.strip_prefix("user: ") {
            return Some(Self { role: Role::You, text: text.to_owned(), at: None });
        }
        line.strip_prefix("assistant: ").map(|text| Self { role: Role::Assistant, text: text.to_owned(), at: None })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct StoredTranscript {
    #[serde(default)]
    entries: Vec<Entry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Transcripts {
    #[serde(default)]
    sessions: BTreeMap<String, StoredTranscript>,
}

fn transcripts_path() -> Option<PathBuf> {
    Some(crate::paths::state_dir()?.join(TRANSCRIPTS_FILE))
}

impl Transcripts {
    fn load() -> Self {
        transcripts_path().and_then(|path| Self::load_from(&path).ok()).unwrap_or_default()
    }

    fn load_from(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(body) => toml::from_str(&body).map_err(|_| "Couldn't read voice transcripts: invalid TOML".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("Couldn't read voice transcripts: {e}")),
        }
    }

    fn save_to(&self, path: &Path) -> Result<(), String> {
        let body = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::paths::write_private(path, &body).map_err(|e| format!("Couldn't save voice transcripts: {e}"))
    }

    fn get(&self, id: &str) -> &[Entry] {
        self.sessions.get(id).map_or(&[], |transcript| transcript.entries.as_slice())
    }

    fn append(&mut self, id: &str, entry: Entry) {
        self.sessions.entry(id.to_owned()).or_default().entries.push(entry);
    }

    fn forget(&mut self, id: &str) -> bool {
        self.sessions.remove(id).is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TranscriptRole { User, Assistant }

impl TranscriptRole {
    fn prefix(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::User => "You",
            Self::Assistant => "Assistant",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TranscriptEntry {
    role: TranscriptRole,
    text: String,
}

#[derive(Default)]
struct Screen {
    until: Option<Instant>,
    held: VecDeque<Event>,
}

impl Screen {
    fn hold(&mut self, now: Instant) { self.until = Some(now + SCREEN_TIMEOUT); }

    fn release(&mut self) { self.until = None; }

    fn next(&mut self, events: &Receiver<Event>, now: Instant) -> Result<Event, TryRecvError> {
        if self.until.is_some_and(|until| now >= until) { self.release(); }
        loop {
            if self.until.is_none() && let Some(event) = self.held.pop_front() { return Ok(event); }
            let event = events.try_recv()?;
            if self.until.is_none() { return Ok(event); }
            match event {
                Event::OutputAudio(..) | Event::OutputTranscriptDelta(_) | Event::OutputTranscriptDone(_)
                    | Event::FunctionCall { .. } | Event::ResponseDone => self.held.push_back(event),
                Event::SpeechStarted => {
                    self.release();
                    self.held.push_back(event);
                }
                _ => return Ok(event),
            }
        }
    }
}

#[derive(Default)]
struct MicGate {
    barge_in: BargeIn,
    responding: bool,
    until: Option<Instant>,
    open: Option<Instant>,
    preroll: VecDeque<Vec<u8>>,
}

impl MicGate {
    fn new(barge_in: BargeIn) -> Self { Self { barge_in, ..Self::default() } }

    fn start(&mut self) {
        if !self.responding { self.open = None; }
        self.responding = true;
    }

    fn finish(&mut self) { self.responding = false; }

    fn release(&mut self) {
        self.responding = false;
        self.until = None;
    }

    fn guarded(&self, now: Instant, playing: bool) -> bool {
        self.responding || playing || self.until.is_some_and(|until| now < until)
    }

    fn advance(&mut self, now: Instant, playing: bool) {
        if self.responding || playing {
            self.until = Some(now + SELF_ECHO_TAIL);
        }
    }

    fn forget_voice(&mut self) {
        self.open = None;
        self.preroll.clear();
    }

    fn pass(&mut self, pcm: Vec<u8>, voice: bool, now: Instant, playing: bool) -> Vec<Vec<u8>> {
        if self.barge_in == BargeIn::Always { return vec![pcm]; }
        let voice = voice && self.barge_in == BargeIn::Auto;
        if voice { self.open = Some(now + VOICE_HOLD); }
        if self.guarded(now, playing) && self.open.is_none_or(|until| now >= until) {
            let silence = vec![0; pcm.len()];
            if self.preroll.len() == PREROLL_CHUNKS { self.preroll.pop_front(); }
            self.preroll.push_back(pcm);
            return vec![silence];
        }
        let mut out: Vec<_> = self.preroll.drain(..).filter(|_| voice).collect();
        out.push(pcm);
        out
    }
}

struct Delivery {
    item: AudioItem,
    samples: Range<u64>,
    done: bool,
}

#[derive(Default)]
struct Deliveries(Vec<Delivery>);

impl Deliveries {
    fn add(&mut self, item: AudioItem, samples: Range<u64>) {
        match self.0.last_mut() {
            Some(last) if last.item == item => last.samples.end = samples.end,
            _ => self.0.push(Delivery { item, samples, done: false }),
        }
    }

    fn finish(&mut self) {
        for delivery in &mut self.0 { delivery.done = true; }
    }

    fn interrupt(&mut self, played: u64) -> Vec<Command> {
        self.0.drain(..)
            .filter(|delivery| !delivery.done || played < delivery.samples.end)
            .map(|Delivery { item, samples, .. }| {
                let heard = played.clamp(samples.start, samples.end) - samples.start;
                Command::Truncate { item, audio_end_ms: heard * 1000 / u64::from(SAMPLE_RATE) }
            })
            .collect()
    }
}

struct Call {
    status: Status,
    error: Option<String>,
    session: Option<String>,
    audio: Option<AudioEngine>,
    audio_rx: Receiver<AudioEvent>,
    client: Option<RealtimeClient>,
    events: Receiver<Event>,
    cues: Option<Box<dyn CueSink>>,
    cue_next: Option<Instant>,
    last_connecting: Option<Instant>,
    muted: bool,
    user: String,
    user_done: bool,
    speaking: bool,
    assistant: String,
    assistant_framing: Option<String>,
    assistant_done: bool,
    new_assistant: bool,
    transcript: Vec<TranscriptEntry>,
    transcript_delta: Vec<String>,
    screen: Screen,
    handoffs: crate::voice::Handoffs,
    sent: BTreeMap<String, String>,
    deferred: Vec<DeferredDelegate>,
    reads: Vec<DeferredRead>,
    delegated: bool,
    spoke: bool,
    user_activity: Option<Instant>,
    instructions: String,
    gate: MicGate,
    deliveries: Deliveries,
}

impl Call {
    fn playing(&self) -> bool { self.audio.as_ref().is_some_and(AudioEngine::playing_speech) }

    fn set_barge_in(&mut self, barge_in: BargeIn) {
        if self.gate.barge_in == barge_in { return; }
        self.gate.barge_in = barge_in;
        self.gate.forget_voice();
        if let Some(audio) = &self.audio { audio.set_ducking(barge_in == BargeIn::Auto); }
    }
}

struct PendingStart {
    settings: Settings,
    rx: Receiver<Result<VoiceTransport, String>>,
}

#[derive(Default)]
pub struct State {
    setup: Option<Setup>,
    call: Option<Call>,
    transcripts: Transcripts,
    pub(crate) watch: voice_watch::Watch,
    wake: voice_wake::State,
    pub(crate) models: Vec<ProviderModel>,
    models_rx: Option<Receiver<Result<Vec<ProviderModel>, String>>>,
    pending_start: Option<PendingStart>,
}

impl State {
    pub fn load() -> Self {
        let settings = Settings::load().ok();
        let wake = voice_wake::State::new(
            settings.as_ref().is_some_and(|settings| settings.wake_word),
            settings.and_then(|settings| settings.microphone),
        );
        Self { transcripts: Transcripts::load(), wake, ..Default::default() }
    }

    pub fn setup_open(&self) -> bool { self.setup.is_some() }
    pub fn active(&self) -> bool { self.call.as_ref().is_some_and(|call| active_status(call.status)) }
}

fn save_transcripts(s: &App) {
    if s.headless { return; }
    let Some(path) = transcripts_path() else { return };
    if let Err(e) = s.voice_call.transcripts.save_to(&path) {
        eprintln!("{e}");
    }
}

fn focus_setup(s: &mut App, target: &str, tx: &mut Tx) {
    if let Some(setup) = &mut s.voice_call.setup {
        setup.key.set_focused(target == KEY_FIELD);
        tx.focus(target, tx.focus_visible());
        tx.instant();
    }
}

fn close_setup(s: &mut App, tx: &mut Tx) {
    s.voice_call.setup = None;
    s.focus_prompt(tx);
    tx.animated();
}

fn model_list_path(directory: &str) -> String {
    format!("/api/model?types=realtime&location%5Bdirectory%5D={}", opencode_search::query::percent_encode(directory))
}

fn provider_list_path(directory: &str) -> String {
    format!("/api/provider?location%5Bdirectory%5D={}", opencode_search::query::percent_encode(directory))
}

pub(crate) fn refresh_models(s: &mut App) {
    let Some(server) = s.server() else { return };
    if s.voice_call.models_rx.is_some() { return; }
    let directory = s.active_directory();
    let rx = crate::ui::background("cubby-voice-models", s.waker.clone(), async move {
        let dir = (!directory.is_empty()).then_some(directory.as_str());
        let voice = server.voice_models(dir).await.ok();
        let models = server.get(&model_list_path(&directory)).await.ok();
        let providers = server.get(&provider_list_path(&directory)).await.ok();
        Ok(voice_options::parse_provider_models(voice.as_ref(), models.as_ref(), providers.as_ref()))
    });
    s.voice_call.models_rx = Some(rx);
}

fn poll_models(s: &mut App) -> bool {
    let Some(rx) = &s.voice_call.models_rx else { return false };
    match rx.try_recv() {
        Ok(Ok(models)) => {
            s.voice_call.models = models;
            s.voice_call.models_rx = None;
            true
        }
        Ok(Err(_)) => {
            s.voice_call.models_rx = None;
            true
        }
        Err(TryRecvError::Empty) => false,
        Err(TryRecvError::Disconnected) => {
            s.voice_call.models_rx = None;
            true
        }
    }
}

fn open_form(s: &mut App, settings: Settings, mode: Mode, tx: &mut Tx) {
    s.edit.focused = false;
    let mut setup = Setup { aws_profiles: voice_bedrock::profiles(), ..Setup::new(settings, mode) };
    setup.refresh_input_devices();
    s.voice_call.setup = Some(setup);
    refresh_models(s);
    focus_setup(s, MODEL_TRIGGER, tx);
    tx.animated();
}

fn open_setup(s: &mut App, settings: Settings, tx: &mut Tx) {
    open_form(s, settings, Mode::Setup, tx);
}

fn update_voice(s: &App, settings: &Settings) {
    if let Some(client) = s.voice_call.call.as_ref().and_then(|call| call.client.as_ref())
        && client.bedrock() == settings.nova().is_some()
    {
        client.send(Command::UpdateVoice(settings.resolved_voice()));
    }
}

fn update_call(s: &mut App, settings: &Settings) {
    update_voice(s, settings);
    s.voice_call.wake.set_input_device(settings.microphone.clone());
    if let Some(call) = &mut s.voice_call.call {
        call.set_barge_in(settings.barge_in);
        if let Some(audio) = &call.audio { audio.set_microphone(settings.microphone.clone()); }
    }
}

pub(crate) fn save_voice_settings(s: &mut App, settings: &Settings) -> Result<(), String> {
    settings.save()?;
    update_call(s, settings);
    Ok(())
}

fn submit_setup(s: &mut App, tx: &mut Tx) {
    let Some(setup) = &mut s.voice_call.setup else { return };
    let settings = match setup.settings() {
        Ok(settings) => settings,
        Err(error) => { setup.error = Some(error); tx.instant(); return; }
    };
    let mode = setup.mode;
    if let Err(e) = settings.save() {
        setup.error = Some(e);
        tx.instant();
        return;
    }
    update_call(s, &settings);
    if mode == Mode::Settings {
        close_setup(s, tx);
        return;
    }
    close_setup(s, tx);
    start(s, settings, tx);
}

pub fn toggle(s: &mut App, tx: &mut Tx) {
    if s.voice_call.active() {
        end_call(s, tx);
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

fn toggle_wake(s: &mut App, tx: &mut Tx) {
    let enabled = !s.voice_call.wake.enabled();
    s.voice_call.wake.set_enabled(enabled);
    if !s.headless {
        let saved = crate::paths::state_dir().ok_or("No state directory".to_owned())
            .and_then(|dir| Settings::save_wake_word(&dir.join("voice.toml"), enabled));
        if let Err(e) = saved { s.fail("Couldn't save the wake word setting", e); }
    }
    tx.request_poll();
    tx.instant();
}

fn wanted_wake_mode(s: &App) -> Option<WakeMode> {
    if s.voice_call.active() { return Some(WakeMode::Call); }
    (!s.voice_call.setup_open() && !s.settings.page_open() && !s.dictation.active()).then_some(WakeMode::Passive)
}

fn sync_wake(s: &mut App, launch: impl FnOnce(&App, WakeMode, Option<&str>) -> Listener) -> bool {
    let wanted = wanted_wake_mode(s);
    let mut wake = std::mem::take(&mut s.voice_call.wake);
    let input_device = wake.input_device().map(str::to_owned);
    let changed = wake.sync(wanted, |mode| launch(s, mode, input_device.as_deref()));
    s.voice_call.wake = wake;
    changed
}

fn launch_wake(s: &App, mode: WakeMode, input_device: Option<&str>) -> Listener {
    let endpoint = s.hex_support_dir().map(|dir| hex_client::discovery(&dir));
    Listener::start(mode, endpoint, s.waker.clone(), input_device.map(str::to_owned))
}

fn poll_wake(s: &mut App, tx: &mut Tx, start: impl FnOnce(&mut App, &mut Tx)) -> bool {
    let (changed, heard) = s.voice_call.wake.poll();
    match heard {
        Some(WakeMode::Passive) if wanted_wake_mode(s) == Some(WakeMode::Passive) => start(s, tx),
        Some(WakeMode::Call) if s.voice_call.active() => {
            if let Some(call) = &mut s.voice_call.call { call.user.clear(); }
            end_call(s, tx);
        }
        _ => {}
    }
    changed
}

fn start(s: &mut App, settings: Settings, tx: &mut Tx) {
    if settings.nova().is_some() {
        start_bedrock_call(s, settings, tx, AudioEngine::start);
    } else if settings.provider.as_deref().is_some_and(|provider| !provider.trim().is_empty()) {
        start_server_call(s, settings, tx);
    } else {
        start_with_audio(s, settings, tx, AudioEngine::start);
    }
}

fn start_bedrock_call(
    s: &mut App,
    settings: Settings,
    tx: &mut Tx,
    start_audio: impl FnOnce(Option<String>) -> Result<(AudioEngine, Receiver<AudioEvent>), String>,
) {
    let voice = settings.resolved_voice();
    let barge_in = settings.barge_in;
    let microphone = settings.microphone;
    let target = voice_bedrock::Target { model: settings.model, region: settings.aws.region, profile: settings.aws.profile };
    start_with_endpoint(s, RealtimeEndpoint::Bedrock(target), voice, barge_in, microphone, tx, start_audio);
}

fn start_server_call(s: &mut App, settings: Settings, tx: &mut Tx) {
    let Some(provider) = settings.provider.as_deref().map(str::trim).filter(|provider| !provider.is_empty()) else {
        start_with_audio(s, settings, tx, AudioEngine::start);
        return;
    };
    let Some(model) = s.voice_call.models.iter().find(|model| model.provider == provider && model.id == settings.model && model.supported).cloned() else {
        s.fail("Voice call unavailable", "This voice model isn't supported in Cubby yet.");
        tx.instant();
        return;
    };
    let Some(server) = s.server() else {
        s.fail("Voice call unavailable", "Voice calls need a live OpenCode server.");
        tx.instant();
        return;
    };
    let directory = s.active_directory();
    let session_model = model.session_model;
    let rx = crate::ui::background("cubby-voice-session", s.waker.clone(), async move {
        let dir = (!directory.is_empty()).then_some(directory.as_str());
        server
            .create_voice_session(
                &VoiceSessionRequest { model: session_model, transport: VoiceTransportInput::WebSocket, session: None },
                dir,
            )
            .await
            .map_err(|error| error.to_string())
            .and_then(|transport| transport.ok_or_else(|| "The OpenCode server didn't return a voice transport.".into()))
    });
    s.voice_call.pending_start = Some(PendingStart { settings, rx });
    tx.request_poll();
    tx.instant();
}

fn start_with_transport(s: &mut App, settings: Settings, transport: VoiceTransport, tx: &mut Tx) {
    match transport {
        VoiceTransport::WebSocket { url, token, .. } => {
            let endpoint = RealtimeEndpoint::WebSocket { url, token, model: settings.resolved_model() };
            let voice = settings.resolved_voice();
            start_with_endpoint(s, endpoint, voice, settings.barge_in, settings.microphone, tx, AudioEngine::start);
        }
        VoiceTransport::WebRtc { .. } => {
            s.fail("Voice call failed", "This voice model only offers a WebRTC transport.");
            tx.instant();
        }
    }
}

fn poll_pending_start(s: &mut App, tx: &mut Tx) -> bool {
    let Some(pending) = s.voice_call.pending_start.as_ref() else { return false };
    match pending.rx.try_recv() {
        Ok(Ok(transport)) => {
            let pending = s.voice_call.pending_start.take().expect("pending voice start");
            start_with_transport(s, pending.settings, transport, tx);
            true
        }
        Ok(Err(error)) => {
            s.voice_call.pending_start = None;
            s.fail("Voice call failed", error);
            tx.instant();
            true
        }
        Err(TryRecvError::Empty) => false,
        Err(TryRecvError::Disconnected) => {
            s.voice_call.pending_start = None;
            s.fail("Voice call failed", "The voice session request stopped.");
            tx.instant();
            true
        }
    }
}

fn start_with_audio(
    s: &mut App,
    settings: Settings,
    tx: &mut Tx,
    start_audio: impl FnOnce(Option<String>) -> Result<(AudioEngine, Receiver<AudioEvent>), String>,
) {
    let args = settings.realtime_args();
    let endpoint = RealtimeEndpoint::OpenAi { api_key: args.api_key, model: args.model };
    start_with_endpoint(s, endpoint, args.voice, settings.barge_in, settings.microphone, tx, start_audio);
}

fn start_with_endpoint(
    s: &mut App,
    endpoint: RealtimeEndpoint,
    voice: String,
    barge_in: BargeIn,
    microphone: Option<String>,
    tx: &mut Tx,
    start_audio: impl FnOnce(Option<String>) -> Result<(AudioEngine, Receiver<AudioEvent>), String>,
) {
    crate::dictation::cancel(s);
    let (audio, audio_rx) = match start_audio(microphone) {
        Ok(result) => result,
        Err(e) => {
            let (_, audio_rx) = channel();
            let (_, events) = channel();
            begin(s, Call {
                status: Status::Error, error: Some(e), session: None, audio: None, audio_rx, client: None, events,
                cues: None, cue_next: None, last_connecting: None,
                muted: false, user: String::new(), user_done: false, speaking: false, assistant: String::new(),
                assistant_framing: None, assistant_done: false, new_assistant: true, transcript: Vec::new(), transcript_delta: Vec::new(),
                screen: Default::default(), handoffs: Default::default(), sent: Default::default(), deferred: Vec::new(), reads: Vec::new(), delegated: false, spoke: false,
                user_activity: None, instructions: String::new(), gate: MicGate::default(), deliveries: Deliveries::default(),
            }, tx);
            tx.instant();
            return;
        }
    };
    let instructions = instructions(s);
    let (event_tx, events) = channel();
    let client = RealtimeClient::connect(endpoint, voice, instructions.clone(), tools(), event_tx);
    let cues = audio.cue_sink();
    audio.set_ducking(barge_in == BargeIn::Auto);
    let mut call = Call {
        status: Status::Connecting, error: None, session: None, audio: Some(audio), audio_rx, client: Some(client), events,
        cues: Some(Box::new(cues)), cue_next: None, last_connecting: None,
        muted: false, user: String::new(), user_done: false, speaking: false, assistant: String::new(),
        assistant_framing: None, assistant_done: false, new_assistant: true, transcript: Vec::new(), transcript_delta: Vec::new(),
        screen: Default::default(), handoffs: Default::default(), sent: Default::default(), deferred: Vec::new(), reads: Vec::new(), delegated: false, spoke: false,
        user_activity: None, instructions, gate: MicGate::new(barge_in), deliveries: Deliveries::default(),
    };
    begin_connecting_cues(&mut call, Instant::now());
    begin(s, call, tx);
    tx.request_poll();
    tx.instant();
}

fn begin(s: &mut App, mut call: Call, tx: &mut Tx) {
    if call.session.is_none() {
        call.session = s.active.clone();
    }
    voice_log::write(s, call.session.as_deref(), "call", json!({"status": format!("{:?}", call.status), "error": call.error}));
    s.voice_call.call = Some(call);
    s.fetch_archived();
    s.open_panel(Panel::Voice, tx);
}

fn begin_connecting_cues(call: &mut Call, now: Instant) {
    let Some(cues) = &call.cues else { return };
    cues.play(VoiceCue::Connecting);
    call.last_connecting = Some(now);
    call.cue_next = Some(now + CONNECTING_REPEAT);
}

fn poll_cues(call: &mut Call, now: Instant) {
    if !active_status(call.status) { return; }
    let Some(next) = call.cue_next else { return };
    if now < next { return; }
    match call.status {
        Status::Connecting => {
            let Some(cues) = &call.cues else { return };
            cues.play(VoiceCue::Connecting);
            call.last_connecting = Some(now);
            call.cue_next = Some(now + CONNECTING_REPEAT);
        }
        Status::Live => {
            call.cue_next = None;
            play_connected_cue(call);
        }
        _ => {}
    }
}

fn play_connected_cue(call: &mut Call) {
    if let Some(cues) = &call.cues {
        cues.clear();
        cues.play(VoiceCue::Connected);
    }
}

fn mark_live(call: &mut Call, now: Instant) {
    if call.status != Status::Connecting { return; }
    call.status = Status::Live;
    let ready = call.last_connecting.map(|at| at + CONNECTING_DURATION).unwrap_or(now);
    call.last_connecting = None;
    if call.cues.is_none() || now >= ready {
        call.cue_next = None;
        play_connected_cue(call);
    } else {
        call.cue_next = Some(ready);
    }
}

fn stop(call: &mut Call) {
    let was_active = active_status(call.status);
    let was_live = call.status == Status::Live;
    call.cue_next = None;
    call.last_connecting = None;
    if was_active && let Some(cues) = &call.cues {
        cues.clear();
        if was_live { cues.play(VoiceCue::Disconnected); }
    }
    if let Some(client) = call.client.take() { client.close(); }
    if let Some(audio) = call.audio.take() {
        if was_live {
            audio.stop_after(DISCONNECTED_DURATION + Duration::from_millis(100));
        } else {
            audio.stop();
        }
    }
}

fn end_call(s: &mut App, tx: &mut Tx) {
    if let Some(call) = &mut s.voice_call.call {
        stop(call);
        if active_status(call.status) {
            call.status = Status::Ended;
        }
        let session = call.session.clone();
        voice_log::write(s, session.as_deref(), "call", json!({"status": "Ended"}));
        tx.instant();
    }
}

fn dismiss(s: &mut App, tx: &mut Tx) {
    if let Some(mut call) = s.voice_call.call.take() { stop(&mut call); }
    tx.instant();
}

fn end_or_dismiss(s: &mut App, tx: &mut Tx) {
    if s.voice_call.active() {
        end_call(s, tx);
    } else {
        dismiss(s, tx);
    }
}

pub fn close_on_session_switch(s: &mut App, tx: &mut Tx) {
    if let Some(mut call) = s.voice_call.call.take() {
        stop(&mut call);
        tx.instant();
    }
}

pub fn forget_session(s: &mut App, id: &str) {
    s.voice_call.watch.forget(id);
    voice_log::forget(s, id);
    if s.voice_call.transcripts.forget(id) {
        save_transcripts(s);
    }
}

fn mute(s: &mut App, tx: &mut Tx) {
    if let Some(call) = &mut s.voice_call.call {
        call.muted = !call.muted;
        call.gate.forget_voice();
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
        || s.review.field.focused
        || s.pair.is_some()
        || s.tag_picker.is_some()
        || s.task_picker.is_some()
        || s.dir_prompt.is_some()
        || s.rename.is_some()
        || s.filter_ui.is_some()
        || s.servers_dialog.is_some()
        || s.providers.connect.is_open()
        || s.mcp_modal_open()
        || s.settings.page_open()
        || s.pickers.open().is_some()
        || s.perm_menu.is_some()
        || s.view.diagram.is_open()
        || s.confirm.is_some()
        || s.dictation.active()
}

fn setup_tab_target(current: Option<&str>, shift: bool, fields: &[&'static str]) -> &'static str {
    let Some(at) = current.and_then(|key| fields.iter().position(|field| *field == key)) else { return MODEL_TRIGGER };
    let step = if shift { fields.len() - 1 } else { 1 };
    fields[(at + step) % fields.len()]
}

pub fn key_capture(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if let Some(setup) = &s.voice_call.setup {
        if setup.picker_open() { return false; }
        match ev.key {
            Key::Escape => close_setup(s, tx),
            Key::Enter => {
                let on_picker = tx.focused().is_some_and(|key| PICKER_TRIGGERS.contains(&key));
                if on_picker { return false; }
                submit_setup(s, tx);
            }
            Key::Tab if !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd => {
                let next = setup_tab_target(tx.focused(), ev.mods.shift, setup.fields());
                focus_setup(s, next, tx);
            }
            _ => return false,
        }
        return true;
    }
    if s.voice_call.call.is_some() && ev.key == Key::Escape && !overlay_open(s) {
        end_or_dismiss(s, tx);
        return true;
    }
    false
}

fn context_summary(s: &App, session: Option<&str>) -> String {
    let project = Path::new(&s.directory).file_name().and_then(|name| name.to_str()).filter(|name| !name.is_empty()).unwrap_or(&s.directory);
    let Some(id) = session else { return format!("New session draft in project \"{project}\". You are the session attached to the voice call."); };
    let title = voice_sessions::name(s, id);
    let mut summary = match s.active.as_deref() {
        Some(active) if active != id => {
            let attached = voice_sessions::name(s, active);
            format!("You are session \"{title}\". The voice call is attached to a different session, \"{attached}\"; the user asked for this to go to you.")
        }
        _ => format!("You are session \"{title}\" in project \"{project}\", the session attached to the voice call."),
    };
    if voice_sessions::waiting(s, id) { summary.push_str(" Waiting on user input in the app."); }
    summary
}

fn compaction_mark(t: Option<&Transcript>) -> Option<String> {
    t?.messages.iter().rev().find_map(|message| match message {
        Message::Compaction(compaction) if compaction.status == CompactionStatus::Completed => Some(compaction.id.clone()),
        _ => None,
    })
}

fn instructions(s: &App) -> String {
    let attached = s.active.as_deref().map(|id| format!("The session attached to this call is \"{}\".", voice_sessions::name(s, id)))
        .unwrap_or_else(|| "No session is attached to this call yet. Delegating without naming a session starts a new one and attaches it.".into());
    let sleep = format!("If the user says \"{}\", they are ending the call: do not reply and do not delegate. ", voice_wake::SLEEP_WORD);
    format!("You are the user's voice agent in Cubby, an app that runs many coding sessions. Your default is to just talk with the user. Speak naturally in one to three short sentences. Do not speak markdown, code, paths, or IDs.\n\
\n\
WHO IS WHO\n\
You, the voice agent, are not a coding session. You talk with the user, look things up across sessions and pass messages to them.\n\
Coding sessions are separate agents that do research and work. There are usually several, open and archived, each with its own name, conversation and status.\n\
{attached} That is only where requests go when the user names no other session. It is not you, it is not the only session, and what it says tells you nothing about which other sessions exist or how they are doing.\n\
\"This session\", \"the current session\" and \"the session\" mean the attached one. A name, a topic, \"that other session\" or \"the one we started\" means a different one. After you discuss a session, \"it\" and \"that session\" mean the one you just discussed.\n\
\n\
LOOKING THINGS UP\n\
You can see every session yourself. Use list_sessions to find out which sessions exist or to find one by topic, and read_session for the status, progress or result of any session. Do this straight away, without delegating and without asking first, even if the user says to have a session list or check on sessions.\n\
Never say that you can only see one session, or that a session does not exist, unless list_sessions has just shown it. Speech recognition garbles names, so look for the closest fit. Status changes, so look again each time the user asks. These tools only know about sessions. Questions about anything else you would have to check, such as code, tests, files or pull requests, are work to delegate. Say which session you are talking about, and give the actual result, not just that it is finished.\n\
\n\
DELEGATING\n\
Call delegate only when the user asks for something to be researched or investigated, asks for an action, or says to tell or ask a session something, including asking you to try an earlier request again. Then do it straight away, without asking for confirmation. Set session when they mean one other than the attached session. To start a new session, delegate that request to the attached session.\n\
Never call delegate for greetings, mic checks, thanks, small talk, thinking aloud, a problem they only describe, unfinished or unclear speech, or anything you can answer yourself or look up. If you did not understand, ask a short question. If you are not sure they want work done, ask them.\n\
Examples: \"Testing, one two three\" means say you can hear them. \"The export button does nothing\" means talk about it and ask if they want it looked into. A following \"yes, look into it\" means delegate. \"Ask the session which version we use\" means delegate. \"What sessions do we have\" means list_sessions. \"Tell the current session to list all sessions\" also means list_sessions, because you can do that yourself. \"How is the billing one doing\" means read_session for billing. \"Tell the billing session to add tests\" means delegate with session set to billing. \"Check whether we have any open pull requests\" means delegate, because it asks about pull requests and not sessions.\n\
Write the instruction so it stands alone, with the relevant details said earlier in the call, and add no work the user did not ask for. Call delegate once per request, after they have clearly finished speaking. If delegate reports that the user is still speaking, wait, then call it again with the complete request.\n\
After delegating, say briefly which session it was sent to. Sent does not mean answered: never claim an answer or finished work until a [Session update] or read_session shows it.\n\
\n\
SESSION UPDATES\n\
[Session update] messages come from the app, not the user. They arrive when a session you messaged, or one started for the user, finishes, fails or needs input. Tell the user the news and the result without being asked, and never delegate because of one.\n\
\n\
Ignore side chatter not addressed to you. Do not speak until the user speaks or a [Session update] arrives. {sleep}")
}

fn tools() -> Vec<ToolDef> {
    vec![
        ToolDef { name: "delegate".into(), description: "Send a message to a coding session, which does the work. Only use when the user asked for research, investigation or an action, or said to tell or ask a session something. Never for listing or checking on sessions, greetings, mic checks, small talk, thinking aloud, descriptions without a request, unclear speech, or [Session update] messages.".into(), parameters: json!({
            "type":"object", "properties":{
                "instruction":{"type":"string","description":"What the user asked for, as a self-contained request with relevant details from the call. Nothing they did not ask for."},
                "session":{"type":"string","description":"Name of the session to send it to, when the user means one other than the attached session. Leave out for the attached session."}
            },
            "required":["instruction"], "additionalProperties":false
        }) },
        ToolDef { name: "list_sessions".into(), description: "List all coding sessions, open and archived, with their names and status, or find sessions by name or topic. You run this yourself; it starts no work.".into(), parameters: json!({
            "type":"object", "properties":{"query":{"type":"string","description":"Name or topic to look for. Leave out to list every session."}}, "additionalProperties":false
        }) },
        ToolDef { name: "read_session".into(), description: "Read any coding session's status and latest reply, to answer questions about its progress or result. You run this yourself; it starts no work.".into(), parameters: json!({
            "type":"object", "properties":{
                "session":{"type":"string","description":"Name or topic of the session. Leave out for the attached session."},
                "part":{"type":"integer","description":"Which part of a long reply to read. Defaults to 1."}
            }, "additionalProperties":false
        }) },
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DelegateArgs {
    instruction: String,
    session: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs { query: Option<String> }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    #[serde(alias = "session_id")]
    session: Option<String>,
    part: Option<Value>,
}

impl ReadArgs {
    fn part(&self) -> usize {
        let part = self.part.as_ref().and_then(|part| part.as_f64().or_else(|| part.as_str()?.trim().parse().ok()));
        part.map_or(1, |part| part.max(1.0) as usize)
    }
}

fn find_session(s: &App, wanted: Option<&str>) -> Result<Option<String>, Value> {
    match voice_sessions::resolve(s, wanted) {
        Target::Attached => Ok(s.active.clone()),
        Target::Session(id) => Ok(Some(id)),
        Target::Unsure(ids) => Err(voice_sessions::unsure(s, wanted.unwrap_or_default(), &ids)),
        Target::Missing => Err(voice_sessions::missing(s, wanted.unwrap_or_default())),
    }
}

fn read_session(s: &mut App, call: &mut Call, call_id: &str, args: &ReadArgs, now: Instant) -> Option<Value> {
    let id = match find_session(s, args.session.as_deref()) {
        Ok(Some(id)) => id,
        Ok(None) => return Some(json!({"status":"no session is attached yet", "note":"Other sessions may exist; use list_sessions."})),
        Err(unclear) => return Some(unclear),
    };
    if !s.transcripts.contains_key(&id) {
        if s.link().is_none() { return Some(json!({"error":"OpenCode is not connected"})); }
        s.request_session(&id);
        call.reads.push(DeferredRead { call_id: call_id.into(), session: id, part: args.part(), due: now + LOAD_WAIT });
        return None;
    }
    s.voice_call.watch.told(&id);
    Some(voice_sessions::read(s, &id, args.part()))
}

fn flush_reads(s: &mut App, call: &mut Call, now: Instant) {
    for read in std::mem::take(&mut call.reads) {
        let loaded = s.transcripts.contains_key(&read.session);
        if !loaded && now < read.due && s.pending_sessions.contains(&read.session) {
            call.reads.push(read);
            continue;
        }
        let mut result = voice_sessions::read(s, &read.session, read.part);
        if loaded {
            s.voice_call.watch.told(&read.session);
        } else {
            result["note"] = "Its conversation couldn't be loaded, so only the status is known. Tell the user that.".into();
        }
        finish_tool(s, call, read.call_id, result);
    }
}

fn append_text(existing: &mut String, addition: &str) {
    let addition = addition.trim();
    if addition.is_empty() || existing == addition { return; }
    if !existing.is_empty() && !existing.ends_with(char::is_whitespace) {
        existing.push(' ');
    }
    existing.push_str(addition);
}

fn record_transcript(call: &mut Call, role: TranscriptRole, text: &str) {
    let text = text.trim();
    if text.is_empty() { return; }
    if let Some(last) = call.transcript.last_mut() && last.role == role {
        append_text(&mut last.text, text);
    } else {
        call.transcript.push(TranscriptEntry { role, text: text.to_owned() });
    }
    let prefix = role.prefix();
    let marker = format!("{prefix}: ");
    if let Some(last) = call.transcript_delta.last_mut() && let Some(existing) = last.strip_prefix(&marker) {
        let mut merged = existing.to_owned();
        append_text(&mut merged, text);
        *last = format!("{marker}{merged}");
    } else {
        call.transcript_delta.push(format!("{marker}{text}"));
    }
}

fn finalize_assistant(call: &mut Call) {
    if !call.assistant_done && !call.assistant.trim().is_empty() {
        let text = call.assistant.clone();
        call.assistant_done = true;
        record_transcript(call, TranscriptRole::Assistant, &text);
        call.assistant_framing = Some(text);
    }
    call.new_assistant = true;
}

fn delegate(s: &mut App, call: &mut Call, call_id: &str, args: &DelegateArgs, tx: &mut Tx) -> Value {
    let instruction = args.instruction.trim();
    if instruction.is_empty() { return json!({"error":"instruction is required"}); }
    if let Some(session) = call.sent.get(call_id) { return sent(s, session); }
    if s.link().is_none() { return json!({"error":"OpenCode is not connected"}); }
    let named = match find_session(s, args.session.as_deref()) {
        Ok(named) => named,
        Err(unclear) => return unclear,
    };
    if let Some(id) = &named && !s.transcripts.contains_key(id) {
        s.request_session(id);
        return json!({"error":"That session's conversation didn't load, so nothing was sent. Tell the user, and try again when they ask."});
    }
    let mid = opencode_kit::client::message_id();
    let sel = s.selection();
    let variant = s.pickers.resolve_variant_ref(&sel.agent, &sel.model.provider, &sel.model.id, &sel.model.variant, sel.effort, || false).to_owned();
    let attached = named == s.active;
    let target = named.clone().unwrap_or_else(opencode_kit::client::session_id);
    let compaction = compaction_mark(s.transcripts.get(&target));
    let header = call.handoffs.header(&target, compaction.as_deref(), Instant::now());
    let context = context_summary(s, named.as_deref());
    let framed = crate::voice::format_handoff(&crate::voice::Handoff {
        instruction,
        transcript_delta: &call.transcript_delta,
        voice: call.assistant_framing.as_deref(),
        context: Some(&context),
        header,
        call_log_attached: false,
    });
    let mut prompt = Prompt { id: Some(mid.clone()), text: framed, ..Prompt::default() };
    if attached && !sel.agent.is_empty() { prompt.agent = Some(sel.agent.clone()); }
    if attached && !sel.model.id.is_empty() {
        let mut model = sel.model.clone();
        model.variant = variant;
        prompt.model = Some(model);
    }
    let session = match named {
        Some(session) => {
            if s.is_archived(&session) { s.restore_session(&session, tx); }
            s.write(Write::Send { session: session.clone(), prompt: prompt.clone() });
            session
        }
        None => {
            s.write(Write::StartAs { session: target.clone(), directory: s.directory.clone(), prompt: prompt.clone() });
            crate::events::mark_voice(s, &target);
            s.transcripts.insert(target.clone(), Transcript::new(target.clone(), Vec::new()));
            s.note_transcript_changed(&target);
            s.active = Some(target.clone());
            s.drafts.remove(crate::app::DRAFT_KEY);
            target
        }
    };
    if let Some(t) = s.transcripts.get_mut(&session) {
        t.messages.push(Message::User { id: mid, text: prompt.text.into() });
        s.note_transcript_changed(&session);
    }
    s.set_busy(&session, true);
    s.voice_call.watch.sent(&session);
    call.sent.insert(call_id.into(), session.clone());
    if attached && call.session.as_deref() != Some(session.as_str()) {
        let mut migrated = false;
        for entry in call.transcript_delta.iter().filter_map(|line| Entry::from_line(line)) {
            s.voice_call.transcripts.append(&session, entry);
            migrated = true;
        }
        call.session = Some(session.clone());
        if migrated {
            save_transcripts(s);
        }
    }
    call.transcript_delta.clear();
    call.assistant_framing = None;
    call.delegated = true;
    tx.instant();
    sent(s, &session)
}

fn sent(s: &App, session: &str) -> Value {
    json!({
        "status": "sent",
        "sent_to": voice_sessions::name(s, session),
        "attached_to_this_call": s.active.as_deref() == Some(session),
        "note": "It was only sent. There is no answer yet; a [Session update] will bring it.",
    })
}

fn tool_call(s: &mut App, call: &mut Call, call_id: String, name: &str, arguments: &str, now: Instant, tx: &mut Tx) {
    voice_log::write(s, call.session.as_deref(), "tool", json!({"id": call_id, "name": name, "arguments": arguments}));
    if name == "delegate" {
        if serde_json::from_str::<DelegateArgs>(arguments).is_err() {
            finish_tool(s, call, call_id, json!({"error":"invalid delegate arguments"}));
            return;
        }
        let due = call.user_activity.map_or(now + DELEGATE_WAIT, |at| (at + DELEGATE_WAIT).max(now));
        let repeat = call.delegated || call.deferred.iter().any(|deferred| deferred.arguments == arguments);
        call.deferred.push(DeferredDelegate { call_id, arguments: arguments.to_owned(), due, spoke: call.spoke, repeat });
        return;
    }
    if let Some(result) = execute_tool(s, call, &call_id, name, arguments, now, tx) { finish_tool(s, call, call_id, result); }
}

fn execute_tool(s: &mut App, call: &mut Call, call_id: &str, name: &str, arguments: &str, now: Instant, tx: &mut Tx) -> Option<Value> {
    Some(match name {
        "delegate" => match serde_json::from_str::<DelegateArgs>(arguments) {
            Ok(args) => delegate(s, call, call_id, &args, tx),
            Err(_) => json!({"error":"invalid delegate arguments"}),
        },
        "list_sessions" => match serde_json::from_str::<ListArgs>(arguments) {
            Ok(args) => voice_sessions::list(s, args.query.as_deref()),
            Err(_) => json!({"error":"invalid list_sessions arguments"}),
        },
        "read_session" => match serde_json::from_str::<ReadArgs>(arguments) {
            Ok(args) => return read_session(s, call, call_id, &args, now),
            Err(_) => json!({"error":"invalid read_session arguments"}),
        },
        _ => json!({"error":"unknown tool"}),
    })
}

fn tool_output(s: &App, call: &Call, call_id: String, result: &Value) {
    voice_log::write(s, call.session.as_deref(), "tool_result", json!({"id": call_id, "result": result}));
    if let Some(client) = &call.client { client.send(Command::FunctionOutput { call_id, output: result.to_string() }); }
}

fn finish_tool(s: &App, call: &Call, call_id: String, result: Value) {
    tool_output(s, call, call_id, &result);
    if let Some(client) = &call.client { client.send(Command::CreateResponse); }
}

fn cancel_deferred(s: &App, call: &mut Call) {
    for deferred in std::mem::take(&mut call.deferred) {
        let output = json!({"status":"deferred","reason":"The user is still speaking. Wait for them to finish, then call delegate again with their complete request."});
        tool_output(s, call, deferred.call_id, &output);
    }
}

fn loading_target(s: &App, arguments: &str) -> Option<String> {
    let args: DelegateArgs = serde_json::from_str(arguments).ok()?;
    s.link()?;
    find_session(s, args.session.as_deref()).ok()?.filter(|id| !s.transcripts.contains_key(id))
}

fn flush_deferred(s: &mut App, call: &mut Call, now: Instant, tx: &mut Tx) {
    let mut due = Vec::new();
    let mut waiting = Vec::new();
    for deferred in call.deferred.drain(..) {
        if now >= deferred.due { due.push(deferred); } else { waiting.push(deferred); }
    }
    call.deferred = waiting;
    for deferred in due {
        let refused = call.delegated && deferred.repeat;
        if !refused && now < deferred.due + LOAD_WAIT && let Some(id) = loading_target(s, &deferred.arguments) {
            s.request_session(&id);
            call.deferred.push(deferred);
            continue;
        }
        let result = if refused {
            json!({"status":"not_sent","reason":"The user has said nothing since the last request was sent. Do not call delegate again for it. If they also asked for something that was not in that request, tell them it was not sent and ask them to repeat it. Otherwise carry on talking with the user."})
        } else {
            match execute_tool(s, call, &deferred.call_id, "delegate", &deferred.arguments, now, tx) {
                Some(result) => result,
                None => continue,
            }
        };
        if !refused || !deferred.spoke {
            finish_tool(s, call, deferred.call_id, result);
        } else {
            tool_output(s, call, deferred.call_id, &result);
        }
    }
}

fn notify(s: &mut App, call: &Call, now: Instant) {
    let Some(client) = &call.client else { return };
    let talking = call.speaking || call.gate.responding || call.playing() || call.user_activity.is_some_and(|at| now < at + UPDATE_QUIET);
    if call.status != Status::Live || talking || !call.deferred.is_empty() || !call.reads.is_empty() { return; }
    let Some(update) = voice_watch::take_update(s) else { return };
    voice_log::write(s, call.session.as_deref(), "update", json!({"text": update}));
    client.send(Command::Context(update));
    client.send(Command::CreateResponse);
}

fn record_entry(s: &mut App, call: &Call, role: Role, text: &str) {
    let Some(session) = call.session.as_deref() else { return };
    let at = s.now_ms();
    s.voice_call.transcripts.append(session, Entry { role, text: text.to_owned(), at: Some(at) });
    save_transcripts(s);
}

fn asleep(call: &mut Call) -> (Status, String) {
    call.user.clear();
    (Status::Ended, String::new())
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let mut changed = poll_wake(s, tx, toggle);
    changed |= poll_models(s);
    changed |= poll_input_devices(s, tx);
    changed |= poll_pending_start(s, tx);
    changed |= poll_call(s, tx);
    if !s.voice_call.active() && voice_watch::collect(s, Instant::now(), false) { tx.wake_after(Duration::from_millis(500)); }
    if !s.headless { changed |= sync_wake(s, launch_wake); }
    changed
}

fn poll_input_devices(s: &mut App, tx: &mut Tx) -> bool {
    let Some(setup) = &mut s.voice_call.setup else { return false };
    let changed = setup.refresh_input_devices();
    tx.wake_after(Duration::from_millis(500));
    if changed { tx.instant(); }
    changed
}

fn poll_call(s: &mut App, tx: &mut Tx) -> bool {
    let Some(mut call) = s.voice_call.call.take() else { return false };
    if call.client.is_none() {
        s.voice_call.call = Some(call);
        return false;
    }
    let mut changed = false;
    let mut failure = None;
    let now = Instant::now();
    for _ in 0..128 {
        match call.audio_rx.try_recv() {
            Ok(AudioEvent::Mic { pcm, voice }) => if !call.muted {
                s.voice_call.wake.feed(&pcm);
                let playing = call.playing();
                let chunks = call.gate.pass(pcm, voice, now, playing);
                if let Some(client) = &call.client {
                    for pcm in chunks { client.send(Command::AppendAudio(pcm)); }
                }
            },
            Ok(AudioEvent::Warning(e)) => eprintln!("cubby: voice audio: {e}"),
            Ok(AudioEvent::Error(e)) => { failure = Some((Status::Error, e)); break; }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => { failure = Some((Status::Error, "Audio stopped unexpectedly".into())); break; }
        }
    }
    for _ in 0..128 {
        if failure.is_some() { break; }
        let event = match call.screen.next(&call.events, Instant::now()) {
            Ok(event) => event,
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => { failure = Some((Status::Error, "Voice connection stopped unexpectedly".into())); break; }
        };
        changed = true;
        match event {
            Event::Connected => mark_live(&mut call, Instant::now()),
            Event::Disconnected(e) => failure = Some((Status::Ended, e)),
            Event::Error(e) => failure = Some((Status::Error, e)),
            Event::SpeechStarted => {
                call.user_activity = Some(now);
                cancel_deferred(s, &mut call);
                if !call.assistant_done && !call.assistant.trim().is_empty() {
                    record_entry(s, &call, Role::Assistant, &call.assistant);
                }
                finalize_assistant(&mut call);
                if let Some(audio) = &call.audio {
                    let truncated = call.deliveries.interrupt(audio.clear());
                    if let Some(client) = &call.client {
                        for command in truncated { client.send(command); }
                    }
                }
                call.gate.release();
                call.user.clear();
                call.user_done = false;
                call.speaking = true;
                call.assistant_framing = None;
                call.delegated = false;
                call.spoke = false;
            }
            Event::SpeechStopped => {
                call.user_activity = Some(now);
                call.speaking = false;
                call.screen.hold(Instant::now());
            }
            Event::InputTranscriptDelta(delta) => {
                call.user_activity = Some(now);
                call.user.push_str(&delta);
                if WakeMode::Call.hears(&call.user, false) { failure = Some(asleep(&mut call)); }
            }
            Event::InputTranscriptDone(text) if WakeMode::Call.hears(&text, true) => failure = Some(asleep(&mut call)),
            Event::InputTranscriptDone(text) => {
                call.user_activity = Some(now);
                call.screen.release();
                call.user = text.clone();
                call.user_done = true;
                record_transcript(&mut call, TranscriptRole::User, &text);
                if !text.trim().is_empty() {
                    record_entry(s, &call, Role::You, &text);
                }
            }
            Event::OutputTranscriptDelta(delta) => {
                call.gate.start();
                call.spoke = true;
                if call.new_assistant { call.assistant.clear(); call.assistant_done = false; call.new_assistant = false; call.assistant_framing = None; }
                call.assistant.push_str(&delta);
            }
            Event::OutputTranscriptDone(text) => {
                let text = if text.trim().is_empty() { call.assistant.clone() } else { text };
                call.assistant = text.clone();
                call.assistant_done = true;
                call.new_assistant = true;
                if text.trim().is_empty() {
                    call.assistant_framing = None;
                } else {
                    record_transcript(&mut call, TranscriptRole::Assistant, &text);
                    record_entry(s, &call, Role::Assistant, &text);
                    call.assistant_framing = Some(text);
                }
            }
            Event::OutputAudio(pcm, item) => {
                call.gate.start();
                call.spoke = true;
                if let Some(audio) = &call.audio {
                    let samples = audio.play(&pcm);
                    if let Some(item) = item { call.deliveries.add(item, samples); }
                }
            }
            Event::FunctionCall { call_id, name, arguments } => tool_call(s, &mut call, call_id, &name, &arguments, now, tx),
            Event::ResponseDone => {
                finalize_assistant(&mut call);
                call.assistant_framing = None;
                call.spoke = false;
                call.gate.finish();
                call.deliveries.finish();
            }
        }
    }
    if failure.is_none() {
        let playing = call.playing();
        call.gate.advance(Instant::now(), playing);
    }
    if let Some((status, error)) = failure {
        stop(&mut call);
        call.status = status;
        call.error = (!error.is_empty()).then_some(error);
        voice_log::write(s, call.session.as_deref(), "call", json!({"status": format!("{status:?}"), "error": call.error}));
        changed = true;
    } else {
        poll_cues(&mut call, Instant::now());
        flush_deferred(s, &mut call, Instant::now(), tx);
        flush_reads(s, &mut call, Instant::now());
        let current = instructions(s);
        if current != call.instructions {
            if let Some(client) = &call.client { client.send(Command::UpdateInstructions(current.clone())); }
            call.instructions = current;
        }
        voice_watch::collect(s, now, true);
        notify(s, &call, now);
        tx.wake_after(TICK);
    }
    s.voice_call.call = Some(call);
    changed
}

pub fn toolbar(s: &App, p: &Pal) -> El {
    let active = s.voice_call.active();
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

fn wake_control(s: &App, p: &Pal) -> El {
    let wake = &s.voice_call.wake;
    let (label, action, color) = if wake.enabled() {
        ("Wake word: On", "Stop listening for the wake word", p.accent)
    } else {
        ("Wake word: Off", "Listen for the wake word", p.text)
    };
    let muted = s.voice_call.active() && s.voice_call.call.as_ref().is_some_and(|call| call.muted);
    let summary = if muted { format!("Muted. Unmute to end the call with “{}”.", voice_wake::SLEEP_WORD) } else { wake.summary() };
    col().key("voice-wake").w_full().gap(6.0)
        .child(row().w_full().child(
            row().key("voice-wake-toggle").role("button").label(action).px(10.0).h(28.0).center_y().radius(6.0)
                .fill(p.row_active).hover_fill(p.hover).cursor(Cursor::Pointer).on_press(toggle_wake)
                .child(text(label).font(LABEL).color(color))))
        .child(text(summary).key("voice-wake-status").font(LABEL).color(p.muted).wrap())
}

fn live_entries(call: &Call) -> Vec<(&'static str, String, bool)> {
    let mut out = Vec::new();
    if !call.assistant.is_empty() && !call.assistant_done {
        out.push(("Assistant", call.assistant.clone(), true));
    }
    if !call.user.is_empty() && !call.user_done {
        out.push(("You", call.user.clone(), true));
    }
    out
}

fn transcript_entries(call: &Call) -> Vec<(&'static str, String, bool)> {
    let mut out: Vec<(&'static str, String, bool)> = call.transcript.iter()
        .map(|entry| (entry.role.label(), entry.text.clone(), false))
        .collect();
    out.extend(live_entries(call));
    out
}

fn panel_entries(s: &App, call: Option<&Call>) -> Vec<(&'static str, String, bool)> {
    let stored = s.active.as_deref().map(|id| s.voice_call.transcripts.get(id)).unwrap_or(&[]);
    let mut out: Vec<_> = stored.iter().map(|entry| (entry.role.label(), entry.text.clone(), false)).collect();
    let Some(call) = call else { return out };
    let already_stored = !out.is_empty() && call.session.as_deref() == s.active.as_deref();
    if already_stored {
        out.extend(live_entries(call));
    } else {
        out.extend(transcript_entries(call));
    }
    out
}

fn transcript_row(p: &Pal, index: usize, role: &'static str, content: String, live: bool) -> El {
    let role_color = if role == "You" { p.accent } else { p.muted };
    let label = if live { format!("{role} …") } else { role.to_owned() };
    row().key(format!("voice-entry-{index}")).w_full().items_start().gap(10.0).px(16.0).py(6.0)
        .child(text(label).font(LABEL).color(role_color).w(96.0).shrink())
        .child(text(content).font(BODY).color(p.text).wrap().grow(1.0).min_w(0.0))
}

fn transcript_list(rows: Vec<El>, stick_bottom: bool) -> El {
    col().key("voice-transcript").w_full().grow(1.0).min_h(0.0)
        .scroll(rune::ScrollSpec { stick_bottom })
        .child(col().key("voice-transcript-list").w_full().gap(2.0).py(8.0).children(rows))
}

pub fn panel(s: &App, p: &Pal) -> El {
    let body = col().key("voice-panel").w_full().grow(1.0).min_h(0.0);
    let Some(call) = &s.voice_call.call else {
        let entries = panel_entries(s, None);
        if entries.is_empty() {
            return body.px(16.0).py(16.0).gap(6.0)
                .child(text("No active voice call").font(BODY).color(p.text))
                .child(text("Use the phone button in the composer to start one.").font(LABEL).color(p.muted).wrap())
                .child(wake_control(s, p));
        }
        let title = s.active.as_deref().map(|id| voice_sessions::name(s, id)).unwrap_or_else(|| "New session".into());
        let head = col().key("voice-head").w_full().gap(8.0).px(16.0).pt(12.0).pb(12.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], p.border)
            .child(row().key("voice-head-row").w_full().gap(8.0).center_y()
                .child(text("Voice transcript").font(BODY).color(p.text))
                .child(el().grow(1.0)))
            .child(text(title).key("voice-session").font(LABEL).color(p.muted).max_lines(1))
            .child(wake_control(s, p));
        let rows: Vec<El> = entries.into_iter()
            .enumerate()
            .map(|(i, (role, content, live))| transcript_row(p, i, role, content, live))
            .collect();
        return body.child(head).child(transcript_list(rows, false));
    };
    let (status, status_color) = match call.status {
        Status::Connecting => ("Connecting…", p.accent),
        Status::Live => ("Live", p.success),
        Status::Ended => ("Ended", p.muted),
        Status::Error => ("Error", p.danger),
    };
    let title = s.active.as_deref().map(|id| voice_sessions::name(s, id)).unwrap_or_else(|| "New session".into());
    let mut head = col().key("voice-head").w_full().gap(8.0).px(16.0).pt(12.0).pb(12.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.border)
        .child(row().key("voice-head-row").w_full().gap(8.0).center_y()
            .child(text("Voice call").font(BODY).color(p.text))
            .child(el().grow(1.0))
            .child(text(status).key("voice-status").font(LABEL).color(status_color)))
        .child(text(title).key("voice-session").font(LABEL).color(p.muted).max_lines(1));
    if let Some(error) = &call.error {
        head = head.child(text(error.clone()).key("voice-error").font(LABEL).color(p.danger).wrap());
    }
    let active = active_status(call.status);
    let mut actions = row().key("voice-actions").w_full().gap(8.0).center_y();
    if active {
        actions = actions.child(button(p, "voice-mute", if call.muted { "Unmute" } else { "Mute" }, mute));
    } else {
        actions = actions.child(button(p, "voice-settings", "Settings", crate::settings::open));
    }
    actions = actions.child(button(p, "voice-end", if active { "End" } else { "Dismiss" }, end_or_dismiss));
    head = head.child(actions).child(wake_control(s, p));
    let mut rows: Vec<El> = panel_entries(s, Some(call))
        .into_iter()
        .enumerate()
        .map(|(i, (role, content, live))| transcript_row(p, i, role, content, live))
        .collect();
    if call.speaking && call.user.is_empty() {
        rows.push(transcript_row(p, rows.len(), "You", "Listening…".into(), true));
    }
    if rows.is_empty() {
        let empty = if call.status == Status::Connecting { "Connecting…" } else { "No transcript yet." };
        rows.push(text(empty).key("voice-empty").font(LABEL).color(p.muted).px(16.0).py(8.0));
    }
    body.child(head).child(transcript_list(rows, active))
}

pub fn sidebar_button(p: &Pal) -> El {
    row()
        .key("voice-settings-button")
        .role("button")
        .label("Voice call settings")
        .w_full()
        .h(30.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .fill(p.bg_deep)
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(crate::settings::open)
        .child(icon(&SETTINGS_GEAR, 14.0).color(p.icon_faint))
        .child(text("Settings").font(LABEL).color(p.muted))
}

fn setup_card(p: &Pal, setup: &Setup, active_call: bool, models: &[ProviderModel], layer: &mut Vec<El>) -> El {
    let k = opencode_ui::palette::kit(p);
    let model = voice_options::model_select_with(MODEL_PICKER_KEY, &setup.model, setup.provider.as_deref(), models)
        .open_state(&setup.model_picker, |s: &mut App| &mut s.voice_call.setup.as_mut().expect("voice setup").model_picker)
        .on_choose(|s: &mut App, id: &str, tx: &mut Tx| {
            let models = &s.voice_call.models;
            if let Some(setup) = &mut s.voice_call.setup { setup.choose_option(id, models); }
            let hide_key = s.voice_call.setup.as_ref().is_some_and(|setup| setup.provider.is_some());
            if hide_key && tx.focused() == Some(KEY_FIELD) {
                focus_setup(s, MODEL_TRIGGER, tx);
            }
            tx.instant();
        })
        .focus_highlight(true)
        .build(&k, layer)
        .grow(1.0).shrink().min_w(0.0);
    let voice = voice_options::voice_select(VOICE_PICKER_KEY, &setup.voice, setup.nova())
        .open_state(&setup.voice_picker, |s: &mut App| &mut s.voice_call.setup.as_mut().expect("voice setup").voice_picker)
        .on_choose(|s: &mut App, id: &str, tx: &mut Tx| {
            if let Some(setup) = &mut s.voice_call.setup { setup.choose_voice(id); }
            tx.instant();
        })
        .focus_highlight(true)
        .build(&k, layer)
        .grow(1.0).shrink().min_w(0.0);
    let microphone = voice_options::microphone_select(
        MICROPHONE_PICKER_KEY,
        &setup.input_devices,
        setup.input_default.as_deref(),
        setup.microphone.as_deref(),
        setup.microphone_name.as_deref(),
    )
    .open_state(&setup.microphone_picker, |s: &mut App| &mut s.voice_call.setup.as_mut().expect("voice setup").microphone_picker)
    .on_toggle_tx(|s: &mut App, tx: &mut Tx| {
        if let Some(setup) = &mut s.voice_call.setup
            && setup.refresh_input_devices()
        {
            tx.instant();
        }
    })
    .on_choose(|s: &mut App, id: &str, tx: &mut Tx| {
        if let Some(setup) = &mut s.voice_call.setup { setup.choose_microphone(id); }
        tx.instant();
    })
    .focus_highlight(true)
    .build(&k, layer)
    .grow(1.0).shrink().min_w(0.0);
    let microphone_status = voice_options::microphone_status(
        &setup.input_devices,
        setup.input_default.as_deref(),
        setup.microphone.as_deref(),
        setup.microphone_name.as_deref(),
    );
    let barge_in = voice_options::barge_in_select(BARGE_IN_PICKER_KEY, setup.barge_in)
        .open_state(&setup.barge_in_picker, |s: &mut App| &mut s.voice_call.setup.as_mut().expect("voice setup").barge_in_picker)
        .on_choose(|s: &mut App, id: &str, tx: &mut Tx| {
            if let Some(setup) = &mut s.voice_call.setup { setup.barge_in = voice_options::barge_in_choice(id); }
            tx.instant();
        })
        .focus_highlight(true)
        .build(&k, layer)
        .grow(1.0).shrink().min_w(0.0);
    let title = if setup.mode == Mode::Settings { "Voice call settings" } else { "Voice call" };
    let mut card = col().key("voice-setup-body").w(440.0).px(16.0).py(14.0).gap(10.0)
        .child(text(title).font(opencode_ui::dialog::TITLE).color(p.text))
        .child(text("Model").font(LABEL).color(p.text))
        .child(row().w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(model))
        .child(text("Voice").font(LABEL).color(p.text))
        .child(row().w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(voice))
        .child(text("Microphone").font(LABEL).color(p.text))
        .child(row().w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(microphone))
        .child(text(microphone_status).key("voice-microphone-status").font(LABEL).color(p.faint).wrap())
        .child(text("Interruptions").font(LABEL).color(p.text))
        .child(row().w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(barge_in));
    if setup.nova().is_some() {
        let profile = voice_options::aws_profile_select(PROFILE_PICKER_KEY, &setup.aws_profiles, setup.aws.profile.as_deref())
            .open_state(&setup.profile_picker, |s: &mut App| &mut s.voice_call.setup.as_mut().expect("voice setup").profile_picker)
            .on_choose(|s: &mut App, id: &str, tx: &mut Tx| {
                if let Some(setup) = &mut s.voice_call.setup { setup.aws.profile = voice_options::aws_profile_choice(id); }
                tx.instant();
            })
            .focus_highlight(true)
            .build(&k, layer)
            .grow(1.0).shrink().min_w(0.0);
        let region = voice_options::aws_region_select(REGION_PICKER_KEY, setup.aws.region.as_deref())
            .open_state(&setup.region_picker, |s: &mut App| &mut s.voice_call.setup.as_mut().expect("voice setup").region_picker)
            .on_choose(|s: &mut App, id: &str, tx: &mut Tx| {
                if let Some(setup) = &mut s.voice_call.setup { setup.aws.region = voice_options::aws_region_choice(id); }
                tx.instant();
            })
            .focus_highlight(true)
            .build(&k, layer)
            .grow(1.0).shrink().min_w(0.0);
        card = card
            .child(text("AWS profile").font(LABEL).color(p.text))
            .child(row().w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(profile))
            .child(text("AWS region").font(LABEL).color(p.text))
            .child(row().w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(region))
            .child(text(AWS_HINT).font(LABEL).color(p.faint).wrap());
    } else if setup.provider.is_some() {
        card = card.child(text("Uses the configured provider's credentials from OpenCode.").font(LABEL).color(p.faint).wrap());
    } else {
        let placeholder = if setup.saved.api_key.is_empty() { "OpenAI API key" } else { "Saved key — leave blank to keep" };
        let key = secret_input(&setup.key, BODY).key(KEY_FIELD).single_line().grow(1.0).shrink().min_w(0.0)
            .label("OpenAI API key").placeholder(placeholder, p.faint).color(p.text).caret(p.text, p.selection)
            .selection_style(p.field_selection).on_secret_edit(|s: &mut App| &mut s.voice_call.setup.as_mut().expect("voice setup").key);
        card = card
            .child(text("OpenAI API key").font(LABEL).color(p.text))
            .child(row().w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(key));
    }
    if setup.mode == Mode::Settings {
        let note = if active_call {
            "Voice, microphone and interruption changes apply to the active call. Model and API key changes apply to the next call."
        } else {
            "Voice call settings are saved for new calls."
        };
        card = card.child(text(note).font(LABEL).color(p.faint).wrap());
    }
    if let Some(error) = &setup.error { card = card.child(text(error.clone()).font(LABEL).color(p.danger).wrap()); }
    let submit = match setup.mode {
        Mode::Setup => ("voice-start", "Save & start"),
        Mode::Settings => ("voice-save", "Save"),
    };
    card.child(row().gap(8.0).child(button(p, "voice-cancel", "Cancel", close_setup)).child(button(p, submit.0, submit.1, submit_setup)))
}

pub fn overlays(s: &App, p: &Pal) -> Vec<El> {
    let mut out = Vec::new();
    if let Some(setup) = &s.voice_call.setup {
        let mut picker_layers = Vec::new();
        let card = setup_card(p, setup, s.voice_call.active(), &s.voice_call.models, &mut picker_layers);
        out.extend(crate::ui::dialog("voice-setup", p, card, Some(120.0), close_setup));
        out.extend(picker_layers);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use rune::TextEdit;

    use super::*;
    use rune::Mods;

    fn escape() -> KeyEvent { KeyEvent { key: Key::Escape, mods: Mods::NONE } }

    fn call(client: Option<RealtimeClient>) -> Call {
        let (_, audio_rx) = channel();
        let (_, events) = channel();
        Call {
            status: if client.is_some() { Status::Live } else { Status::Ended },
            error: None, session: None, audio: None, audio_rx, client, events, cues: None, cue_next: None, last_connecting: None, muted: false,
            user: String::new(), user_done: false, speaking: false, assistant: String::new(),
            assistant_framing: None, assistant_done: false, new_assistant: true, transcript: Vec::new(), transcript_delta: Vec::new(),
            screen: Default::default(), handoffs: Default::default(), sent: Default::default(), deferred: Vec::new(), reads: Vec::new(), delegated: false, spoke: false,
            user_activity: None, instructions: String::new(), gate: MicGate::default(), deliveries: Deliveries::default(),
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    enum CueCall {
        Play(VoiceCue),
        Clear,
    }

    struct RecordingCues(Arc<Mutex<Vec<CueCall>>>);

    impl CueSink for RecordingCues {
        fn play(&self, cue: VoiceCue) {
            self.0.lock().unwrap().push(CueCall::Play(cue));
        }

        fn clear(&self) {
            self.0.lock().unwrap().push(CueCall::Clear);
        }
    }

    struct Harness {
        call: Call,
        events: std::sync::mpsc::Sender<Event>,
        audio: std::sync::mpsc::Sender<AudioEvent>,
        log: Arc<Mutex<Vec<CueCall>>>,
    }

    impl Harness {
        fn new(status: Status, client: Option<RealtimeClient>) -> Self {
            let (event_tx, events) = channel();
            let (audio_tx, audio_rx) = channel();
            let log = Arc::new(Mutex::new(Vec::new()));
            let cues: Box<dyn CueSink> = Box::new(RecordingCues(log.clone()));
            Self {
                call: Call {
                    status, error: None, session: None, audio: None, audio_rx, client, events,
                    cues: Some(cues), cue_next: None, last_connecting: None, muted: false,
                    user: String::new(), user_done: false, speaking: false, assistant: String::new(),
                    assistant_framing: None, assistant_done: false, new_assistant: true,
                    transcript: Vec::new(), transcript_delta: Vec::new(), screen: Default::default(), handoffs: Default::default(), sent: Default::default(),
                    deferred: Vec::new(), reads: Vec::new(), delegated: false, spoke: false, user_activity: None, instructions: String::new(), gate: MicGate::default(), deliveries: Deliveries::default(),
                },
                events: event_tx,
                audio: audio_tx,
                log,
            }
        }

        fn log(&self) -> Vec<CueCall> {
            self.log.lock().unwrap().clone()
        }

        fn install(self, s: &mut App) -> (std::sync::mpsc::Sender<Event>, std::sync::mpsc::Sender<AudioEvent>, Arc<Mutex<Vec<CueCall>>>) {
            s.voice_call.call = Some(self.call);
            (self.events, self.audio, self.log)
        }
    }

    #[test]
    fn connecting_cue_plays_and_repeats_until_live() {
        let mut h = Harness::new(Status::Connecting, Some(RealtimeClient::stub()));
        let start = Instant::now() + Duration::from_secs(10);
        begin_connecting_cues(&mut h.call, start);
        assert_eq!(h.log(), vec![CueCall::Play(VoiceCue::Connecting)]);
        poll_cues(&mut h.call, start + CONNECTING_REPEAT - Duration::from_millis(1));
        assert_eq!(h.log().len(), 1);
        let repeat = start + CONNECTING_REPEAT;
        poll_cues(&mut h.call, repeat);
        assert_eq!(h.log(), vec![CueCall::Play(VoiceCue::Connecting), CueCall::Play(VoiceCue::Connecting)]);
        let due = repeat + CONNECTING_DURATION;
        let mut s = crate::testing::app_with(&[]);
        let (events, _audio, log) = h.install(&mut s);
        events.send(Event::Connected).unwrap();
        let mut tx = Tx::default();
        assert!(poll(&mut s, &mut tx));
        let call = s.voice_call.call.as_ref().unwrap();
        assert_eq!(call.status, Status::Live);
        assert_eq!(call.cue_next, Some(due));
        assert_eq!(call.last_connecting, None);
        assert_eq!(h_connected_count(&log.lock().unwrap()), 0);
        poll_cues(s.voice_call.call.as_mut().unwrap(), due - Duration::from_millis(1));
        assert_eq!(h_connected_count(&log.lock().unwrap()), 0);
        poll_cues(s.voice_call.call.as_mut().unwrap(), due);
        assert_eq!(s.voice_call.call.as_ref().unwrap().cue_next, None);
        assert_eq!(h_connected_count(&log.lock().unwrap()), 1);
        assert_eq!(log.lock().unwrap().last(), Some(&CueCall::Play(VoiceCue::Connected)));
        events.send(Event::Connected).unwrap();
        poll(&mut s, &mut tx);
        assert_eq!(h_connected_count(&log.lock().unwrap()), 1);
        let before = log.lock().unwrap().len();
        events.send(Event::SpeechStarted).unwrap();
        poll(&mut s, &mut tx);
        assert!(!log.lock().unwrap()[before..].contains(&CueCall::Clear));
        assert!(s.voice_call.call.as_ref().unwrap().speaking);
        events.send(Event::Disconnected("bye".into())).unwrap();
        poll(&mut s, &mut tx);
        assert_eq!(h_connected_count(&log.lock().unwrap()), 1);
        assert_eq!(h_disconnected_count(&log.lock().unwrap()), 1);
        assert_eq!(log.lock().unwrap().last(), Some(&CueCall::Play(VoiceCue::Disconnected)));
        assert_eq!(s.voice_call.call.as_ref().unwrap().status, Status::Ended);
    }

    #[test]
    fn ending_live_call_plays_disconnected_cue() {
        let h = Harness::new(Status::Live, Some(RealtimeClient::stub()));
        let mut s = crate::testing::app_with(&[]);
        let (_events, _audio, log) = h.install(&mut s);
        end_call(&mut s, &mut Tx::default());
        assert_eq!(s.voice_call.call.as_ref().unwrap().status, Status::Ended);
        let entries = log.lock().unwrap().clone();
        assert_eq!(entries, vec![CueCall::Clear, CueCall::Play(VoiceCue::Disconnected)]);
    }

    #[test]
    fn dismissing_immediately_after_ending_keeps_disconnected_cue_playing() {
        let h = Harness::new(Status::Live, Some(RealtimeClient::stub()));
        let mut s = crate::testing::app_with(&[]);
        let (_events, _audio, log) = h.install(&mut s);
        let mut tx = Tx::default();
        assert!(key_capture(&mut s, &escape(), &mut tx));
        assert!(key_capture(&mut s, &escape(), &mut tx));
        assert!(s.voice_call.call.is_none());
        let entries = log.lock().unwrap().clone();
        assert_eq!(entries, vec![CueCall::Clear, CueCall::Play(VoiceCue::Disconnected)]);
    }

    #[test]
    fn connected_cue_plays_immediately_once_connecting_cue_has_finished() {
        let mut h = Harness::new(Status::Connecting, None);
        let start = Instant::now();
        begin_connecting_cues(&mut h.call, start);
        mark_live(&mut h.call, start + CONNECTING_DURATION);
        assert_eq!(h.call.status, Status::Live);
        assert_eq!(h.call.cue_next, None);
        assert_eq!(h.log(), vec![CueCall::Play(VoiceCue::Connecting), CueCall::Clear, CueCall::Play(VoiceCue::Connected)]);
    }

    #[test]
    fn ending_while_connected_cue_is_deferred_cancels_it() {
        let h = Harness::new(Status::Connecting, Some(RealtimeClient::stub()));
        let mut s = crate::testing::app_with(&[]);
        let (_events, _audio, log) = h.install(&mut s);
        let start = Instant::now();
        begin_connecting_cues(s.voice_call.call.as_mut().unwrap(), start);
        mark_live(s.voice_call.call.as_mut().unwrap(), start + Duration::from_millis(100));
        assert_eq!(s.voice_call.call.as_ref().unwrap().cue_next, Some(start + CONNECTING_DURATION));
        end_call(&mut s, &mut Tx::default());
        let call = s.voice_call.call.as_ref().unwrap();
        assert_eq!(call.status, Status::Ended);
        assert_eq!(call.cue_next, None);
        poll_cues(s.voice_call.call.as_mut().unwrap(), start + CONNECTING_DURATION);
        let entries = log.lock().unwrap().clone();
        assert_eq!(entries, vec![CueCall::Play(VoiceCue::Connecting), CueCall::Clear, CueCall::Play(VoiceCue::Disconnected)]);
        assert_eq!(h_connected_count(&entries), 0);
    }

    #[test]
    fn failure_before_connect_never_plays_connected_cue() {
        let h = Harness::new(Status::Connecting, Some(RealtimeClient::stub()));
        let mut s = crate::testing::app_with(&[]);
        let (events, _audio, log) = h.install(&mut s);
        begin_connecting_cues(s.voice_call.call.as_mut().unwrap(), Instant::now());
        events.send(Event::Error("boom".into())).unwrap();
        let mut tx = Tx::default();
        assert!(poll(&mut s, &mut tx));
        let call = s.voice_call.call.as_ref().unwrap();
        assert_eq!(call.status, Status::Error);
        assert_eq!(call.error.as_deref(), Some("boom"));
        assert!(call.client.is_none());
        assert_eq!(call.cue_next, None);
        let entries = log.lock().unwrap().clone();
        assert_eq!(entries, vec![CueCall::Play(VoiceCue::Connecting), CueCall::Clear]);
        assert_eq!(h_connected_count(&entries), 0);
        assert_eq!(h_disconnected_count(&entries), 0);
    }

    fn h_connected_count(entries: &[CueCall]) -> usize {
        entries.iter().filter(|call| **call == CueCall::Play(VoiceCue::Connected)).count()
    }

    fn h_disconnected_count(entries: &[CueCall]) -> usize {
        entries.iter().filter(|call| **call == CueCall::Play(VoiceCue::Disconnected)).count()
    }

    #[test]
    fn ending_before_connect_stops_connecting_cue_without_connected_cue() {
        let h = Harness::new(Status::Connecting, Some(RealtimeClient::stub()));
        let mut s = crate::testing::app_with(&[]);
        let (_events, _audio, log) = h.install(&mut s);
        begin_connecting_cues(s.voice_call.call.as_mut().unwrap(), Instant::now());
        end_call(&mut s, &mut Tx::default());
        assert_eq!(s.voice_call.call.as_ref().unwrap().status, Status::Ended);
        let entries = log.lock().unwrap().clone();
        assert_eq!(entries, vec![CueCall::Play(VoiceCue::Connecting), CueCall::Clear]);
        assert_eq!(h_connected_count(&entries), 0);
        assert_eq!(h_disconnected_count(&entries), 0);
    }

    #[test]
    fn audio_overflow_warning_does_not_end_the_call() {
        let h = Harness::new(Status::Live, Some(RealtimeClient::stub()));
        let mut s = crate::testing::app_with(&[]);
        let (events, audio, _log) = h.install(&mut s);
        audio.send(AudioEvent::Warning("Microphone audio processing fell behind; samples were dropped".into())).unwrap();
        events.send(Event::InputTranscriptDone("hello".into())).unwrap();
        let mut tx = Tx::default();
        assert!(poll(&mut s, &mut tx));
        let call = s.voice_call.call.as_ref().unwrap();
        assert_eq!(call.status, Status::Live);
        assert_eq!(call.error, None);
        assert!(call.client.is_some());
    }

    #[test]
    fn buffer_xrun_warning_does_not_end_the_call() {
        let h = Harness::new(Status::Live, Some(RealtimeClient::stub()));
        let mut s = crate::testing::app_with(&[]);
        let (events, audio, _log) = h.install(&mut s);
        audio.send(AudioEvent::Warning("Microphone error: A buffer underrun or overrun occurred.".into())).unwrap();
        events.send(Event::InputTranscriptDone("hello".into())).unwrap();
        let mut tx = Tx::default();
        assert!(poll(&mut s, &mut tx));
        let call = s.voice_call.call.as_ref().unwrap();
        assert_eq!(call.status, Status::Live);
        assert_eq!(call.error, None);
        assert!(call.client.is_some());
    }

    #[test]
    fn audio_failure_plays_no_cues() {
        let mut s = crate::testing::app_with(&[]);
        start_with_audio(&mut s, Settings::default(), &mut Tx::default(), |_| Err("No output audio device was found".into()));
        let call = s.voice_call.call.as_ref().unwrap();
        assert_eq!(call.status, Status::Error);
        assert!(call.cues.is_none());
        assert!(call.cue_next.is_none());
        assert_eq!(call.error.as_deref(), Some("No output audio device was found"));
    }

    #[test]
    fn cues_without_audio_are_noops() {
        let h = Harness::new(Status::Connecting, None);
        let mut s = crate::testing::app_with(&[]);
        let (_events, _audio, log) = h.install(&mut s);
        let call = s.voice_call.call.as_mut().unwrap();
        call.cues = None;
        begin_connecting_cues(call, Instant::now());
        assert_eq!(call.cue_next, None);
        poll_cues(call, Instant::now() + CONNECTING_REPEAT);
        mark_live(call, Instant::now());
        assert_eq!(call.status, Status::Live);
        assert!(log.lock().unwrap().is_empty());
    }

    #[test]
    fn settings_defaults_and_round_trip() {
        let settings: Settings = toml::from_str("api_key = 'secret'").unwrap();
        assert_eq!(settings.model, DEFAULT_MODEL);
        assert_eq!(settings.voice_or_default(), voice_options::DEFAULT_VOICE);
        let loaded: Settings = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        assert_eq!(loaded.api_key, "secret");
        assert!(loaded.configured());
    }

    #[test]
    fn provider_voice_settings_round_trip_without_api_key() {
        let settings = Settings {
            model: "grok-voice-3.0".into(),
            provider: Some("xai".into()),
            api_key: String::new(),
            voice: Some("verse".into()),
            wake_word: false,
            aws: AwsSettings::default(),
            barge_in: BargeIn::Auto,
            ..Settings::default()
        };
        assert!(settings.configured());
        let loaded: Settings = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        assert_eq!(loaded.provider.as_deref(), Some("xai"));
        assert_eq!(loaded.model, "grok-voice-3.0");
        assert!(loaded.configured());
        let setup = Setup::new(Settings { provider: Some("xai".into()), model: "grok-voice-3.0".into(), ..Settings::default() }, Mode::Setup);
        let saved = setup.settings().unwrap();
        assert_eq!(saved.provider.as_deref(), Some("xai"));
        assert_eq!(saved.api_key, "");
    }

    #[test]
    fn provider_model_choice_sets_provider_and_clears_it_for_builtin_models() {
        let models = vec![ProviderModel {
            provider: "xai".into(),
            provider_name: "xAI".into(),
            id: "grok-voice-3.0".into(),
            name: "Grok Voice 3.0".into(),
            engine: Some("xai-realtime".into()),
            session_model: "grok-voice-3.0".into(),
            supported: true,
        }];
        let mut setup = Setup::new(Settings::default(), Mode::Setup);
        setup.choose_option("xai:grok-voice-3.0", &models);
        assert_eq!(setup.provider.as_deref(), Some("xai"));
        assert_eq!(setup.model, "grok-voice-3.0");
        setup.choose_model("gpt-realtime-mini");
        assert_eq!(setup.provider, None);
        assert_eq!(setup.model, "gpt-realtime-mini");
    }

    #[test]
    fn provider_model_settings_card_hides_api_key() {
        fn has_key(el: &El, key: &str) -> bool {
            el.key_ref() == Some(key) || el.children.iter().any(|child| has_key(child, key))
        }
        let p = session_view::palette::pal(true);
        let setup = form(Settings { provider: Some("xai".into()), model: "grok-voice-3.0".into(), ..Settings::default() });
        let mut layers = Vec::new();
        let card = setup_card(&p, &setup, false, &[], &mut layers);
        for key in [MODEL_TRIGGER, VOICE_TRIGGER, "voice-save"] {
            assert!(has_key(&card, key), "missing {key}");
        }
        assert!(!has_key(&card, KEY_FIELD));
    }

    #[test]
    fn provider_model_tab_cycle_skips_the_hidden_api_key() {
        let provider = &[MODEL_TRIGGER, VOICE_TRIGGER];
        assert_eq!(setup_tab_target(Some(MODEL_TRIGGER), false, provider), VOICE_TRIGGER);
        assert_eq!(setup_tab_target(Some(VOICE_TRIGGER), false, provider), MODEL_TRIGGER);
        assert_eq!(setup_tab_target(Some(MODEL_TRIGGER), true, provider), VOICE_TRIGGER);
        assert_eq!(setup_tab_target(Some(VOICE_TRIGGER), false, &[MODEL_TRIGGER, VOICE_TRIGGER, KEY_FIELD]), KEY_FIELD);
        let mut s = crate::testing::app();
        let mut tx = Tx::default();
        open_form(&mut s, Settings { provider: Some("xai".into()), model: "grok-voice-3.0".into(), ..Settings::default() }, Mode::Settings, &mut tx);
        assert!(s.voice_call.setup.is_some());
    }

    #[test]
    fn unsupported_provider_model_does_not_start_a_call() {
        let mut s = crate::testing::app();
        let mut tx = Tx::default();
        let settings = Settings { provider: Some("google".into()), model: "gemini-4-live".into(), ..Settings::default() };
        start_server_call(&mut s, settings, &mut tx);
        assert!(s.voice_call.call.is_none());
        assert!(s.voice_call.pending_start.is_none());
    }

    fn nova_settings() -> Settings {
        Settings { provider: Some("amazon-bedrock".into()), model: "amazon.nova-2-sonic-v1:0".into(), ..Settings::default() }
    }

    #[test]
    fn bedrock_calls_start_without_opencode() {
        let mut s = crate::testing::app();
        assert!(nova_settings().configured());
        start_bedrock_call(&mut s, nova_settings(), &mut Tx::default(), |_| Err("No microphone was found".into()));
        assert!(s.voice_call.pending_start.is_none());
        assert_eq!(s.voice_call.call.as_ref().unwrap().error.as_deref(), Some("No microphone was found"));
    }

    #[test]
    fn bedrock_settings_round_trip_and_older_files_still_load() {
        let mut settings = nova_settings();
        let body = toml::to_string_pretty(&settings).unwrap();
        assert!(!body.contains("aws]"));
        settings.aws = AwsSettings { profile: Some("work".into()), region: Some("us-west-2".into()) };
        let loaded: Settings = toml::from_str(&toml::to_string_pretty(&settings).unwrap()).unwrap();
        assert_eq!(loaded.aws, settings.aws);
        assert_eq!(loaded.resolved_voice(), voice_bedrock::DEFAULT_VOICE);
        let saved = form(loaded).settings().unwrap();
        assert_eq!(saved.aws, settings.aws);
        assert_eq!(toml::from_str::<Settings>("api_key = 'secret'").unwrap().aws, AwsSettings::default());
    }

    #[test]
    fn switching_engines_swaps_voices_and_restores_the_saved_one() {
        let models = vec![ProviderModel {
            provider: "amazon-bedrock".into(),
            provider_name: "Amazon Bedrock".into(),
            id: "amazon.nova-2-sonic-v1:0".into(),
            name: "Nova 2 Sonic".into(),
            engine: None,
            session_model: "amazon.nova-2-sonic-v1:0".into(),
            supported: true,
        }];
        let mut setup = form(Settings { api_key: "key".into(), voice: Some("marin".into()), ..Settings::default() });
        setup.choose_option("amazon-bedrock:amazon.nova-2-sonic-v1:0", &models);
        assert_eq!(setup.voice, "tiffany");
        setup.choose_voice("matthew");
        assert_eq!(setup.settings().unwrap().voice.as_deref(), Some("matthew"));
        setup.choose_model("gpt-realtime-mini");
        assert_eq!(setup.voice, "marin");
        let mut setup = form(Settings { voice: Some("amy".into()), ..nova_settings() });
        setup.choose_model(DEFAULT_MODEL);
        assert_eq!(setup.voice, voice_options::DEFAULT_VOICE);
        setup.choose_option("amazon-bedrock:amazon.nova-2-sonic-v1:0", &models);
        assert_eq!(setup.voice, "amy");
    }

    #[test]
    fn bedrock_card_offers_aws_pickers_instead_of_an_api_key() {
        let p = session_view::palette::pal(true);
        let setup = form(nova_settings());
        let card = setup_card(&p, &setup, false, &[], &mut Vec::new());
        for key in setup.fields() { assert!(has_key(&card, key), "missing {key}"); }
        assert!(!has_key(&card, KEY_FIELD));
        assert_eq!(setup_tab_target(Some(VOICE_TRIGGER), false, setup.fields()), MICROPHONE_TRIGGER);
        assert_eq!(setup_tab_target(Some(MICROPHONE_TRIGGER), false, setup.fields()), BARGE_IN_TRIGGER);
        assert_eq!(setup_tab_target(Some(REGION_TRIGGER), false, setup.fields()), MODEL_TRIGGER);
    }

    #[test]
    fn settings_file_is_private_and_preserves_voice() {
        let dir = crate::testing::temp_dir("voice-settings");
        let path = dir.join("voice.toml");
        let settings = Settings { model: "model".into(), provider: None, api_key: "key".into(), voice: Some("voice".into()), wake_word: false, aws: AwsSettings::default(), barge_in: BargeIn::Auto, ..Settings::default() };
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

    fn form(saved: Settings) -> Setup {
        Setup::new(saved, Mode::Settings)
    }

    #[test]
    fn leader_shift_m_toggles_voice_call() {
        let mut s = crate::testing::app();
        let mut tx = Tx::default();
        s.voice_call.call = Some(call(Some(RealtimeClient::stub())));
        let leader = KeyEvent { key: Key::Text("a".into()), mods: rune::Mods { ctrl: true, cmd: rune::KeyPlatform::current() != rune::KeyPlatform::Mac, ..rune::Mods::NONE } };
        assert!(crate::on_key_capture(&mut s, &leader, &mut tx));
        let shift_m = KeyEvent { key: Key::Text("M".into()), mods: rune::Mods { shift: true, ..rune::Mods::NONE } };
        assert!(crate::on_key_capture(&mut s, &shift_m, &mut tx));
        assert!(!s.voice_call.active());
        assert!(s.voice_call.call.as_ref().is_some_and(|call| call.status == Status::Ended));
    }

    #[test]
    fn blank_key_keeps_saved_key_and_missing_key_is_rejected() {
        let mut setup = form(Settings { api_key: "saved".into(), ..Settings::default() });
        assert_eq!(setup.settings().unwrap().api_key, "saved");
        setup.saved.api_key.clear();
        assert!(setup.settings().is_err());
        setup.key.replace_str("replacement");
        assert_eq!(setup.settings().unwrap().api_key, "replacement");
    }

    #[test]
    fn settings_form_preserves_and_validates_voice() {
        let saved = Settings { api_key: "saved".into(), voice: Some("marin".into()), ..Settings::default() };
        let mut s = crate::testing::app();
        open_form(&mut s, saved, Mode::Settings, &mut Tx::default());
        let setup = s.voice_call.setup.as_ref().unwrap();
        assert_eq!(setup.mode, Mode::Settings);
        assert_eq!(setup.voice, "marin");
        assert_eq!(setup.settings().unwrap().voice.as_deref(), Some("marin"));
        if let Some(setup) = &mut s.voice_call.setup { setup.choose_voice("cedar"); }
        let setup = s.voice_call.setup.as_ref().unwrap();
        assert_eq!(setup.voice, "cedar");
        assert_eq!(setup.settings().unwrap().voice.as_deref(), Some("cedar"));
        s.voice_call.setup.as_mut().unwrap().voice.clear();
        assert_eq!(s.voice_call.setup.as_ref().unwrap().settings().unwrap().voice.as_deref(), Some(voice_options::DEFAULT_VOICE));
        s.voice_call.setup.as_mut().unwrap().saved.voice = None;
        assert_eq!(s.voice_call.setup.as_ref().unwrap().settings().unwrap().voice.as_deref(), Some(voice_options::DEFAULT_VOICE));
    }

    #[test]
    fn settings_card_exposes_voice_pickers_and_fields() {
        fn has_key(el: &El, key: &str) -> bool {
            el.key_ref() == Some(key) || el.children.iter().any(|child| has_key(child, key))
        }
        let p = session_view::palette::pal(true);
        let setup = form(Settings { api_key: "saved".into(), voice: Some("marin".into()), ..Settings::default() });
        let mut layers = Vec::new();
        let card = setup_card(&p, &setup, true, &[], &mut layers);
        for key in [MODEL_TRIGGER, VOICE_TRIGGER, MICROPHONE_TRIGGER, BARGE_IN_TRIGGER, KEY_FIELD, "voice-save"] {
            assert!(has_key(&card, key), "missing {key}");
        }
        assert!(!has_key(&card, "voice-start"));
        assert!(has_key(&sidebar_button(&p), "voice-settings-button"));
    }

    #[test]
    fn settings_dialog_tab_cycles_fields_and_escape_closes() {
        let mut s = crate::testing::app();
        let mut tx = Tx::default();
        open_form(&mut s, Settings::default(), Mode::Settings, &mut tx);
        assert!(key_capture(&mut s, &KeyEvent { key: Key::Tab, mods: rune::Mods::NONE }, &mut tx));
        assert!(key_capture(&mut s, &KeyEvent { key: Key::Tab, mods: rune::Mods::NONE }, &mut tx));
        assert!(key_capture(&mut s, &KeyEvent { key: Key::Tab, mods: rune::Mods::NONE }, &mut tx));
        assert!(key_capture(&mut s, &KeyEvent { key: Key::Escape, mods: rune::Mods::NONE }, &mut tx));
        assert!(s.voice_call.setup.is_none());
    }

    #[test]
    fn picker_choices_update_setup_and_persist_model_and_voice() {
        let mut setup = Setup::new(Settings { model: DEFAULT_MODEL.into(), provider: None, api_key: "key".into(), voice: None, wake_word: false, aws: AwsSettings::default(), barge_in: BargeIn::Auto, ..Settings::default() }, Mode::Setup);
        assert_eq!(setup.model, DEFAULT_MODEL);
        assert_eq!(setup.voice, voice_options::DEFAULT_VOICE);
        setup.choose_model("gpt-realtime-mini");
        setup.choose_voice("verse");
        setup.choose_model("  ");
        setup.choose_voice("  ");
        assert_eq!(setup.model, "gpt-realtime-mini");
        assert_eq!(setup.voice, "verse");
        let dir = crate::testing::temp_dir("voice-picker-settings");
        let path = dir.join("voice.toml");
        let settings = setup.settings().unwrap();
        settings.save_to(&path).unwrap();
        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!(loaded.model, "gpt-realtime-mini");
        assert_eq!(loaded.voice.as_deref(), Some("verse"));
        assert!(loaded.configured());
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn saving_setup_persists_an_explicit_default_voice() {
        let setup = Setup::new(Settings { model: DEFAULT_MODEL.into(), provider: None, api_key: "key".into(), voice: None, wake_word: false, aws: AwsSettings::default(), barge_in: BargeIn::Auto, ..Settings::default() }, Mode::Setup);
        let settings = setup.settings().unwrap();
        assert_eq!(settings.voice.as_deref(), Some(voice_options::DEFAULT_VOICE));
        assert!(settings.configured());
    }

    #[test]
    fn setup_preserves_saved_custom_model_and_voice() {
        let setup = Setup::new(Settings { model: "custom-model".into(), provider: None, api_key: "key".into(), voice: Some("custom-voice".into()), wake_word: false, aws: AwsSettings::default(), barge_in: BargeIn::Auto, ..Settings::default() }, Mode::Setup);
        assert_eq!(setup.model, "custom-model");
        assert_eq!(setup.voice, "custom-voice");
        let settings = setup.settings().unwrap();
        assert_eq!(settings.model, "custom-model");
        assert_eq!(settings.voice.as_deref(), Some("custom-voice"));
        assert!(voice_options::model_options(&setup.model).iter().any(|option| option.id() == "custom-model"));
        assert!(voice_options::voice_options(Some(&setup.voice)).iter().any(|option| option.id() == "custom-voice"));
    }

    #[test]
    fn realtime_args_use_selected_model_and_voice_with_defaults() {
        let selected = Settings { model: "gpt-realtime-2".into(), provider: None, api_key: "key".into(), voice: Some("coral".into()), wake_word: false, aws: AwsSettings::default(), barge_in: BargeIn::Auto, ..Settings::default() };
        let args = selected.realtime_args();
        assert_eq!(args.api_key, "key");
        assert_eq!(args.model, "gpt-realtime-2");
        assert_eq!(args.voice, "coral");
        let defaults = Settings { model: String::new(), provider: None, api_key: "key".into(), voice: None, wake_word: false, aws: AwsSettings::default(), barge_in: BargeIn::Auto, ..Settings::default() };
        let args = defaults.realtime_args();
        assert_eq!(args.model, DEFAULT_MODEL);
        assert_eq!(args.voice, voice_options::DEFAULT_VOICE);
    }

    #[test]
    fn microphone_setting_persists_and_handles_unavailable_devices() {
        let mut setup = form(Settings { api_key: "key".into(), ..Settings::default() });
        setup.input_devices = vec![
            InputDevice { id: "builtin".into(), name: "Built-in Microphone".into() },
            InputDevice { id: "airpods".into(), name: "AirPods Pro".into() },
        ];
        setup.input_default = Some("builtin".into());
        setup.choose_microphone("airpods");
        let settings = setup.settings().unwrap();
        assert_eq!(settings.microphone.as_deref(), Some("airpods"));
        assert_eq!(settings.microphone_name.as_deref(), Some("AirPods Pro"));
        let loaded: Settings = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        assert_eq!(loaded.microphone.as_deref(), Some("airpods"));
        assert_eq!(loaded.microphone_name.as_deref(), Some("AirPods Pro"));
        let mut setup = form(loaded);
        setup.input_devices = vec![InputDevice { id: "builtin".into(), name: "Built-in Microphone".into() }];
        setup.input_default = Some("builtin".into());
        assert_eq!(
            voice_options::microphone_status(
                &setup.input_devices,
                setup.input_default.as_deref(),
                setup.microphone.as_deref(),
                setup.microphone_name.as_deref(),
            ),
            "Microphone in use: Built-in Microphone (system default) · AirPods Pro is unavailable"
        );
        setup.choose_microphone("airpods");
        assert_eq!(setup.microphone_name.as_deref(), Some("AirPods Pro"));
        setup.choose_microphone("automatic");
        assert_eq!(setup.microphone, None);
        assert_eq!(setup.microphone_name, None);
        assert!(!toml::to_string_pretty(&Settings::default()).unwrap().contains("microphone"));
    }

    #[test]
    fn microphone_changes_apply_to_the_active_call_and_wake_listener() {
        let mut s = crate::testing::app();
        s.voice_call.call = Some(call(Some(RealtimeClient::stub())));
        s.voice_call.call.as_mut().unwrap().audio = Some(AudioEngine::stub());
        update_call(&mut s, &Settings { microphone: Some("airpods".into()), ..Settings::default() });
        assert_eq!(s.voice_call.wake.input_device(), Some("airpods"));
        assert_eq!(s.voice_call.call.as_ref().unwrap().audio.as_ref().unwrap().microphone().as_deref(), Some("airpods"));
        update_call(&mut s, &Settings::default());
        assert_eq!(s.voice_call.wake.input_device(), None);
        assert_eq!(s.voice_call.call.as_ref().unwrap().audio.as_ref().unwrap().microphone(), None);
    }

    #[test]
    fn starting_a_call_passes_the_selected_microphone() {
        let mut s = crate::testing::app();
        let mut seen = None;
        start_with_endpoint(
            &mut s,
            RealtimeEndpoint::OpenAi { api_key: "key".into(), model: DEFAULT_MODEL.into() },
            voice_options::DEFAULT_VOICE.into(),
            BargeIn::Auto,
            Some("airpods".into()),
            &mut Tx::default(),
            |microphone| {
                seen = microphone;
                Err("No microphone was found".into())
            },
        );
        assert_eq!(seen.as_deref(), Some("airpods"));
        assert_eq!(s.voice_call.call.as_ref().unwrap().status, Status::Error);
    }

    #[test]
    fn open_voice_picker_keeps_keys_for_the_select() {
        let mut s = crate::testing::app();
        let mut tx = Tx::default();
        s.voice_call.setup = Some(Setup::new(Settings { model: DEFAULT_MODEL.into(), provider: None, api_key: "key".into(), voice: None, wake_word: false, aws: AwsSettings::default(), barge_in: BargeIn::Auto, ..Settings::default() }, Mode::Setup));
        s.voice_call.setup.as_mut().unwrap().voice_picker.open();
        let ev = KeyEvent { key: Key::Escape, mods: rune::Mods::NONE };
        assert!(!key_capture(&mut s, &ev, &mut tx));
        assert!(s.voice_call.setup.is_some());
        s.voice_call.setup.as_mut().unwrap().voice_picker.close();
        assert!(key_capture(&mut s, &ev, &mut tx));
        assert!(s.voice_call.setup.is_none());
    }

    #[test]
    fn tool_arguments_reject_unexpected_fields() {
        assert!(serde_json::from_str::<DelegateArgs>(r#"{"instruction":"test"}"#).is_ok());
        assert!(serde_json::from_str::<DelegateArgs>(r#"{"instruction":"test","extra":1}"#).is_err());
        assert!(serde_json::from_str::<ReadArgs>("{}").is_ok());
    }

    fn delegate(s: &mut App, call: &mut Call, call_id: &str, instruction: &str, tx: &mut Tx) -> Value {
        super::delegate(s, call, call_id, &DelegateArgs { instruction: instruction.into(), session: None }, tx)
    }

    fn connected(ids: &[&str]) -> App {
        let mut s = crate::testing::app_with(ids);
        s.sessions_loaded = true;
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        s.active = Some(ids[0].into());
        s.transcripts.insert(ids[0].into(), Transcript::new(ids[0].into(), Vec::new()));
        s
    }

    fn answered(id: &str, text: &str) -> Transcript {
        Transcript::new(id.into(), opencode_kit::model::parse_messages(&json!({"data": [
            {"id":"u", "type":"user", "time":{"created":1}, "text":"Go"},
            {"id":"a", "type":"assistant", "time":{"created":2, "completed":3}, "content":[{"type":"text","text":text}]}
        ]})))
    }

    fn outputs(sent: &Receiver<Command>) -> Vec<Value> {
        sent.try_iter().filter_map(|command| match command {
            Command::FunctionOutput { output, .. } => serde_json::from_str(&output).ok(),
            _ => None,
        }).collect()
    }

    fn use_tool(events: &std::sync::mpsc::Sender<Event>, call_id: &str, name: &str, arguments: Value) {
        events.send(Event::FunctionCall { call_id: call_id.into(), name: name.into(), arguments: arguments.to_string() }).unwrap();
    }

    #[test]
    fn voice_agent_lists_and_reads_sessions_that_are_not_attached() {
        let (client, sent) = RealtimeClient::recording(true);
        let mut s = connected(&["ses_a", "ses_b"]);
        s.sessions[1].title = "Wake word change".into();
        let (events, _audio, _log) = Harness::new(Status::Live, Some(client)).install(&mut s);
        let mut tx = Tx::default();
        use_tool(&events, "call_1", "list_sessions", json!({}));
        poll(&mut s, &mut tx);
        let listed = &outputs(&sent)[0];
        assert_eq!(listed["open_count"], 2);
        assert_eq!(listed["sessions"][1]["name"], "Wake word change");
        use_tool(&events, "call_2", "read_session", json!({"session": "the wake word session"}));
        poll(&mut s, &mut tx);
        assert!(outputs(&sent).is_empty());
        assert!(s.pending_sessions.contains("ses_b"));
        s.transcripts.insert("ses_b".into(), answered("ses_b", "It now says hammer"));
        poll(&mut s, &mut tx);
        let read = &outputs(&sent)[0];
        assert_eq!((read["latest_reply"].as_str(), read["attached_to_this_call"].as_bool()), (Some("It now says hammer"), Some(false)));
        assert_eq!(s.active.as_deref(), Some("ses_a"));
    }

    #[test]
    fn a_read_that_never_loads_says_so() {
        let (client, sent) = RealtimeClient::recording(true);
        let mut s = connected(&["ses_a", "ses_b"]);
        let mut call = Harness::new(Status::Live, Some(client)).call;
        let now = Instant::now();
        assert!(read_session(&mut s, &mut call, "call_1", &ReadArgs { session: Some("ses_b".into()), part: None }, now).is_none());
        flush_reads(&mut s, &mut call, now + LOAD_WAIT - Duration::from_millis(1));
        assert_eq!(call.reads.len(), 1);
        flush_reads(&mut s, &mut call, now + LOAD_WAIT);
        assert!(outputs(&sent)[0]["note"].as_str().unwrap().contains("couldn't be loaded"));
    }

    #[test]
    fn delegate_reaches_a_named_session_without_leaving_the_attached_one() {
        let (client, sent) = RealtimeClient::recording(true);
        let mut s = connected(&["ses_a", "ses_b"]);
        s.sessions[1].title = "Frontend tool manifest".into();
        let mut h = Harness::new(Status::Live, Some(client));
        h.call.session = Some("ses_a".into());
        let (events, _audio, _log) = h.install(&mut s);
        let mut tx = Tx::default();
        use_tool(&events, "call_1", "delegate", json!({"instruction": "Add the risk section", "session": "front end session"}));
        poll(&mut s, &mut tx);
        let mut call = s.voice_call.call.take().unwrap();
        let due = call.deferred[0].due;
        flush_deferred(&mut s, &mut call, due, &mut tx);
        assert_eq!(call.deferred.len(), 1);
        s.transcripts.insert("ses_b".into(), Transcript::new("ses_b".into(), Vec::new()));
        flush_deferred(&mut s, &mut call, due, &mut tx);
        let output = &outputs(&sent)[0];
        assert_eq!((output["status"].as_str(), output["sent_to"].as_str()), (Some("sent"), Some("Frontend tool manifest")));
        assert_eq!(output["attached_to_this_call"], false);
        assert!(s.transcripts["ses_a"].messages.is_empty());
        assert_eq!((s.active.as_deref(), call.session.as_deref()), (Some("ses_a"), Some("ses_a")));
        let context = handoff_body(&last_user_prompt(&s, "ses_b"))["context"].as_str().unwrap().to_owned();
        assert!(context.starts_with("You are session \"Frontend tool manifest\"") && context.contains("attached to a different session, \"ses_a\""));
        assert!(s.voice_call.watch.watches("ses_b"));
    }

    #[test]
    fn delegate_sends_nothing_when_the_session_is_unclear() {
        let mut s = connected(&["ses_a", "ses_b", "ses_c"]);
        for info in &mut s.sessions[1..] { info.title = format!("Clean up {}", info.id).into(); }
        let mut call = live_call();
        for (wanted, status) in [("clean up", "unsure_which_session"), ("billing", "no_close_name")] {
            let args = DelegateArgs { instruction: "Go on".into(), session: Some(wanted.into()) };
            assert_eq!(super::delegate(&mut s, &mut call, "call_1", &args, &mut Tx::default())["status"], status);
        }
        assert!(call.sent.is_empty() && !call.delegated);
    }

    #[test]
    fn updates_wait_for_a_pause_and_are_sent_together() {
        let (client, sent) = RealtimeClient::recording(true);
        let mut s = connected(&["ses_a", "ses_b"]);
        for id in ["ses_a", "ses_b"] {
            s.voice_call.watch.sent(id);
            s.transcripts.insert(id.into(), answered(id, &format!("Result of {id}")));
        }
        let mut h = Harness::new(Status::Live, Some(client));
        h.call.speaking = true;
        let _channels = h.install(&mut s);
        let mut tx = Tx::default();
        poll(&mut s, &mut tx);
        assert!(!sent.try_iter().any(|command| matches!(command, Command::Context(_))));
        s.voice_call.call.as_mut().unwrap().speaking = false;
        poll(&mut s, &mut tx);
        poll(&mut s, &mut tx);
        let updates: Vec<_> = sent.try_iter().filter_map(|command| match command { Command::Context(text) => Some(text), _ => None }).collect();
        assert_eq!(updates.len(), 1);
        assert!(updates[0].contains("Result of ses_a") && updates[0].contains("Result of ses_b"));
    }

    #[test]
    fn delegation_preserves_draft_and_reports_session_status() {
        let mut s = crate::testing::app_with(&["ses_a"]);
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        s.active = Some("ses_a".into());
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
        s.edit = TextEdit::new("keep my draft");
        let mut call = live_call();
        let result = delegate(&mut s, &mut call, "call_1", "Fix the test", &mut Tx::default());
        assert_eq!(result["status"], "sent");
        assert_eq!(s.edit.text, "keep my draft");
        assert_eq!(voice_sessions::read(&s, "ses_a", 1)["status"], "working");
        assert_eq!(call.sent.len(), 1);
        assert!(matches!(&s.transcripts["ses_a"].messages[0], Message::User { text, .. } if text.with_str(crate::voice::is_delegation)));
        assert_eq!(delegate(&mut s, &mut call, "call_1", "Fix the test", &mut Tx::default())["status"], "sent");
        assert_eq!(s.transcripts["ses_a"].messages.len(), 1);
    }

    #[test]
    fn delegate_waits_for_user_silence_and_cancels_when_speech_resumes() {
        let (client, sent) = RealtimeClient::recording(true);
        let h = Harness::new(Status::Live, Some(client));
        let mut s = crate::testing::app_with(&["ses_a"]);
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        s.active = Some("ses_a".into());
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
        let (events, _audio, _log) = h.install(&mut s);
        let mut tx = Tx::default();
        events.send(Event::InputTranscriptDone("Fix the".into())).unwrap();
        events.send(Event::FunctionCall {
            call_id: "call_1".into(),
            name: "delegate".into(),
            arguments: r#"{"instruction":"Fix the"}"#.into(),
        }).unwrap();
        assert!(poll(&mut s, &mut tx));
        let call = s.voice_call.call.as_ref().unwrap();
        assert_eq!(call.deferred.len(), 1);
        assert!(call.sent.is_empty());
        assert!(s.transcripts["ses_a"].messages.is_empty());
        assert!(!sent.try_iter().any(|command| matches!(command, Command::FunctionOutput { .. })));

        events.send(Event::SpeechStarted).unwrap();
        assert!(poll(&mut s, &mut tx));
        let call = s.voice_call.call.as_ref().unwrap();
        assert!(call.deferred.is_empty());
        assert!(call.sent.is_empty());
        assert!(s.transcripts["ses_a"].messages.is_empty());
        let commands: Vec<_> = sent.try_iter().collect();
        assert!(commands.iter().any(|command| matches!(
            command,
            Command::FunctionOutput { call_id, output } if call_id == "call_1" && output.contains("still speaking")
        )));
        assert!(!commands.iter().any(|command| matches!(command, Command::CreateResponse)));
    }

    #[test]
    fn deferred_delegate_dispatches_after_the_wait() {
        let (client, sent) = RealtimeClient::recording(true);
        let h = Harness::new(Status::Live, Some(client));
        let mut s = crate::testing::app_with(&["ses_a"]);
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        s.active = Some("ses_a".into());
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
        let (events, _audio, _log) = h.install(&mut s);
        let mut tx = Tx::default();
        events.send(Event::InputTranscriptDone("Fix the test".into())).unwrap();
        events.send(Event::FunctionCall {
            call_id: "call_1".into(),
            name: "delegate".into(),
            arguments: r#"{"instruction":"Fix the test"}"#.into(),
        }).unwrap();
        assert!(poll(&mut s, &mut tx));
        let mut call = s.voice_call.call.take().unwrap();
        assert_eq!(call.deferred.len(), 1);
        let due = call.deferred[0].due;
        assert_eq!(due, call.user_activity.unwrap() + DELEGATE_WAIT);
        flush_deferred(&mut s, &mut call, due - Duration::from_millis(1), &mut tx);
        assert_eq!(call.deferred.len(), 1);
        assert!(s.transcripts["ses_a"].messages.is_empty());
        flush_deferred(&mut s, &mut call, due, &mut tx);
        assert!(call.deferred.is_empty());
        assert_eq!(call.sent.len(), 1);
        assert_eq!(s.transcripts["ses_a"].messages.len(), 1);
        assert!(matches!(&s.transcripts["ses_a"].messages[0], Message::User { text, .. } if text.with_str(crate::voice::is_delegation)));
        let commands: Vec<_> = sent.try_iter().collect();
        assert!(commands.iter().any(|command| matches!(
            command,
            Command::FunctionOutput { call_id, output } if call_id == "call_1" && output.contains("sent")
        )));
        assert!(commands.iter().any(|command| matches!(command, Command::CreateResponse)));
        s.voice_call.call = Some(call);
    }

    #[test]
    fn delegate_is_refused_until_the_user_speaks_again() {
        for spoke in [false, true] {
            let (client, sent) = RealtimeClient::recording(true);
            let h = Harness::new(Status::Live, Some(client));
            let mut s = crate::testing::app_with(&["ses_a"]);
            s.active = Some("ses_a".into());
            let (events, _audio, _log) = h.install(&mut s);
            let mut tx = Tx::default();
            let mut attempt = |s: &mut App, call_id: &str, spoke: bool| {
                if spoke { events.send(Event::OutputTranscriptDelta("Two tests fail.".into())).unwrap(); }
                events.send(Event::FunctionCall { call_id: call_id.into(), name: "delegate".into(), arguments: r#"{"instruction":"Fix the test"}"#.into() }).unwrap();
                events.send(Event::ResponseDone).unwrap();
                poll(s, &mut tx);
                let mut call = s.voice_call.call.take().unwrap();
                let due = call.deferred[0].due;
                flush_deferred(s, &mut call, due, &mut tx);
                s.voice_call.call = Some(call);
                let commands: Vec<_> = sent.try_iter().collect();
                let output = commands.iter().find_map(|command| match command {
                    Command::FunctionOutput { output, .. } => Some(serde_json::from_str::<Value>(output).unwrap()),
                    _ => None,
                }).unwrap();
                (output, commands.contains(&Command::CreateResponse))
            };
            assert_eq!(attempt(&mut s, "call_1", false).0["error"], "OpenCode is not connected");
            crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
            s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
            assert_eq!(attempt(&mut s, "call_2", false).0["status"], "sent");
            let (output, responds) = attempt(&mut s, "call_3", spoke);
            assert_eq!(output["status"], "not_sent");
            assert_eq!(responds, !spoke);
            assert_eq!(s.transcripts["ses_a"].messages.len(), 1);
            events.send(Event::SpeechStarted).unwrap();
            assert_eq!(attempt(&mut s, "call_4", false).0["status"], "sent");
            assert_eq!(s.transcripts["ses_a"].messages.len(), 2);
        }
    }

    #[test]
    fn separate_requests_made_together_are_all_sent_once() {
        let (client, _sent) = RealtimeClient::recording(true);
        let h = Harness::new(Status::Live, Some(client));
        let mut s = crate::testing::app_with(&["ses_a"]);
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        s.active = Some("ses_a".into());
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
        let (events, _audio, _log) = h.install(&mut s);
        let mut tx = Tx::default();
        for (call_id, instruction) in [("call_1", "Fix the test"), ("call_2", "Fix the test"), ("call_3", "Update the readme")] {
            events.send(Event::FunctionCall { call_id: call_id.into(), name: "delegate".into(), arguments: json!({"instruction": instruction}).to_string() }).unwrap();
        }
        poll(&mut s, &mut tx);
        let mut call = s.voice_call.call.take().unwrap();
        let due = call.deferred.iter().map(|deferred| deferred.due).max().unwrap();
        flush_deferred(&mut s, &mut call, due, &mut tx);
        assert_eq!(s.transcripts["ses_a"].messages.len(), 2);
    }

    #[test]
    fn instructions_keep_delegation_to_requests_for_work() {
        let s = crate::testing::app_with(&[]);
        let prompt = instructions(&s);
        for rule in ["Your default is to just talk", "Call delegate only when", "tell or ask a session", "Never call delegate for greetings, mic checks", "never delegate because of one", "are not a coding session", "Never say that you can only see one session"] {
            assert!(prompt.contains(rule), "{rule}");
        }
        assert!(tools()[0].description.contains("Only use when the user asked"));
    }

    #[test]
    fn delegation_creates_a_session_without_clearing_the_draft() {
        let mut s = crate::testing::app_with(&[]);
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        s.edit = TextEdit::new("keep my draft");
        let mut call = live_call();
        assert_eq!(delegate(&mut s, &mut call, "call_1", "Fix the test", &mut Tx::default())["status"], "sent");
        let id = s.active.as_deref().unwrap();
        assert!(s.busy.contains(id));
        assert_eq!(s.edit.text, "keep my draft");
        assert_eq!(call.sent["call_1"], id);
    }

    #[test]
    fn escape_ends_an_active_voice_call() {
        let mut s = crate::testing::app();
        let mut tx = Tx::default();
        s.voice_call.call = Some(call(Some(RealtimeClient::stub())));
        assert!(s.voice_call.active());
        assert!(key_capture(&mut s, &escape(), &mut tx));
        assert!(!s.voice_call.active());
        assert!(s.voice_call.call.as_ref().is_some_and(|call| call.status == Status::Ended));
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
        Call { status: Status::Live, error: None, session: None, audio: None, audio_rx, client: None, events, cues: None, cue_next: None, last_connecting: None,
            muted: false, user: String::new(), user_done: false, speaking: false, assistant: String::new(),
            assistant_framing: None, assistant_done: false, new_assistant: true, transcript: Vec::new(), transcript_delta: Vec::new(),
            screen: Default::default(), handoffs: Default::default(), sent: Default::default(), deferred: Vec::new(), reads: Vec::new(), delegated: false, spoke: false, user_activity: None,
            instructions: String::new(), gate: MicGate::default(), deliveries: Deliveries::default() }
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
        assert_eq!(s.tags.of(&session), &[crate::tags::VOICE.to_owned()]);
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

    fn test_call(status: Status, transcript: Vec<String>) -> Call {
        let (_, audio_rx) = channel();
        let (_, events) = channel();
        let entries = transcript.into_iter().filter_map(|line| {
            if let Some(text) = line.strip_prefix("user: ") {
                Some(TranscriptEntry { role: TranscriptRole::User, text: text.to_owned() })
            } else if let Some(text) = line.strip_prefix("assistant: ") {
                Some(TranscriptEntry { role: TranscriptRole::Assistant, text: text.to_owned() })
            } else {
                None
            }
        }).collect();
        Call {
            status, error: None, session: None, audio: None, audio_rx, client: None, events, cues: None, cue_next: None, last_connecting: None, muted: false,
            user: String::new(), user_done: false, speaking: false, assistant: String::new(), assistant_framing: None,
            assistant_done: false, new_assistant: true, transcript: entries, transcript_delta: Vec::new(), screen: Default::default(), handoffs: Default::default(),
            sent: Default::default(), deferred: Vec::new(), reads: Vec::new(), delegated: false, spoke: false, user_activity: None, instructions: String::new(), gate: MicGate::default(), deliveries: Deliveries::default(),
        }
    }

    fn has_key(el: &El, key: &str) -> bool {
        el.key_ref() == Some(key) || el.children.iter().any(|child| has_key(child, key))
    }

    fn texts(el: &El, out: &mut Vec<String>) {
        if let Some(t) = &el.text { out.push(t.content.to_string()); }
        for child in &el.children { texts(child, out); }
    }

    #[test]
    fn panel_shows_placeholder_without_a_call() {
        let s = crate::testing::app_with(&[]);
        let p = session_view::palette::pal(true);
        let tree = panel(&s, &p);
        assert!(has_key(&tree, "voice-panel"));
        let mut all = Vec::new();
        texts(&tree, &mut all);
        assert!(all.iter().any(|t| t.contains("No active voice call")));
        assert!(!has_key(&tree, "voice-entry-0"));
    }

    #[test]
    fn panel_renders_transcript_status_error_and_controls() {
        let mut s = crate::testing::app_with(&["ses_a"]);
        s.active = Some("ses_a".into());
        let mut call = test_call(Status::Error, vec!["user: hello".into(), "assistant: hi there".into()]);
        call.error = Some("Audio failed".into());
        s.voice_call.call = Some(call);
        let p = session_view::palette::pal(true);
        let tree = panel(&s, &p);
        for key in ["voice-status", "voice-session", "voice-error", "voice-entry-0", "voice-entry-1", "voice-settings", "voice-end", "voice-transcript"] {
            assert!(has_key(&tree, key), "{key}");
        }
        assert!(!has_key(&tree, "voice-mute"));
        let mut all = Vec::new();
        texts(&tree, &mut all);
        for expected in ["Error", "ses_a", "Audio failed", "hello", "hi there", "Settings", "Dismiss"] {
            assert!(all.iter().any(|t| t == expected), "{expected}");
        }
    }

    #[test]
    fn live_lines_show_without_duplicating_completed_entries() {
        let mut call = test_call(Status::Live, vec!["user: hello".into()]);
        call.user = "hello".into();
        call.user_done = true;
        call.assistant = "hi".into();
        call.assistant_done = false;
        let entries = transcript_entries(&call);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].0, "You");
        assert!(!entries[0].2);
        assert_eq!(entries[1].0, "Assistant");
        assert_eq!(entries[1].1, "hi");
        assert!(entries[1].2);
        call.speaking = true;
        let mut s = crate::testing::app_with(&[]);
        s.voice_call.call = Some(call);
        let p = session_view::palette::pal(true);
        let tree = panel(&s, &p);
        let mut all = Vec::new();
        texts(&tree, &mut all);
        assert_eq!(all.iter().filter(|t| *t == "hello").count(), 1);
        call = s.voice_call.call.take().unwrap();
        call.user.clear();
        call.user_done = false;
        s.voice_call.call = Some(call);
        let tree = panel(&s, &p);
        let mut all = Vec::new();
        texts(&tree, &mut all);
        assert!(all.iter().any(|t| t == "Listening…"));
    }

    #[test]
    fn prolonged_user_speech_consolidates_into_one_transcript_entry() {
        let h = Harness::new(Status::Live, Some(RealtimeClient::stub()));
        let mut s = crate::testing::app_with(&[]);
        let (events, _audio, _log) = h.install(&mut s);
        for part in ["First sentence.", "Second sentence.", "Third sentence."] {
            events.send(Event::InputTranscriptDone(part.into())).unwrap();
        }
        let mut tx = Tx::default();
        assert!(poll(&mut s, &mut tx));
        let call = s.voice_call.call.as_ref().unwrap();
        assert_eq!(call.transcript, vec![TranscriptEntry {
            role: TranscriptRole::User,
            text: "First sentence. Second sentence. Third sentence.".into(),
        }]);
        assert_eq!(call.transcript_delta, vec!["user: First sentence. Second sentence. Third sentence.".to_owned()]);
        let entries = transcript_entries(call);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0], ("You", "First sentence. Second sentence. Third sentence.".into(), false));
    }

    #[test]
    fn assistant_responses_are_recorded_and_survive_delegation_clearing_delta() {
        let h = Harness::new(Status::Live, Some(RealtimeClient::stub()));
        let mut s = crate::testing::app_with(&["ses_a"]);
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        s.active = Some("ses_a".into());
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
        let (events, _audio, _log) = h.install(&mut s);
        events.send(Event::InputTranscriptDone("Please check the tests".into())).unwrap();
        events.send(Event::OutputTranscriptDelta("Checking ".into())).unwrap();
        events.send(Event::OutputTranscriptDelta("them now.".into())).unwrap();
        events.send(Event::ResponseDone).unwrap();
        let mut tx = Tx::default();
        assert!(poll(&mut s, &mut tx));
        let mut call = s.voice_call.call.take().unwrap();
        assert_eq!(call.transcript, vec![
            TranscriptEntry { role: TranscriptRole::User, text: "Please check the tests".into() },
            TranscriptEntry { role: TranscriptRole::Assistant, text: "Checking them now.".into() },
        ]);
        assert_eq!(delegate(&mut s, &mut call, "call_1", "Check the tests", &mut tx)["status"], "sent");
        assert!(call.transcript_delta.is_empty());
        assert_eq!(call.transcript.len(), 2);
        assert_eq!(transcript_entries(&call).iter().map(|e| e.0).collect::<Vec<_>>(), vec!["You", "Assistant"]);
    }

    #[test]
    fn repeated_assistant_done_events_consolidate_within_a_turn() {
        let h = Harness::new(Status::Live, Some(RealtimeClient::stub()));
        let mut s = crate::testing::app_with(&[]);
        let (events, _audio, _log) = h.install(&mut s);
        events.send(Event::OutputTranscriptDone("One.".into())).unwrap();
        events.send(Event::OutputTranscriptDone("Two.".into())).unwrap();
        let mut tx = Tx::default();
        assert!(poll(&mut s, &mut tx));
        let entries = transcript_entries(s.voice_call.call.as_ref().unwrap());
        assert_eq!(entries, vec![("Assistant", "One. Two.".into(), false)]);
    }

    #[test]
    fn active_call_panel_shows_mute_and_end() {
        let mut s = crate::testing::app_with(&[]);
        let mut call = test_call(Status::Live, vec![]);
        call.assistant = "partial".into();
        call.assistant_done = false;
        s.voice_call.call = Some(call);
        let p = session_view::palette::pal(true);
        let tree = panel(&s, &p);
        for key in ["voice-status", "voice-mute", "voice-end"] {
            assert!(has_key(&tree, key), "{key}");
        }
        assert!(!has_key(&tree, "voice-settings"));
    }

    #[test]
    fn ending_keeps_transcript_and_dismiss_clears_it() {
        let mut s = crate::testing::app_with(&[]);
        let mut tx = Tx::default();
        s.voice_call.call = Some(test_call(Status::Live, vec!["user: hello".into()]));
        end_call(&mut s, &mut tx);
        let call = s.voice_call.call.as_ref().expect("kept call");
        assert!(call.status == Status::Ended);
        assert_eq!(call.transcript, vec![TranscriptEntry { role: TranscriptRole::User, text: "hello".into() }]);
        end_or_dismiss(&mut s, &mut tx);
        assert!(s.voice_call.call.is_none());
        end_or_dismiss(&mut s, &mut tx);
        dismiss(&mut s, &mut tx);
        assert!(s.voice_call.call.is_none());
    }

    #[test]
    fn starting_a_call_opens_and_switches_to_the_voice_panel() {
        let mut s = crate::testing::app_with(&[]);
        let mut tx = Tx::default();
        s.edit.focused = true;
        s.panel = Some(Panel::Steps);
        begin(&mut s, test_call(Status::Connecting, vec![]), &mut tx);
        assert_eq!(s.panel, Some(Panel::Voice));
        assert!(!s.edit.focused);
        s.panel = None;
        s.edit.focused = true;
        begin(&mut s, test_call(Status::Error, vec![]), &mut tx);
        assert_eq!(s.panel, Some(Panel::Voice));
        assert!(!s.edit.focused);
        begin(&mut s, test_call(Status::Connecting, vec![]), &mut tx);
        assert_eq!(s.panel, Some(Panel::Voice));
    }

    #[test]
    fn long_transcript_renders_in_scrollable_voice_panel() {
        let mut s = crate::testing::app_with(&[]);
        let lines: Vec<String> = (0..100).map(|i| format!("user: message number {i} with some detail")).collect();
        s.voice_call.call = Some(test_call(Status::Ended, lines));
        let p = session_view::palette::pal(true);
        let tree = panel(&s, &p);
        assert!(has_key(&tree, "voice-transcript"));
        assert!(has_key(&tree, "voice-entry-0"));
        assert!(has_key(&tree, "voice-entry-99"));
    }

    fn all_texts(s: &App) -> Vec<String> {
        let p = session_view::palette::pal(true);
        let mut all = Vec::new();
        texts(&panel(s, &p), &mut all);
        all
    }

    fn begin_call(s: &mut App) -> (std::sync::mpsc::Sender<Event>, std::sync::mpsc::Sender<AudioEvent>) {
        let h = Harness::new(Status::Live, Some(RealtimeClient::stub()));
        let (events, audio) = (h.events.clone(), h.audio.clone());
        begin(s, h.call, &mut Tx::default());
        (events, audio)
    }

    fn press(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if crate::on_key_capture(s, ev, tx) { true } else { crate::on_key(s, ev, tx) }
    }

    fn press_voice_panel_key(s: &mut App, tx: &mut Tx) {
        let leader = KeyEvent {
            key: Key::Text("a".into()),
            mods: Mods { ctrl: true, cmd: rune::KeyPlatform::current() != rune::KeyPlatform::Mac, ..Mods::NONE },
        };
        assert!(press(s, &leader, tx));
        assert!(press(s, &KeyEvent { key: Key::Text("d".into()), mods: Mods::NONE }, tx));
        assert!(press(s, &KeyEvent { key: Key::Text("v".into()), mods: Mods::NONE }, tx));
    }

    #[test]
    fn transcripts_file_is_private_and_round_trips() {
        let dir = crate::testing::temp_dir("voice-transcripts-file");
        let path = dir.join(TRANSCRIPTS_FILE);
        let mut transcripts = Transcripts::default();
        transcripts.append("ses_a", Entry { role: Role::You, text: "hello".into(), at: None });
        transcripts.append("ses_a", Entry { role: Role::Assistant, text: "hi".into(), at: None });
        transcripts.append("ses_b", Entry { role: Role::You, text: "other".into(), at: None });
        transcripts.save_to(&path).unwrap();
        let loaded = Transcripts::load_from(&path).unwrap();
        assert_eq!(loaded, transcripts);
        assert_eq!(loaded.get("ses_a"), &[Entry { role: Role::You, text: "hello".into(), at: None }, Entry { role: Role::Assistant, text: "hi".into(), at: None }]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn transcript_is_saved_per_session_and_survives_switch_and_reload() {
        let dir = crate::testing::temp_dir("voice-transcript-switch");
        let path = dir.join(TRANSCRIPTS_FILE);
        let mut s = crate::testing::app_with(&["ses_a", "ses_b"]);
        let mut tx = Tx::default();
        s.active = Some("ses_a".into());
        let (events, _audio) = begin_call(&mut s);
        events.send(Event::InputTranscriptDone("hello a".into())).unwrap();
        events.send(Event::OutputTranscriptDone("hi a".into())).unwrap();
        poll(&mut s, &mut tx);
        assert_eq!(s.voice_call.transcripts.get("ses_a").len(), 2);
        s.voice_call.transcripts.save_to(&path).unwrap();

        s.open_session("ses_b", &mut tx);
        assert!(s.voice_call.call.is_none());
        let all = all_texts(&s);
        assert!(!all.iter().any(|t| t == "hello a"));
        assert!(all.iter().any(|t| t == "No active voice call"));

        let (events, _audio) = begin_call(&mut s);
        events.send(Event::InputTranscriptDone("hello b".into())).unwrap();
        events.send(Event::OutputTranscriptDone("hi b".into())).unwrap();
        poll(&mut s, &mut tx);
        s.voice_call.transcripts.save_to(&path).unwrap();
        end_call(&mut s, &mut tx);
        dismiss(&mut s, &mut tx);
        let all = all_texts(&s);
        assert!(all.iter().any(|t| t == "hello b"));
        assert!(!all.iter().any(|t| t == "hello a"));

        let loaded = Transcripts::load_from(&path).unwrap();
        let mut restarted = crate::testing::app_with(&["ses_a", "ses_b"]);
        restarted.voice_call.transcripts = loaded;
        restarted.active = Some("ses_a".into());
        let all = all_texts(&restarted);
        assert!(all.iter().any(|t| t == "hello a"));
        assert!(all.iter().any(|t| t == "hi a"));
        assert!(!all.iter().any(|t| t == "hello b"));
        restarted.open_session("ses_b", &mut Tx::default());
        let all = all_texts(&restarted);
        assert!(all.iter().any(|t| t == "hello b"));
        assert!(!all.iter().any(|t| t == "hello a"));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn delegation_keeps_saved_voice_transcript() {
        let mut s = crate::testing::app_with(&["ses_a"]);
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        s.active = Some("ses_a".into());
        s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
        let mut tx = Tx::default();
        let (events, _audio) = begin_call(&mut s);
        events.send(Event::InputTranscriptDone("check the test".into())).unwrap();
        events.send(Event::OutputTranscriptDone("starting".into())).unwrap();
        poll(&mut s, &mut tx);
        let mut call = s.voice_call.call.take().expect("call");
        assert_eq!(delegate(&mut s, &mut call, "call_1", "Run the test", &mut tx)["status"], "sent");
        assert!(call.transcript_delta.is_empty());
        let entries = s.voice_call.transcripts.get("ses_a");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].text, "check the test");
        assert_eq!(entries[1].text, "starting");
        s.voice_call.call = Some(call);
        let all = all_texts(&s);
        assert_eq!(all.iter().filter(|t| *t == "check the test").count(), 1);
        assert_eq!(all.iter().filter(|t| *t == "starting").count(), 1);
        assert!(all.iter().any(|t| t == "You"));
        assert!(all.iter().any(|t| t == "Assistant"));
    }

    #[test]
    fn draft_delegation_attaches_call_transcript_to_created_session() {
        let mut s = crate::testing::app_with(&[]);
        crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
        let mut tx = Tx::default();
        assert!(s.active.is_none());
        let (events, _audio) = begin_call(&mut s);
        events.send(Event::InputTranscriptDone("draft question".into())).unwrap();
        events.send(Event::OutputTranscriptDone("draft answer".into())).unwrap();
        poll(&mut s, &mut tx);
        assert!(s.voice_call.transcripts.sessions.is_empty());
        let mut call = s.voice_call.call.take().expect("call");
        assert!(call.session.is_none());
        assert_eq!(delegate(&mut s, &mut call, "call_1", "Do the work", &mut tx)["status"], "sent");
        let id = s.active.clone().expect("created session");
        assert_eq!(call.session.as_deref(), Some(id.as_str()));
        assert!(call.transcript_delta.is_empty());
        let entries = s.voice_call.transcripts.get(&id);
        assert_eq!(entries, vec![
            Entry { role: Role::You, text: "draft question".into(), at: None },
            Entry { role: Role::Assistant, text: "draft answer".into(), at: None },
        ]);
        s.voice_call.call = Some(call);
        dismiss(&mut s, &mut tx);
        let all = all_texts(&s);
        assert!(all.iter().any(|t| t == "draft question"));
        assert!(all.iter().any(|t| t == "draft answer"));
    }

    #[test]
    fn switching_sessions_ends_active_call_and_loads_new_transcript() {
        let mut s = crate::testing::app_with(&["ses_a", "ses_b"]);
        let mut tx = Tx::default();
        s.voice_call.transcripts.append("ses_a", Entry { role: Role::You, text: "only a".into(), at: None });
        s.voice_call.transcripts.append("ses_b", Entry { role: Role::You, text: "only b".into(), at: None });
        s.active = Some("ses_a".into());
        let h = Harness::new(Status::Live, Some(RealtimeClient::stub()));
        let _events = h.events.clone();
        let _audio = h.audio.clone();
        let log = h.log.clone();
        begin(&mut s, h.call, &mut tx);
        assert!(s.voice_call.active());
        assert_eq!(s.panel, Some(Panel::Voice));

        s.open_session("ses_b", &mut tx);
        assert_eq!(s.active.as_deref(), Some("ses_b"));
        assert!(s.voice_call.call.is_none());
        assert!(!s.voice_call.active());
        assert!(s.voice_call.setup.is_none());
        assert_eq!(s.panel, Some(Panel::Voice));
        assert!(log.lock().unwrap().contains(&CueCall::Clear));
        let all = all_texts(&s);
        assert!(all.iter().any(|t| t == "only b"));
        assert!(!all.iter().any(|t| t == "only a"));

        s.open_session("ses_a", &mut tx);
        assert!(s.voice_call.call.is_none());
        let all = all_texts(&s);
        assert!(all.iter().any(|t| t == "only a"));
        assert!(!all.iter().any(|t| t == "only b"));
    }

    #[test]
    fn panel_shows_saved_transcript_with_live_partial_entries() {
        let mut s = crate::testing::app_with(&["ses_a"]);
        s.active = Some("ses_a".into());
        s.voice_call.transcripts.append("ses_a", Entry { role: Role::You, text: "saved".into(), at: None });
        let mut call = test_call(Status::Live, vec!["user: saved".into()]);
        call.session = Some("ses_a".into());
        call.assistant = "partial reply".into();
        call.assistant_done = false;
        s.voice_call.call = Some(call);
        let all = all_texts(&s);
        assert_eq!(all.iter().filter(|t| *t == "saved").count(), 1);
        assert!(all.iter().any(|t| t == "partial reply"));
        assert!(all.iter().any(|t| t == "Assistant …"));
    }

    #[test]
    fn voice_panel_key_toggles_without_ending_active_call() {
        let mut s = crate::testing::app_with(&["ses_a"]);
        let mut tx = Tx::default();
        s.active = Some("ses_a".into());
        let (events, _audio) = begin_call(&mut s);
        assert_eq!(s.panel, Some(Panel::Voice));
        assert!(s.voice_call.active());

        press_voice_panel_key(&mut s, &mut tx);
        assert_eq!(s.panel, None);
        assert!(s.voice_call.active());
        assert!(s.voice_call.call.as_ref().is_some_and(|call| call.status == Status::Live));

        press_voice_panel_key(&mut s, &mut tx);
        assert_eq!(s.panel, Some(Panel::Voice));
        assert!(s.voice_call.active());
        events.send(Event::InputTranscriptDone("still listening".into())).unwrap();
        poll(&mut s, &mut tx);
        assert!(s.voice_call.transcripts.get("ses_a").iter().any(|entry| entry.text == "still listening"));
    }

    fn listen(s: &mut App) -> Option<voice_wake::Stub> {
        let mut stub = None;
        sync_wake(s, |_, mode, _| {
            let (listener, handle) = Listener::stub(mode);
            stub = Some(handle);
            listener
        });
        stub
    }

    fn begin_live(s: &mut App, tx: &mut Tx) {
        begin(s, call(Some(RealtimeClient::stub())), tx);
    }

    fn waking(ids: &[&str]) -> App {
        let mut s = crate::testing::app_with(ids);
        s.voice_call.wake.set_enabled(true);
        s
    }

    #[test]
    fn wake_word_starts_a_call_for_the_active_session_and_sleep_word_returns_to_passive() {
        let mut s = waking(&["ses_a"]);
        let mut tx = Tx::default();
        s.active = Some("ses_a".into());
        let passive = listen(&mut s).unwrap();
        assert_eq!(s.voice_call.wake.mode(), Some(WakeMode::Passive));
        assert!(!poll_wake(&mut s, &mut tx, |_, _| panic!("nothing heard")));

        passive.notices.send(voice_wake::Notice::Heard).unwrap();
        assert!(poll_wake(&mut s, &mut tx, begin_live));
        assert!(!passive.running());
        assert!(s.voice_call.active());
        assert_eq!(s.panel, Some(Panel::Voice));
        assert_eq!(s.voice_call.call.as_ref().unwrap().session.as_deref(), Some("ses_a"));

        let sleeping = listen(&mut s).unwrap();
        assert_eq!(s.voice_call.wake.mode(), Some(WakeMode::Call));
        sleeping.notices.send(voice_wake::Notice::Heard).unwrap();
        assert!(poll_wake(&mut s, &mut tx, |_, _| panic!("the sleep word never starts a call")));
        let call = s.voice_call.call.as_ref().unwrap();
        assert_eq!(call.status, Status::Ended);
        assert!(call.client.is_none());

        listen(&mut s).unwrap();
        assert_eq!(s.voice_call.wake.mode(), Some(WakeMode::Passive));
    }

    #[test]
    fn a_wake_word_heard_after_a_manual_start_is_ignored() {
        let mut s = waking(&[]);
        let mut tx = Tx::default();
        let passive = listen(&mut s).unwrap();
        passive.notices.send(voice_wake::Notice::Heard).unwrap();
        begin_live(&mut s, &mut tx);
        poll_wake(&mut s, &mut tx, |_, _| panic!("already in a call"));
        assert!(s.voice_call.active());
    }

    #[test]
    fn a_sleep_word_heard_after_the_call_ended_is_ignored() {
        let mut s = waking(&[]);
        let mut tx = Tx::default();
        begin_live(&mut s, &mut tx);
        let sleeping = listen(&mut s).unwrap();
        end_call(&mut s, &mut tx);
        sleeping.notices.send(voice_wake::Notice::Heard).unwrap();
        poll_wake(&mut s, &mut tx, |_, _| panic!("the sleep word never starts a call"));
        assert!(!s.voice_call.active());
        assert!(s.voice_call.call.is_some());
    }

    #[test]
    fn listener_pauses_for_setup_and_follows_manual_calls() {
        let mut s = waking(&[]);
        let mut tx = Tx::default();
        let passive = listen(&mut s).unwrap();
        open_setup(&mut s, Settings::default(), &mut tx);
        assert!(listen(&mut s).is_none());
        assert!(!passive.running());
        close_setup(&mut s, &mut tx);
        assert!(listen(&mut s).is_some());

        begin_live(&mut s, &mut tx);
        listen(&mut s).unwrap();
        assert_eq!(s.voice_call.wake.mode(), Some(WakeMode::Call));
        close_on_session_switch(&mut s, &mut tx);
        listen(&mut s).unwrap();
        assert_eq!(s.voice_call.wake.mode(), Some(WakeMode::Passive));
    }

    #[test]
    fn toggling_starts_and_tears_down_listening() {
        let mut s = crate::testing::app_with(&[]);
        let mut tx = Tx::default();
        assert!(!s.voice_call.wake.enabled());
        assert!(listen(&mut s).is_none());
        toggle_wake(&mut s, &mut tx);
        let passive = listen(&mut s).unwrap();
        toggle_wake(&mut s, &mut tx);
        assert!(!passive.running());
        assert!(listen(&mut s).is_none());

        begin_live(&mut s, &mut tx);
        assert!(listen(&mut s).is_none());
        toggle_wake(&mut s, &mut tx);
        let sleeping = listen(&mut s).unwrap();
        toggle_wake(&mut s, &mut tx);
        assert!(!sleeping.running());
        assert!(listen(&mut s).is_none());
        assert!(s.voice_call.active());
    }

    #[test]
    fn call_microphone_feeds_the_sleep_word_listener_unless_muted() {
        let h = Harness::new(Status::Live, Some(RealtimeClient::stub()));
        let mut s = waking(&[]);
        let (_events, audio, _log) = h.install(&mut s);
        let sleeping = listen(&mut s).unwrap();
        let mut tx = Tx::default();
        audio.send(AudioEvent::Mic { pcm: vec![1, 2], voice: false }).unwrap();
        poll(&mut s, &mut tx);
        assert!(matches!(sleeping.audio.try_recv(), Ok(AudioEvent::Mic { pcm, .. }) if pcm == [1, 2]));
        mute(&mut s, &mut tx);
        audio.send(AudioEvent::Mic { pcm: vec![3, 4], voice: false }).unwrap();
        poll(&mut s, &mut tx);
        assert!(sleeping.audio.try_recv().is_err());
    }

    #[test]
    fn a_transcribed_sleep_word_ends_a_manual_call_without_reply_or_delegation() {
        for event in [Event::InputTranscriptDone("Okay, Anvil.".into()), Event::InputTranscriptDelta("vil".into())] {
            let h = Harness::new(Status::Live, Some(RealtimeClient::stub()));
            let mut s = waking(&["ses_a"]);
            crate::testing::connect(&mut s, opencode_kit::client::Server::anonymous("http://127.0.0.1:1"));
            s.active = Some("ses_a".into());
            s.transcripts.insert("ses_a".into(), Transcript::new("ses_a".into(), Vec::new()));
            let (events, _audio, log) = h.install(&mut s);
            s.voice_call.call.as_mut().unwrap().session = Some("ses_a".into());
            events.send(Event::SpeechStarted).unwrap();
            events.send(Event::InputTranscriptDelta("An".into())).unwrap();
            events.send(Event::SpeechStopped).unwrap();
            events.send(Event::FunctionCall { call_id: "call_1".into(), name: "delegate".into(), arguments: r#"{"instruction":"Anvil"}"#.into() }).unwrap();
            events.send(Event::OutputTranscriptDone("Goodbye!".into())).unwrap();
            events.send(event).unwrap();
            assert!(poll(&mut s, &mut Tx::default()));
            let call = s.voice_call.call.as_ref().unwrap();
            assert_eq!(call.status, Status::Ended);
            assert_eq!(call.error, None);
            assert!(call.client.is_none());
            assert!(transcript_entries(call).is_empty());
            assert!(s.voice_call.transcripts.get("ses_a").is_empty());
            assert!(s.transcripts["ses_a"].messages.is_empty());
            assert_eq!(h_disconnected_count(&log.lock().unwrap()), 1);
        }
    }

    #[test]
    fn wake_word_during_a_call_is_ordinary_speech() {
        let h = Harness::new(Status::Live, Some(RealtimeClient::stub()));
        let mut s = waking(&[]);
        let (events, _audio, _log) = h.install(&mut s);
        events.send(Event::InputTranscriptDone("Hammer".into())).unwrap();
        poll(&mut s, &mut Tx::default());
        assert!(s.voice_call.active());
        assert_eq!(s.voice_call.call.as_ref().unwrap().transcript.len(), 1);
    }

    #[test]
    fn sleep_word_ends_a_call_while_disabled() {
        let h = Harness::new(Status::Live, Some(RealtimeClient::stub()));
        let mut s = crate::testing::app_with(&[]);
        let (events, _audio, _log) = h.install(&mut s);
        assert!(!s.voice_call.wake.enabled());
        assert!(instructions(&s).contains(voice_wake::SLEEP_WORD));
        events.send(Event::SpeechStopped).unwrap();
        events.send(Event::OutputTranscriptDone("Bye".into())).unwrap();
        events.send(Event::InputTranscriptDone("Anvil".into())).unwrap();
        poll(&mut s, &mut Tx::default());
        let call = s.voice_call.call.as_ref().unwrap();
        assert_eq!(call.status, Status::Ended);
        assert!(transcript_entries(call).is_empty());
    }

    #[test]
    fn screened_replies_are_released_in_order_after_the_transcript_or_timeout() {
        let (tx, events) = channel();
        let mut screen = Screen::default();
        let now = Instant::now();
        screen.hold(now);
        tx.send(Event::OutputAudio(vec![1], None)).unwrap();
        tx.send(Event::ResponseDone).unwrap();
        tx.send(Event::InputTranscriptDone("hello".into())).unwrap();
        assert_eq!(screen.next(&events, now), Ok(Event::InputTranscriptDone("hello".into())));
        screen.release();
        tx.send(Event::SpeechStarted).unwrap();
        for expected in [Event::OutputAudio(vec![1], None), Event::ResponseDone, Event::SpeechStarted] {
            assert_eq!(screen.next(&events, now), Ok(expected));
        }

        screen.hold(now);
        tx.send(Event::OutputAudio(vec![2], None)).unwrap();
        assert_eq!(screen.next(&events, now), Err(TryRecvError::Empty));
        assert_eq!(screen.next(&events, now + SCREEN_TIMEOUT), Ok(Event::OutputAudio(vec![2], None)));

        screen.hold(now);
        tx.send(Event::ResponseDone).unwrap();
        tx.send(Event::SpeechStarted).unwrap();
        assert_eq!(screen.next(&events, now), Ok(Event::ResponseDone));
        assert_eq!(screen.next(&events, now), Ok(Event::SpeechStarted));
    }

    #[test]
    fn wake_word_setting_is_opt_in_and_persists() {
        let dir = crate::testing::temp_dir("voice-wake-settings");
        let path = dir.join("voice.toml");
        Settings::save_wake_word(&path, true).unwrap();
        assert!(Settings::load_from(&path).unwrap().wake_word);
        std::fs::write(&path, "api_key = 'secret'\nvoice = 'marin'").unwrap();
        assert!(!Settings::load_from(&path).unwrap().wake_word);
        Settings::save_wake_word(&path, true).unwrap();
        let loaded = Settings::load_from(&path).unwrap();
        assert!(loaded.wake_word);
        assert_eq!(loaded.api_key, "secret");
        assert_eq!(loaded.voice.as_deref(), Some("marin"));
        assert!(form(loaded).settings().unwrap().wake_word);
        Settings::save_wake_word(&path, false).unwrap();
        assert!(!Settings::load_from(&path).unwrap().wake_word);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn panel_always_offers_the_wake_word_toggle() {
        let mut s = crate::testing::app_with(&["ses_a"]);
        s.active = Some("ses_a".into());
        let p = session_view::palette::pal(true);
        assert!(has_key(&panel(&s, &p), "voice-wake-toggle"));
        assert!(all_texts(&s).iter().any(|t| t == "Wake word: Off"));
        s.voice_call.transcripts.append("ses_a", Entry { role: Role::You, text: "saved".into(), at: None });
        s.voice_call.wake.set_enabled(true);
        assert!(has_key(&panel(&s, &p), "voice-wake-toggle"));
        assert!(all_texts(&s).iter().any(|t| t == "Wake word: On"));
        s.voice_call.call = Some(test_call(Status::Live, vec![]));
        assert!(has_key(&panel(&s, &p), "voice-wake-toggle"));
    }

    #[test]
    fn mic_gate_covers_responses_playback_and_tail() {
        let mut gate = MicGate::default();
        let now = Instant::now();
        assert!(!gate.guarded(now, false));
        gate.start();
        gate.advance(now, false);
        assert!(gate.guarded(now + Duration::from_secs(5), false));
        gate.finish();
        let ended = now + Duration::from_secs(1);
        gate.advance(ended, true);
        assert!(gate.guarded(ended, true));
        assert!(gate.guarded(now + Duration::from_secs(6), true));
        gate.advance(now + Duration::from_secs(2), false);
        assert!(gate.guarded(ended + SELF_ECHO_TAIL - Duration::from_millis(1), false));
        assert!(!gate.guarded(ended + SELF_ECHO_TAIL, false));
        gate.start();
        gate.release();
        assert!(!gate.guarded(now, false));
    }

    #[test]
    fn mic_gate_opens_for_voice_with_preroll_once_and_closes_after_quiet() {
        let mut gate = MicGate::default();
        let now = Instant::now();
        let chunk = Duration::from_millis(u64::from(CHUNK_MS));
        gate.start();
        for byte in 1..=5 { assert_eq!(gate.pass(vec![byte], false, now, true), [[0]]); }
        assert_eq!(gate.pass(vec![6], true, now, true), [[3], [4], [5], [6]]);
        assert_eq!(gate.pass(vec![7], true, now + chunk, true), [[7]]);
        assert_eq!(gate.pass(vec![8], false, now + chunk * 2, true), [[8]]);
        let quiet = now + chunk + VOICE_HOLD;
        assert_eq!(gate.pass(vec![9], false, quiet, true), [[0]]);
        assert_eq!(gate.pass(vec![10], true, quiet + chunk, true), [[9], [10]]);

        gate.release();
        gate.start();
        assert_eq!(gate.pass(vec![11], false, quiet + chunk, true), [[0]]);
        gate.release();
        assert_eq!(gate.pass(vec![12], false, quiet + chunk, false), [[12]]);
        assert_eq!(gate.pass(vec![13], true, quiet + chunk, false), [[13]]);
    }

    #[test]
    fn mic_gate_modes_keep_the_microphone_open_or_closed() {
        let now = Instant::now();
        let mut always = MicGate::new(BargeIn::Always);
        always.start();
        assert_eq!(always.pass(vec![1], false, now, true), [[1]]);
        let mut off = MicGate::new(BargeIn::Off);
        off.start();
        assert_eq!(off.pass(vec![1], true, now, true), [[0]]);
        off.release();
        assert_eq!(off.pass(vec![2], true, now, false), [[2]]);
    }

    fn sent_audio(sent: &Receiver<Command>) -> Vec<Vec<u8>> {
        sent.try_iter().filter_map(|command| match command { Command::AppendAudio(pcm) => Some(pcm), _ => None }).collect()
    }

    #[test]
    fn assistant_output_silences_the_server_until_the_user_speaks_and_keeps_wake_audio() {
        let (client, sent) = RealtimeClient::recording(true);
        let h = Harness::new(Status::Live, Some(client));
        let mut s = waking(&[]);
        let (events, audio, _log) = h.install(&mut s);
        let sleeping = listen(&mut s).unwrap();
        let mut tx = Tx::default();
        let mut speak = |s: &mut App, byte: u8, voice: bool| {
            audio.send(AudioEvent::Mic { pcm: vec![byte], voice }).unwrap();
            poll(s, &mut tx);
            let muted = s.voice_call.call.as_ref().unwrap().muted;
            assert_eq!(sleeping.audio.try_recv().is_ok_and(|event| matches!(event, AudioEvent::Mic { pcm, .. } if pcm == [byte])), !muted);
            sent_audio(&sent)
        };
        assert_eq!(speak(&mut s, 1, false), [[1]]);
        events.send(Event::OutputAudio(vec![1, 2], None)).unwrap();
        poll(&mut s, &mut Tx::default());
        assert_eq!(speak(&mut s, 2, false), [[0]]);
        assert_eq!(speak(&mut s, 3, false), [[0]]);
        assert_eq!(speak(&mut s, 4, true), [[2], [3], [4]]);
        assert_eq!(speak(&mut s, 5, true), [[5]]);

        events.send(Event::ResponseDone).unwrap();
        events.send(Event::OutputAudio(vec![1, 2], None)).unwrap();
        poll(&mut s, &mut Tx::default());
        assert_eq!(speak(&mut s, 6, false), [[0]]);
        mute(&mut s, &mut Tx::default());
        assert!(speak(&mut s, 7, true).is_empty());
        mute(&mut s, &mut Tx::default());
        assert_eq!(speak(&mut s, 8, true), [[8]]);

        events.send(Event::SpeechStarted).unwrap();
        poll(&mut s, &mut Tx::default());
        assert_eq!(speak(&mut s, 9, false), [[9]]);
    }

    fn item(id: &str) -> AudioItem { AudioItem { id: id.into(), content_index: 0 } }

    fn truncate(id: &str, audio_end_ms: u64) -> Command { Command::Truncate { item: item(id), audio_end_ms } }

    #[test]
    fn interrupting_truncates_items_to_what_was_heard() {
        let (client, sent) = RealtimeClient::recording(true);
        let mut h = Harness::new(Status::Live, Some(client));
        h.call.audio = Some(AudioEngine::stub());
        h.call.session = Some("ses_a".into());
        let mut s = crate::testing::app_with(&["ses_a"]);
        let (events, _audio, _log) = h.install(&mut s);
        let mut tx = Tx::default();
        let second = SAMPLE_RATE as usize;
        for id in ["a", "b", "b", "c"] {
            events.send(Event::OutputAudio(vec![1; second], Some(item(id)))).unwrap();
        }
        poll(&mut s, &mut tx);
        events.send(Event::ResponseDone).unwrap();
        events.send(Event::SpeechStarted).unwrap();
        s.voice_call.call.as_ref().unwrap().audio.as_ref().unwrap().pull(second * 3 / 4);
        poll(&mut s, &mut tx);
        let truncated: Vec<_> = sent.try_iter().filter(|command| matches!(command, Command::Truncate { .. })).collect();
        assert_eq!(truncated, [truncate("b", 250), truncate("c", 0)]);
        assert!(!s.voice_call.call.as_ref().unwrap().playing());

        events.send(Event::OutputTranscriptDelta("Half a reply".into())).unwrap();
        events.send(Event::SpeechStarted).unwrap();
        poll(&mut s, &mut tx);
        let saved: Vec<_> = s.voice_call.transcripts.get("ses_a").iter().map(|entry| entry.text.as_str()).collect();
        assert_eq!(saved, ["Half a reply"]);
        assert!(!sent.try_iter().any(|command| matches!(command, Command::Truncate { .. })));
        assert!(s.voice_call.active());
    }

    #[test]
    fn truncation_never_exceeds_received_audio() {
        let mut deliveries = Deliveries::default();
        deliveries.add(item("a"), 0..2400);
        assert_eq!(deliveries.interrupt(u64::MAX), [truncate("a", 100)]);
        deliveries.add(item("b"), 2400..2423);
        assert_eq!(deliveries.interrupt(0), [truncate("b", 0)]);
        deliveries.add(item("c"), 2423..4823);
        deliveries.finish();
        assert_eq!(deliveries.interrupt(4823), []);
    }

    #[test]
    fn barge_in_setting_persists_and_tolerates_missing_or_unknown_values() {
        let load = |body: &str| toml::from_str::<Settings>(body).unwrap().barge_in;
        assert_eq!(load("api_key = 'secret'"), BargeIn::Auto);
        assert_eq!(load("barge_in = 'sometimes'"), BargeIn::Auto);
        assert!(!toml::to_string_pretty(&Settings::default()).unwrap().contains("barge_in"));
        for barge_in in [BargeIn::Always, BargeIn::Off] {
            let mut settings = Settings { api_key: "key".into(), barge_in, ..Settings::default() };
            settings.aws.region = Some("us-west-2".into());
            assert_eq!(load(&toml::to_string_pretty(&settings).unwrap()), barge_in);
            assert_eq!(form(settings).settings().unwrap().barge_in, barge_in);
        }
    }

    #[test]
    fn barge_in_changes_apply_to_the_active_call() {
        let mut s = crate::testing::app_with(&[]);
        s.voice_call.call = Some(call(Some(RealtimeClient::stub())));
        update_call(&mut s, &Settings { barge_in: BargeIn::Always, ..Settings::default() });
        assert_eq!(s.voice_call.call.as_ref().unwrap().gate.barge_in, BargeIn::Always);
    }
}
