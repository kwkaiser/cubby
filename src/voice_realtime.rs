#![allow(dead_code, unused_variables, unused_imports)]

use std::sync::mpsc::{Receiver, Sender};

use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Clone, Debug)]
pub enum RealtimeCommand {
    UpdateInstructions(String),
    AppendAudio(Vec<u8>),
    FunctionOutput { call_id: String, output: String },
    Context(String),
    CreateResponse,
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
    OutputAudio(Vec<u8>),
    FunctionCall { call_id: String, name: String, arguments: String },
    ResponseDone,
}

pub struct RealtimeClient;

impl RealtimeClient {
    pub fn connect(
        api_key: String,
        model: String,
        instructions: String,
        tools: Vec<ToolDef>,
        events: Sender<RealtimeEvent>,
    ) -> Self {
        let _ = events.send(RealtimeEvent::Disconnected("voice realtime not implemented yet".into()));
        Self
    }

    pub fn send(&self, cmd: RealtimeCommand) {}

    pub fn close(&self) {}
}

impl Drop for RealtimeClient {
    fn drop(&mut self) {}
}
