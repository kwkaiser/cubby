mod auth;
mod protocol;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use aws_sdk_bedrockruntime::Client;
use aws_sdk_bedrockruntime::error::{ProvideErrorMetadata, SdkError};
use aws_sdk_bedrockruntime::operation::invoke_model_with_bidirectional_stream::InvokeModelWithBidirectionalStreamOutput;
use aws_sdk_bedrockruntime::primitives::Blob;
use aws_sdk_bedrockruntime::primitives::event_stream::EventStreamSender;
use aws_sdk_bedrockruntime::types::error::{InvokeModelWithBidirectionalStreamInputError, InvokeModelWithBidirectionalStreamOutputError as StreamError};
use aws_sdk_bedrockruntime::types::{
    BidirectionalInputPayloadPart, InvokeModelWithBidirectionalStreamInput, InvokeModelWithBidirectionalStreamOutput as Output,
};
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::time::{MissedTickBehavior, interval, sleep, timeout};

use crate::voice_audio::{CHUNK_MS, SAMPLE_RATE};
use crate::voice_realtime::{RealtimeCommand, RealtimeEvent, ToolDef};
use protocol::{Prompt, Role, Turns};

pub use auth::profiles;

pub const PROVIDER: &str = "amazon-bedrock";
pub const DEFAULT_VOICE: &str = "tiffany";
pub const REGIONS: &[(&str, &str)] = &[
    ("us-east-1", "N. Virginia"),
    ("us-west-2", "Oregon"),
    ("eu-north-1", "Stockholm"),
    ("ap-northeast-1", "Tokyo"),
];

const ENGINE: &str = "bedrock-nova-sonic";
const POLL: Duration = Duration::from_millis(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
const RENEW_AFTER: Duration = Duration::from_secs(6 * 60);
const RENEW_LIMIT: Duration = Duration::from_secs(7 * 60 + 30);
const RECOVER_AFTER: Duration = Duration::from_secs(30);
const RENEW_QUIET: Duration = Duration::from_secs(1);
const CONTEXT_QUIET: Duration = Duration::from_millis(700);
const CONTEXT_GAP: Duration = Duration::from_secs(3);
const CONTEXT_PATIENCE: Duration = Duration::from_secs(12);
const CHUNK: Duration = Duration::from_millis(CHUNK_MS as u64);
const CHUNK_BYTES: usize = (SAMPLE_RATE * CHUNK_MS / 1000) as usize * 2;
const LOUD: u16 = 1000;

pub struct Model {
    pub id: &'static str,
    pub voices: &'static [(&'static str, &'static str)],
    text_input: bool,
    retired: bool,
}

impl Model {
    pub fn detail(&self) -> String {
        if self.retired { format!("{ENGINE} · retired by AWS") } else { ENGINE.into() }
    }
}

const NOVA_SONIC: Model = Model {
    id: "amazon.nova-sonic-v1:0",
    voices: &[
        ("tiffany", "English (US)"),
        ("matthew", "English (US)"),
        ("amy", "English (UK)"),
        ("ambre", "French"),
        ("florian", "French"),
        ("beatrice", "Italian"),
        ("lorenzo", "Italian"),
        ("greta", "German"),
        ("lennart", "German"),
        ("lupe", "Spanish"),
        ("carlos", "Spanish"),
    ],
    text_input: false,
    retired: true,
};

const NOVA_2_VOICES: &[(&str, &str)] = &[
    ("tiffany", "English (US) · multilingual"),
    ("matthew", "English (US) · multilingual"),
    ("amy", "English (UK)"),
    ("olivia", "English (Australia)"),
    ("kiara", "English (India) · Hindi"),
    ("arjun", "English (India) · Hindi"),
    ("ambre", "French"),
    ("florian", "French"),
    ("beatrice", "Italian"),
    ("lorenzo", "Italian"),
    ("tina", "German"),
    ("lennart", "German"),
    ("lupe", "Spanish (US)"),
    ("carlos", "Spanish (US)"),
    ("carolina", "Portuguese (Brazil)"),
    ("leo", "Portuguese (Brazil)"),
];

const NOVA_2_SONIC: Model = Model { id: "amazon.nova-2-sonic-v1:0", voices: NOVA_2_VOICES, text_input: true, retired: false };
const NOVA_2_5_SONIC: Model = Model { id: "amazon.nova-2-5-sonic", voices: NOVA_2_VOICES, text_input: true, retired: false };

static MODELS: [Model; 3] = [NOVA_SONIC, NOVA_2_SONIC, NOVA_2_5_SONIC];

pub fn model(provider: Option<&str>, id: &str) -> Option<&'static Model> {
    if provider.map(str::trim) != Some(PROVIDER) { return None; }
    MODELS.iter().find(|model| model.id == id.trim())
}

pub fn known_voice(voice: &str) -> bool {
    MODELS.iter().any(|model| model.voices.iter().any(|(id, _)| *id == voice))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub model: String,
    pub region: Option<String>,
    pub profile: Option<String>,
}

pub fn run(
    target: &Target,
    voice: String,
    instructions: String,
    tools: &[ToolDef],
    commands: Receiver<RealtimeCommand>,
    events: &Sender<RealtimeEvent>,
    closed: &AtomicBool,
) -> Result<(), String> {
    let model = model(Some(PROVIDER), &target.model).ok_or("This Amazon Bedrock model doesn't support voice calls in Cubby.")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("Could not start the Amazon Bedrock client: {error}"))?;
    let result = runtime.block_on(async {
        let connected = tokio::select! {
            connected = auth::connect(target) => connected?,
            () = cancelled(closed) => return Ok(()),
        };
        let (client, region) = connected;
        Worker { client, region, model, voice, instructions, tools, commands, events, closed, contexts: Vec::new(), notes: Vec::new(), stale: false }
            .serve()
            .await
    });
    runtime.shutdown_background();
    result
}

async fn cancelled(closed: &AtomicBool) {
    while !closed.load(Ordering::Relaxed) { sleep(POLL).await; }
}

struct Session {
    prompt: Prompt,
    input: UnboundedSender<Value>,
    output: InvokeModelWithBidirectionalStreamOutput,
    opened: Instant,
}

impl Session {
    fn send(&self, events: impl IntoIterator<Item = Value>) {
        for event in events { let _ = self.input.send(event); }
    }

    async fn finish(self) {
        self.send(self.prompt.close());
        let Self { input, mut output, .. } = self;
        drop(input);
        let _ = timeout(CLOSE_TIMEOUT, async { while let Ok(Some(_)) = output.body.recv().await {} }).await;
    }
}

enum Step {
    Continue,
    Renew,
    Close,
}

struct Pace {
    audio: Instant,
    loud: Instant,
    context: Option<Instant>,
    held: Option<Instant>,
}

struct Worker<'a> {
    client: Client,
    region: String,
    model: &'static Model,
    voice: String,
    instructions: String,
    tools: &'a [ToolDef],
    commands: Receiver<RealtimeCommand>,
    events: &'a Sender<RealtimeEvent>,
    closed: &'a AtomicBool,
    contexts: Vec<String>,
    notes: Vec<String>,
    stale: bool,
}

impl Worker<'_> {
    async fn serve(mut self) -> Result<(), String> {
        let mut turns = Turns::new(Instant::now());
        let mut connected = false;
        loop {
            let session = tokio::select! {
                session = self.open(&turns) => session?,
                () = cancelled(self.closed) => return Ok(()),
            };
            if !connected && !self.emit([RealtimeEvent::Connected]) { return Ok(()); }
            connected = true;
            if !self.pump(session, &mut turns).await? { return Ok(()); }
            let cut = !turns.settled();
            if !self.emit(turns.restart()) { return Ok(()); }
            if cut && self.model.text_input && let Some(text) = turns.take_unanswered() { self.contexts.insert(0, text); }
        }
    }

    fn emit(&self, events: impl IntoIterator<Item = RealtimeEvent>) -> bool {
        events.into_iter().all(|event| self.events.send(event).is_ok())
    }

    async fn open(&self, turns: &Turns) -> Result<Session, String> {
        let mut prompt = Prompt::new();
        let (input, mut queue) = unbounded_channel::<Value>();
        let instructions = std::iter::once(&self.instructions).chain(&self.notes).map(String::as_str).collect::<Vec<_>>().join("\n");
        for event in prompt.open(self.model, &self.voice, &instructions, self.tools, turns.history()) { let _ = input.send(event); }
        let stream = futures_util::stream::poll_fn(move |cx| queue.poll_recv(cx).map(|event| event.map(|event| Ok(chunk(&event)))));
        let request = self.client
            .invoke_model_with_bidirectional_stream()
            .model_id(self.model.id)
            .body(EventStreamSender::<_, InvokeModelWithBidirectionalStreamInputError>::from(stream))
            .send();
        let output = timeout(CONNECT_TIMEOUT, request)
            .await
            .map_err(|_| format!("Amazon Bedrock in {} didn't answer in time.", self.region))?
            .map_err(|error| self.describe(&error, error.code().unwrap_or_default()))?;
        Ok(Session { prompt, input, output, opened: Instant::now() })
    }

    async fn pump(&mut self, mut session: Session, turns: &mut Turns) -> Result<bool, String> {
        let now = Instant::now();
        let mut pace = Pace { audio: now, loud: now, context: None, held: None };
        self.stale = false;
        let mut tick = interval(POLL);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                received = session.output.body.recv() => match received {
                    Ok(Some(Output::Chunk(part))) => {
                        let bytes = part.bytes().map(Blob::as_ref).unwrap_or_default();
                        if !self.emit(turns.handle(bytes, Instant::now())) {
                            session.finish().await;
                            return Ok(false);
                        }
                    }
                    Ok(Some(_)) => {}
                    Ok(None) if session.opened.elapsed() >= RECOVER_AFTER => return Ok(true),
                    Ok(None) => return Err("Amazon Bedrock ended the voice session.".into()),
                    Err(error) if session.opened.elapsed() >= RECOVER_AFTER && recoverable(&error) => return Ok(true),
                    Err(error) => return Err(self.describe(&error, stream_code(&error))),
                },
                _ = tick.tick() => match self.step(&mut session, turns, &mut pace, Instant::now()) {
                    Step::Continue => {}
                    Step::Renew => {
                        tokio::spawn(session.finish());
                        return Ok(true);
                    }
                    Step::Close => {
                        session.finish().await;
                        return Ok(false);
                    }
                },
            }
        }
    }

    fn step(&mut self, session: &mut Session, turns: &mut Turns, pace: &mut Pace, now: Instant) -> Step {
        if self.closed.load(Ordering::Relaxed) { return Step::Close; }
        loop {
            match self.commands.try_recv() {
                Ok(RealtimeCommand::Close) | Err(TryRecvError::Disconnected) => return Step::Close,
                Ok(command) => self.command(command, session, turns, pace, now),
                Err(TryRecvError::Empty) => break,
            }
        }
        if !self.emit(turns.expire(now)) { return Step::Close; }
        if now.saturating_duration_since(pace.audio) >= CHUNK * 2 {
            session.send([session.prompt.audio(&[0; CHUNK_BYTES])]);
            pace.audio += CHUNK;
        }
        let quiet = now.saturating_duration_since(pace.loud);
        let settled = turns.settled();
        pace.held = (settled && !self.contexts.is_empty()).then(|| pace.held.unwrap_or(now));
        let calm = quiet >= CONTEXT_QUIET || pace.held.is_some_and(|since| now >= since + CONTEXT_PATIENCE);
        if settled && calm && !self.contexts.is_empty() && pace.context.is_none_or(|sent| now >= sent + CONTEXT_GAP) {
            let text = std::mem::take(&mut self.contexts).join("\n");
            let events = session.prompt.text(Role::User, &text, true);
            session.send(events);
            turns.injected(text);
            pace.context = Some(now);
            return Step::Continue;
        }
        let answering = pace.context.is_some_and(|sent| now < sent + CONTEXT_GAP);
        let age = now.saturating_duration_since(session.opened);
        let due = self.stale || age >= RENEW_AFTER;
        if age >= RENEW_LIMIT || due && settled && !answering && quiet >= RENEW_QUIET { return Step::Renew; }
        Step::Continue
    }

    fn command(&mut self, command: RealtimeCommand, session: &mut Session, turns: &mut Turns, pace: &mut Pace, now: Instant) {
        match command {
            RealtimeCommand::AppendAudio(pcm) => {
                if loud(&pcm) { pace.loud = now; }
                pace.audio = now;
                session.send([session.prompt.audio(&pcm)]);
            }
            RealtimeCommand::FunctionOutput { call_id, output } => {
                if turns.take_tool(&call_id) {
                    let events = session.prompt.tool_result(&call_id, &output);
                    session.send(events);
                }
            }
            RealtimeCommand::Context(text) if self.model.text_input => self.contexts.push(text),
            RealtimeCommand::Context(text) => {
                self.notes.push(text);
                self.stale = true;
            }
            RealtimeCommand::UpdateInstructions(text) => {
                self.stale |= text != self.instructions;
                self.instructions = text;
            }
            RealtimeCommand::UpdateVoice(voice) => {
                self.stale |= voice != self.voice;
                self.voice = voice;
            }
            RealtimeCommand::Truncate { .. } | RealtimeCommand::CreateResponse | RealtimeCommand::Close => {}
        }
    }

    fn describe<E: ProvideErrorMetadata, R>(&self, error: &SdkError<E, R>, code: &str) -> String {
        match error {
            SdkError::ServiceError(error) => {
                service_message(self.model, &self.region, code, error.err().message().unwrap_or_default())
            }
            SdkError::ConstructionFailure(_) => "Couldn't sign the Amazon Bedrock request. Check your AWS credentials.".into(),
            SdkError::ResponseError(_) => "Amazon Bedrock sent a response Cubby couldn't read.".into(),
            _ => format!("Couldn't reach Amazon Bedrock in {}. Check your connection and AWS region.", self.region),
        }
    }
}

fn chunk(event: &Value) -> InvokeModelWithBidirectionalStreamInput {
    InvokeModelWithBidirectionalStreamInput::Chunk(
        BidirectionalInputPayloadPart::builder().bytes(Blob::new(event.to_string())).build(),
    )
}

fn loud(pcm: &[u8]) -> bool {
    pcm.as_chunks::<2>().0.iter().any(|sample| i16::from_le_bytes(*sample).unsigned_abs() >= LOUD)
}

fn stream_code<R>(error: &SdkError<StreamError, R>) -> &str {
    let SdkError::ServiceError(error) = error else { return "" };
    match error.err() {
        StreamError::InternalServerException(_) => "InternalServerException",
        StreamError::ModelStreamErrorException(_) => "ModelStreamErrorException",
        StreamError::ValidationException(_) => "ValidationException",
        StreamError::ThrottlingException(_) => "ThrottlingException",
        StreamError::ModelTimeoutException(_) => "ModelTimeoutException",
        StreamError::ServiceUnavailableException(_) => "ServiceUnavailableException",
        other => other.code().unwrap_or_default(),
    }
}

fn recoverable<R>(error: &SdkError<StreamError, R>) -> bool {
    match error {
        SdkError::ServiceError(_) => matches!(
            stream_code(error),
            "ModelTimeoutException" | "ModelStreamErrorException" | "InternalServerException" | "ServiceUnavailableException"
        ),
        SdkError::DispatchFailure(_) | SdkError::TimeoutError(_) => true,
        _ => false,
    }
}

fn service_message(model: &Model, region: &str, code: &str, message: &str) -> String {
    let message = message.trim().trim_end_matches('.');
    let id = model.id;
    let summary = match code {
        "AccessDeniedException" => format!("AWS denied access to {id} in {region}"),
        "UnrecognizedClientException" | "ExpiredTokenException" | "InvalidSignatureException" | "IncompleteSignature"
            | "InvalidClientTokenId" | "MissingAuthenticationTokenException" => "AWS rejected the credentials".into(),
        "ThrottlingException" | "ServiceQuotaExceededException" => "Amazon Bedrock is limiting voice sessions for this account".into(),
        "ValidationException" | "ResourceNotFoundException" => format!("Amazon Bedrock couldn't run {id} in {region}"),
        "" => "Amazon Bedrock reported an error".into(),
        code => format!("Amazon Bedrock reported {code}"),
    };
    let mut out = if message.is_empty() { format!("{summary}.") } else { format!("{summary}: {message}.") };
    if model.retired {
        out.push_str(" AWS retired this model in September 2026; choose Nova 2 Sonic or Nova 2.5 Sonic.");
    } else if matches!(code, "ValidationException" | "ResourceNotFoundException") && !REGIONS.iter().any(|(id, _)| *id == region) {
        let regions: Vec<_> = REGIONS.iter().map(|(id, _)| *id).collect();
        out.push_str(&format!(" It is offered in {}.", regions.join(", ")));
    }
    out
}

#[cfg(test)]
mod tests;
