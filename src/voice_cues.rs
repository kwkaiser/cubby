use std::f32::consts::PI;
use std::sync::OnceLock;
use std::time::Duration;

use crate::voice_audio::SAMPLE_RATE;

pub const CONNECTING_SECONDS: f32 = 1.5;
pub const CONNECTED_SECONDS: f32 = 0.96;
pub const CONNECTING_REPEAT: Duration = Duration::from_millis(1400);
const CONNECTING_PEAK: f32 = 0.12;
const CONNECTED_PEAK: f32 = 0.2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceCue {
    Connecting,
    Connected,
}

pub trait CueSink {
    fn play(&self, cue: VoiceCue);
    fn clear(&self);
}

pub fn pcm(cue: VoiceCue) -> &'static [u8] {
    static CONNECTING: OnceLock<Vec<u8>> = OnceLock::new();
    static CONNECTED: OnceLock<Vec<u8>> = OnceLock::new();
    match cue {
        VoiceCue::Connecting => CONNECTING.get_or_init(|| encode(&connecting())),
        VoiceCue::Connected => CONNECTED.get_or_init(|| encode(&connected())),
    }
}

fn encode(samples: &[f32]) -> Vec<u8> {
    let mut pcm = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        let value = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
        pcm.extend_from_slice(&value.to_le_bytes());
    }
    pcm
}

fn normalize(samples: &mut [f32], peak: f32) {
    let loudest = samples.iter().fold(0.0f32, |max, sample| max.max(sample.abs()));
    if loudest <= f32::EPSILON {
        return;
    }
    let gain = peak / loudest;
    for sample in samples {
        *sample = (*sample * gain).clamp(-1.0, 1.0);
    }
}

fn noise(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    (*seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
}

fn connecting() -> Vec<f32> {
    let rate = SAMPLE_RATE as f32;
    let length = CONNECTING_SECONDS;
    let count = (length * rate).round() as usize;
    let mut out = vec![0.0f32; count];
    let root = 392.0f32;
    let fifth = root * 1.5;
    let rise = 0.55f32;
    let pings = [(0.32f32, 1.0f32, 0.5f32), (1.02, 0.85, 0.25)];
    let mut seed = 0x5EED_1108u32;
    let mut air_low = 0.0f32;
    for (index, sample) in out.iter_mut().enumerate() {
        let t = index as f32 / rate;
        let window = (PI * t / length).sin().powi(2);
        let mut value = 0.0f32;
        for (at, gain, fifth_gain) in pings {
            if t >= at {
                let dt = t - at;
                let attack = 1.0 - (-dt / 0.012).exp();
                let decay = (-dt / 0.24).exp();
                let tone = (2.0 * PI * root * dt).sin()
                    + fifth_gain * (2.0 * PI * fifth * dt).sin()
                    + 0.12 * (2.0 * PI * root * 2.0 * dt).sin();
                value += gain * attack * decay * tone;
            }
        }
        value *= 0.75;
        if t < rise {
            let progress = t / rise;
            let envelope = (PI * progress).sin().powi(2);
            let phase = 2.0 * PI * (420.0 * t + 190.0 * t * t / (2.0 * rise));
            let raw = noise(&mut seed);
            air_low += 0.25 * (raw - air_low);
            let air = raw - air_low;
            value += envelope * (0.55 * phase.sin() + 0.14 * air);
        }
        *sample = value * window;
    }
    normalize(&mut out, CONNECTING_PEAK);
    out
}

fn connected() -> Vec<f32> {
    let rate = SAMPLE_RATE as f32;
    let length = CONNECTED_SECONDS;
    let count = (length * rate).round() as usize;
    let mut out = vec![0.0f32; count];
    let partials = [
        (392.0f32, 1.0f32),
        (587.33, 0.28),
        (784.0, 0.32),
        (880.0, 0.36),
        (1174.66, 0.08),
    ];
    for (index, sample) in out.iter_mut().enumerate() {
        let t = index as f32 / rate;
        let attack = 1.0 - (-t / 0.006).exp();
        let decay = (-t / 0.26).exp();
        let fade = if t > length - 0.08 {
            ((length - t) / 0.08).clamp(0.0, 1.0).powi(2)
        } else {
            1.0
        };
        let tone: f32 = partials
            .iter()
            .map(|&(freq, gain)| gain * (2.0 * PI * freq * t).sin())
            .sum();
        *sample = attack * decay * fade * tone;
    }
    normalize(&mut out, CONNECTED_PEAK);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(cue: VoiceCue) -> Vec<i16> {
        let bytes = pcm(cue);
        assert_eq!(bytes.len() % 2, 0);
        bytes.chunks_exact(2).map(|pair| i16::from_le_bytes([pair[0], pair[1]])).collect()
    }

    fn peak(samples: &[i16]) -> i16 {
        samples.iter().map(|sample| sample.abs()).max().unwrap_or(0)
    }

    fn quarter_rms(samples: &[i16]) -> [f64; 4] {
        let mut rms = [0.0; 4];
        for (slot, chunk) in rms.iter_mut().zip(samples.chunks(samples.len() / 4)) {
            *slot = (chunk.iter().map(|sample| f64::from(*sample).powi(2)).sum::<f64>() / chunk.len() as f64).sqrt();
        }
        rms
    }

    #[test]
    fn cues_are_24k_mono_i16_le_and_audible() {
        for (cue, seconds) in [(VoiceCue::Connecting, CONNECTING_SECONDS), (VoiceCue::Connected, CONNECTED_SECONDS)] {
            let pcm = pcm(cue);
            assert_eq!(pcm.len(), (seconds * SAMPLE_RATE as f32).round() as usize * 2);
            let samples = samples(cue);
            let loudest = peak(&samples);
            assert!(loudest > 2000);
            assert!(loudest < i16::MAX);
            assert_eq!(samples[0], 0);
            assert!(samples.last().unwrap().abs() <= 1);
            let non_zero = samples.iter().filter(|sample| **sample != 0).count();
            assert!(non_zero > samples.len() / 2);
        }
    }

    #[test]
    fn connecting_and_connected_are_distinct() {
        let connecting = samples(VoiceCue::Connecting);
        let connected = samples(VoiceCue::Connected);
        assert!(connecting.len() > connected.len());
        assert_ne!(pcm(VoiceCue::Connecting), pcm(VoiceCue::Connected));
        assert!(peak(&connected) > peak(&connecting));
        let connecting = quarter_rms(&connecting);
        let connected = quarter_rms(&connected);
        assert!(connecting[1] > connecting[0] && connecting[2] > connecting[3]);
        assert!(connected[0] > connected[1] && connected[1] > connected[2] && connected[2] > connected[3]);
        assert!(connected[0] > connecting[0] * 2.0);
        assert!(CONNECTING_REPEAT < Duration::from_secs_f32(CONNECTING_SECONDS));
    }

    #[test]
    fn synthesis_is_deterministic() {
        assert_eq!(connecting(), connecting());
        assert_eq!(connected(), connected());
        assert_eq!(pcm(VoiceCue::Connecting), pcm(VoiceCue::Connecting));
        assert_eq!(pcm(VoiceCue::Connected), pcm(VoiceCue::Connected));
    }

    #[test]
    fn encoding_clamps_and_handles_silence() {
        let encoded = encode(&[2.0, -2.0, 0.5, -0.5]);
        let decoded: Vec<i16> = encoded
            .chunks_exact(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        assert_eq!(decoded, vec![i16::MAX, -i16::MAX, 16384, -16384]);
        assert_eq!(encode(&[0.0, 0.0]), vec![0, 0, 0, 0]);
        let mut silence = [0.0f32; 4];
        normalize(&mut silence, 0.2);
        assert_eq!(silence, [0.0; 4]);
    }
}
