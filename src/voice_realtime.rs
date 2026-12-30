#![allow(dead_code)]

use std::fmt::Write as _;
use std::io::{self, ErrorKind};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::Request;
use tungstenite::http::header::{AUTHORIZATION, HeaderValue};
use tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Error as WebSocketError, HandshakeError, Message, WebSocket};

use crate::voice_bedrock;
use crate::voice_options::DEFAULT_VOICE;

const HOST: &str = "api.openai.com";
const POLL_INTERVAL: Duration = Duration::from_millis(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const CLOSE_TIMEOUT: Duration = Duration::from_millis(100);
const TRUNCATE_EVENT: &str = "cubby-truncate-";
const CLOSED: &str = "Voice realtime connection closed";

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

#[derive(Clone, Debug, PartialEq)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioItem {
    pub id: String,
    pub content_index: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RealtimeCommand {
    UpdateInstructions(String),
    UpdateVoice(String),
    AppendAudio(Vec<u8>),
    FunctionOutput { call_id: String, output: String },
    Context(String),
    CreateResponse,
    Truncate { item: AudioItem, audio_end_ms: u64 },
    Close,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RealtimeEvent {
    Connected,
    Disconnected(String),
    Error(String),
    SpeechStarted,
    SpeechStopped,
    InputTranscriptDelta(String),
    InputTranscriptDone(String),
    OutputTranscriptDelta(String),
    OutputTranscriptDone(String),
    OutputAudio(Vec<u8>, Option<AudioItem>),
    FunctionCall {
        call_id: String,
        name: String,
        arguments: String,
    },
    ResponseDone,
}

#[derive(Clone, Debug)]
pub enum RealtimeEndpoint {
    OpenAi { api_key: String, model: String },
    WebSocket { url: String, token: String, model: String },
    Bedrock(voice_bedrock::Target),
}

fn endpoint_model(endpoint: &RealtimeEndpoint) -> &str {
    match endpoint {
        RealtimeEndpoint::OpenAi { model, .. } | RealtimeEndpoint::WebSocket { model, .. } => model,
        RealtimeEndpoint::Bedrock(target) => &target.model,
    }
}

pub struct RealtimeClient {
    commands: Sender<RealtimeCommand>,
    closed: Arc<AtomicBool>,
    bedrock: bool,
    truncates: bool,
}

impl RealtimeClient {
    pub fn connect(
        endpoint: RealtimeEndpoint,
        voice: String,
        instructions: String,
        tools: Vec<ToolDef>,
        events: Sender<RealtimeEvent>,
    ) -> Self {
        let (commands, receiver) = mpsc::channel();
        let closed = Arc::new(AtomicBool::new(false));
        let worker_closed = Arc::clone(&closed);
        let worker_events = events.clone();
        let bedrock = matches!(endpoint, RealtimeEndpoint::Bedrock(_));
        let truncates = truncates(&endpoint);
        let worker = thread::Builder::new()
            .name("voice-realtime".into())
            .spawn(move || {
                if let RealtimeEndpoint::Bedrock(target) = &endpoint {
                    let result = voice_bedrock::run(
                        target,
                        voice,
                        instructions,
                        &tools,
                        receiver,
                        &worker_events,
                        &worker_closed,
                    );
                    let event = match result {
                        Err(error) if !worker_closed.load(Ordering::Relaxed) => RealtimeEvent::Error(error),
                        _ => RealtimeEvent::Disconnected(CLOSED.into()),
                    };
                    worker_closed.store(true, Ordering::Relaxed);
                    let _ = worker_events.send(event);
                    return;
                }
                let result = run_worker(
                    &endpoint,
                    &voice,
                    &instructions,
                    &tools,
                    receiver,
                    &worker_events,
                    &worker_closed,
                );
                let reason = match result {
                    Ok(reason) => reason,
                    Err(WebSocketError::ConnectionClosed | WebSocketError::AlreadyClosed) => {
                        CLOSED.into()
                    }
                    Err(_) if worker_closed.load(Ordering::Relaxed) => CLOSED.into(),
                    Err(error) => format!("Voice realtime connection failed: {error}"),
                };
                worker_closed.store(true, Ordering::Relaxed);
                let _ = worker_events.send(RealtimeEvent::Disconnected(reason));
            });
        if let Err(error) = worker {
            closed.store(true, Ordering::Relaxed);
            let _ = events.send(RealtimeEvent::Disconnected(format!(
                "Could not start the voice realtime worker: {error}"
            )));
        }
        Self { commands, closed, bedrock, truncates }
    }

    #[cfg(test)]
    pub fn stub() -> Self {
        Self::recording(false).0
    }

    #[cfg(test)]
    pub fn recording(truncates: bool) -> (Self, Receiver<RealtimeCommand>) {
        let (commands, sent) = mpsc::channel();
        (Self { commands, closed: Arc::new(AtomicBool::new(false)), bedrock: false, truncates }, sent)
    }

    pub fn bedrock(&self) -> bool { self.bedrock }

    pub fn send(&self, cmd: RealtimeCommand) {
        if matches!(cmd, RealtimeCommand::Close) {
            self.close();
            return;
        }
        let supported = self.truncates || !matches!(cmd, RealtimeCommand::Truncate { .. });
        if supported && !self.closed.load(Ordering::Relaxed) {
            let _ = self.commands.send(cmd);
        }
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

impl Drop for RealtimeClient {
    fn drop(&mut self) {
        self.close();
    }
}

fn truncates(endpoint: &RealtimeEndpoint) -> bool {
    match endpoint {
        RealtimeEndpoint::OpenAi { .. } => true,
        RealtimeEndpoint::WebSocket { url, .. } => {
            url.as_str().into_client_request().is_ok_and(|request| request.uri().host() == Some(HOST))
        }
        RealtimeEndpoint::Bedrock(_) => false,
    }
}

fn endpoint_request(endpoint: &RealtimeEndpoint) -> tungstenite::Result<Request<()>> {
    match endpoint {
        RealtimeEndpoint::OpenAi { api_key, model } => {
            let mut request =
                format!("wss://{HOST}/v1/realtime?model={}", encode_model(model)).into_client_request()?;
            let mut authorization = HeaderValue::from_str(&format!("Bearer {api_key}"))
                .map_err(|_| io::Error::new(ErrorKind::InvalidInput, "Invalid OpenAI API key"))?;
            authorization.set_sensitive(true);
            request.headers_mut().insert(AUTHORIZATION, authorization);
            Ok(request)
        }
        RealtimeEndpoint::WebSocket { url, token, .. } => {
            let mut request = url.as_str().into_client_request()?;
            let token = token.trim();
            if !token.is_empty() {
                let mut authorization = HeaderValue::from_str(&format!("Bearer {token}"))
                    .map_err(|_| io::Error::new(ErrorKind::InvalidInput, "Invalid voice session token"))?;
                authorization.set_sensitive(true);
                request.headers_mut().insert(AUTHORIZATION, authorization);
            }
            Ok(request)
        }
        RealtimeEndpoint::Bedrock(_) => {
            Err(io::Error::new(ErrorKind::Unsupported, "Amazon Bedrock voice doesn't use WebSockets").into())
        }
    }
}

fn open_socket(
    endpoint: &RealtimeEndpoint,
    closed: &AtomicBool,
) -> tungstenite::Result<Option<Socket>> {
    if closed.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let request = endpoint_request(endpoint)?;
    let uri = request.uri().clone();
    let tls = match uri.scheme_str() {
        Some("wss") | Some("https") => true,
        Some("ws") | Some("http") => false,
        _ => return Err(io::Error::new(ErrorKind::InvalidInput, "Unsupported voice WebSocket URL").into()),
    };
    let host = uri
        .host()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "Voice WebSocket URL has no host"))?;
    let host = host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).unwrap_or(host);
    let port = uri.port_u16().unwrap_or(if tls { 443 } else { 80 });
    let mut last_error = io::Error::new(ErrorKind::NotFound, "Voice service could not be resolved");
    for address in net_trust::order_socket_addrs((host, port).to_socket_addrs()?) {
        if closed.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let stream = match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(stream) => stream,
            Err(error) => {
                last_error = error;
                continue;
            }
        };
        if closed.load(Ordering::Relaxed) {
            return Ok(None);
        }
        stream.set_nonblocking(true)?;
        stream.set_nodelay(true)?;

        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        let mut handshake = if tls {
            let connector = net_trust::rustls_client_config()
                .map(tungstenite::Connector::Rustls)
                .ok_or_else(|| {
                    io::Error::new(ErrorKind::Unsupported, "TLS configuration is unavailable")
                })?;
            tungstenite::client_tls_with_config(request.clone(), stream, None, Some(connector))
        } else {
            tungstenite::client::client_with_config(request.clone(), MaybeTlsStream::Plain(stream), None)
        };
        loop {
            match handshake {
                Ok((socket, _)) => return Ok(Some(socket)),
                Err(HandshakeError::Failure(error)) => return Err(error),
                Err(HandshakeError::Interrupted(pending)) => {
                    if closed.load(Ordering::Relaxed) {
                        return Ok(None);
                    }
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(
                            ErrorKind::TimedOut,
                            "WebSocket handshake timed out",
                        )
                        .into());
                    }
                    thread::sleep(POLL_INTERVAL);
                    handshake = pending.handshake();
                }
            }
        }
    }
    Err(last_error.into())
}

fn run_worker(
    endpoint: &RealtimeEndpoint,
    voice: &str,
    instructions: &str,
    tools: &[ToolDef],
    commands: Receiver<RealtimeCommand>,
    events: &Sender<RealtimeEvent>,
    closed: &AtomicBool,
) -> tungstenite::Result<String> {
    let Some(mut socket) = open_socket(endpoint, closed)? else {
        return Ok(CLOSED.into());
    };
    if closed.load(Ordering::Relaxed) {
        close_socket(&mut socket);
        return Ok(CLOSED.into());
    }
    let model = endpoint_model(endpoint);
    let mut voice = effective_voice(voice).to_owned();
    let mut instructions = instructions.to_owned();
    let mut pending = Some(session_update(model, &instructions, tools, &voice).to_string());
    let mut connected = false;
    let mut responses = Responses::default();

    while !closed.load(Ordering::Relaxed) {
        let writable = ready(socket.flush())?.is_some();
        let mut progressed = false;
        if writable && pending.is_none() {
            match commands.try_recv() {
                Ok(command) => {
                    match &command {
                        RealtimeCommand::UpdateInstructions(text) => instructions = text.clone(),
                        RealtimeCommand::UpdateVoice(next) => voice = effective_voice(next).to_owned(),
                        _ => {}
                    }
                    let Some(json) = command_json(command, model, &instructions, tools, &voice) else {
                        break;
                    };
                    pending = Some(json.to_string());
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => break,
            }
        }
        if let Some(text) = pending.take() {
            match socket.write(Message::text(text.clone())) {
                Ok(()) => progressed = true,
                Err(WebSocketError::Io(error)) if error.kind() == ErrorKind::WouldBlock => {
                    pending = Some(text);
                }
                Err(error) => return Err(error),
            }
        }
        if !connected && pending.is_none() {
            if events.send(RealtimeEvent::Connected).is_err() {
                break;
            }
            connected = true;
        }

        if let Some(message) = ready(socket.read())? {
            progressed = true;
            let event = match message {
                Message::Text(text) => responses.decode(text.as_bytes()),
                Message::Binary(bytes) => responses.decode(&bytes),
                Message::Close(frame) => {
                    close_socket(&mut socket);
                    return Ok(frame.map_or_else(
                        || CLOSED.into(),
                        |frame| {
                            if frame.reason.is_empty() {
                                format!("{CLOSED} ({})", frame.code)
                            } else {
                                frame.reason.to_string()
                            }
                        },
                    ));
                }
                _ => None,
            };
            if let Some(event) = event
                && event != RealtimeEvent::Connected
                && events.send(event).is_err()
            {
                break;
            }
        }

        if !progressed {
            thread::sleep(POLL_INTERVAL);
        }
    }

    close_socket(&mut socket);
    Ok(CLOSED.into())
}

fn ready<T>(result: tungstenite::Result<T>) -> tungstenite::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(WebSocketError::Io(error)) if error.kind() == ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error),
    }
}

fn close_socket(socket: &mut Socket) {
    let deadline = Instant::now() + CLOSE_TIMEOUT;
    let close = socket.close(Some(CloseFrame {
        code: CloseCode::Normal,
        reason: "".into(),
    }));
    if ready(close).is_err() {
        return;
    }
    while Instant::now() < deadline {
        match ready(socket.flush()) {
            Ok(Some(())) if !socket.can_read() => return,
            Err(_) => return,
            _ => {}
        }
        if socket.can_read() && ready(socket.read()).is_err() {
            return;
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn encode_model(model: &str) -> String {
    let mut encoded = String::with_capacity(model.len());
    for byte in model.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

fn effective_voice(voice: &str) -> &str {
    let voice = voice.trim();
    if voice.is_empty() { DEFAULT_VOICE } else { voice }
}

fn session_update(model: &str, instructions: &str, tools: &[ToolDef], voice: &str) -> Value {
    let tools: Vec<_> = tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.parameters,
            })
        })
        .collect();
    let format = json!({"type": "audio/pcm", "rate": 24000});
    json!({
        "type": "session.update",
        "session": {
            "type": "realtime",
            "model": model,
            "instructions": instructions,
            "output_modalities": ["audio"],
            "tool_choice": "auto",
            "tools": tools,
            "audio": {
                "input": {
                    "format": format,
                    "transcription": {"model": "gpt-live-transcribe", "languages": ["en"]},
                    "turn_detection": {
                        "type": "semantic_vad",
                        "eagerness": "low",
                        "create_response": true,
                        "interrupt_response": true,
                    },
                },
                "output": {"voice": effective_voice(voice), "format": format},
            },
        },
    })
}

fn command_json(command: RealtimeCommand, model: &str, instructions: &str, tools: &[ToolDef], voice: &str) -> Option<Value> {
    Some(match command {
        RealtimeCommand::UpdateInstructions(text) => session_update(model, &text, tools, voice),
        RealtimeCommand::UpdateVoice(next) => session_update(model, instructions, tools, &next),
        RealtimeCommand::AppendAudio(bytes) => json!({
            "type": "input_audio_buffer.append",
            "audio": STANDARD.encode(bytes),
        }),
        RealtimeCommand::FunctionOutput { call_id, output } => json!({
            "type": "conversation.item.create",
            "item": {"type": "function_call_output", "call_id": call_id, "output": output},
        }),
        RealtimeCommand::Context(text) => json!({
            "type": "conversation.item.create",
            "item": {
                "type": "message",
                "role": "system",
                "content": [{"type": "input_text", "text": text}],
            },
        }),
        RealtimeCommand::CreateResponse => json!({"type": "response.create"}),
        RealtimeCommand::Truncate { item, audio_end_ms } => json!({
            "type": "conversation.item.truncate",
            "event_id": format!("{TRUNCATE_EVENT}{}", item.id),
            "item_id": item.id,
            "content_index": item.content_index,
            "audio_end_ms": audio_end_ms,
        }),
        RealtimeCommand::Close => return None,
    })
}

#[derive(Deserialize)]
struct ServerEnvelope {
    #[serde(rename = "type")]
    kind: String,
    delta: Option<String>,
    transcript: Option<String>,
    call_id: Option<String>,
    name: Option<String>,
    arguments: Option<String>,
    error: Option<ServerError>,
    response_id: Option<String>,
    item_id: Option<String>,
    content_index: Option<u32>,
    response: Option<ServerResponse>,
}

#[derive(Deserialize)]
struct ServerResponse {
    id: Option<String>,
    status: Option<String>,
}

#[derive(Deserialize)]
struct ServerError {
    message: Option<String>,
    event_id: Option<String>,
}

#[derive(Default)]
struct Responses {
    active: Option<String>,
    canceled: Option<String>,
}

impl Responses {
    fn decode(&mut self, bytes: &[u8]) -> Option<RealtimeEvent> {
        let event: ServerEnvelope = serde_json::from_slice(bytes).ok()?;
        let response = event.response.as_ref();
        let id = event.response_id.as_ref().or_else(|| response?.id.as_ref());
        let canceled = id.is_some() && id == self.canceled.as_ref();
        match event.kind.as_str() {
            "input_audio_buffer.speech_started" => {
                if let Some(active) = self.active.take() {
                    self.canceled = Some(active);
                }
            }
            "response.done" => {
                if response.is_some_and(|response| response.status.as_deref() == Some("cancelled")) && id.is_some() {
                    self.canceled = id.cloned();
                }
                if self.active.as_ref() == id {
                    self.active = None;
                }
            }
            kind if canceled && kind.starts_with("response.output_") => return None,
            _ if id.is_some() && !canceled => self.active = id.cloned(),
            _ => {}
        }
        translate(event)
    }
}

fn translate(event: ServerEnvelope) -> Option<RealtimeEvent> {
    Some(match event.kind.as_str() {
        "session.created" => RealtimeEvent::Connected,
        "input_audio_buffer.speech_started" => RealtimeEvent::SpeechStarted,
        "input_audio_buffer.speech_stopped" => RealtimeEvent::SpeechStopped,
        "conversation.item.input_audio_transcription.delta" => {
            RealtimeEvent::InputTranscriptDelta(event.delta.unwrap_or_default())
        }
        "conversation.item.input_audio_transcription.completed" => {
            RealtimeEvent::InputTranscriptDone(event.transcript.unwrap_or_default())
        }
        "response.output_audio.delta" => {
            let item = event.item_id.map(|id| AudioItem { id, content_index: event.content_index.unwrap_or_default() });
            RealtimeEvent::OutputAudio(STANDARD.decode(event.delta?).ok()?, item)
        }
        "response.output_audio_transcript.delta" => {
            RealtimeEvent::OutputTranscriptDelta(event.delta.unwrap_or_default())
        }
        "response.output_audio_transcript.done" => {
            RealtimeEvent::OutputTranscriptDone(event.transcript.unwrap_or_default())
        }
        "response.function_call_arguments.done" => RealtimeEvent::FunctionCall {
            call_id: event.call_id.unwrap_or_default(),
            name: event.name.unwrap_or_default(),
            arguments: event
                .arguments
                .filter(|arguments| serde_json::from_str::<Value>(arguments).is_ok())
                .unwrap_or_else(|| "{}".into()),
        },
        "response.done" => RealtimeEvent::ResponseDone,
        "error" if event.error.as_ref().and_then(|error| error.event_id.as_deref()).is_some_and(|id| id.starts_with(TRUNCATE_EVENT)) => {
            return None;
        }
        "error" => RealtimeEvent::Error(
            event
                .error
                .and_then(|error| error.message)
                .unwrap_or_else(|| "The voice service reported an error.".into()),
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_openai_and_server_websocket_requests() {
        let openai = endpoint_request(&RealtimeEndpoint::OpenAi {
            api_key: "secret".into(),
            model: "gpt-realtime_2.1".into(),
        })
        .unwrap();
        assert_eq!(openai.uri().to_string(), "wss://api.openai.com/v1/realtime?model=gpt-realtime_2.1");
        assert_eq!(openai.headers().get(AUTHORIZATION).unwrap().to_str().unwrap(), "Bearer secret");
        let server = endpoint_request(&RealtimeEndpoint::WebSocket {
            url: "wss://api.x.ai/v1/realtime?model=grok-voice-3.0".into(),
            token: "ephemeral".into(),
            model: "grok-voice-3.0".into(),
        })
        .unwrap();
        assert_eq!(server.uri().to_string(), "wss://api.x.ai/v1/realtime?model=grok-voice-3.0");
        assert_eq!(server.headers().get(AUTHORIZATION).unwrap().to_str().unwrap(), "Bearer ephemeral");
        let keyless = endpoint_request(&RealtimeEndpoint::WebSocket {
            url: "ws://127.0.0.1:8080/v1/realtime?model=local".into(),
            token: String::new(),
            model: "local".into(),
        })
        .unwrap();
        assert!(keyless.headers().get(AUTHORIZATION).is_none());
    }

    #[test]
    fn encodes_model_as_one_query_parameter() {
        assert_eq!(encode_model("gpt-realtime_2.1~"), "gpt-realtime_2.1~");
        assert_eq!(
            encode_model("custom: voice&x=/ü+%"),
            "custom%3A%20voice%26x%3D%2F%C3%BC%2B%25"
        );
    }

    #[test]
    fn builds_ga_session_config() {
        let tools = [ToolDef {
            name: "lookup".into(),
            description: "Find a document".into(),
            parameters: json!({"type": "object", "properties": {"name": {"type": "string"}}}),
        }];
        assert_eq!(
            session_update("gpt-realtime", "Say hello", &tools, "marin"),
            json!({
                "type": "session.update",
                "session": {
                    "type": "realtime",
                    "model": "gpt-realtime",
                    "instructions": "Say hello",
                    "output_modalities": ["audio"],
                    "tool_choice": "auto",
                    "tools": [{
                        "type": "function",
                        "name": "lookup",
                        "description": "Find a document",
                        "parameters": {"type": "object", "properties": {"name": {"type": "string"}}},
                    }],
                    "audio": {
                        "input": {
                            "format": {"type": "audio/pcm", "rate": 24000},
                            "transcription": {"model": "gpt-live-transcribe", "languages": ["en"]},
                            "turn_detection": {
                                "type": "semantic_vad",
                                "eagerness": "low",
                                "create_response": true,
                                "interrupt_response": true,
                            },
                        },
                        "output": {"voice": "marin", "format": {"type": "audio/pcm", "rate": 24000}},
                    },
                },
            })
        );
        assert_eq!(session_update("gpt-realtime", "Say hello", &tools, " ")["session"]["audio"]["output"]["voice"], "alloy");
        assert_eq!(
            command_json(
                RealtimeCommand::UpdateInstructions("New instructions".into()),
                "gpt-realtime",
                "Old instructions",
                &tools,
                "marin"
            ),
            Some(session_update("gpt-realtime", "New instructions", &tools, "marin"))
        );
        assert_eq!(
            command_json(
                RealtimeCommand::UpdateVoice("cedar".into()),
                "gpt-realtime",
                "Old instructions",
                &tools,
                "marin"
            ),
            Some(session_update("gpt-realtime", "Old instructions", &tools, "cedar"))
        );
    }

    #[test]
    fn session_config_uses_selected_model_and_voice_with_default_fallback() {
        let selected = session_update("gpt-realtime-mini", "Say hello", &[], "verse");
        assert_eq!(selected["session"]["model"], "gpt-realtime-mini");
        assert_eq!(selected["session"]["audio"]["output"]["voice"], "verse");

        let updated = command_json(
            RealtimeCommand::UpdateInstructions("New instructions".into()),
            "gpt-realtime-mini",
            "Old instructions",
            &[],
            "verse",
        )
        .unwrap();
        assert_eq!(updated["session"]["model"], "gpt-realtime-mini");
        assert_eq!(updated["session"]["audio"]["output"]["voice"], "verse");

        for voice in ["", "   "] {
            let fallback = session_update("gpt-realtime-2.1", "Say hello", &[], voice);
            assert_eq!(fallback["session"]["audio"]["output"]["voice"], "alloy");
        }
    }

    #[test]
    fn encodes_commands() {
        let cases = [
            (
                RealtimeCommand::AppendAudio(vec![0, 255, 42, 128]),
                Some(json!({"type": "input_audio_buffer.append", "audio": "AP8qgA=="})),
            ),
            (
                RealtimeCommand::FunctionOutput {
                    call_id: "call_1".into(),
                    output: "{}".into(),
                },
                Some(json!({
                    "type": "conversation.item.create",
                    "item": {"type": "function_call_output", "call_id": "call_1", "output": "{}"},
                })),
            ),
            (
                RealtimeCommand::Context("Task completed".into()),
                Some(json!({
                    "type": "conversation.item.create",
                    "item": {
                        "type": "message",
                        "role": "system",
                        "content": [{"type": "input_text", "text": "Task completed"}],
                    },
                })),
            ),
            (
                RealtimeCommand::CreateResponse,
                Some(json!({"type": "response.create"})),
            ),
            (
                RealtimeCommand::Truncate { item: AudioItem { id: "item_1".into(), content_index: 0 }, audio_end_ms: 1500 },
                Some(json!({
                    "type": "conversation.item.truncate",
                    "event_id": "cubby-truncate-item_1",
                    "item_id": "item_1",
                    "content_index": 0,
                    "audio_end_ms": 1500,
                })),
            ),
            (RealtimeCommand::Close, None),
        ];
        for (command, wire) in cases {
            assert_eq!(command_json(command, "gpt-realtime", "", &[], ""), wire);
        }
    }

    #[test]
    fn decodes_ga_server_events() {
        let cases = [
            (
                r#"{"type":"session.created"}"#,
                Some(RealtimeEvent::Connected),
            ),
            (
                r#"{"type":"input_audio_buffer.speech_started"}"#,
                Some(RealtimeEvent::SpeechStarted),
            ),
            (
                r#"{"type":"input_audio_buffer.speech_stopped"}"#,
                Some(RealtimeEvent::SpeechStopped),
            ),
            (
                r#"{"type":"conversation.item.input_audio_transcription.delta","delta":"Hel"}"#,
                Some(RealtimeEvent::InputTranscriptDelta("Hel".into())),
            ),
            (
                r#"{"type":"conversation.item.input_audio_transcription.completed","transcript":"Hello"}"#,
                Some(RealtimeEvent::InputTranscriptDone("Hello".into())),
            ),
            (
                r#"{"type":"response.output_audio.delta","delta":"AP8qgA=="}"#,
                Some(RealtimeEvent::OutputAudio(vec![0, 255, 42, 128], None)),
            ),
            (
                r#"{"type":"response.output_audio_transcript.delta","delta":"Wel"}"#,
                Some(RealtimeEvent::OutputTranscriptDelta("Wel".into())),
            ),
            (
                r#"{"type":"response.output_audio_transcript.done","transcript":"Welcome"}"#,
                Some(RealtimeEvent::OutputTranscriptDone("Welcome".into())),
            ),
            (
                r#"{"type":"response.function_call_arguments.done","call_id":"call_1","name":"lookup","arguments":"{\"name\":\"spec\"}"}"#,
                Some(RealtimeEvent::FunctionCall {
                    call_id: "call_1".into(),
                    name: "lookup".into(),
                    arguments: r#"{"name":"spec"}"#.into(),
                }),
            ),
            (
                r#"{"type":"response.function_call_arguments.done","call_id":"call_2","name":"lookup","arguments":"{"}"#,
                Some(RealtimeEvent::FunctionCall {
                    call_id: "call_2".into(),
                    name: "lookup".into(),
                    arguments: "{}".into(),
                }),
            ),
            (
                r#"{"type":"response.done"}"#,
                Some(RealtimeEvent::ResponseDone),
            ),
            (
                r#"{"type":"error","error":{"message":"Request failed"}}"#,
                Some(RealtimeEvent::Error("Request failed".into())),
            ),
            (
                r#"{"type":"error"}"#,
                Some(RealtimeEvent::Error(
                    "The voice service reported an error.".into(),
                )),
            ),
            (
                r#"{"type":"response.output_audio.delta","delta":"!!"}"#,
                None,
            ),
            (
                r#"{"type":"response.audio.delta","delta":"AP8qgA=="}"#,
                None,
            ),
            (
                r#"{"type":"response.output_audio.delta","response_id":"resp_1","item_id":"item_1","content_index":1,"delta":"AP8="}"#,
                Some(RealtimeEvent::OutputAudio(vec![0, 255], Some(AudioItem { id: "item_1".into(), content_index: 1 }))),
            ),
            (
                r#"{"type":"error","event_id":"event_1","error":{"message":"Audio content of 900ms is already shorter than 1000ms","event_id":"cubby-truncate-item_1"}}"#,
                None,
            ),
            (r#"{"type":"session.updated"}"#, None),
            ("invalid JSON", None),
        ];
        for (wire, event) in cases {
            assert_eq!(Responses::default().decode(wire.as_bytes()), event, "{wire}");
        }
    }

    #[test]
    fn late_output_from_a_canceled_response_is_dropped() {
        let audio = |id: &str| json!({"type": "response.output_audio.delta", "response_id": id, "delta": "AP8="});
        let text = |id: &str| json!({"type": "response.output_audio_transcript.done", "response_id": id, "transcript": "Hi"});
        let created = |id: &str| json!({"type": "response.created", "response": {"id": id, "status": "in_progress"}});
        let done = |id: &str, status: &str| json!({"type": "response.done", "response": {"id": id, "status": status}});
        let speech = json!({"type": "input_audio_buffer.speech_started"});
        let mut responses = Responses::default();
        let mut decode = |event: Value| responses.decode(event.to_string().as_bytes());
        let played = Some(RealtimeEvent::OutputAudio(vec![0, 255], None));

        decode(created("a"));
        assert_eq!(decode(audio("a")), played);
        assert_eq!(decode(speech.clone()), Some(RealtimeEvent::SpeechStarted));
        assert_eq!(decode(audio("a")), None);
        assert_eq!(decode(text("a")), None);
        assert_eq!(decode(speech.clone()), Some(RealtimeEvent::SpeechStarted));
        assert_eq!(decode(audio("a")), None);
        assert_eq!(decode(done("a", "cancelled")), Some(RealtimeEvent::ResponseDone));

        decode(created("b"));
        assert_eq!(decode(audio("b")), played);
        assert_eq!(decode(done("b", "completed")), Some(RealtimeEvent::ResponseDone));
        decode(speech);
        assert_eq!(decode(audio("c")), played);
        decode(done("c", "cancelled"));
        assert_eq!(decode(audio("c")), None);
        assert_eq!(decode(json!({"type": "response.output_audio.delta", "delta": "AP8="})), played);
    }

    #[test]
    fn only_openai_receives_truncation() {
        let socket = |url: &str| RealtimeEndpoint::WebSocket { url: url.into(), token: String::new(), model: String::new() };
        assert!(truncates(&RealtimeEndpoint::OpenAi { api_key: String::new(), model: String::new() }));
        assert!(truncates(&socket("wss://api.openai.com/v1/realtime?model=gpt-realtime")));
        assert!(!truncates(&socket("wss://api.x.ai/v1/realtime?model=grok-voice-3.0")));
        assert!(!truncates(&socket("wss://example.com/api.openai.com")));
        assert!(!truncates(&RealtimeEndpoint::Bedrock(Default::default())));

        let truncate = RealtimeCommand::Truncate { item: AudioItem { id: "item_1".into(), content_index: 0 }, audio_end_ms: 1 };
        for supported in [true, false] {
            let (client, sent) = RealtimeClient::recording(supported);
            client.send(truncate.clone());
            assert_eq!(sent.try_iter().count(), usize::from(supported));
        }
    }
}
