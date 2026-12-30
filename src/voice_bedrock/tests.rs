use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use aws_config::{BehaviorVersion, Region, SdkConfig};
use aws_credential_types::Credentials;
use aws_credential_types::provider::SharedCredentialsProvider;
use aws_sdk_bedrockruntime::config::{HttpClient, RuntimeComponents, SharedHttpClient};
use aws_sdk_bedrockruntime::types::error::{ModelTimeoutException, ThrottlingException, ValidationException};
use aws_smithy_eventstream::frame::{DecodedFrame, MessageFrameDecoder, read_message_from, write_message_to};
use aws_smithy_runtime_api::client::http::{HttpConnector, HttpConnectorFuture, HttpConnectorSettings, SharedHttpConnector};
use aws_smithy_runtime_api::client::orchestrator::{HttpRequest, HttpResponse};
use aws_smithy_types::body::SdkBody;
use aws_smithy_types::event_stream::{Header, HeaderValue, Message};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::{Bytes, BytesMut};
use http_body::Frame;
use http_body_util::{BodyExt as _, StreamBody};
use serde_json::json;

use super::*;

const WAIT: Duration = Duration::from_secs(5);

#[derive(Debug)]
struct Opened {
    uri: String,
    headers: Vec<(String, String)>,
    respond: UnboundedSender<Bytes>,
}

#[derive(Clone, Debug)]
struct FakeBedrock {
    reject: Option<(u16, &'static str, &'static str)>,
    opened: Sender<Opened>,
    received: Sender<Value>,
}

impl HttpClient for FakeBedrock {
    fn http_connector(&self, _: &HttpConnectorSettings, _: &RuntimeComponents) -> SharedHttpConnector {
        SharedHttpConnector::new(self.clone())
    }
}

impl HttpConnector for FakeBedrock {
    fn call(&self, mut request: HttpRequest) -> HttpConnectorFuture {
        if let Some((status, code, message)) = self.reject {
            let mut response = HttpResponse::new(status.try_into().unwrap(), SdkBody::from(json!({"message": message}).to_string()));
            response.headers_mut().insert("x-amzn-errortype", code);
            return HttpConnectorFuture::ready(Ok(response));
        }
        let (respond, mut frames) = unbounded_channel::<Bytes>();
        let headers = request.headers().iter().map(|(name, value)| (name.to_owned(), value.to_owned())).collect();
        self.opened.send(Opened { uri: request.uri().to_owned(), headers, respond }).unwrap();
        let mut body = request.take_body();
        let received = self.received.clone();
        tokio::spawn(async move {
            let mut decoder = MessageFrameDecoder::new();
            let mut buffer = BytesMut::new();
            while let Some(Ok(frame)) = body.frame().await {
                let Ok(data) = frame.into_data() else { continue };
                buffer.extend_from_slice(&data);
                while let DecodedFrame::Complete(signed) = decoder.decode_frame(&mut buffer).unwrap() {
                    assert!(signed.headers().iter().any(|header| header.name().as_str() == ":chunk-signature"));
                    if signed.payload().is_empty() { continue; }
                    let inner = read_message_from(signed.payload().clone()).unwrap();
                    let part: Value = serde_json::from_slice(inner.payload()).unwrap();
                    let event = STANDARD.decode(part["bytes"].as_str().unwrap()).unwrap();
                    let _ = received.send(serde_json::from_slice(&event).unwrap());
                }
            }
            let _ = received.send(json!({"closed": true}));
        });
        let stream = futures_util::stream::poll_fn(move |cx| {
            frames.poll_recv(cx).map(|bytes| bytes.map(|bytes| Ok::<_, std::convert::Infallible>(Frame::data(bytes))))
        });
        let mut response = HttpResponse::new(200.try_into().unwrap(), SdkBody::from_body_1_x(StreamBody::new(stream)));
        response.headers_mut().insert("content-type", "application/vnd.amazon.eventstream");
        HttpConnectorFuture::ready(Ok(response))
    }
}

fn frame(kind: &'static str, name: &'static str, payload: Value) -> Bytes {
    let label = if kind == "event" { ":event-type" } else { ":exception-type" };
    let message = Message::new(payload.to_string())
        .add_header(Header::new(":message-type", HeaderValue::String(kind.into())))
        .add_header(Header::new(label, HeaderValue::String(name.into())))
        .add_header(Header::new(":content-type", HeaderValue::String("application/json".into())));
    let mut bytes = Vec::new();
    write_message_to(&message, &mut bytes).unwrap();
    bytes.into()
}

fn sdk_config(http: FakeBedrock) -> SdkConfig {
    SdkConfig::builder()
        .behavior_version(BehaviorVersion::latest())
        .region(Region::new("us-east-1"))
        .credentials_provider(SharedCredentialsProvider::new(Credentials::new("AKIDEXAMPLE", "secret", None, None, "test")))
        .http_client(SharedHttpClient::new(http))
        .build()
}

struct Harness {
    commands: Sender<RealtimeCommand>,
    events: Receiver<RealtimeEvent>,
    opened: Receiver<Opened>,
    received: Receiver<Value>,
    closed: Arc<AtomicBool>,
    result: Arc<Mutex<Option<Result<(), String>>>>,
    worker: JoinHandle<()>,
}

impl Harness {
    fn start(model: &'static Model, reject: Option<(u16, &'static str, &'static str)>) -> Self {
        let (commands, receiver) = mpsc::channel();
        let (event_tx, events) = mpsc::channel();
        let (opened_tx, opened) = mpsc::channel();
        let (received_tx, received) = mpsc::channel();
        let closed = Arc::new(AtomicBool::new(false));
        let result = Arc::new(Mutex::new(None));
        let (stop, outcome) = (closed.clone(), result.clone());
        let worker = std::thread::spawn(move || {
            let client = auth::client(&sdk_config(FakeBedrock { reject, opened: opened_tx, received: received_tx }));
            let tools = [ToolDef { name: "delegate".into(), description: "Send work".into(), parameters: json!({"type": "object", "properties": {}}) }];
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let done = runtime.block_on(
                Worker {
                    client,
                    region: "us-east-1".into(),
                    model,
                    voice: "tiffany".into(),
                    instructions: "Be brief".into(),
                    tools: &tools,
                    commands: receiver,
                    events: &event_tx,
                    closed: &stop,
                    contexts: Vec::new(),
                    notes: Vec::new(),
                    stale: false,
                }
                .serve(),
            );
            *outcome.lock().unwrap() = Some(done);
        });
        Self { commands, events, opened, received, closed, result, worker }
    }

    fn event(&self) -> RealtimeEvent { self.events.recv_timeout(WAIT).unwrap() }

    fn input(&self, name: &str) -> Value {
        loop {
            let value = self.received.recv_timeout(WAIT).unwrap_or_else(|_| panic!("no {name}"));
            if let Some(body) = value["event"].get(name) { return body.clone(); }
        }
    }

    fn finish(self) -> Result<(), String> {
        self.closed.store(true, Ordering::Relaxed);
        self.worker.join().unwrap();
        self.result.lock().unwrap().take().unwrap()
    }
}

impl Opened {
    fn header(&self, name: &str) -> &str {
        self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()).unwrap_or_default()
    }

    fn send(&self, name: &str, body: Value) {
        let event = json!({"event": {name: body}}).to_string();
        self.respond.send(frame("event", "chunk", json!({"bytes": STANDARD.encode(event)}))).unwrap();
    }

    fn say(&self, id: &str, role: &str, stage: &str, text: &str) {
        let fields = json!({"generationStage": stage}).to_string();
        self.send("contentStart", json!({"contentId": id, "type": "TEXT", "role": role, "additionalModelFields": fields}));
        self.send("textOutput", json!({"contentId": id, "content": text}));
        self.send("contentEnd", json!({"contentId": id, "type": "TEXT", "stopReason": "PARTIAL_TURN"}));
    }

    fn speak(&self, id: &str) {
        self.send("contentStart", json!({"contentId": id, "type": "AUDIO", "role": "ASSISTANT"}));
        self.send("audioOutput", json!({"contentId": id, "content": "AAA="}));
        self.send("contentEnd", json!({"contentId": id, "type": "AUDIO", "stopReason": "END_TURN"}));
    }
}

#[test]
fn signed_stream_carries_a_call_with_a_tool_and_closes_cleanly() {
    let harness = Harness::start(&NOVA_2_SONIC, None);
    let server = harness.opened.recv_timeout(WAIT).unwrap();
    assert!(server.uri.starts_with("https://bedrock-runtime.us-east-1.amazonaws.com/"), "{}", server.uri);
    assert!(server.uri.ends_with("/model/amazon.nova-2-sonic-v1%3A0/invoke-with-bidirectional-stream"), "{}", server.uri);
    let authorization = server.header("authorization");
    assert!(authorization.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/"), "{authorization}");
    assert!(authorization.contains("/us-east-1/bedrock/aws4_request"), "{authorization}");
    assert_eq!(server.header("content-type"), "application/vnd.amazon.eventstream");
    assert_eq!(harness.event(), RealtimeEvent::Connected);
    harness.input("sessionStart");
    assert_eq!(harness.input("promptStart")["audioOutputConfiguration"]["voiceId"], "tiffany");
    assert_eq!(harness.input("textInput")["content"], "Be brief");

    harness.commands.send(RealtimeCommand::AppendAudio(vec![1, 2, 3, 4])).unwrap();
    assert_eq!(harness.input("audioInput")["content"], "AQIDBA==");

    server.say("u1", "USER", "FINAL", "fix the test");
    server.send("contentStart", json!({"contentId": "t1", "type": "TOOL", "role": "TOOL"}));
    server.send("toolUse", json!({"contentId": "t1", "toolUseId": "call", "toolName": "delegate", "content": "{\"instruction\":\"fix\"}"}));
    server.send("contentEnd", json!({"contentId": "t1", "type": "TOOL", "stopReason": "TOOL_USE"}));
    assert_eq!(harness.event(), RealtimeEvent::SpeechStarted);
    assert_eq!(harness.event(), RealtimeEvent::InputTranscriptDelta("fix the test".into()));
    assert_eq!(harness.event(), RealtimeEvent::SpeechStopped);
    assert_eq!(harness.event(), RealtimeEvent::InputTranscriptDone("fix the test".into()));
    assert!(matches!(harness.event(), RealtimeEvent::FunctionCall { call_id, .. } if call_id == "call"));
    harness.commands.send(RealtimeCommand::FunctionOutput { call_id: "unknown".into(), output: "no".into() }).unwrap();
    harness.commands.send(RealtimeCommand::FunctionOutput { call_id: "call".into(), output: "{}".into() }).unwrap();
    assert_eq!(harness.input("toolResult")["content"], "{}");

    server.say("a1", "ASSISTANT", "SPECULATIVE", "Working on it.");
    server.speak("s1");
    assert_eq!(harness.event(), RealtimeEvent::OutputTranscriptDelta("Working on it.".into()));
    assert_eq!(harness.event(), RealtimeEvent::OutputAudio(vec![0, 0], None));
    assert_eq!(harness.event(), RealtimeEvent::OutputTranscriptDone("Working on it.".into()));
    assert_eq!(harness.event(), RealtimeEvent::ResponseDone);

    harness.closed.store(true, Ordering::Relaxed);
    harness.input("promptEnd");
    harness.input("sessionEnd");
    assert_eq!(harness.received.recv_timeout(WAIT).unwrap(), json!({"closed": true}));
    drop(server);
    assert_eq!(harness.finish(), Ok(()));
}

#[test]
fn silence_keeps_a_muted_call_alive_and_context_waits_for_the_reply() {
    let harness = Harness::start(&NOVA_2_SONIC, None);
    let server = harness.opened.recv_timeout(WAIT).unwrap();
    assert_eq!(harness.event(), RealtimeEvent::Connected);
    assert_eq!(harness.input("audioInput")["content"], STANDARD.encode([0; CHUNK_BYTES]));

    server.say("a1", "ASSISTANT", "SPECULATIVE", "Hello.");
    assert_eq!(harness.event(), RealtimeEvent::OutputTranscriptDelta("Hello.".into()));
    harness.commands.send(RealtimeCommand::Context("[Session update] done".into())).unwrap();
    std::thread::sleep(CONTEXT_QUIET + Duration::from_millis(200));
    assert!(harness.received.try_iter().all(|value| value["event"].get("textInput").is_none_or(|text| text["content"] == "Be brief")));
    server.speak("s1");
    let start = loop {
        let start = harness.input("contentStart");
        if start["type"] == "TEXT" && start["role"] == "USER" { break start; }
    };
    assert_eq!(start["interactive"], true);
    assert_eq!(harness.input("textInput")["content"], "[Session update] done");
    assert_eq!(harness.finish(), Ok(()));
}

#[test]
fn changing_the_voice_renews_the_session_with_history() {
    let harness = Harness::start(&NOVA_2_SONIC, None);
    let server = harness.opened.recv_timeout(WAIT).unwrap();
    server.say("u1", "USER", "FINAL", "hello");
    server.say("a1", "ASSISTANT", "SPECULATIVE", "Hi there.");
    server.speak("s1");
    harness.input("sessionStart");
    while harness.event() != RealtimeEvent::ResponseDone {}
    harness.commands.send(RealtimeCommand::UpdateInstructions("Be thorough".into())).unwrap();
    harness.commands.send(RealtimeCommand::UpdateVoice("matthew".into())).unwrap();
    let renewed = harness.opened.recv_timeout(WAIT).unwrap();
    harness.input("sessionStart");
    let start = harness.input("promptStart");
    assert_eq!(start["audioOutputConfiguration"]["voiceId"], "matthew");
    let texts: Vec<_> = (0..3).map(|_| {
        loop {
            let text = harness.input("textInput");
            if text["promptName"] == start["promptName"] { break text["content"].as_str().unwrap().to_owned(); }
        }
    }).collect();
    assert_eq!(texts, ["Be thorough", "hello", "Hi there."]);
    assert_eq!(harness.events.recv_timeout(Duration::from_millis(100)), Err(RecvTimeoutError::Timeout));
    drop(renewed);
    let _ = harness.finish();
}

#[test]
fn rejected_and_broken_streams_report_clear_errors() {
    let denied = Harness::start(&NOVA_2_SONIC, Some((403, "AccessDeniedException", "not authorized")));
    denied.worker.join().unwrap();
    assert_eq!(
        denied.result.lock().unwrap().take(),
        Some(Err("AWS denied access to amazon.nova-2-sonic-v1:0 in us-east-1: not authorized.".into()))
    );
    assert!(denied.events.try_recv().is_err());

    let broken = Harness::start(&NOVA_2_5_SONIC, None);
    let server = broken.opened.recv_timeout(WAIT).unwrap();
    assert!(server.uri.contains("/model/amazon.nova-2-5-sonic/"));
    assert_eq!(broken.event(), RealtimeEvent::Connected);
    server.respond.send(frame("exception", "throttlingException", json!({"message": "slow down"}))).unwrap();
    broken.worker.join().unwrap();
    assert_eq!(
        broken.result.lock().unwrap().take(),
        Some(Err("Amazon Bedrock is limiting voice sessions for this account: slow down.".into()))
    );
}

#[test]
fn stream_exceptions_are_classified() {
    let failed = |error| SdkError::service_error(error, ());
    let timeout = failed(StreamError::ModelTimeoutException(ModelTimeoutException::builder().build()));
    assert_eq!(stream_code(&timeout), "ModelTimeoutException");
    assert!(recoverable(&timeout));
    let invalid = failed(StreamError::ValidationException(ValidationException::builder().build()));
    assert_eq!(stream_code(&invalid), "ValidationException");
    assert!(!recoverable(&invalid));
    assert!(!recoverable(&failed(StreamError::ThrottlingException(ThrottlingException::builder().build()))));
}

#[test]
fn service_messages_explain_regions_and_retirement() {
    let wrong_region = service_message(&NOVA_2_SONIC, "eu-west-2", "ValidationException", "The provided model identifier is invalid.");
    assert!(wrong_region.contains("eu-west-2: The provided model identifier is invalid."));
    assert!(wrong_region.contains("us-east-1, us-west-2, eu-north-1, ap-northeast-1"));
    assert!(service_message(&NOVA_SONIC, "us-east-1", "ResourceNotFoundException", "").contains("retired"));
    assert!(service_message(&NOVA_2_SONIC, "us-east-1", "ExpiredTokenException", "expired").starts_with("AWS rejected the credentials"));
}

#[test]
fn only_bedrock_sonic_models_match() {
    for id in ["amazon.nova-sonic-v1:0", "amazon.nova-2-sonic-v1:0", "amazon.nova-2-5-sonic"] {
        let model = model(Some("amazon-bedrock"), id).unwrap();
        assert_eq!(model.id, id);
        assert!(model.voices.iter().any(|(voice, _)| *voice == DEFAULT_VOICE));
    }
    assert!(model(Some("amazon-bedrock"), "amazon.nova-2-lite-v1:0").is_none());
    assert!(model(Some("openrouter"), "amazon.nova-2-sonic-v1:0").is_none());
    assert!(model(None, "amazon.nova-2-sonic-v1:0").is_none());
}

#[test]
fn detects_loud_audio() {
    assert!(!loud(&[0; 8]));
    assert!(!loud(&100i16.to_le_bytes()));
    assert!(loud(&(-2000i16).to_le_bytes()));
    assert!(loud(&i16::MIN.to_le_bytes()));
}
