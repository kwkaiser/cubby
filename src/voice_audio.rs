#![allow(dead_code)]

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use sonora::config::{EchoCanceller, HighPassFilter, NoiseSuppression};
use sonora::{AudioProcessing, Config, StreamConfig};

use crate::voice_cues::{CueSink, VoiceCue};

pub const SAMPLE_RATE: u32 = 24_000;
pub const CHANNELS: u16 = 1;
pub const CHUNK_MS: u32 = 100;
const FRAME: usize = SAMPLE_RATE as usize / 100;
const CHUNK: usize = SAMPLE_RATE as usize * CHUNK_MS as usize / 1000;
const QUEUE_SIZE: usize = 512;

const DUCK_GAIN: f32 = 0.3;
const DUCK_ATTACK: f32 = 0.02;
const DUCK_RELEASE: f32 = 0.2;
const VOICE_FRAMES: u32 = 9;
const STRICT_VOICE_FRAMES: u32 = 16;
const QUIET_FRAMES: u32 = 80;
const WARMUP_FRAMES: u32 = 200;
const VOICE_LEVEL: f32 = -45.0;
const STRICT_VOICE_LEVEL: f32 = -40.0;
const MAX_VOICE_LEVEL: f32 = -30.0;
const RENDER_LEVEL: f32 = -50.0;
const SILENCE_LEVEL: f32 = -90.0;
const NOISE_MARGIN: f32 = 12.0;
const NOISE_RISE: f32 = 0.05;
const NOISE_FLOOR: f32 = -60.0;
const DEVICE_POLL: Duration = Duration::from_millis(500);
const RETRY_STEP: Duration = Duration::from_millis(300);
const RETRY_CAP: Duration = Duration::from_secs(4);
const FIRST_AUDIO: Duration = Duration::from_secs(4);
const STALL: Duration = Duration::from_secs(2);
const HEALTHY: Duration = Duration::from_secs(5);
const FALLBACK_AFTER: u32 = 4;
const AVOID: Duration = Duration::from_secs(30);
const GIVE_UP: Duration = Duration::from_secs(30);
const FIRST_GIVE_UP: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum AudioEvent {
    Mic { pcm: Vec<u8>, voice: bool },
    Warning(String),
    Error(String),
}

pub struct Resampler {
    input_rate: u32,
    output_rate: u32,
    previous: Option<f32>,
    position: u64,
}

impl Resampler {
    pub fn new(input_rate: u32, output_rate: u32) -> Self {
        Self {
            input_rate,
            output_rate,
            previous: None,
            position: 0,
        }
    }

    fn reset(&mut self) {
        self.previous = None;
        self.position = 0;
    }

    pub fn push(&mut self, input: &[f32], output: &mut impl Extend<f32>) {
        if self.input_rate == self.output_rate {
            output.extend(input.iter().copied());
            return;
        }
        for &sample in input {
            if let Some(previous) = self.previous {
                while self.position <= u64::from(self.output_rate) {
                    let fraction = self.position as f32 / self.output_rate as f32;
                    output.extend(std::iter::once(previous + (sample - previous) * fraction));
                    self.position += u64::from(self.input_rate);
                }
                self.position -= u64::from(self.output_rate);
            } else {
                output.extend(std::iter::once(sample));
                self.position = u64::from(self.input_rate);
            }
            self.previous = Some(sample);
        }
    }
}

struct Channel {
    samples: VecDeque<f32>,
    resampler: Resampler,
    pending_byte: Option<u8>,
}

impl Channel {
    fn new(rate: u32) -> Self {
        Self {
            samples: VecDeque::new(),
            resampler: Resampler::new(SAMPLE_RATE, rate),
            pending_byte: None,
        }
    }

    fn push(&mut self, pcm: &[u8]) -> usize {
        let mut input = Vec::with_capacity(pcm.len().div_ceil(2));
        let mut bytes = pcm.iter().copied();
        if let Some(first) = self.pending_byte.take() {
            if let Some(second) = bytes.next() {
                input.push(i16::from_le_bytes([first, second]) as f32 / 32768.0);
            } else {
                self.pending_byte = Some(first);
            }
        }
        while let Some(first) = bytes.next() {
            if let Some(second) = bytes.next() {
                input.push(i16::from_le_bytes([first, second]) as f32 / 32768.0);
            } else {
                self.pending_byte = Some(first);
            }
        }
        self.resampler.push(&input, &mut self.samples);
        input.len()
    }

    fn clear(&mut self) {
        self.samples.clear();
        self.resampler.reset();
        self.pending_byte = None;
    }

    fn set_rate(&mut self, old: u32, new: u32) {
        let queued: Vec<f32> = self.samples.drain(..).collect();
        Resampler::new(old, new).push(&queued, &mut self.samples);
        self.resampler = Resampler::new(SAMPLE_RATE, new);
    }
}

struct Playback {
    speech: Channel,
    cue: Channel,
    rate: u32,
    pushed: u64,
    ducking: bool,
    ducked: bool,
    gain: f32,
}

impl Playback {
    fn new(rate: u32) -> Self {
        Self {
            speech: Channel::new(rate),
            cue: Channel::new(rate),
            rate,
            pushed: 0,
            ducking: false,
            ducked: false,
            gain: 1.0,
        }
    }

    fn set_rate(&mut self, rate: u32) {
        if rate != self.rate {
            self.speech.set_rate(self.rate, rate);
            self.cue.set_rate(self.rate, rate);
            self.rate = rate;
        }
    }

    fn push(&mut self, pcm: &[u8]) -> Range<u64> {
        let start = self.pushed;
        self.pushed += self.speech.push(pcm) as u64;
        start..self.pushed
    }

    fn played(&self) -> u64 {
        let queued = self.speech.samples.len() as u64 * u64::from(SAMPLE_RATE);
        self.pushed.saturating_sub(queued.div_ceil(u64::from(self.rate)))
    }

    fn set_ducking(&mut self, enabled: bool) {
        self.ducking = enabled;
        self.ducked &= enabled;
    }

    fn duck(&mut self, on: bool) {
        self.ducked = on && self.ducking && (self.ducked || self.playing_speech());
    }

    fn push_cue(&mut self, pcm: &[u8]) {
        self.cue.push(pcm);
    }

    fn clear(&mut self) -> u64 {
        let played = self.played();
        self.speech.clear();
        self.ducked = false;
        self.gain = 1.0;
        played
    }

    fn clear_cue(&mut self) {
        self.cue.clear();
    }

    fn clear_all(&mut self) {
        self.speech.clear();
        self.cue.clear();
    }

    fn playing_speech(&self) -> bool {
        !self.speech.samples.is_empty() || self.speech.pending_byte.is_some()
    }

    fn pull(&mut self, output: &mut [f32]) {
        let (target, seconds) = if self.ducked { (DUCK_GAIN, DUCK_ATTACK) } else { (1.0, DUCK_RELEASE) };
        let step = (1.0 - DUCK_GAIN) / (seconds * self.rate as f32);
        for sample in output {
            self.gain += (target - self.gain).clamp(-step, step);
            let speech = self.speech.samples.pop_front().unwrap_or(0.0) * self.gain;
            let cue = self.cue.samples.pop_front().unwrap_or(0.0);
            *sample = (speech + cue).clamp(-1.0, 1.0);
        }
    }
}

#[derive(Clone)]
pub struct CueHandle {
    playback: Arc<Mutex<Playback>>,
    running: Arc<AtomicBool>,
}

impl CueSink for CueHandle {
    fn play(&self, cue: VoiceCue) {
        let mut playback = lock(&self.playback);
        if self.running.load(Ordering::Acquire) {
            playback.push_cue(crate::voice_cues::pcm(cue));
        }
    }

    fn clear(&self) {
        lock(&self.playback).clear_cue();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub struct AudioEngine {
    playback: Arc<Mutex<Playback>>,
    running: Arc<AtomicBool>,
    mute: Arc<AtomicU64>,
    microphone: Arc<Mutex<Option<String>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl AudioEngine {
    pub fn start(microphone: Option<String>) -> Result<(Self, Receiver<AudioEvent>), String> {
        let (events, receiver) = mpsc::channel();
        let (ready, started) = mpsc::sync_channel(1);
        let running = Arc::new(AtomicBool::new(true));
        let mute = Arc::new(AtomicU64::new(0));
        let microphone = Arc::new(Mutex::new(microphone));
        let worker_running = running.clone();
        let worker_mute = mute.clone();
        let worker_microphone = microphone.clone();
        let failure = events.clone();
        let worker = thread::Builder::new()
            .name("voice-audio".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_audio(ready.clone(), events, worker_running.clone(), worker_mute, worker_microphone)
                }));
                worker_running.store(false, Ordering::Release);
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        let _ = ready.send(Err(error));
                    }
                    Err(_) => {
                        let error = "Audio worker stopped unexpectedly".to_string();
                        let _ = ready.try_send(Err(error.clone()));
                        let _ = failure.send(AudioEvent::Error(error));
                    }
                }
            })
            .map_err(|error| format!("Cannot start audio worker: {error}"))?;
        match started.recv() {
            Ok(Ok(playback)) => Ok((
                Self {
                    playback,
                    running,
                    mute,
                    microphone,
                    worker: Mutex::new(Some(worker)),
                },
                receiver,
            )),
            Ok(Err(error)) => {
                let _ = worker.join();
                Err(error)
            }
            Err(_) => {
                let _ = worker.join();
                Err("Audio worker could not start".into())
            }
        }
    }

    #[cfg(test)]
    pub fn stub() -> Self {
        Self {
            playback: Arc::new(Mutex::new(Playback::new(SAMPLE_RATE))),
            running: Arc::new(AtomicBool::new(true)),
            mute: Arc::new(AtomicU64::new(0)),
            microphone: Arc::new(Mutex::new(None)),
            worker: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub fn pull(&self, samples: usize) -> Vec<f32> {
        let mut output = vec![0.0; samples];
        lock(&self.playback).pull(&mut output);
        output
    }

    pub fn play(&self, pcm: &[u8]) -> Range<u64> {
        let mut playback = lock(&self.playback);
        let pcm = if self.running.load(Ordering::Acquire) { pcm } else { &[] };
        playback.push(pcm)
    }

    pub fn clear(&self) -> u64 {
        lock(&self.playback).clear()
    }

    pub fn set_ducking(&self, enabled: bool) {
        lock(&self.playback).set_ducking(enabled);
    }

    pub fn playing_speech(&self) -> bool {
        lock(&self.playback).playing_speech()
    }

    pub fn cue_sink(&self) -> CueHandle {
        CueHandle {
            playback: self.playback.clone(),
            running: self.running.clone(),
        }
    }

    pub fn set_microphone(&self, microphone: Option<String>) {
        *lock(&self.microphone) = microphone;
    }

    #[cfg(test)]
    pub fn microphone(&self) -> Option<String> {
        lock(&self.microphone).clone()
    }

    pub fn set_muted(&self, muted: bool) {
        let mut state = self.mute.load(Ordering::Acquire);
        loop {
            if (state & 1 != 0) == muted {
                return;
            }
            let next = (state.wrapping_add(2) & !1) | u64::from(muted);
            match self
                .mute
                .compare_exchange_weak(state, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return,
                Err(actual) => state = actual,
            }
        }
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::Release);
        lock(&self.playback).clear_all();
        if let Some(worker) = lock(&self.worker).take() {
            let _ = worker.join();
        }
    }

    pub fn stop_after(self, delay: Duration) {
        let _ = thread::Builder::new().name("voice-audio-stop".into()).spawn(move || {
            thread::sleep(delay);
            self.stop();
        });
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct MicCapture {
    open: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl MicCapture {
    pub fn start(running: Arc<AtomicBool>, events: mpsc::Sender<AudioEvent>, microphone: Option<String>) -> Result<Self, String> {
        let (ready, started) = mpsc::sync_channel(1);
        let open = Arc::new(AtomicBool::new(true));
        let worker_open = open.clone();
        let worker = thread::Builder::new()
            .name("voice-wake-mic".into())
            .spawn(move || {
                if let Err(error) = run_capture(&ready, events, &running, &worker_open, microphone.as_deref()) {
                    let _ = ready.try_send(Err(error));
                }
            })
            .map_err(|error| format!("Cannot start microphone worker: {error}"))?;
        let capture = Self { open, worker: Some(worker) };
        match started.recv() {
            Ok(Ok(())) => Ok(capture),
            Ok(Err(error)) => Err(error),
            Err(_) => Err("Microphone worker could not start".into()),
        }
    }
}

impl Drop for MicCapture {
    fn drop(&mut self) {
        self.open.store(false, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputDevice {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputDevices {
    pub devices: Vec<InputDevice>,
    pub default_id: Option<String>,
}

fn device_key(device: &cpal::Device) -> String {
    device.id().map(|id| id.to_string()).unwrap_or_else(|_| device.to_string())
}

fn device_name(device: &cpal::Device) -> String {
    device.description().map(|description| description.name().to_owned()).unwrap_or_else(|_| device_key(device))
}

pub fn input_devices() -> InputDevices {
    let host = cpal::default_host();
    let default_id = host.default_input_device().map(|device| device_key(&device));
    let mut devices = Vec::new();
    if let Ok(list) = host.input_devices() {
        for device in list {
            let id = device_key(&device);
            if devices.iter().any(|device: &InputDevice| device.id == id) {
                continue;
            }
            let name = device_name(&device);
            devices.push(InputDevice { id, name });
        }
    }
    devices.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });
    InputDevices { devices, default_id }
}

fn find_input(host: &cpal::Host, id: &str) -> Option<cpal::Device> {
    host.input_devices().ok()?.find(|device| device_key(device) == id)
}

fn selected_input(host: &cpal::Host, microphone: Option<&str>) -> Option<cpal::Device> {
    microphone.filter(|id| !id.is_empty()).and_then(|id| find_input(host, id))
}

fn desired_input_key(host: &cpal::Host, microphone: Option<&str>) -> Option<String> {
    selected_input(host, microphone)
        .or_else(|| host.default_input_device())
        .map(|device| device_key(&device))
}

fn open_input_device(
    host: &cpal::Host,
    microphone: Option<&str>,
) -> Result<(cpal::Device, String, cpal::SupportedStreamConfig), String> {
    let device = selected_input(host, microphone)
        .or_else(|| host.default_input_device())
        .ok_or("No microphone was found")?;
    let key = device_key(&device);
    let config = device
        .default_input_config()
        .map_err(|error| format!("Cannot configure microphone: {error}"))?;
    Ok((device, key, config))
}

fn input_device_changed(current: &str, next: Option<&str>) -> bool {
    next != Some(current)
}

#[derive(Default)]
struct Health {
    beats: AtomicU64,
    broken: AtomicBool,
}

struct Live {
    _stream: cpal::Stream,
    health: Arc<Health>,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Keep,
    Close,
    Open,
}

struct Current {
    key: String,
    since: Instant,
    beats: u64,
    beat_at: Instant,
}

struct Supervisor {
    current: Option<Current>,
    attempts: u32,
    retry_at: Instant,
    failing: Option<Instant>,
    avoid: Option<(String, Instant)>,
    reason: String,
}

fn backoff(attempts: u32) -> Duration {
    RETRY_STEP.saturating_mul(1 << attempts.saturating_sub(1).min(8)).min(RETRY_CAP)
}

impl Supervisor {
    fn new(now: Instant) -> Self {
        Self {
            current: None,
            attempts: 0,
            retry_at: now,
            failing: None,
            avoid: None,
            reason: String::new(),
        }
    }

    fn pick<'a>(&mut self, now: Instant, selected: Option<&'a str>, present: bool) -> Option<&'a str> {
        let id = selected.filter(|_| present);
        if self.avoid.as_ref().is_some_and(|(avoided, until)| id != Some(avoided.as_str()) || now >= *until) {
            self.avoid = None;
        }
        id.filter(|_| self.avoid.is_none())
    }

    fn check(&mut self, now: Instant, desired: Option<&str>, beats: u64, broken: bool, selected: Option<&str>) -> Action {
        let due = now >= self.retry_at;
        let Some(current) = &mut self.current else {
            return if due { Action::Open } else { Action::Keep };
        };
        if beats != current.beats {
            current.beats = beats;
            current.beat_at = now;
        }
        let patience = if current.beats == 0 { FIRST_AUDIO } else { STALL };
        let stalled = now.duration_since(current.beat_at) >= patience;
        if broken || stalled {
            let key = current.key.clone();
            if current.beats > 0 && current.beat_at.duration_since(current.since) >= HEALTHY {
                self.attempts = 0;
                self.failing = None;
            }
            self.current = None;
            let reason = if broken { "The audio stream was interrupted" } else { "The audio stream stopped" };
            self.missed(now, Some(&key), selected, reason.into());
            return Action::Close;
        }
        if input_device_changed(&current.key, desired) {
            return if due { Action::Open } else { Action::Keep };
        }
        if current.beats > 0 && now.duration_since(current.since) >= HEALTHY {
            self.attempts = 0;
            self.failing = None;
        }
        Action::Keep
    }

    fn opened(&mut self, now: Instant, key: String) {
        self.current = Some(Current { key, since: now, beats: 0, beat_at: now });
        self.retry_at = now + backoff(self.attempts);
        self.reason.clear();
    }

    fn missed(&mut self, now: Instant, key: Option<&str>, selected: Option<&str>, reason: String) {
        self.attempts += 1;
        self.failing.get_or_insert(now);
        self.reason = reason;
        if self.attempts >= FALLBACK_AFTER && key.is_some() && key == selected {
            self.avoid = key.map(|key| (key.to_owned(), now + AVOID));
            self.attempts = 0;
        }
        self.retry_at = now + backoff(self.attempts);
    }

    fn expired(&self, now: Instant, limit: Duration) -> bool {
        self.current.is_none() && self.failing.is_some_and(|since| now.duration_since(since) >= limit)
    }
}

fn health_of(live: &Option<Live>) -> (u64, bool) {
    live.as_ref().map_or((0, false), |live| {
        (live.health.beats.load(Ordering::Acquire), live.health.broken.load(Ordering::Acquire))
    })
}

fn supervise_input(
    host: &cpal::Host,
    microphone: Option<&str>,
    supervisor: &mut Supervisor,
    live: &mut Option<Live>,
    events: &mpsc::Sender<AudioEvent>,
    limit: Duration,
    build: impl FnOnce(&cpal::Device, &cpal::SupportedStreamConfig, Arc<Health>) -> Result<cpal::Stream, String>,
) -> Result<Option<u32>, String> {
    let now = Instant::now();
    let selected = microphone.filter(|id| !id.is_empty());
    let present = selected.is_some_and(|id| find_input(host, id).is_some());
    let wanted = supervisor.pick(now, selected, present);
    let desired = desired_input_key(host, wanted);
    let (beats, broken) = health_of(live);
    match supervisor.check(now, desired.as_deref(), beats, broken, selected) {
        Action::Keep => {}
        Action::Close => {
            *live = None;
            let _ = events.send(AudioEvent::Warning(format!("{}; reopening the microphone", supervisor.reason)));
        }
        Action::Open => {
            let health = Arc::new(Health::default());
            let opened = open_input_device(host, wanted).and_then(|(device, key, config)| {
                let stream = build(&device, &config, health.clone())?;
                stream
                    .play()
                    .map_err(|error| format!("Cannot start microphone: {error}"))?;
                Ok((stream, key, config.sample_rate()))
            });
            match opened {
                Ok((stream, key, rate)) => {
                    supervisor.opened(Instant::now(), key);
                    *live = Some(Live { _stream: stream, health });
                    return Ok(Some(rate));
                }
                Err(error) => {
                    if supervisor.reason != error {
                        let _ = events.send(AudioEvent::Warning(error.clone()));
                    }
                    supervisor.missed(Instant::now(), desired.as_deref(), selected, error);
                }
            }
        }
    }
    if supervisor.expired(Instant::now(), limit) {
        return Err(format!("Microphone unavailable: {}", supervisor.reason));
    }
    Ok(None)
}

fn run_capture(
    ready: &SyncSender<Result<(), String>>,
    events: mpsc::Sender<AudioEvent>,
    running: &AtomicBool,
    open: &AtomicBool,
    microphone: Option<&str>,
) -> Result<(), String> {
    let host = cpal::default_host();
    let mut announced = false;
    let mut supervisor = Supervisor::new(Instant::now());
    let mut live = None;
    let mut capture: Option<(Receiver<MicSamples>, Resampler)> = None;
    let mut samples = Vec::with_capacity(CHUNK * 2);
    let mut checked: Option<Instant> = None;
    while running.load(Ordering::Acquire) && open.load(Ordering::Acquire) {
        if checked.is_none_or(|checked| checked.elapsed() >= DEVICE_POLL) {
            checked = Some(Instant::now());
            let mut next = None;
            let limit = if announced { GIVE_UP } else { FIRST_GIVE_UP };
            let opened = supervise_input(&host, microphone, &mut supervisor, &mut live, &events, limit, |device, config, health| {
                let (tx, rx) = mpsc::sync_channel(QUEUE_SIZE);
                next = Some(rx);
                open_input(device, config, tx, Arc::new(AtomicU64::new(0)), Arc::default(), health, events.clone())
            });
            match opened {
                Ok(Some(rate)) => {
                    capture = next.map(|rx| (rx, Resampler::new(rate, SAMPLE_RATE)));
                    samples.clear();
                    if !announced {
                        if ready.send(Ok(())).is_err() {
                            return Ok(());
                        }
                        announced = true;
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    if announced {
                        let _ = events.send(AudioEvent::Error(error.clone()));
                    }
                    return Err(error);
                }
            }
            if live.is_none() {
                capture = None;
                samples.clear();
            }
        }
        let Some((rx, rate)) = &mut capture else {
            thread::sleep(Duration::from_millis(50));
            continue;
        };
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(captured) => rate.push(&captured.samples, &mut samples),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => capture = None,
        }
        if samples.len() >= CHUNK {
            let pcm = samples.drain(..).flat_map(pcm_sample).collect();
            if events.send(AudioEvent::Mic { pcm, voice: false }).is_err() {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn pcm_sample(sample: f32) -> [u8; 2] {
    let sample = (sample.clamp(-1.0, 1.0) * 32768.0).clamp(-32768.0, 32767.0) as i16;
    sample.to_le_bytes()
}

struct MicSamples {
    samples: Vec<f32>,
    mute: u64,
}

fn send_samples<T>(
    sender: &SyncSender<T>,
    samples: T,
    overflow: &AtomicBool,
    events: &mpsc::Sender<AudioEvent>,
    what: &str,
) {
    match sender.try_send(samples) {
        Ok(()) => overflow.store(false, Ordering::Relaxed),
        Err(TrySendError::Full(_)) => {
            if !overflow.swap(true, Ordering::Relaxed) {
                let _ = events.send(AudioEvent::Warning(format!(
                    "{what} audio processing fell behind; samples were dropped"
                )));
            }
        }
        Err(TrySendError::Disconnected(_)) => {}
    }
}

fn note_reroute(error: &cpal::Error, rerouted: &AtomicBool) {
    if error.kind() == cpal::ErrorKind::DeviceChanged {
        rerouted.store(true, Ordering::Release);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum StreamFault {
    Notice,
    Rebuild,
    Fatal,
}

fn classify(kind: cpal::ErrorKind) -> StreamFault {
    use cpal::ErrorKind::*;
    match kind {
        Xrun | DeviceChanged | RealtimeDenied => StreamFault::Notice,
        StreamInvalidated | DeviceNotAvailable | DeviceBusy | BackendError => StreamFault::Rebuild,
        _ => StreamFault::Fatal,
    }
}

fn emit_stream_error(
    events: &mpsc::Sender<AudioEvent>,
    what: &str,
    error: cpal::Error,
    warned: &AtomicBool,
    broken: &AtomicBool,
) {
    let fault = classify(error.kind());
    if fault == StreamFault::Rebuild {
        broken.store(true, Ordering::Release);
    }
    if fault == StreamFault::Fatal {
        warned.store(true, Ordering::Relaxed);
        let _ = events.send(AudioEvent::Error(format!("{what} error: {error}")));
    } else if !warned.swap(true, Ordering::Relaxed) {
        let _ = events.send(AudioEvent::Warning(format!("{what} error: {error}")));
    }
}

fn run_audio(
    ready: SyncSender<Result<Arc<Mutex<Playback>>, String>>,
    events: mpsc::Sender<AudioEvent>,
    running: Arc<AtomicBool>,
    mute: Arc<AtomicU64>,
    microphone: Arc<Mutex<Option<String>>>,
) -> Result<(), String> {
    let host = cpal::default_host();
    let output_config = host
        .default_output_device()
        .ok_or("No output audio device was found")?
        .default_output_config()
        .map_err(|error| format!("Cannot configure output audio: {error}"))?;
    let playback = Arc::new(Mutex::new(Playback::new(output_config.sample_rate())));
    let rerouted = Arc::new(AtomicBool::new(false));
    let (mic_tx, mic_rx) = mpsc::sync_channel(QUEUE_SIZE);
    let (render_tx, render_rx) = mpsc::sync_channel(QUEUE_SIZE);
    let mut processor = Processor::new(SAMPLE_RATE, output_config.sample_rate(), events.clone());
    processor.playback = Some(playback.clone());
    processor.rerouted = rerouted.clone();
    let mut output = None;
    let mut input = None;
    let mut output_supervisor = Supervisor::new(Instant::now());
    let mut input_supervisor = Supervisor::new(Instant::now());
    let mut checked: Option<Instant> = None;
    let mut ready = Some(ready);
    while processor.pump(&mic_rx, &render_rx, &mute, &running) {
        if checked.is_some_and(|checked| checked.elapsed() < DEVICE_POLL) {
            thread::sleep(Duration::from_millis(1));
            continue;
        }
        checked = Some(Instant::now());
        let opened_output = supervise_output(&host, &mut output_supervisor, &mut output, &events, |device, config, health| {
            lock(&playback).set_rate(config.sample_rate());
            open_output(device, config, playback.clone(), render_tx.clone(), rerouted.clone(), health, events.clone())
        });
        let opened_output = match opened_output {
            Ok(rate) => rate,
            Err(error) => {
                let _ = events.send(AudioEvent::Error(error));
                break;
            }
        };
        if let Some(rate) = opened_output {
            while render_rx.try_recv().is_ok() {}
            processor.set_render_rate(rate);
        }
        let selected = lock(&microphone).clone();
        let opened_input = supervise_input(&host, selected.as_deref(), &mut input_supervisor, &mut input, &events, GIVE_UP, |device, config, health| {
            open_input(device, config, mic_tx.clone(), mute.clone(), rerouted.clone(), health, events.clone())
        });
        match opened_input {
            Ok(Some(rate)) => {
                processor.set_mic_rate(rate);
                while mic_rx.try_recv().is_ok() {}
                while render_rx.try_recv().is_ok() {}
            }
            Ok(None) => {}
            Err(error) => {
                let _ = events.send(AudioEvent::Error(error));
                break;
            }
        }
        if let Some(ready) = ready.take()
            && ready.send(Ok(playback.clone())).is_err()
        {
            break;
        }
    }
    drop(input);
    drop(output);
    Ok(())
}

fn supervise_output(
    host: &cpal::Host,
    supervisor: &mut Supervisor,
    live: &mut Option<Live>,
    events: &mpsc::Sender<AudioEvent>,
    build: impl FnOnce(&cpal::Device, &cpal::SupportedStreamConfig, Arc<Health>) -> Result<cpal::Stream, String>,
) -> Result<Option<u32>, String> {
    const DEFAULT: &str = "default";
    let (beats, broken) = health_of(live);
    match supervisor.check(Instant::now(), Some(DEFAULT), beats, broken, None) {
        Action::Keep => {}
        Action::Close => {
            *live = None;
            let _ = events.send(AudioEvent::Warning(format!("{}; reopening the output", supervisor.reason)));
        }
        Action::Open => {
            let health = Arc::new(Health::default());
            let opened = host
                .default_output_device()
                .ok_or_else(|| "No output audio device was found".to_string())
                .and_then(|device| {
                    let config = device
                        .default_output_config()
                        .map_err(|error| format!("Cannot configure output audio: {error}"))?;
                    let stream = build(&device, &config, health.clone())?;
                    stream
                        .play()
                        .map_err(|error| format!("Cannot start output audio: {error}"))?;
                    Ok((stream, config.sample_rate()))
                });
            match opened {
                Ok((stream, rate)) => {
                    supervisor.opened(Instant::now(), DEFAULT.into());
                    *live = Some(Live { _stream: stream, health });
                    return Ok(Some(rate));
                }
                Err(error) => {
                    if supervisor.reason != error {
                        let _ = events.send(AudioEvent::Warning(error.clone()));
                    }
                    supervisor.missed(Instant::now(), None, None, error);
                }
            }
        }
    }
    if supervisor.expired(Instant::now(), GIVE_UP) {
        return Err(format!("Output audio unavailable: {}", supervisor.reason));
    }
    Ok(None)
}

fn open_input(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    tx: SyncSender<MicSamples>,
    mute: Arc<AtomicU64>,
    rerouted: Arc<AtomicBool>,
    health: Arc<Health>,
    events: mpsc::Sender<AudioEvent>,
) -> Result<cpal::Stream, String> {
    macro_rules! build {
        ($ty:ty) => {
            input_stream::<$ty>(device, config.config(), tx, mute, rerouted, health, events)
        };
    }
    match config.sample_format() {
        SampleFormat::I8 => build!(i8),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I24 => build!(cpal::I24),
        SampleFormat::I32 => build!(i32),
        SampleFormat::I64 => build!(i64),
        SampleFormat::U8 => build!(u8),
        SampleFormat::U16 => build!(u16),
        SampleFormat::U24 => build!(cpal::U24),
        SampleFormat::U32 => build!(u32),
        SampleFormat::U64 => build!(u64),
        SampleFormat::F32 => build!(f32),
        SampleFormat::F64 => build!(f64),
        format => Err(format!("Unsupported microphone sample format: {format}")),
    }
}

fn input_stream<T: SizedSample>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    tx: SyncSender<MicSamples>,
    mute: Arc<AtomicU64>,
    rerouted: Arc<AtomicBool>,
    health: Arc<Health>,
    events: mpsc::Sender<AudioEvent>,
) -> Result<cpal::Stream, String>
where
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels).max(1);
    let errors = events.clone();
    let overflow = AtomicBool::new(false);
    let warned = Arc::new(AtomicBool::new(false));
    let data_warned = warned.clone();
    let error_warned = warned.clone();
    let error_health = health.clone();
    device
        .build_input_stream(
            config,
            move |input: &[T], _| {
                let state = mute.load(Ordering::Acquire);
                let samples = input
                    .chunks(channels)
                    .map(|frame| {
                        frame
                            .iter()
                            .map(|sample| f32::from_sample(*sample))
                            .sum::<f32>()
                            / frame.len() as f32
                    })
                    .collect();
                send_samples(
                    &tx,
                    MicSamples {
                        samples,
                        mute: state,
                    },
                    &overflow,
                    &events,
                    "Microphone",
                );
                data_warned.store(false, Ordering::Relaxed);
                health.beats.fetch_add(1, Ordering::Release);
            },
            move |error| {
                note_reroute(&error, &rerouted);
                emit_stream_error(&errors, "Microphone", error, &error_warned, &error_health.broken);
            },
            Some(Duration::from_secs(5)),
        )
        .map_err(|error| format!("Cannot open microphone: {error}"))
}

fn open_output(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    playback: Arc<Mutex<Playback>>,
    tx: SyncSender<Vec<f32>>,
    rerouted: Arc<AtomicBool>,
    health: Arc<Health>,
    events: mpsc::Sender<AudioEvent>,
) -> Result<cpal::Stream, String> {
    macro_rules! build {
        ($ty:ty) => {
            output_stream::<$ty>(device, config.config(), playback, tx, rerouted, health, events)
        };
    }
    match config.sample_format() {
        SampleFormat::I8 => build!(i8),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I24 => build!(cpal::I24),
        SampleFormat::I32 => build!(i32),
        SampleFormat::I64 => build!(i64),
        SampleFormat::U8 => build!(u8),
        SampleFormat::U16 => build!(u16),
        SampleFormat::U24 => build!(cpal::U24),
        SampleFormat::U32 => build!(u32),
        SampleFormat::U64 => build!(u64),
        SampleFormat::F32 => build!(f32),
        SampleFormat::F64 => build!(f64),
        format => Err(format!("Unsupported output sample format: {format}")),
    }
}

fn output_stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    playback: Arc<Mutex<Playback>>,
    tx: SyncSender<Vec<f32>>,
    rerouted: Arc<AtomicBool>,
    health: Arc<Health>,
    events: mpsc::Sender<AudioEvent>,
) -> Result<cpal::Stream, String> {
    let channels = usize::from(config.channels).max(1);
    let errors = events.clone();
    let overflow = AtomicBool::new(false);
    let warned = Arc::new(AtomicBool::new(false));
    let data_warned = warned.clone();
    let error_warned = warned.clone();
    let error_health = health.clone();
    device
        .build_output_stream(
            config,
            move |output: &mut [T], _| {
                let mut mono = vec![0.0; output.len().div_ceil(channels)];
                lock(&playback).pull(&mut mono);
                for (frame, sample) in output.chunks_mut(channels).zip(&mono) {
                    frame.fill(T::from_sample(*sample));
                }
                send_samples(&tx, mono, &overflow, &events, "Output");
                data_warned.store(false, Ordering::Relaxed);
                health.beats.fetch_add(1, Ordering::Release);
            },
            move |error| {
                note_reroute(&error, &rerouted);
                emit_stream_error(&errors, "Output", error, &error_warned, &error_health.broken);
            },
            Some(Duration::from_secs(5)),
        )
        .map_err(|error| format!("Cannot open output audio: {error}"))
}

fn decibels(samples: &[f32]) -> f32 {
    let power = samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len().max(1) as f32;
    (10.0 * power.log10()).max(SILENCE_LEVEL)
}

struct VoiceDetector {
    floor: f32,
    run: u32,
    quiet: u32,
    speaking: bool,
    voice: bool,
}

impl Default for VoiceDetector {
    fn default() -> Self {
        Self { floor: NOISE_FLOOR, run: 0, quiet: 0, speaking: false, voice: false }
    }
}

impl VoiceDetector {
    fn push(&mut self, frame: &[f32], strict: bool) {
        let (needed, least) = if strict {
            (STRICT_VOICE_FRAMES, STRICT_VOICE_LEVEL)
        } else {
            (VOICE_FRAMES, VOICE_LEVEL)
        };
        let level = decibels(frame);
        self.floor = level.max(NOISE_FLOOR).min(self.floor + NOISE_RISE);
        let threshold = (self.floor + NOISE_MARGIN).clamp(least, MAX_VOICE_LEVEL);
        self.run = if level > threshold { (self.run + 1).min(needed) } else { self.run.saturating_sub(1) };
        self.speaking = self.run >= needed * 2 / 3;
        self.voice = self.run >= needed || self.voice && self.run > 0;
        self.quiet = if self.speaking { 0 } else { self.quiet.saturating_add(1) };
    }

    fn settled(&self) -> bool {
        self.quiet >= QUIET_FRAMES
    }
}

struct Processor {
    aec: Option<AudioProcessing>,
    events: mpsc::Sender<AudioEvent>,
    mic_rate: Resampler,
    render_rate: Resampler,
    mic: VecDeque<f32>,
    render: VecDeque<f32>,
    chunk: Vec<u8>,
    voice: bool,
    mute: u64,
    detector: VoiceDetector,
    warmup: u32,
    playback: Option<Arc<Mutex<Playback>>>,
    rerouted: Arc<AtomicBool>,
}

impl Processor {
    fn new(mic_rate: u32, render_rate: u32, events: mpsc::Sender<AudioEvent>) -> Self {
        let aec = std::panic::catch_unwind(|| {
            let config = Config {
                echo_canceller: Some(EchoCanceller::default()),
                noise_suppression: Some(NoiseSuppression::default()),
                high_pass_filter: Some(HighPassFilter::default()),
                ..Default::default()
            };
            let stream = StreamConfig::new(SAMPLE_RATE, CHANNELS);
            let mut processor = AudioProcessing::builder()
                .config(config)
                .capture_config(stream)
                .render_config(stream)
                .build();
            let _ = processor.set_stream_delay_ms(0);
            processor
        })
        .ok();
        if aec.is_none() {
            let _ = events.send(AudioEvent::Warning(
                "Audio processing unavailable; using unprocessed microphone audio".into(),
            ));
        }
        Self {
            aec,
            events,
            mic_rate: Resampler::new(mic_rate, SAMPLE_RATE),
            render_rate: Resampler::new(render_rate, SAMPLE_RATE),
            mic: VecDeque::new(),
            render: VecDeque::new(),
            chunk: Vec::with_capacity(CHUNK * 2),
            voice: false,
            mute: 0,
            detector: VoiceDetector::default(),
            warmup: WARMUP_FRAMES,
            playback: None,
            rerouted: Arc::default(),
        }
    }

    fn duck(&self, on: bool) {
        if let Some(playback) = &self.playback {
            lock(playback).duck(on);
        }
    }

    fn reset_voice(&mut self) {
        self.detector = VoiceDetector::default();
        self.voice = false;
        self.duck(false);
    }

    fn set_mic_rate(&mut self, rate: u32) {
        self.mic_rate = Resampler::new(rate, SAMPLE_RATE);
        self.mic.clear();
        self.chunk.clear();
        self.reset_voice();
        self.warmup = WARMUP_FRAMES;
    }

    fn set_render_rate(&mut self, rate: u32) {
        self.render_rate = Resampler::new(rate, SAMPLE_RATE);
        self.render.clear();
        self.warmup = WARMUP_FRAMES;
    }

    fn detect(&mut self, frame: &[f32]) {
        let settled = self.detector.settled();
        self.detector.push(frame, self.warmup > 0);
        self.voice |= self.detector.voice;
        if self.detector.speaking {
            self.duck(true);
        } else if self.detector.settled() && !settled {
            self.duck(false);
        }
    }

    fn pump(
        &mut self,
        mic_rx: &Receiver<MicSamples>,
        render_rx: &Receiver<Vec<f32>>,
        mute: &AtomicU64,
        running: &AtomicBool,
    ) -> bool {
        let mut idle = false;
        while !idle {
            idle = true;
            match render_rx.try_recv() {
                Ok(samples) => {
                    self.render(&samples);
                    idle = false;
                }
                Err(TryRecvError::Disconnected) => return false,
                Err(TryRecvError::Empty) => {}
            }
            match mic_rx.try_recv() {
                Ok(captured) => {
                    self.capture(captured, mute);
                    idle = false;
                }
                Err(TryRecvError::Disconnected) => return false,
                Err(TryRecvError::Empty) => {}
            }
            if !running.load(Ordering::Acquire) {
                return false;
            }
        }
        true
    }

    fn render(&mut self, samples: &[f32]) {
        if self.rerouted.swap(false, Ordering::AcqRel) {
            self.warmup = WARMUP_FRAMES;
        }
        self.render_rate.push(samples, &mut self.render);
        while self.render.len() >= FRAME {
            let mut frame = [0.0; FRAME];
            for sample in &mut frame {
                *sample = self.render.pop_front().unwrap_or(0.0);
            }
            if decibels(&frame) > RENDER_LEVEL {
                self.warmup = self.warmup.saturating_sub(1);
            }
            let mut out = [0.0; FRAME];
            if let Some(aec) = &mut self.aec {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    aec.process_render_f32(&[&frame], &mut [&mut out])
                }));
                if !matches!(result, Ok(Ok(()))) {
                    let _ = self.events.send(AudioEvent::Warning(format!(
                        "Echo cancellation unavailable: {result:?}"
                    )));
                    self.aec = None;
                    self.reset_voice();
                }
            }
        }
    }

    fn capture(&mut self, captured: MicSamples, mute: &AtomicU64) {
        let state = mute.load(Ordering::Acquire);
        if self.mute != state {
            self.mic.clear();
            self.mic_rate.reset();
            self.chunk.clear();
            self.reset_voice();
            self.mute = state;
        }
        if captured.mute != state {
            return;
        }
        self.mic_rate.push(&captured.samples, &mut self.mic);
        while self.mic.len() >= FRAME {
            let mut frame = [0.0; FRAME];
            for sample in &mut frame {
                *sample = self.mic.pop_front().unwrap_or(0.0);
            }
            let mut out = frame;
            if let Some(aec) = &mut self.aec {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    aec.process_capture_f32(&[&frame], &mut [&mut out])
                }));
                if !matches!(result, Ok(Ok(()))) {
                    let _ = self.events.send(AudioEvent::Warning(format!(
                        "Microphone processing unavailable: {result:?}"
                    )));
                    self.aec = None;
                    self.reset_voice();
                    out = frame;
                }
            }
            if state & 1 != 0 || mute.load(Ordering::Acquire) != state {
                continue;
            }
            if self.aec.is_some() {
                self.detect(&out);
            }
            for sample in out {
                self.chunk.extend_from_slice(&pcm_sample(sample));
            }
            if self.chunk.len() == CHUNK * 2 {
                let chunk = std::mem::replace(&mut self.chunk, Vec::with_capacity(CHUNK * 2));
                let voice = std::mem::take(&mut self.voice);
                let _ = self.events.send(AudioEvent::Mic { pcm: chunk, voice });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice_cues::CONNECTED_SECONDS;

    #[test]
    fn resampler_upsamples_across_boundaries() {
        let mut rate = Resampler::new(24_000, 48_000);
        let mut output = Vec::new();
        rate.push(&[0.0, 1.0], &mut output);
        rate.push(&[0.0], &mut output);
        assert_eq!(output, [0.0, 0.5, 1.0, 0.5, 0.0]);
    }

    #[test]
    fn resampler_emits_a_single_sample_immediately() {
        let mut rate = Resampler::new(24_000, 48_000);
        let mut output = Vec::new();
        rate.push(&[0.5], &mut output);
        assert_eq!(output, [0.5]);
    }

    #[test]
    fn resampler_downsamples_and_preserves_phase() {
        let mut rate = Resampler::new(48_000, 24_000);
        let mut output = Vec::new();
        for input in [[0.0, 1.0, 2.0], [3.0, 4.0, 5.0]] {
            rate.push(&input, &mut output);
        }
        assert_eq!(output, [0.0, 2.0, 4.0]);
    }

    #[test]
    fn resampler_fractional_rate_is_chunk_independent() {
        let input: Vec<_> = (0..4410).map(|i| i as f32 / 4410.0).collect();
        let mut a = Vec::new();
        Resampler::new(44_100, 24_000).push(&input, &mut a);
        let mut rate = Resampler::new(44_100, 24_000);
        let mut b = Vec::new();
        for part in input.chunks(137) {
            rate.push(part, &mut b);
        }
        assert_eq!(a, b);
        assert_eq!(a.len(), 2400);
    }

    #[test]
    fn microphone_device_changes_are_detected() {
        assert!(!input_device_changed("builtin", Some("builtin")));
        assert!(input_device_changed("builtin", Some("airpods")));
        assert!(input_device_changed("builtin", None));
    }

    #[test]
    fn switching_microphones_resets_capture_state_and_rate() {
        let (events, _receiver) = mpsc::channel();
        let mut processor = Processor::new(SAMPLE_RATE, SAMPLE_RATE, events);
        processor.chunk.extend_from_slice(&[1, 2]);
        processor.mic.push_back(0.5);
        processor.warmup = 0;
        processor.set_mic_rate(16_000);
        assert!(processor.chunk.is_empty());
        assert!(processor.mic.is_empty());
        assert_eq!(processor.warmup, WARMUP_FRAMES);
        assert_eq!(processor.mic_rate.input_rate, 16_000);
    }

    #[test]
    fn playback_queues_partial_samples_and_clears_resampler() {
        let mut playback = Playback::new(48_000);
        playback.push(&[0, 0, 0]);
        playback.push(&[64, 0, 0]);
        let mut output = [0.0; 5];
        playback.pull(&mut output);
        assert_eq!(output, [0.0, 0.25, 0.5, 0.25, 0.0]);
        playback.push(&[255]);
        playback.clear();
        playback.push(&[0, 128, 0, 0]);
        playback.pull(&mut output);
        assert_eq!(output, [-1.0, -0.5, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn speech_clear_keeps_cues_and_mixes_without_clipping() {
        let mut playback = Playback::new(SAMPLE_RATE);
        let speech = 16384i16.to_le_bytes();
        let cue = 8192i16.to_le_bytes();
        playback.push(&speech);
        playback.push(&speech);
        playback.push_cue(&cue);
        playback.push_cue(&cue);
        let mut output = [0.0; 4];
        playback.pull(&mut output);
        assert_eq!(output[0], 0.75);
        assert_eq!(output[1], 0.75);
        playback.push(&speech);
        playback.push_cue(&cue);
        playback.clear();
        let mut output = [0.0; 2];
        playback.pull(&mut output);
        assert_eq!(output, [0.25, 0.0]);
        let loud_speech = 30000i16.to_le_bytes();
        let loud_cue = 30000i16.to_le_bytes();
        playback.push(&loud_speech);
        playback.push_cue(&loud_cue);
        let mut output = [0.0; 1];
        playback.pull(&mut output);
        assert_eq!(output, [1.0]);
        playback.push_cue(&cue);
        playback.clear_cue();
        let mut output = [0.0; 1];
        playback.pull(&mut output);
        assert_eq!(output, [0.0]);
    }

    #[test]
    fn cue_handle_plays_clears_and_respects_stop() {
        let engine = AudioEngine::stub();
        let cues = engine.cue_sink();
        cues.play(VoiceCue::Connected);
        engine.clear();
        let mut output = vec![0.0; (CONNECTED_SECONDS * SAMPLE_RATE as f32) as usize];
        lock(&engine.playback).pull(&mut output);
        assert!(output.iter().any(|sample| sample.abs() > 0.05));
        cues.clear();
        output.fill(0.0);
        lock(&engine.playback).pull(&mut output);
        assert!(output.iter().all(|sample| *sample == 0.0));
        engine.stop();
        cues.play(VoiceCue::Connecting);
        output.fill(0.0);
        lock(&engine.playback).pull(&mut output);
        assert!(output.iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn overflow_warns_without_ending_the_audio_stream() {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(1);
        let (events, receiver) = mpsc::channel();
        let overflow = AtomicBool::new(false);
        send_samples(&tx, vec![1], &overflow, &events, "Microphone");
        send_samples(&tx, vec![2], &overflow, &events, "Microphone");
        assert_eq!(rx.try_recv().unwrap(), vec![1]);
        match receiver.try_recv().unwrap() {
            AudioEvent::Warning(message) => assert!(message.contains("Microphone")),
            event => panic!("{event:?}"),
        }
        send_samples(&tx, vec![3], &overflow, &events, "Microphone");
        assert_eq!(rx.try_recv().unwrap(), vec![3]);
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn pump_drains_bidirectional_render_and_mic_without_blocking() {
        let (events, receiver) = mpsc::channel();
        let mut processor = Processor::new(SAMPLE_RATE, SAMPLE_RATE, events);
        processor.aec = None;
        let (mic_tx, mic_rx) = mpsc::channel();
        let (render_tx, render_rx) = mpsc::channel();
        let mute = AtomicU64::new(0);
        let running = AtomicBool::new(true);
        mic_tx.send(MicSamples { samples: vec![0.25; CHUNK], mute: 0 }).unwrap();
        render_tx.send(vec![0.0; FRAME]).unwrap();
        render_tx.send(vec![0.0; FRAME]).unwrap();
        assert!(processor.pump(&mic_rx, &render_rx, &mute, &running));
        assert!(mic_rx.try_recv().is_err());
        assert!(render_rx.try_recv().is_err());
        match receiver.try_recv().unwrap() {
            AudioEvent::Mic { pcm: data, .. } => assert_eq!(data.len(), CHUNK * 2),
            event => panic!("{event:?}"),
        }
        running.store(false, Ordering::Release);
        assert!(!processor.pump(&mic_rx, &render_rx, &mute, &running));
    }

    #[test]
    fn mute_drops_partial_and_queued_capture() {
        let (events, receiver) = mpsc::channel();
        let mut processor = Processor::new(SAMPLE_RATE, SAMPLE_RATE, events);
        processor.aec = None;
        let mute = AtomicU64::new(0);
        processor.capture(
            MicSamples {
                samples: vec![0.5; CHUNK / 2],
                mute: 0,
            },
            &mute,
        );
        mute.store(3, Ordering::Release);
        processor.capture(
            MicSamples {
                samples: vec![0.5; CHUNK],
                mute: 0,
            },
            &mute,
        );
        processor.capture(
            MicSamples {
                samples: vec![0.5; CHUNK],
                mute: 3,
            },
            &mute,
        );
        mute.store(4, Ordering::Release);
        processor.capture(
            MicSamples {
                samples: vec![0.5; CHUNK / 2],
                mute: 4,
            },
            &mute,
        );
        assert!(receiver.try_recv().is_err());
        processor.capture(
            MicSamples {
                samples: vec![0.5; CHUNK / 2],
                mute: 4,
            },
            &mute,
        );
        match receiver.try_recv().unwrap() {
            AudioEvent::Mic { pcm: data, .. } => assert_eq!(data.len(), CHUNK * 2),
            event => panic!("{event:?}"),
        }
    }

    #[test]
    fn playing_speech_tracks_queued_assistant_audio() {
        let engine = AudioEngine::stub();
        assert!(!engine.playing_speech());
        let sample = 16384i16.to_le_bytes();
        engine.play(&sample);
        assert!(engine.playing_speech());
        engine.clear();
        assert!(!engine.playing_speech());
        engine.play(&sample);
        engine.play(&sample);
        let mut output = [0.0; 2];
        lock(&engine.playback).pull(&mut output);
        assert!(!engine.playing_speech());
        engine.stop();
    }

    #[test]
    fn mute_generation_changes_only_on_transition() {
        let engine = AudioEngine::stub();
        engine.set_muted(true);
        assert_eq!(engine.mute.load(Ordering::Acquire), 3);
        engine.set_muted(true);
        assert_eq!(engine.mute.load(Ordering::Acquire), 3);
        engine.set_muted(false);
        assert_eq!(engine.mute.load(Ordering::Acquire), 4);
        engine.stop();
        engine.stop();
    }

    #[test]
    fn processing_handles_24khz_render_and_capture() {
        let (events, receiver) = mpsc::channel();
        let mut processor = Processor::new(SAMPLE_RATE, SAMPLE_RATE, events);
        assert!(processor.aec.is_some());
        let mute = AtomicU64::new(0);
        for _ in 0..10 {
            processor.render(&[0.0; FRAME]);
            processor.capture(
                MicSamples {
                    samples: vec![0.0; FRAME],
                    mute: 0,
                },
                &mute,
            );
        }
        assert!(processor.aec.is_some());
        match receiver.try_recv().unwrap() {
            AudioEvent::Mic { pcm: data, .. } => assert_eq!(data.len(), CHUNK * 2),
            event => panic!("{event:?}"),
        }
    }

    #[test]
    fn buffer_xrun_warns_without_ending_the_stream() {
        let (events, receiver) = mpsc::channel();
        let warned = AtomicBool::new(false);
        let broken = AtomicBool::new(false);
        let emit = |what, kind| emit_stream_error(&events, what, cpal::Error::new(kind), &warned, &broken);
        emit("Microphone", cpal::ErrorKind::Xrun);
        match receiver.try_recv().unwrap() {
            AudioEvent::Warning(message) => {
                assert!(message.contains("A buffer underrun or overrun occurred."));
                assert!(message.contains("Microphone"));
            }
            event => panic!("{event:?}"),
        }
        emit("Microphone", cpal::ErrorKind::Xrun);
        assert!(receiver.try_recv().is_err());
        warned.store(false, Ordering::Relaxed);
        emit("Output", cpal::ErrorKind::DeviceChanged);
        assert!(matches!(receiver.try_recv(), Ok(AudioEvent::Warning(_))));
        assert!(!broken.load(Ordering::Acquire));
    }

    #[test]
    fn interrupted_streams_ask_for_a_rebuild_while_fatal_errors_end_audio() {
        for kind in [cpal::ErrorKind::StreamInvalidated, cpal::ErrorKind::DeviceNotAvailable] {
            for what in ["Microphone", "Output"] {
                let (events, receiver) = mpsc::channel();
                let broken = AtomicBool::new(false);
                emit_stream_error(&events, what, cpal::Error::new(kind), &AtomicBool::new(false), &broken);
                assert!(broken.load(Ordering::Acquire));
                assert!(matches!(receiver.try_recv(), Ok(AudioEvent::Warning(_))));
            }
        }
        let (events, receiver) = mpsc::channel();
        let broken = AtomicBool::new(false);
        emit_stream_error(&events, "Microphone", cpal::Error::new(cpal::ErrorKind::PermissionDenied), &AtomicBool::new(false), &broken);
        assert!(!broken.load(Ordering::Acquire));
        assert!(matches!(receiver.try_recv(), Ok(AudioEvent::Error(_))));
    }

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_silent_or_broken_stream_is_closed_and_reopened_after_a_pause() {
        let start = Instant::now();
        let mut supervisor = Supervisor::new(start);
        let check = |supervisor: &mut Supervisor, at: u32, beats, broken| {
            supervisor.check(start + MS * at, Some("mic"), beats, broken, None)
        };
        assert_eq!(check(&mut supervisor, 0, 0, false), Action::Open);
        supervisor.opened(start, "mic".into());
        assert_eq!(check(&mut supervisor, 3_900, 0, false), Action::Keep);
        assert_eq!(check(&mut supervisor, 4_000, 0, false), Action::Close);
        assert_eq!(check(&mut supervisor, 4_100, 0, false), Action::Keep);
        assert_eq!(check(&mut supervisor, 4_300, 0, false), Action::Open);
        supervisor.opened(start + MS * 4_300, "mic".into());
        assert_eq!(check(&mut supervisor, 5_000, 5, false), Action::Keep);
        assert_eq!(check(&mut supervisor, 6_900, 5, false), Action::Keep);
        assert_eq!(check(&mut supervisor, 7_000, 5, false), Action::Close);
        supervisor.opened(start + MS * 8_000, "mic".into());
        assert_eq!(check(&mut supervisor, 8_100, 1, true), Action::Close);
    }

    #[test]
    fn a_healthy_stream_forgets_earlier_failures_and_follows_the_device() {
        let start = Instant::now();
        let mut supervisor = Supervisor::new(start);
        supervisor.missed(start, None, None, "busy".into());
        supervisor.opened(start, "mic".into());
        assert_eq!(supervisor.check(start + HEALTHY, Some("mic"), 1, false, None), Action::Keep);
        assert_eq!(supervisor.attempts, 0);
        assert!(supervisor.failing.is_none());
        assert_eq!(supervisor.check(start + HEALTHY + MS, Some("earbuds"), 2, false, None), Action::Open);
        assert_eq!(supervisor.check(start + HEALTHY + MS * 2, None, 3, false, None), Action::Open);
    }

    #[test]
    fn repeated_rebuilds_slow_down_and_eventually_give_up() {
        let start = Instant::now();
        let mut now = start;
        let mut supervisor = Supervisor::new(start);
        let mut opens = 0;
        while !supervisor.expired(now, GIVE_UP) {
            match supervisor.check(now, Some("mic"), 1, supervisor.current.is_some(), None) {
                Action::Open => {
                    opens += 1;
                    supervisor.opened(now, "mic".into());
                }
                Action::Close | Action::Keep => {}
            }
            now += MS * 100;
            assert!(now - start < Duration::from_secs(60));
        }
        assert!((5..=15).contains(&opens), "{opens}");
    }

    #[test]
    fn a_failing_selected_microphone_falls_back_then_is_tried_again() {
        let start = Instant::now();
        let mut supervisor = Supervisor::new(start);
        for _ in 0..FALLBACK_AFTER - 1 {
            supervisor.missed(start, Some("earbuds"), Some("earbuds"), "busy".into());
            assert_eq!(supervisor.pick(start, Some("earbuds"), true), Some("earbuds"));
        }
        supervisor.missed(start, Some("earbuds"), Some("earbuds"), "busy".into());
        assert_eq!(supervisor.pick(start + MS, Some("earbuds"), true), None);
        assert_eq!(supervisor.pick(start + AVOID, Some("earbuds"), true), Some("earbuds"));

        for _ in 0..FALLBACK_AFTER {
            supervisor.missed(start, Some("earbuds"), Some("earbuds"), "busy".into());
        }
        assert_eq!(supervisor.pick(start + MS, Some("earbuds"), false), None);
        assert_eq!(supervisor.pick(start + MS * 2, Some("earbuds"), true), Some("earbuds"));

        for _ in 0..FALLBACK_AFTER {
            supervisor.missed(start, Some("earbuds"), Some("earbuds"), "busy".into());
        }
        assert_eq!(supervisor.pick(start + MS, Some("desk"), true), Some("desk"));
    }

    #[test]
    fn changing_the_output_rate_keeps_queued_speech_and_its_accounting() {
        let mut playback = Playback::new(48_000);
        playback.push(&loud(2400));
        playback.set_rate(16_000);
        assert!(playback.played() <= 2);
        playback.pull(&mut [0.0; 1600]);
        assert!(playback.played() >= 2397);
    }

    fn loud(samples: usize) -> Vec<u8> {
        16384i16.to_le_bytes().repeat(samples)
    }

    #[test]
    fn played_audio_is_counted_in_source_samples_and_survives_clearing() {
        let mut playback = Playback::new(48_000);
        assert_eq!(playback.push(&loud(2400)), 0..2400);
        assert_eq!(playback.played(), 0);
        playback.pull(&mut [0.0; 2400]);
        assert!((1199..=1201).contains(&playback.played()), "{}", playback.played());
        let played = playback.clear();
        assert!((1199..=1201).contains(&played));
        assert_eq!(playback.push(&loud(10)), 2400..2410);
        playback.pull(&mut [0.0; 480]);
        assert_eq!(playback.played(), 2410);
    }

    #[test]
    fn ducking_ramps_speech_only_and_restores() {
        let mut playback = Playback::new(SAMPLE_RATE);
        let second = SAMPLE_RATE as usize;
        playback.push(&loud(second * 4));
        playback.duck(true);
        assert!(!playback.ducked);
        playback.set_ducking(true);
        playback.duck(true);
        let mut output = vec![0.0; second];
        playback.pull(&mut output);
        assert!(output[0] > 0.49);
        assert!((output[second - 1] - 0.5 * DUCK_GAIN).abs() < 1e-4);
        assert!(output.windows(2).all(|pair| (pair[0] - pair[1]).abs() < 0.01));
        playback.push_cue(&8192i16.to_le_bytes());
        playback.pull(&mut output[..1]);
        assert!((output[0] - 0.5 * DUCK_GAIN - 0.25).abs() < 1e-4);
        playback.duck(false);
        playback.pull(&mut output);
        assert_eq!(output[second - 1], 0.5);

        playback.duck(true);
        playback.pull(&mut output);
        playback.clear();
        playback.duck(true);
        playback.push(&loud(1));
        playback.pull(&mut output[..1]);
        assert_eq!(output[0], 0.5);
    }

    fn talker(pitch: f32, seconds: f32, peak: f32) -> Vec<f32> {
        let rate = SAMPLE_RATE as f32;
        let mut out: Vec<f32> = (0..(seconds * rate) as usize)
            .map(|index| {
                let t = index as f32 / rate;
                let pitch = pitch * (1.0 + 0.08 * (t * 5.1).sin());
                let syllable = (t * 11.0).sin().max(0.0).sqrt();
                let voiced: f32 = (1..24)
                    .map(|n| {
                        let n = n as f32;
                        (std::f32::consts::TAU * n * pitch * t + n * n).sin() / n.sqrt() * (0.6 + 0.4 * (t * 3.0 + n).sin())
                    })
                    .sum();
                voiced * syllable
            })
            .collect();
        let loudest = out.iter().fold(0.0f32, |max, sample| max.max(sample.abs()));
        out.iter_mut().for_each(|sample| *sample *= peak / loudest);
        out
    }

    fn run_conversation(near: &[f32]) -> (Vec<bool>, Vec<bool>) {
        let (events, receiver) = mpsc::channel();
        let mut processor = Processor::new(SAMPLE_RATE, SAMPLE_RATE, events);
        let playback = Arc::new(Mutex::new(Playback::new(SAMPLE_RATE)));
        lock(&playback).set_ducking(true);
        processor.playback = Some(playback.clone());
        let far: Vec<u8> = talker(118.0, 8.0, 0.5).into_iter().flat_map(pcm_sample).collect();
        lock(&playback).push(&far);
        let mute = AtomicU64::new(0);
        let mut room = VecDeque::from(vec![0.0; FRAME * 4]);
        let mut ducked = Vec::new();
        for near in near.as_chunks::<FRAME>().0 {
            let mut heard = [0.0; FRAME];
            lock(&playback).pull(&mut heard);
            processor.render(&heard);
            room.extend(heard.map(|sample| sample * 0.1));
            let samples = near.iter().map(|near| near + room.pop_front().unwrap()).collect();
            processor.capture(MicSamples { samples, mute: 0 }, &mute);
            ducked.push(lock(&playback).ducked);
        }
        assert!(processor.aec.is_some());
        let voice = receiver
            .try_iter()
            .map(|event| match event {
                AudioEvent::Mic { voice, .. } => voice,
                event => panic!("{event:?}"),
            })
            .collect();
        (voice, ducked)
    }

    #[test]
    fn echo_alone_is_not_voice_but_a_user_talking_over_it_is() {
        let mut near = vec![0.0; SAMPLE_RATE as usize * 8];
        let (voice, ducked) = run_conversation(&near);
        assert!(!voice.contains(&true), "{voice:?}");
        assert!(!ducked.contains(&true));

        let start = SAMPLE_RATE as usize * 4;
        for (sample, user) in near[start..].iter_mut().zip(talker(207.0, 1.5, 0.2)) {
            *sample = user;
        }
        let (voice, ducked) = run_conversation(&near);
        assert!(!voice[..40].contains(&true), "{voice:?}");
        assert!(voice[40..45].contains(&true), "{voice:?}");
        assert!(ducked[400..450].contains(&true));
        assert!(!ducked[ducked.len() - 1]);
    }

    #[test]
    fn voice_needs_more_evidence_until_the_canceller_warms_up() {
        let frame = [0.02; FRAME];
        let frames = |strict| {
            let mut detector = VoiceDetector::default();
            (1..100).find(|_| {
                detector.push(&frame, strict);
                detector.voice
            })
        };
        assert_eq!(frames(false), Some(VOICE_FRAMES));
        assert_eq!(frames(true), Some(STRICT_VOICE_FRAMES));

        let mut detector = VoiceDetector::default();
        for _ in 0..VOICE_FRAMES * 2 / 3 {
            detector.push(&frame, false);
        }
        for _ in 0..QUIET_FRAMES {
            assert!(!detector.settled());
            detector.push(&[0.0; FRAME], false);
            assert!(!detector.voice);
        }

        let (events, _receiver) = mpsc::channel();
        let mut processor = Processor::new(SAMPLE_RATE, SAMPLE_RATE, events);
        processor.render(&[0.0; FRAME]);
        assert_eq!(processor.warmup, WARMUP_FRAMES);
        for _ in 0..WARMUP_FRAMES {
            processor.render(&[0.1; FRAME]);
        }
        assert_eq!(processor.warmup, 0);
        note_reroute(&cpal::Error::new(cpal::ErrorKind::Xrun), &processor.rerouted);
        processor.render(&[0.0; FRAME]);
        assert_eq!(processor.warmup, 0);
        note_reroute(&cpal::Error::new(cpal::ErrorKind::DeviceChanged), &processor.rerouted);
        processor.render(&[0.0; FRAME]);
        assert_eq!(processor.warmup, WARMUP_FRAMES);
    }

    #[test]
    fn voice_is_never_reported_without_echo_cancellation_or_across_mute() {
        let samples = || talker(207.0, 0.5, 0.3);
        let mute = AtomicU64::new(0);
        let (events, receiver) = mpsc::channel();
        let mut processor = Processor::new(SAMPLE_RATE, SAMPLE_RATE, events);
        processor.aec = None;
        processor.capture(MicSamples { samples: samples(), mute: 0 }, &mute);
        assert!(receiver.try_iter().all(|event| matches!(event, AudioEvent::Mic { voice: false, .. })));

        let (events, _receiver) = mpsc::channel();
        let mut processor = Processor::new(SAMPLE_RATE, SAMPLE_RATE, events);
        let playback = Arc::new(Mutex::new(Playback::new(SAMPLE_RATE)));
        lock(&playback).set_ducking(true);
        lock(&playback).push(&loud(SAMPLE_RATE as usize));
        processor.playback = Some(playback.clone());
        processor.capture(MicSamples { samples: samples(), mute: 0 }, &mute);
        assert!(lock(&playback).ducked);
        mute.store(3, Ordering::Release);
        processor.capture(MicSamples { samples: samples(), mute: 3 }, &mute);
        assert!(!lock(&playback).ducked);
        assert!(!processor.voice && !processor.detector.voice);
    }
}
