#![allow(dead_code)]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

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

#[derive(Debug)]
pub enum AudioEvent {
    Mic(Vec<u8>),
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

    fn push(&mut self, pcm: &[u8]) {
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
    }

    fn clear(&mut self) {
        self.samples.clear();
        self.resampler.reset();
        self.pending_byte = None;
    }
}

struct Playback {
    speech: Channel,
    cue: Channel,
}

impl Playback {
    fn new(rate: u32) -> Self {
        Self {
            speech: Channel::new(rate),
            cue: Channel::new(rate),
        }
    }

    fn push(&mut self, pcm: &[u8]) {
        self.speech.push(pcm);
    }

    fn push_cue(&mut self, pcm: &[u8]) {
        self.cue.push(pcm);
    }

    fn clear(&mut self) {
        self.speech.clear();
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
        for sample in output {
            let speech = self.speech.samples.pop_front().unwrap_or(0.0);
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
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl AudioEngine {
    pub fn start() -> Result<(Self, Receiver<AudioEvent>), String> {
        let (events, receiver) = mpsc::channel();
        let (ready, started) = mpsc::sync_channel(1);
        let running = Arc::new(AtomicBool::new(true));
        let mute = Arc::new(AtomicU64::new(0));
        let worker_running = running.clone();
        let worker_mute = mute.clone();
        let failure = events.clone();
        let worker = thread::Builder::new()
            .name("voice-audio".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_audio(ready.clone(), events, worker_running.clone(), worker_mute)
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

    pub fn play(&self, pcm: &[u8]) {
        let mut playback = lock(&self.playback);
        if self.running.load(Ordering::Acquire) {
            playback.push(pcm);
        }
    }

    pub fn clear(&self) {
        lock(&self.playback).clear();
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
    pub fn start(running: Arc<AtomicBool>, events: mpsc::Sender<AudioEvent>) -> Result<Self, String> {
        let (ready, started) = mpsc::sync_channel(1);
        let open = Arc::new(AtomicBool::new(true));
        let worker_open = open.clone();
        let worker = thread::Builder::new()
            .name("voice-wake-mic".into())
            .spawn(move || {
                if let Err(error) = run_capture(&ready, events, &running, &worker_open) {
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

fn run_capture(
    ready: &SyncSender<Result<(), String>>,
    events: mpsc::Sender<AudioEvent>,
    running: &AtomicBool,
    open: &AtomicBool,
) -> Result<(), String> {
    let input = cpal::default_host()
        .default_input_device()
        .ok_or("No microphone was found")?;
    let config = input
        .default_input_config()
        .map_err(|error| format!("Cannot configure microphone: {error}"))?;
    let (tx, rx) = mpsc::sync_channel(QUEUE_SIZE);
    let stream = open_input(&input, &config, tx, Arc::new(AtomicU64::new(0)), events.clone())?;
    stream
        .play()
        .map_err(|error| format!("Cannot start microphone: {error}"))?;
    if ready.send(Ok(())).is_err() {
        return Ok(());
    }
    let mut rate = Resampler::new(config.sample_rate(), SAMPLE_RATE);
    let mut samples = Vec::with_capacity(CHUNK * 2);
    while running.load(Ordering::Acquire) && open.load(Ordering::Acquire) {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(captured) => rate.push(&captured.samples, &mut samples),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if samples.len() >= CHUNK {
            let pcm = samples.drain(..).flat_map(pcm_sample).collect();
            if events.send(AudioEvent::Mic(pcm)).is_err() {
                break;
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

fn emit_stream_error(
    events: &mpsc::Sender<AudioEvent>,
    what: &str,
    error: cpal::Error,
    warned: &AtomicBool,
) {
    let recoverable = matches!(
        error.kind(),
        cpal::ErrorKind::Xrun | cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::RealtimeDenied
    );
    if recoverable {
        if !warned.swap(true, Ordering::Relaxed) {
            let _ = events.send(AudioEvent::Warning(format!("{what} error: {error}")));
        }
    } else {
        warned.store(true, Ordering::Relaxed);
        let _ = events.send(AudioEvent::Error(format!("{what} error: {error}")));
    }
}

fn run_audio(
    ready: SyncSender<Result<Arc<Mutex<Playback>>, String>>,
    events: mpsc::Sender<AudioEvent>,
    running: Arc<AtomicBool>,
    mute: Arc<AtomicU64>,
) -> Result<(), String> {
    let host = cpal::default_host();
    let input = host
        .default_input_device()
        .ok_or("No microphone was found")?;
    let output = host
        .default_output_device()
        .ok_or("No output audio device was found")?;
    let input_config = input
        .default_input_config()
        .map_err(|error| format!("Cannot configure microphone: {error}"))?;
    let output_config = output
        .default_output_config()
        .map_err(|error| format!("Cannot configure output audio: {error}"))?;
    let playback = Arc::new(Mutex::new(Playback::new(output_config.sample_rate())));
    let (mic_tx, mic_rx) = mpsc::sync_channel(QUEUE_SIZE);
    let (render_tx, render_rx) = mpsc::sync_channel(QUEUE_SIZE);
    let output_stream = open_output(
        &output,
        &output_config,
        playback.clone(),
        render_tx,
        events.clone(),
    )?;
    let input_stream = open_input(&input, &input_config, mic_tx, mute.clone(), events.clone())?;
    let mut processor = Processor::new(
        input_config.sample_rate(),
        output_config.sample_rate(),
        events.clone(),
    );
    output_stream
        .play()
        .map_err(|error| format!("Cannot start output audio: {error}"))?;
    input_stream
        .play()
        .map_err(|error| format!("Cannot start microphone: {error}"))?;
    if ready.send(Ok(playback)).is_err() {
        return Ok(());
    }
    while processor.pump(&mic_rx, &render_rx, &mute, &running) {
        thread::sleep(Duration::from_millis(1));
    }
    drop(input_stream);
    drop(output_stream);
    Ok(())
}

fn open_input(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    tx: SyncSender<MicSamples>,
    mute: Arc<AtomicU64>,
    events: mpsc::Sender<AudioEvent>,
) -> Result<cpal::Stream, String> {
    macro_rules! build {
        ($ty:ty) => {
            input_stream::<$ty>(device, config.config(), tx, mute, events)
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
            },
            move |error| {
                emit_stream_error(&errors, "Microphone", error, &error_warned);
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
    events: mpsc::Sender<AudioEvent>,
) -> Result<cpal::Stream, String> {
    macro_rules! build {
        ($ty:ty) => {
            output_stream::<$ty>(device, config.config(), playback, tx, events)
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
    events: mpsc::Sender<AudioEvent>,
) -> Result<cpal::Stream, String> {
    let channels = usize::from(config.channels).max(1);
    let errors = events.clone();
    let overflow = AtomicBool::new(false);
    let warned = Arc::new(AtomicBool::new(false));
    let data_warned = warned.clone();
    let error_warned = warned.clone();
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
            },
            move |error| {
                emit_stream_error(&errors, "Output", error, &error_warned);
            },
            Some(Duration::from_secs(5)),
        )
        .map_err(|error| format!("Cannot open output audio: {error}"))
}

struct Processor {
    aec: Option<AudioProcessing>,
    events: mpsc::Sender<AudioEvent>,
    mic_rate: Resampler,
    render_rate: Resampler,
    mic: VecDeque<f32>,
    render: VecDeque<f32>,
    chunk: Vec<u8>,
    mute: u64,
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
            mute: 0,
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
        self.render_rate.push(samples, &mut self.render);
        while self.render.len() >= FRAME {
            let mut frame = [0.0; FRAME];
            for sample in &mut frame {
                *sample = self.render.pop_front().unwrap_or(0.0);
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
                    out = frame;
                }
            }
            if state & 1 != 0 || mute.load(Ordering::Acquire) != state {
                continue;
            }
            for sample in out {
                self.chunk.extend_from_slice(&pcm_sample(sample));
            }
            if self.chunk.len() == CHUNK * 2 {
                let chunk = std::mem::replace(&mut self.chunk, Vec::with_capacity(CHUNK * 2));
                let _ = self.events.send(AudioEvent::Mic(chunk));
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
        let engine = AudioEngine {
            playback: Arc::new(Mutex::new(Playback::new(SAMPLE_RATE))),
            running: Arc::new(AtomicBool::new(true)),
            mute: Arc::new(AtomicU64::new(0)),
            worker: Mutex::new(None),
        };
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
            AudioEvent::Mic(data) => assert_eq!(data.len(), CHUNK * 2),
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
            AudioEvent::Mic(data) => assert_eq!(data.len(), CHUNK * 2),
            event => panic!("{event:?}"),
        }
    }

    #[test]
    fn playing_speech_tracks_queued_assistant_audio() {
        let engine = AudioEngine {
            playback: Arc::new(Mutex::new(Playback::new(SAMPLE_RATE))),
            running: Arc::new(AtomicBool::new(true)),
            mute: Arc::new(AtomicU64::new(0)),
            worker: Mutex::new(None),
        };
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
        let engine = AudioEngine {
            playback: Arc::new(Mutex::new(Playback::new(SAMPLE_RATE))),
            running: Arc::new(AtomicBool::new(true)),
            mute: Arc::new(AtomicU64::new(0)),
            worker: Mutex::new(None),
        };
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
            AudioEvent::Mic(data) => assert_eq!(data.len(), CHUNK * 2),
            event => panic!("{event:?}"),
        }
    }

    #[test]
    fn buffer_xrun_warns_without_ending_the_stream() {
        let (events, receiver) = mpsc::channel();
        let warned = AtomicBool::new(false);
        emit_stream_error(&events, "Microphone", cpal::Error::new(cpal::ErrorKind::Xrun), &warned);
        match receiver.try_recv().unwrap() {
            AudioEvent::Warning(message) => {
                assert!(message.contains("A buffer underrun or overrun occurred."));
                assert!(message.contains("Microphone"));
            }
            event => panic!("{event:?}"),
        }
        emit_stream_error(&events, "Microphone", cpal::Error::new(cpal::ErrorKind::Xrun), &warned);
        assert!(receiver.try_recv().is_err());
        warned.store(false, Ordering::Relaxed);
        emit_stream_error(&events, "Output", cpal::Error::new(cpal::ErrorKind::DeviceChanged), &warned);
        assert!(matches!(receiver.try_recv(), Ok(AudioEvent::Warning(_))));
    }

    #[test]
    fn fatal_stream_errors_still_report_errors() {
        let (events, receiver) = mpsc::channel();
        let warned = AtomicBool::new(false);
        emit_stream_error(&events, "Microphone", cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable), &warned);
        emit_stream_error(&events, "Output", cpal::Error::new(cpal::ErrorKind::PermissionDenied), &warned);
        assert!(matches!(receiver.try_recv(), Ok(AudioEvent::Error(_))));
        assert!(matches!(receiver.try_recv(), Ok(AudioEvent::Error(_))));
    }
}
