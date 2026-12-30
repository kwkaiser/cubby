use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use super::Model;
use crate::voice_audio::{CHANNELS, SAMPLE_RATE};
use crate::voice_realtime::{RealtimeEvent, ToolDef};

const MAX_TOKENS: u32 = 2048;
const HISTORY_MESSAGES: usize = 40;
const HISTORY_BYTES: usize = 100 * 1024;
const USER_IDLE: Duration = Duration::from_secs(4);
const ASSISTANT_IDLE: Duration = Duration::from_secs(3);
const BLOCK_IDLE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    System,
    User,
    Assistant,
}

impl Role {
    fn wire(self) -> &'static str {
        match self {
            Self::System => "SYSTEM",
            Self::User => "USER",
            Self::Assistant => "ASSISTANT",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub role: Role,
    pub text: String,
}

pub struct Prompt {
    name: String,
    audio: String,
    contents: u64,
}

impl Prompt {
    pub fn new() -> Self {
        let id = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_nanos());
        Self { name: format!("cubby-{id}"), audio: format!("audio-{id}"), contents: 0 }
    }

    pub fn open(&mut self, model: &Model, voice: &str, instructions: &str, tools: &[ToolDef], history: &[Line]) -> Vec<Value> {
        let mut out = vec![session_start(model), self.start(voice, tools)];
        out.extend(self.text(Role::System, instructions, false));
        for line in history {
            out.extend(self.text(line.role, &line.text, false));
        }
        out.push(event("contentStart", json!({
            "promptName": self.name,
            "contentName": self.audio,
            "type": "AUDIO",
            "interactive": true,
            "role": "USER",
            "audioInputConfiguration": {
                "mediaType": "audio/lpcm",
                "sampleRateHertz": SAMPLE_RATE,
                "sampleSizeBits": 16,
                "channelCount": CHANNELS,
                "audioType": "SPEECH",
                "encoding": "base64",
            },
        })));
        out
    }

    fn start(&self, voice: &str, tools: &[ToolDef]) -> Value {
        let mut body = json!({
            "promptName": self.name,
            "textOutputConfiguration": {"mediaType": "text/plain"},
            "audioOutputConfiguration": {
                "mediaType": "audio/lpcm",
                "sampleRateHertz": SAMPLE_RATE,
                "sampleSizeBits": 16,
                "channelCount": CHANNELS,
                "voiceId": voice,
                "encoding": "base64",
                "audioType": "SPEECH",
            },
        });
        if !tools.is_empty() {
            body["toolUseOutputConfiguration"] = json!({"mediaType": "application/json"});
            body["toolConfiguration"] = json!({"tools": tools.iter().map(tool_spec).collect::<Vec<_>>()});
        }
        event("promptStart", body)
    }

    pub fn text(&mut self, role: Role, text: &str, interactive: bool) -> [Value; 3] {
        let content = self.content();
        [
            event("contentStart", json!({
                "promptName": self.name,
                "contentName": content,
                "type": "TEXT",
                "interactive": interactive,
                "role": role.wire(),
                "textInputConfiguration": {"mediaType": "text/plain"},
            })),
            event("textInput", json!({"promptName": self.name, "contentName": content, "content": text})),
            self.end(&content),
        ]
    }

    pub fn audio(&self, pcm: &[u8]) -> Value {
        event("audioInput", json!({"promptName": self.name, "contentName": self.audio, "content": STANDARD.encode(pcm)}))
    }

    pub fn tool_result(&mut self, call_id: &str, output: &str) -> [Value; 3] {
        let content = self.content();
        [
            event("contentStart", json!({
                "promptName": self.name,
                "contentName": content,
                "interactive": false,
                "type": "TOOL",
                "role": "TOOL",
                "toolResultInputConfiguration": {
                    "toolUseId": call_id,
                    "type": "TEXT",
                    "textInputConfiguration": {"mediaType": "text/plain"},
                },
            })),
            event("toolResult", json!({"promptName": self.name, "contentName": content, "content": output})),
            self.end(&content),
        ]
    }

    pub fn close(&self) -> [Value; 3] {
        [
            self.end(&self.audio),
            event("promptEnd", json!({"promptName": self.name})),
            event("sessionEnd", json!({})),
        ]
    }

    fn end(&self, content: &str) -> Value {
        event("contentEnd", json!({"promptName": self.name, "contentName": content}))
    }

    fn content(&mut self) -> String {
        self.contents += 1;
        format!("content-{}", self.contents)
    }
}

fn event(name: &str, body: Value) -> Value {
    json!({"event": {name: body}})
}

fn session_start(model: &Model) -> Value {
    let mut body = json!({"inferenceConfiguration": {"maxTokens": MAX_TOKENS, "topP": 0.9, "temperature": 0.7}});
    if model.text_input {
        body["turnDetectionConfiguration"] = json!({"endpointingSensitivity": "MEDIUM"});
    }
    event("sessionStart", body)
}

fn tool_spec(tool: &ToolDef) -> Value {
    let mut schema = tool.parameters.clone();
    if let Some(schema) = schema.as_object_mut() {
        schema.retain(|key, _| matches!(key.as_str(), "type" | "properties" | "required"));
    }
    json!({"toolSpec": {
        "name": tool.name,
        "description": tool.description,
        "inputSchema": {"json": schema.to_string()},
    }})
}

fn tool_arguments(content: &Value) -> String {
    let mut value = content.clone();
    for _ in 0..2 {
        let Value::String(text) = &value else { break };
        let Ok(inner) = serde_json::from_str(text) else { break };
        value = inner;
    }
    if value.is_object() { value.to_string() } else { "{}".into() }
}

fn interrupted(text: &str) -> bool {
    text.contains("interrupted") && serde_json::from_str::<Value>(text).is_ok_and(|value| value["interrupted"] == true)
}

fn append(text: &mut String, addition: &str) -> String {
    let addition = addition.trim();
    if addition.is_empty() { return String::new(); }
    let delta = if text.is_empty() { addition.to_owned() } else { format!(" {addition}") };
    text.push_str(&delta);
    delta
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Block {
    User,
    Planned,
    Spoken,
    Audio,
    Tool,
}

impl Block {
    fn parse(body: &Value) -> Option<Self> {
        let stage = body["additionalModelFields"].as_str()
            .and_then(|fields| serde_json::from_str::<Value>(fields).ok())
            .and_then(|fields| fields["generationStage"].as_str().map(str::to_owned));
        Some(match (body["type"].as_str()?, body["role"].as_str()?) {
            ("TEXT", "USER") => Self::User,
            ("TEXT", "ASSISTANT") if stage.as_deref() == Some("FINAL") => Self::Spoken,
            ("TEXT", "ASSISTANT") => Self::Planned,
            ("AUDIO", _) => Self::Audio,
            ("TOOL", _) => Self::Tool,
            _ => return None,
        })
    }
}

#[derive(Default)]
struct Reply {
    planned: String,
    spoken: String,
}

pub struct Turns {
    blocks: HashMap<String, Block>,
    user: Option<String>,
    reply: Option<Reply>,
    tools: HashSet<String>,
    injected: Vec<String>,
    history: Vec<Line>,
    touched: Instant,
}

impl Turns {
    pub fn new(now: Instant) -> Self {
        Self {
            blocks: HashMap::new(),
            user: None,
            reply: None,
            tools: HashSet::new(),
            injected: Vec::new(),
            history: Vec::new(),
            touched: now,
        }
    }

    pub fn handle(&mut self, bytes: &[u8], now: Instant) -> Vec<RealtimeEvent> {
        let mut out = Vec::new();
        let Ok(value) = serde_json::from_slice::<Value>(bytes) else { return out };
        let Some((kind, body)) = value["event"].as_object().and_then(|event| event.iter().next()) else { return out };
        let id = body["contentId"].as_str().unwrap_or_default();
        match kind.as_str() {
            "contentStart" => {
                if let Some(block) = Block::parse(body) {
                    self.blocks.insert(id.to_owned(), block);
                }
            }
            "textOutput" => {
                let text = body["content"].as_str().unwrap_or_default();
                if interrupted(text) {
                    self.barge_in(&mut out);
                } else {
                    self.text(self.blocks.get(id).copied(), text, &mut out);
                }
            }
            "audioOutput" => {
                if self.blocks.get(id) == Some(&Block::Audio)
                    && let Some(pcm) = body["content"].as_str().and_then(|content| STANDARD.decode(content).ok())
                {
                    self.begin_reply(&mut out);
                    out.push(RealtimeEvent::OutputAudio(pcm, None));
                }
            }
            "toolUse" => self.tool_use(body, &mut out),
            "contentEnd" => {
                let block = self.blocks.remove(id);
                let last = body["stopReason"] == "END_TURN";
                if body["stopReason"] == "INTERRUPTED" {
                    self.barge_in(&mut out);
                } else if last && (block == Some(Block::Audio) || block == Some(Block::Spoken) && !self.playing()) {
                    self.finish_reply(&mut out);
                }
            }
            "completionEnd" => self.finish(&mut out),
            _ => return out,
        }
        self.touched = now;
        out
    }

    fn text(&mut self, block: Option<Block>, text: &str, out: &mut Vec<RealtimeEvent>) {
        match block {
            Some(Block::User) => {
                if let Some(index) = self.injected.iter().position(|sent| sent.trim() == text.trim()) {
                    self.injected.remove(index);
                    return;
                }
                if text.trim().is_empty() { return; }
                self.begin_user(out);
                let delta = append(self.user.get_or_insert_default(), text);
                out.push(RealtimeEvent::InputTranscriptDelta(delta));
            }
            Some(Block::Planned) if !text.trim().is_empty() => {
                self.begin_reply(out);
                let delta = append(&mut self.reply.get_or_insert_default().planned, text);
                out.push(RealtimeEvent::OutputTranscriptDelta(delta));
            }
            Some(Block::Spoken) => {
                if let Some(reply) = &mut self.reply {
                    append(&mut reply.spoken, text);
                }
            }
            _ => {}
        }
    }

    fn tool_use(&mut self, body: &Value, out: &mut Vec<RealtimeEvent>) {
        let Some(call_id) = body["toolUseId"].as_str() else { return };
        self.finish_user(out);
        if !self.playing() { self.finish_reply(out); }
        self.tools.insert(call_id.to_owned());
        out.push(RealtimeEvent::FunctionCall {
            call_id: call_id.to_owned(),
            name: body["toolName"].as_str().unwrap_or_default().to_owned(),
            arguments: tool_arguments(&body["content"]),
        });
    }

    fn playing(&self) -> bool { self.blocks.values().any(|block| *block == Block::Audio) }

    fn begin_user(&mut self, out: &mut Vec<RealtimeEvent>) {
        if self.user.is_some() { return; }
        self.finish_reply(out);
        self.blocks.retain(|_, block| *block == Block::User);
        self.user = Some(String::new());
        out.push(RealtimeEvent::SpeechStarted);
    }

    fn finish_user(&mut self, out: &mut Vec<RealtimeEvent>) {
        let Some(text) = self.user.take() else { return };
        self.remember(Role::User, &text);
        out.push(RealtimeEvent::SpeechStopped);
        out.push(RealtimeEvent::InputTranscriptDone(text));
    }

    fn begin_reply(&mut self, out: &mut Vec<RealtimeEvent>) {
        self.finish_user(out);
        self.reply.get_or_insert_default();
    }

    fn finish_reply(&mut self, out: &mut Vec<RealtimeEvent>) {
        let Some(reply) = self.reply.take() else { return };
        let text = if reply.planned.is_empty() { reply.spoken } else { reply.planned };
        self.end_reply(text, out);
    }

    fn end_reply(&mut self, text: String, out: &mut Vec<RealtimeEvent>) {
        if !text.is_empty() {
            self.remember(Role::Assistant, &text);
            out.push(RealtimeEvent::OutputTranscriptDone(text));
        }
        out.push(RealtimeEvent::ResponseDone);
    }

    fn barge_in(&mut self, out: &mut Vec<RealtimeEvent>) {
        if let Some(reply) = self.reply.take() {
            self.end_reply(if reply.spoken.is_empty() { reply.planned } else { reply.spoken }, out);
        }
        self.begin_user(out);
    }

    fn finish(&mut self, out: &mut Vec<RealtimeEvent>) {
        self.finish_user(out);
        self.finish_reply(out);
    }

    fn remember(&mut self, role: Role, text: &str) {
        if text.trim().is_empty() { return; }
        match self.history.last_mut() {
            Some(line) if line.role == role => { append(&mut line.text, text); }
            _ => self.history.push(Line { role, text: text.trim().to_owned() }),
        }
        let extra = self.history.len().saturating_sub(HISTORY_MESSAGES);
        self.history.drain(..extra);
    }

    pub fn expire(&mut self, now: Instant) -> Vec<RealtimeEvent> {
        let mut out = Vec::new();
        let quiet = now.saturating_duration_since(self.touched);
        if quiet >= USER_IDLE { self.finish_user(&mut out); }
        let limit = if self.blocks.is_empty() { ASSISTANT_IDLE } else { BLOCK_IDLE };
        if quiet >= limit {
            self.blocks.clear();
            self.finish_reply(&mut out);
        }
        out
    }

    pub fn settled(&self) -> bool { self.user.is_none() && self.reply.is_none() && self.tools.is_empty() }

    pub fn injected(&mut self, text: String) { self.injected.push(text); }

    pub fn take_tool(&mut self, call_id: &str) -> bool { self.tools.remove(call_id) }

    pub fn restart(&mut self) -> Vec<RealtimeEvent> {
        let mut out = Vec::new();
        self.finish(&mut out);
        self.blocks.clear();
        self.tools.clear();
        self.injected.clear();
        out
    }

    pub fn take_unanswered(&mut self) -> Option<String> {
        self.history.pop_if(|line| line.role == Role::User).map(|line| line.text)
    }

    pub fn history(&self) -> &[Line] {
        let mut bytes = 0;
        let kept = self.history.iter().rev().take_while(|line| {
            bytes += line.text.len();
            bytes <= HISTORY_BYTES
        }).count();
        let recent = &self.history[self.history.len() - kept..];
        let first = recent.iter().position(|line| line.role == Role::User).unwrap_or(recent.len());
        &recent[first..]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice_bedrock::{NOVA_SONIC, NOVA_2_SONIC};

    fn lookup() -> ToolDef {
        ToolDef {
            name: "lookup".into(),
            description: "Find a document".into(),
            parameters: json!({"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"], "additionalProperties": false}),
        }
    }

    fn names(events: &[Value]) -> Vec<&str> {
        events.iter().map(|value| value["event"].as_object().unwrap().keys().next().unwrap().as_str()).collect()
    }

    struct Feed {
        turns: Turns,
        now: Instant,
    }

    impl Feed {
        fn new() -> Self {
            let now = Instant::now();
            Self { turns: Turns::new(now), now }
        }

        fn send(&mut self, name: &str, body: Value) -> Vec<RealtimeEvent> {
            self.turns.handle(event(name, body).to_string().as_bytes(), self.now)
        }

        fn start(&mut self, id: &str, kind: &str, role: &str, stage: Option<&str>) -> Vec<RealtimeEvent> {
            let mut body = json!({"contentId": id, "type": kind, "role": role});
            if let Some(stage) = stage {
                body["additionalModelFields"] = json!({"generationStage": stage}).to_string().into();
            }
            self.send("contentStart", body)
        }

        fn end(&mut self, id: &str, kind: &str, reason: &str) -> Vec<RealtimeEvent> {
            self.send("contentEnd", json!({"contentId": id, "type": kind, "stopReason": reason}))
        }

        fn text(&mut self, id: &str, role: &str, stage: &str, text: &str, reason: &str) -> Vec<RealtimeEvent> {
            let mut out = self.start(id, "TEXT", role, Some(stage));
            out.extend(self.send("textOutput", json!({"contentId": id, "content": text})));
            out.extend(self.end(id, "TEXT", reason));
            out
        }

        fn audio(&mut self, id: &str, reason: &str) -> Vec<RealtimeEvent> {
            let mut out = self.start(id, "AUDIO", "ASSISTANT", None);
            out.extend(self.send("audioOutput", json!({"contentId": id, "content": "AP8qgA=="})));
            out.extend(self.end(id, "AUDIO", reason));
            out
        }
    }

    #[test]
    fn opens_a_session_in_the_documented_order() {
        let mut prompt = Prompt::new();
        let history = [
            Line { role: Role::User, text: "hi".into() },
            Line { role: Role::Assistant, text: "hello".into() },
        ];
        let events = prompt.open(&NOVA_2_SONIC, "matthew", "Be brief", &[lookup()], &history);
        assert_eq!(names(&events), [
            "sessionStart", "promptStart",
            "contentStart", "textInput", "contentEnd",
            "contentStart", "textInput", "contentEnd",
            "contentStart", "textInput", "contentEnd",
            "contentStart",
        ]);
        assert_eq!(events[0]["event"]["sessionStart"]["turnDetectionConfiguration"]["endpointingSensitivity"], "MEDIUM");
        let start = &events[1]["event"]["promptStart"];
        assert_eq!(start["audioOutputConfiguration"], json!({
            "mediaType": "audio/lpcm", "sampleRateHertz": 24000, "sampleSizeBits": 16, "channelCount": 1,
            "voiceId": "matthew", "encoding": "base64", "audioType": "SPEECH",
        }));
        let spec = &start["toolConfiguration"]["tools"][0]["toolSpec"];
        assert_eq!(spec["name"], "lookup");
        assert_eq!(
            serde_json::from_str::<Value>(spec["inputSchema"]["json"].as_str().unwrap()).unwrap(),
            json!({"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]})
        );
        let roles: Vec<_> = events.iter().filter_map(|value| value["event"]["contentStart"]["role"].as_str()).collect();
        assert_eq!(roles, ["SYSTEM", "USER", "ASSISTANT", "USER"]);
        let audio = &events[11]["event"]["contentStart"];
        assert_eq!(audio["type"], "AUDIO");
        assert_eq!(audio["interactive"], true);
        assert_eq!(audio["audioInputConfiguration"]["sampleRateHertz"], 24000);
        let prompts: HashSet<_> = events[1..].iter()
            .map(|value| value["event"].as_object().unwrap().values().next().unwrap()["promptName"].as_str().unwrap())
            .collect();
        assert_eq!(prompts.len(), 1);
    }

    #[test]
    fn first_generation_sessions_omit_turn_detection_and_empty_tools() {
        let events = Prompt::new().open(&NOVA_SONIC, "amy", "Be brief", &[], &[]);
        assert!(events[0]["event"]["sessionStart"].get("turnDetectionConfiguration").is_none());
        assert!(events[1]["event"]["promptStart"].get("toolConfiguration").is_none());
    }

    #[test]
    fn encodes_audio_text_tool_results_and_close() {
        let mut prompt = Prompt::new();
        let open = prompt.open(&NOVA_2_SONIC, "tiffany", "", &[], &[]);
        let audio_name = open.last().unwrap()["event"]["contentStart"]["contentName"].clone();
        let audio = prompt.audio(&[0, 255, 42, 128]);
        assert_eq!(audio["event"]["audioInput"]["content"], "AP8qgA==");
        assert_eq!(audio["event"]["audioInput"]["contentName"], audio_name);

        let text = prompt.text(Role::User, "Task done", true);
        assert_eq!(text[0]["event"]["contentStart"]["interactive"], true);
        assert_eq!(text[1]["event"]["textInput"]["content"], "Task done");
        let result = prompt.tool_result("tool-1", r#"{"status":"sent"}"#);
        let start = &result[0]["event"]["contentStart"];
        assert_eq!(start["toolResultInputConfiguration"]["toolUseId"], "tool-1");
        assert_eq!(start["role"], "TOOL");
        assert_eq!(result[1]["event"]["toolResult"]["content"], r#"{"status":"sent"}"#);
        assert_eq!(result[1]["event"]["toolResult"]["contentName"], result[2]["event"]["contentEnd"]["contentName"]);
        assert_ne!(text[0]["event"]["contentStart"]["contentName"], start["contentName"]);

        let close = prompt.close();
        assert_eq!(names(&close), ["contentEnd", "promptEnd", "sessionEnd"]);
        assert_eq!(close[0]["event"]["contentEnd"]["contentName"], audio_name);
    }

    #[test]
    fn translates_a_spoken_turn() {
        let mut feed = Feed::new();
        assert_eq!(feed.send("completionStart", json!({})), []);
        assert_eq!(feed.text("u1", "USER", "FINAL", "check the", "PARTIAL_TURN"), [
            RealtimeEvent::SpeechStarted,
            RealtimeEvent::InputTranscriptDelta("check the".into()),
        ]);
        assert_eq!(feed.text("u2", "USER", "FINAL", "build", "PARTIAL_TURN"), [RealtimeEvent::InputTranscriptDelta(" build".into())]);
        assert_eq!(feed.text("a1", "ASSISTANT", "SPECULATIVE", "Sure.", "PARTIAL_TURN"), [
            RealtimeEvent::SpeechStopped,
            RealtimeEvent::InputTranscriptDone("check the build".into()),
            RealtimeEvent::OutputTranscriptDelta("Sure.".into()),
        ]);
        assert_eq!(feed.audio("s1", "PARTIAL_TURN"), [RealtimeEvent::OutputAudio(vec![0, 255, 42, 128], None)]);
        assert_eq!(feed.text("a2", "ASSISTANT", "SPECULATIVE", "On it.", "PARTIAL_TURN"), [RealtimeEvent::OutputTranscriptDelta(" On it.".into())]);
        assert!(!feed.turns.settled());
        assert_eq!(feed.audio("s2", "END_TURN"), [
            RealtimeEvent::OutputAudio(vec![0, 255, 42, 128], None),
            RealtimeEvent::OutputTranscriptDone("Sure. On it.".into()),
            RealtimeEvent::ResponseDone,
        ]);
        assert_eq!(feed.text("f1", "ASSISTANT", "FINAL", "Sure. On it.", "END_TURN"), []);
        assert!(feed.turns.settled());
        assert_eq!(feed.turns.history(), [
            Line { role: Role::User, text: "check the build".into() },
            Line { role: Role::Assistant, text: "Sure. On it.".into() },
        ]);
    }

    #[test]
    fn barge_in_keeps_only_spoken_text_and_drops_stale_audio() {
        let mut feed = Feed::new();
        feed.text("a1", "ASSISTANT", "SPECULATIVE", "One. Two. Three.", "PARTIAL_TURN");
        feed.start("s1", "AUDIO", "ASSISTANT", None);
        feed.send("audioOutput", json!({"contentId": "s1", "content": "AAA="}));
        feed.text("f1", "ASSISTANT", "FINAL", "One.", "PARTIAL_TURN");
        feed.start("f2", "TEXT", "ASSISTANT", Some("FINAL"));
        assert_eq!(feed.send("textOutput", json!({"contentId": "f2", "content": "{ \"interrupted\" : true }"})), [
            RealtimeEvent::OutputTranscriptDone("One.".into()),
            RealtimeEvent::ResponseDone,
            RealtimeEvent::SpeechStarted,
        ]);
        assert_eq!(feed.end("f2", "TEXT", "INTERRUPTED"), []);
        assert_eq!(feed.send("audioOutput", json!({"contentId": "s1", "content": "AAA="})), []);
        assert_eq!(feed.text("u1", "USER", "FINAL", "stop", "PARTIAL_TURN"), [RealtimeEvent::InputTranscriptDelta("stop".into())]);
    }

    #[test]
    fn interruption_after_the_audio_ended_still_clears_playback() {
        let mut feed = Feed::new();
        feed.text("a1", "ASSISTANT", "SPECULATIVE", "Long answer.", "PARTIAL_TURN");
        assert_eq!(feed.audio("s1", "END_TURN").last(), Some(&RealtimeEvent::ResponseDone));
        assert_eq!(feed.text("f1", "ASSISTANT", "FINAL", "{ \"interrupted\" : true }", "INTERRUPTED"), [RealtimeEvent::SpeechStarted]);
    }

    #[test]
    fn tool_use_closes_the_user_turn_and_decodes_arguments() {
        let mut feed = Feed::new();
        feed.text("u1", "USER", "FINAL", "fix it", "PARTIAL_TURN");
        feed.start("t1", "TOOL", "TOOL", None);
        assert_eq!(feed.send("toolUse", json!({"contentId": "t1", "toolUseId": "call", "toolName": "delegate", "content": "{\"instruction\":\"fix it\"}"})), [
            RealtimeEvent::SpeechStopped,
            RealtimeEvent::InputTranscriptDone("fix it".into()),
            RealtimeEvent::FunctionCall { call_id: "call".into(), name: "delegate".into(), arguments: r#"{"instruction":"fix it"}"#.into() },
        ]);
        assert!(!feed.turns.settled());
        assert!(feed.turns.take_tool("call"));
        assert!(!feed.turns.take_tool("call"));
        assert!(feed.turns.settled());

        assert_eq!(tool_arguments(&json!(r#""{\"a\":1}""#)), r#"{"a":1}"#);
        assert_eq!(tool_arguments(&json!({"a": 1})), r#"{"a":1}"#);
        assert_eq!(tool_arguments(&json!("{")), "{}");
        assert_eq!(tool_arguments(&json!("text")), "{}");
    }

    #[test]
    fn stalled_turns_expire() {
        let mut feed = Feed::new();
        let start = feed.now;
        feed.text("a1", "ASSISTANT", "SPECULATIVE", "Hello.", "PARTIAL_TURN");
        assert_eq!(feed.turns.expire(start + ASSISTANT_IDLE - Duration::from_millis(1)), []);
        assert_eq!(feed.turns.expire(start + ASSISTANT_IDLE), [
            RealtimeEvent::OutputTranscriptDone("Hello.".into()),
            RealtimeEvent::ResponseDone,
        ]);
        feed.text("u1", "USER", "FINAL", "never mind", "PARTIAL_TURN");
        assert_eq!(feed.turns.expire(start + USER_IDLE), [
            RealtimeEvent::SpeechStopped,
            RealtimeEvent::InputTranscriptDone("never mind".into()),
        ]);
    }

    #[test]
    fn injected_text_is_not_reported_as_user_speech() {
        let mut feed = Feed::new();
        feed.turns.injected("[Session update] done".into());
        assert_eq!(feed.text("u1", "USER", "FINAL", "[Session update] done", "PARTIAL_TURN"), []);
        assert_eq!(feed.text("u2", "USER", "FINAL", "thanks", "PARTIAL_TURN").len(), 2);
    }

    #[test]
    fn ignores_malformed_and_unknown_events() {
        let mut feed = Feed::new();
        let now = feed.now;
        assert_eq!(feed.turns.handle(b"not json", now), []);
        assert_eq!(feed.turns.handle(b"{}", now), []);
        assert_eq!(feed.send("usageEvent", json!({"totalTokens": 5})), []);
        assert_eq!(feed.send("audioOutput", json!({"contentId": "missing", "content": "AAA="})), []);
        feed.start("s1", "AUDIO", "ASSISTANT", None);
        assert_eq!(feed.send("audioOutput", json!({"contentId": "s1", "content": "!!"})), []);
    }

    #[test]
    fn restart_history_starts_with_the_user_and_stays_bounded() {
        let mut turns = Turns::new(Instant::now());
        turns.remember(Role::Assistant, "welcome");
        assert_eq!(turns.history(), []);
        for index in 0..HISTORY_MESSAGES {
            turns.remember(if index % 2 == 0 { Role::User } else { Role::Assistant }, &index.to_string());
        }
        assert_eq!(turns.history().len(), HISTORY_MESSAGES);
        assert_eq!(turns.history()[0].role, Role::User);
        turns.remember(Role::User, &"x".repeat(HISTORY_BYTES));
        assert_eq!(turns.history().len(), 1);
        assert_eq!(turns.take_unanswered().map(|text| text.len()), Some(HISTORY_BYTES));
        assert_eq!(turns.take_unanswered(), None);
    }
}
