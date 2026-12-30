use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::thread;
use std::time::{Duration, Instant};

use hex_client::{BACKLOG_FULL, Hex, NOT_RUNNING, STREAM_BUSY, STREAM_RATE, Stream, StreamEvent};
use rune::Waker;

use crate::voice_audio::{AudioEvent, MicCapture, Resampler, SAMPLE_RATE};

pub const WAKE_WORD: &str = "hammer";
pub const SLEEP_WORD: &str = "anvil";
const WAKE_FORMS: &[&str] = &[WAKE_WORD, "hemmer", "hamma", "hanner", "hayhammer", "heyhammer"];
const WAKE_LEAD_INS: &[&[&str]] = &[&["okay"], &["ok"], &["k"], &["alright"], &["all", "right"], &["hey"], &["hay"], &["he"], &["yay"], &["hi"], &["hello"]];
const SLEEP_FORMS: &[&str] = &[SLEEP_WORD, "anvill", "andvil", "andvill", "anzil", "andil", "anwill"];
const SLEEP_ALONE: &[&[&str]] = &[&["andel"], &["and", "will"], &["and", "bill"], &["and", "all"], &["and", "view"]];
const SLEEP_LEAD_INS: &[&[&str]] = &[&["okay"], &["ok"], &["alright"], &["all", "right"], &["hey"], &["thanks"], &["thank", "you"], &["bye"], &["goodbye"]];

const FRAME: usize = STREAM_RATE as usize / 50;
const SPEECH_FRAMES: u32 = 5;
const PAUSE_FRAMES: u32 = 25;
const PAD: usize = STREAM_RATE as usize * 5 / 2;
const ROOM: usize = STREAM_RATE as usize;

const PUSH_EVERY: Duration = Duration::from_millis(100);
const HEARTBEAT: Duration = Duration::from_secs(3);
const MIC_TIMEOUT: Duration = Duration::from_secs(45);
const RENEW_AFTER: Duration = Duration::from_secs(600);
const SETTLED_AFTER: Duration = Duration::from_secs(10);
const RETRY_MIN: Duration = Duration::from_millis(200);
const RETRY_MAX: Duration = Duration::from_secs(5);
const BUSY_RETRIES: u32 = 5;
const STOPPED: &str = "Hex stopped listening";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode { Passive, Call }

impl Mode {
    pub fn hears(self, text: &str, complete: bool) -> bool {
        match self {
            Self::Passive => complete && text.split(['.', '!', '?', '…']).any(|sentence| wakes_alone(&words(sentence))),
            Self::Call => {
                let tokens = words(text);
                (1..=2).flat_map(|length| tokens.windows(length)).any(|span| SLEEP_FORMS.contains(&span.concat().as_str())) || complete && sleeps_alone(&tokens)
            }
        }
    }
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).map(str::to_lowercase).collect()
}

fn starts(tokens: &[String], words: &[&str]) -> bool {
    tokens.len() >= words.len() && tokens.iter().zip(words).all(|(token, word)| token == word)
}

fn after_lead_ins<'a>(mut tokens: &'a [String], lead_ins: &[&[&str]]) -> &'a [String] {
    while let Some(lead) = lead_ins.iter().find(|lead| starts(tokens, lead)) {
        tokens = &tokens[lead.len()..];
    }
    tokens
}

fn wakes_alone(tokens: &[String]) -> bool {
    let tokens = after_lead_ins(tokens, WAKE_LEAD_INS);
    !tokens.is_empty() && tokens.iter().all(|token| WAKE_FORMS.contains(&token.as_str()))
}

fn sleeps_alone(tokens: &[String]) -> bool {
    let tokens = after_lead_ins(tokens, SLEEP_LEAD_INS);
    SLEEP_ALONE.iter().any(|form| tokens.len() == form.len() && starts(tokens, form))
}

#[derive(Default)]
struct Pauses {
    floor: Option<f32>,
    frame: Vec<f32>,
    speech: u32,
    silence: u32,
    room: VecDeque<f32>,
}

impl Pauses {
    fn push(&mut self, samples: &[f32]) -> bool {
        let mut paused = false;
        for &sample in samples {
            self.frame.push(sample);
            if self.frame.len() < FRAME { continue; }
            let mean = self.frame.iter().sum::<f32>() / FRAME as f32;
            let energy = self.frame.iter().map(|s| (s - mean) * (s - mean)).sum::<f32>() / FRAME as f32;
            let level = 10.0 * energy.max(1e-18).log10();
            let floor = match self.floor {
                Some(floor) if level >= floor => floor + 0.06,
                _ => level.max(-90.0),
            };
            self.floor = Some(floor);
            if level <= floor + 4.0 {
                self.room.extend(&self.frame);
                self.room.drain(..self.room.len().saturating_sub(ROOM));
            }
            self.frame.clear();
            if level > (floor + 12.0).max(-55.0) {
                self.speech += 1;
                self.silence = 0;
                continue;
            }
            self.silence += 1;
            if self.silence >= PAUSE_FRAMES {
                paused |= self.speech >= SPEECH_FRAMES;
                self.speech = 0;
            }
        }
        paused
    }

    fn padding(&self) -> Vec<f32> {
        self.room.iter().copied().cycle().take(PAD).collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    Listening,
    Heard,
    Unavailable(String),
}

pub struct Listener {
    mode: Mode,
    running: Arc<AtomicBool>,
    audio: Sender<AudioEvent>,
    notices: Receiver<Notice>,
}

impl Listener {
    pub fn start(mode: Mode, endpoint: Option<PathBuf>, waker: Option<Waker>, input_device: Option<String>) -> Self {
        let (audio, audio_rx) = channel();
        let (notices, notices_rx) = channel();
        let running = Arc::new(AtomicBool::new(true));
        let worker = Worker {
            mode, endpoint, waker, audio: audio.clone(), audio_rx, notices: notices.clone(), running: running.clone(), input_device,
        };
        if let Err(e) = thread::Builder::new().name("voice-wake".into()).spawn(move || worker.run()) {
            let _ = notices.send(Notice::Unavailable(format!("Cannot start the listener: {e}")));
        }
        Self { mode, running, audio, notices: notices_rx }
    }

    #[cfg(test)]
    pub fn stub(mode: Mode) -> (Self, Stub) {
        let (audio, audio_rx) = channel();
        let (notices, notices_rx) = channel();
        let running = Arc::new(AtomicBool::new(true));
        (Self { mode, running: running.clone(), audio, notices: notices_rx }, Stub { notices, audio: audio_rx, running })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
    }
}

#[cfg(test)]
pub struct Stub {
    pub notices: Sender<Notice>,
    pub audio: Receiver<AudioEvent>,
    running: Arc<AtomicBool>,
}

#[cfg(test)]
impl Stub {
    pub fn running(&self) -> bool { self.running.load(Ordering::Acquire) }
}

#[derive(Default)]
enum Status {
    #[default]
    Starting,
    Listening,
    Unavailable(String),
}

#[derive(Default)]
pub struct State {
    enabled: bool,
    input_device: Option<String>,
    listener: Option<Listener>,
    status: Status,
}

impl State {
    pub fn new(enabled: bool, input_device: Option<String>) -> Self {
        Self { enabled, input_device, ..Default::default() }
    }

    pub fn enabled(&self) -> bool { self.enabled }

    pub fn mode(&self) -> Option<Mode> { self.listener.as_ref().map(|listener| listener.mode) }

    pub fn input_device(&self) -> Option<&str> { self.input_device.as_deref() }

    pub fn set_input_device(&mut self, input_device: Option<String>) {
        let input_device = input_device.filter(|id| !id.trim().is_empty());
        if self.input_device != input_device {
            self.input_device = input_device;
            self.listener = None;
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled { self.listener = None; }
    }

    pub fn sync(&mut self, wanted: Option<Mode>, launch: impl FnOnce(Mode) -> Listener) -> bool {
        let wanted = wanted.filter(|_| self.enabled);
        if self.mode() == wanted { return false; }
        self.listener = None;
        self.status = Status::Starting;
        self.listener = wanted.map(launch);
        true
    }

    pub fn poll(&mut self) -> (bool, Option<Mode>) {
        let Some(listener) = &self.listener else { return (false, None) };
        let mut changed = false;
        while let Ok(notice) = listener.notices.try_recv() {
            changed = true;
            match notice {
                Notice::Listening => self.status = Status::Listening,
                Notice::Unavailable(why) => self.status = Status::Unavailable(why),
                Notice::Heard => {
                    let mode = listener.mode;
                    self.listener = None;
                    return (true, Some(mode));
                }
            }
        }
        (changed, None)
    }

    pub fn feed(&self, pcm: &[u8]) {
        if let Some(listener) = self.listener.as_ref().filter(|listener| listener.mode == Mode::Call) {
            let _ = listener.audio.send(AudioEvent::Mic { pcm: pcm.to_vec(), voice: false });
        }
    }

    pub fn summary(&self) -> String {
        if !self.enabled { return format!("Off. Cubby isn't listening for “{WAKE_WORD}”. Saying “{SLEEP_WORD}” still ends a call."); }
        match (self.mode(), &self.status) {
            (None, _) => "Paused.".into(),
            (Some(Mode::Call), _) => format!("Say “{SLEEP_WORD}” to end the call."),
            (_, Status::Starting) => "Starting…".into(),
            (_, Status::Listening) => format!("Listening. Say “{WAKE_WORD}” on its own to start a call."),
            (_, Status::Unavailable(why)) => format!("Can't listen for “{WAKE_WORD}”: {why}. Retrying…"),
        }
    }
}

enum End {
    Stopped,
    Heard,
    Renew,
    Failed(String),
}

struct Worker {
    mode: Mode,
    endpoint: Option<PathBuf>,
    waker: Option<Waker>,
    audio: Sender<AudioEvent>,
    audio_rx: Receiver<AudioEvent>,
    notices: Sender<Notice>,
    running: Arc<AtomicBool>,
    input_device: Option<String>,
}

fn retry_delay(failures: u32) -> Duration {
    RETRY_MIN.saturating_mul(1 << failures.saturating_sub(1).min(10)).min(RETRY_MAX)
}

fn explain(code: String) -> String {
    if code.contains(' ') { code } else { STOPPED.into() }
}

impl Worker {
    fn running(&self) -> bool { self.running.load(Ordering::Acquire) }

    fn notify(&self, notice: Notice) {
        if self.running() && self.notices.send(notice).is_ok() && let Some(waker) = &self.waker { waker(); }
    }

    fn run(self) {
        let mut mic = None;
        let mut failures = 0;
        while self.running() {
            let began = Instant::now();
            match self.listen(&mut mic) {
                End::Stopped => return,
                End::Heard => {
                    drop(mic);
                    self.notify(Notice::Heard);
                    return;
                }
                End::Renew => failures = 0,
                End::Failed(why) => {
                    mic = None;
                    failures = if began.elapsed() >= SETTLED_AFTER { 1 } else { failures + 1 };
                    if why != STREAM_BUSY || failures > BUSY_RETRIES { self.notify(Notice::Unavailable(why)); }
                    self.pause(retry_delay(failures));
                }
            }
        }
    }

    fn pause(&self, delay: Duration) {
        let until = Instant::now() + delay;
        while self.running() && Instant::now() < until {
            while self.audio_rx.try_recv().is_ok() {}
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn listen(&self, mic: &mut Option<MicCapture>) -> End {
        let Some(endpoint) = &self.endpoint else { return End::Failed(NOT_RUNNING.into()) };
        let hex = match Hex::connect_at(endpoint, "Cubby") {
            Ok(hex) => hex,
            Err(e) => return End::Failed(e),
        };
        let stream = match hex.stream() {
            Ok(stream) => stream,
            Err(e) => return End::Failed(e),
        };
        let end = self.follow(&hex, &stream, mic);
        hex.cancel_stream(&stream);
        end
    }

    fn follow(&self, hex: &Hex, stream: &Stream, mic: &mut Option<MicCapture>) -> End {
        let events = match hex.stream_events(stream) {
            Ok(events) => events,
            Err(e) => return End::Failed(e),
        };
        let (tx, heard) = channel();
        let reader = thread::Builder::new().name("voice-wake-events".into()).spawn(move || {
            for event in events {
                if tx.send(event).is_err() { break; }
            }
        });
        if let Err(e) = reader { return End::Failed(format!("Cannot follow Hex: {e}")); }
        if !self.running() { return End::Stopped; }
        if self.mode == Mode::Passive && mic.is_none() {
            while self.audio_rx.try_recv().is_ok() {}
            match MicCapture::start(self.running.clone(), self.audio.clone(), self.input_device.clone()) {
                Ok(capture) => *mic = Some(capture),
                Err(e) => return End::Failed(e),
            }
        }
        self.notify(Notice::Listening);
        let opened = Instant::now();
        let mut captured = opened;
        let mut pushed = opened;
        let mut quiet = true;
        let mut rate = Resampler::new(SAMPLE_RATE, STREAM_RATE);
        let mut pauses = Pauses::default();
        loop {
            if !self.running() { return End::Stopped; }
            let mut samples = Vec::new();
            match self.audio_rx.recv_timeout(PUSH_EVERY) {
                Ok(first) => for event in std::iter::once(first).chain(self.audio_rx.try_iter()) {
                    match event {
                        AudioEvent::Mic { pcm, .. } => {
                            let input: Vec<f32> = pcm.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0).collect();
                            rate.push(&input, &mut samples);
                        }
                        AudioEvent::Warning(_) => {}
                        AudioEvent::Error(e) => return End::Failed(e),
                    }
                },
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return End::Stopped,
            }
            let sent = if !samples.is_empty() {
                captured = Instant::now();
                pushed = captured;
                if pauses.push(&samples) { samples.extend(pauses.padding()); }
                hex.push(stream, &samples)
            } else if pushed.elapsed() >= HEARTBEAT {
                pushed = Instant::now();
                hex.stream_heartbeat(stream)
            } else {
                Ok(())
            };
            loop {
                match heard.try_recv() {
                    Ok(StreamEvent::Partial { stable, tentative, .. }) => {
                        quiet = stable.is_empty() && tentative.is_empty();
                        if self.mode.hears(&stable, false) { return End::Heard; }
                    }
                    Ok(StreamEvent::Segment(segment)) => {
                        quiet = true;
                        if self.mode.hears(&segment.text, true) { return End::Heard; }
                    }
                    Ok(StreamEvent::Error { .. } | StreamEvent::Final(_) | StreamEvent::Cancelled) | Err(TryRecvError::Disconnected) => {
                        return End::Failed(STOPPED.into());
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
            if let Err(code) = sent && code != BACKLOG_FULL { return End::Failed(explain(code)); }
            if self.mode == Mode::Passive && captured.elapsed() >= MIC_TIMEOUT { return End::Failed("The microphone stopped".into()); }
            if quiet && opened.elapsed() >= RENEW_AFTER { return End::Renew; }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::Path;

    use super::*;

    #[test]
    fn words_match_across_case_punctuation_and_spacing() {
        for text in ["hammer", "Hammer", "HAMMER!", "  hey, Hammer?  ", "Okay…hammer.", "“Hammer.”", "Okay, hey hammer", "All right, hammer.", "Hammer, hammer!", "That's everything. Hammer."] {
            assert!(Mode::Passive.hears(text, true), "{text}");
            assert!(!Mode::Passive.hears(text, false), "{text}");
            assert!(!Mode::Call.hears(text, true), "{text}");
        }
        for text in ["anvil", "Okay, thanks, Anvil.", "ANVIL", "anvil's", "Goodbye, Anvil", "I'm at the anvil shop"] {
            assert!(Mode::Call.hears(text, false), "{text}");
            assert!(!Mode::Passive.hears(text, true), "{text}");
        }
    }

    #[test]
    fn misheard_wake_words_match() {
        for text in ["Hemmer", "Hamma", "Hanner", "Hayhammer", "Heyhammer.", "Hay Hammer", "Hey Hemmer", "He hammer", "K-Hammer", "Yay Hammer"] {
            assert!(Mode::Passive.hears(text, true), "{text}");
        }
    }

    #[test]
    fn words_near_the_wake_word_do_not_match() {
        for text in [
            "hammered", "hammers", "hammering", "hammer's", "hamper", "hummer", "hamster", "hamburger", "Hamburg", "Hamlet", "Hammond", "ham", "hammock",
            "amber", "camera", "grammar", "glamour", "rammer", "Hannah", "Homer", "humor", "however", "jackhammer", "sledgehammer", "ham her", "ha mer",
        ] {
            for text in [text.to_owned(), format!("Hey, {text}."), format!("Okay {text}")] {
                assert!(!Mode::Passive.hears(&text, true), "{text}");
            }
        }
    }

    #[test]
    fn the_wake_word_inside_a_sentence_does_not_match() {
        for text in [
            "Let's hammer out the details", "Hammer out the plan first.", "Okay, hammer out the spec", "Hey, hammer on that endpoint for me", "Don't hammer the API",
            "Where did I put the hammer?", "Pass me the hammer.", "a hammer", "the hammer", "MC Hammer", "hammer and nails", "Hammer time!", "hammer and anvil",
            "Saw, hammer, drill", "The load test will hammer version 2.5 of the server", "When all you have is a hammer, everything looks like a nail.",
        ] {
            assert!(!Mode::Passive.hears(text, true), "{text}");
        }
    }

    #[test]
    fn misheard_sleep_words_match() {
        for text in ["And Vil.", "Anzil", "Andil", "Anwill", "so anzil then"] {
            assert!(Mode::Call.hears(text, false), "{text}");
        }
        for text in ["And will.", "And Bill", "and all", "Andel.", "And view", "Okay, and bill.", "Thank you. And will.", "Bye, and will", "All right, thanks, and all."] {
            assert!(Mode::Call.hears(text, true), "{text}");
            assert!(!Mode::Call.hears(text, false), "{text}");
        }
    }

    #[test]
    fn similar_words_and_ordinary_sentences_do_not_match() {
        for text in [
            "", "...", "okay", "hey", "rutabaga", "Las Vegas", "Las Vegas and Bill", "unveil", "anvils", "anvilry", "an vel", "amvil",
            "anvils are heavy", "handle", "until", "angel", "Angel.", "and do", "and I will", "and will you check the tests", "I will and will",
            "tests pass and will ship today", "Ask Ann and Bill", "and all the others", "you and all", "open the and view", "Run a bigger batch",
            "run a mega build", "ride a bike", "I made a video", "that was a rude video", "the route of media", "he rode a bigger one",
            "remove a big one", "rotate the logs", "a root cause", "rub a dub", "root of the bug", "route the request to the worker",
            "rather be good", "the data backup", "move the database", "Ruby gems", "we need a better bigger budget",
        ] {
            assert!(!Mode::Passive.hears(text, true), "{text}");
            assert!(!Mode::Call.hears(text, true), "{text}");
        }
    }

    #[test]
    fn a_pause_after_speech_is_padded_once_with_the_room_noise() {
        let tone = |level: f32, frames: usize| {
            let amplitude = 10f32.powf(level / 20.0);
            (0..frames * FRAME).map(|i| if i % 2 == 0 { amplitude } else { -amplitude }).collect::<Vec<_>>()
        };
        let (room, speech) = (tone(-60.0, 50), tone(-20.0, 25));
        let mut pauses = Pauses::default();
        assert!(!pauses.push(&room));
        assert!(!pauses.push(&speech));
        assert!(!pauses.push(&room[..(PAUSE_FRAMES as usize - 1) * FRAME]));
        assert!(pauses.push(&room[..FRAME]));
        assert!(!pauses.push(&room));
        let padding = pauses.padding();
        assert_eq!(padding.len(), PAD);
        assert_eq!(padding, room.iter().copied().cycle().take(PAD).collect::<Vec<_>>());
        assert!(!pauses.push(&padding));
    }

    #[test]
    fn listener_follows_the_wanted_mode_and_stops_the_previous_one() {
        let mut state = State::new(true, None);
        let (passive, passive_stub) = Listener::stub(Mode::Passive);
        assert!(state.sync(Some(Mode::Passive), |_| passive));
        assert!(!state.sync(Some(Mode::Passive), |_| panic!("already listening")));
        state.feed(&[0, 0]);
        assert!(passive_stub.audio.try_recv().is_err());

        let (call, call_stub) = Listener::stub(Mode::Call);
        assert!(state.sync(Some(Mode::Call), |_| call));
        assert!(!passive_stub.running());
        assert!(call_stub.running());
        state.feed(&[1, 2]);
        assert!(matches!(call_stub.audio.try_recv(), Ok(AudioEvent::Mic { pcm, .. }) if pcm == [1, 2]));

        assert!(state.sync(None, |_| panic!("paused")));
        assert!(!call_stub.running());
        assert_eq!(state.mode(), None);
        assert_eq!(state.summary(), "Paused.");
    }

    #[test]
    fn changing_the_input_device_restarts_the_listener() {
        let mut state = State::new(true, Some("builtin".into()));
        let (passive, stub) = Listener::stub(Mode::Passive);
        assert!(state.sync(Some(Mode::Passive), |_| passive));
        state.set_input_device(Some("builtin".into()));
        assert!(stub.running());
        assert_eq!(state.mode(), Some(Mode::Passive));
        state.set_input_device(Some("airpods".into()));
        assert!(!stub.running());
        assert_eq!(state.mode(), None);
        assert_eq!(state.input_device(), Some("airpods"));
        let (passive, stub) = Listener::stub(Mode::Passive);
        assert!(state.sync(Some(Mode::Passive), |_| passive));
        assert!(stub.running());
        assert_eq!(state.mode(), Some(Mode::Passive));
    }

    #[test]
    fn disabling_stops_the_listener_and_keeps_it_stopped() {
        let mut state = State::new(true, None);
        let (listener, stub) = Listener::stub(Mode::Passive);
        state.sync(Some(Mode::Passive), |_| listener);
        stub.notices.send(Notice::Heard).unwrap();
        state.set_enabled(false);
        assert!(!stub.running());
        assert_eq!(state.poll(), (false, None));
        assert!(!state.sync(Some(Mode::Passive), |_| panic!("disabled")));
        assert!(!state.sync(Some(Mode::Call), |_| panic!("disabled")));
        assert!(state.summary().starts_with("Off."));
    }

    #[test]
    fn a_listener_fires_once() {
        let mut state = State::new(true, None);
        let (listener, stub) = Listener::stub(Mode::Passive);
        state.sync(Some(Mode::Passive), |_| listener);
        stub.notices.send(Notice::Listening).unwrap();
        assert_eq!(state.poll(), (true, None));
        assert!(state.summary().starts_with("Listening."));
        stub.notices.send(Notice::Unavailable(NOT_RUNNING.into())).unwrap();
        assert_eq!(state.poll(), (true, None));
        assert!(state.summary().contains(NOT_RUNNING));
        stub.notices.send(Notice::Heard).unwrap();
        stub.notices.send(Notice::Heard).unwrap();
        assert_eq!(state.poll(), (true, Some(Mode::Passive)));
        assert!(!stub.running());
        assert_eq!(state.poll(), (false, None));
    }

    #[test]
    fn retries_back_off_to_a_limit() {
        assert_eq!(retry_delay(1), RETRY_MIN);
        assert_eq!(retry_delay(3), RETRY_MIN * 4);
        assert_eq!(retry_delay(u32::MAX), RETRY_MAX);
    }

    struct FakeHex {
        dir: PathBuf,
        requests: Receiver<String>,
    }

    impl FakeHex {
        fn start(name: &str, events: &'static [&'static str]) -> Self {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let dir = crate::testing::temp_dir(name);
            let body = serde_json::json!({"port": server.local_addr().unwrap().port(), "token": "t"}).to_string();
            std::fs::write(dir.join("local-api.json"), body).unwrap();
            let (tx, requests) = channel();
            thread::spawn(move || for socket in server.incoming().flatten() {
                let tx = tx.clone();
                thread::spawn(move || answer(socket, events, &tx));
            });
            Self { dir, requests }
        }

        fn endpoint(&self) -> Option<PathBuf> { Some(self.dir.join("local-api.json")) }

        fn wait_for(&self, path: &str) {
            let until = Instant::now() + Duration::from_secs(5);
            while let Ok(request) = self.requests.recv_timeout(until.saturating_duration_since(Instant::now())) {
                if request == path { return; }
            }
            panic!("no request for {path}");
        }
    }

    impl Drop for FakeHex {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); }
    }

    fn answer(mut socket: TcpStream, events: &[&str], requests: &Sender<String>) {
        let mut reader = BufReader::new(socket.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
        let mut length = 0;
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() <= 2 { break; }
            if let Some((name, value)) = line.split_once(':') && name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap();
            }
        }
        reader.read_exact(&mut vec![0; length]).unwrap();
        let _ = requests.send(path.clone());
        if path.ends_with("/events") {
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").unwrap();
            for event in events { write!(socket, "data: {event}\n\n").unwrap(); }
            thread::sleep(Duration::from_secs(10));
            return;
        }
        let body = r#"{"id":1,"ownerToken":"o","partials":true}"#;
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    }

    fn next(listener: &Listener) -> Notice {
        listener.notices.recv_timeout(Duration::from_secs(5)).unwrap()
    }

    #[test]
    fn a_heard_word_is_reported_once_and_ends_the_stream() {
        let hex = FakeHex::start("wake-heard", &[
            r#"{"type":"partial","segment":0,"stable":"","tentative":"anvil"}"#,
            r#"{"type":"segment","segment":0,"startMs":0,"endMs":1,"text":"Hammer"}"#,
            r#"{"type":"partial","segment":1,"stable":"thanks anvil","tentative":""}"#,
            r#"{"type":"segment","segment":1,"startMs":1,"endMs":2,"text":"Thanks, Anvil."}"#,
        ]);
        let listener = Listener::start(Mode::Call, hex.endpoint(), None, None);
        assert_eq!(next(&listener), Notice::Listening);
        assert_eq!(next(&listener), Notice::Heard);
        hex.wait_for("/streams/1/cancel");
        assert!(listener.notices.recv_timeout(Duration::from_millis(300)).is_err());
    }

    #[test]
    fn dropping_the_listener_cancels_its_stream() {
        let hex = FakeHex::start("wake-drop", &[]);
        let listener = Listener::start(Mode::Call, hex.endpoint(), None, None);
        assert_eq!(next(&listener), Notice::Listening);
        listener.audio.send(AudioEvent::Mic { pcm: vec![0; 4800], voice: false }).unwrap();
        hex.wait_for("/streams/1/audio");
        drop(listener);
        hex.wait_for("/streams/1/cancel");
    }

    #[test]
    fn a_missing_hex_is_reported_and_retried() {
        let listener = Listener::start(Mode::Passive, Some(Path::new("/nonexistent/local-api.json").into()), None, None);
        for _ in 0..2 { assert_eq!(next(&listener), Notice::Unavailable(NOT_RUNNING.into())); }
    }
}
