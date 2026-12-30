#![allow(dead_code, unused_variables)]

use std::sync::mpsc::Receiver;

pub const SAMPLE_RATE: u32 = 24_000;
pub const CHANNELS: u16 = 1;
pub const CHUNK_MS: u32 = 100;

#[derive(Debug)]
pub enum AudioEvent {
    Mic(Vec<u8>),
    Error(String),
}

pub struct AudioEngine;

impl AudioEngine {
    pub fn start() -> Result<(Self, Receiver<AudioEvent>), String> {
        Err("voice audio not implemented yet".into())
    }

    pub fn play(&self, pcm: &[u8]) {}

    pub fn clear(&self) {}

    pub fn set_muted(&self, muted: bool) {}

    pub fn stop(&self) {}
}

impl Drop for AudioEngine {
    fn drop(&mut self) {}
}
