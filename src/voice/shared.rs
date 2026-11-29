//! State shared between the audio threads, the voice connection and the UI.
//! Everything is lock-light: the UI only reads atomics and a small map a few times a second.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Max buffered audio per direction (keeps latency bounded if a clock drifts).
pub const MAX_BUFFER_MS: usize = 200;
/// How long the voice-activity gate stays open after the last loud chunk.
pub const VAD_HANGOVER_MS: u64 = 300;
/// Push-to-talk stays open this long after the last key press when the terminal
/// can't report key releases (auto-repeat keeps it alive while the key is held).
pub const PTT_HOLD_MS: u64 = 700;

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// RMS level (0..1) above which voice activity opens the microphone.
pub fn threshold_for(sensitivity: &str) -> f32 {
    match sensitivity {
        "high" => 0.008,
        "low" => 0.045,
        _ => 0.02,
    }
}

#[derive(Default)]
pub struct Shared {
    mic_level: AtomicU32,
    out_level: AtomicU32,
    threshold: AtomicU32,
    volume: AtomicU32,
    pub muted: AtomicBool,
    pub deafened: AtomicBool,
    pub ptt: AtomicBool,
    ptt_until: AtomicU64,
    vad_until: AtomicU64,
    pub input_ok: AtomicBool,
    pub output_ok: AtomicBool,
    pub mic_rate: AtomicU32,
    pub out_rate: AtomicU32,
    pub out_channels: AtomicU32,
    pub mic: Mutex<VecDeque<f32>>,
    pub out: Mutex<VecDeque<f32>>,
    speakers: Mutex<HashMap<String, Instant>>,
    pub ssrc_users: Mutex<HashMap<u32, String>>,
    pub notes: Mutex<Vec<String>>,
}

impl Shared {
    pub fn new(volume: u16, sensitivity: &str) -> Self {
        let s = Self::default();
        s.set_volume(volume);
        s.set_threshold(threshold_for(sensitivity));
        s
    }
    pub fn set_volume(&self, pct: u16) {
        self.volume.store(pct.min(200) as u32, Relaxed);
    }
    pub fn volume(&self) -> f32 {
        self.volume.load(Relaxed) as f32 / 100.0
    }
    pub fn set_threshold(&self, t: f32) {
        self.threshold.store(t.to_bits(), Relaxed);
    }
    pub fn threshold(&self) -> f32 {
        f32::from_bits(self.threshold.load(Relaxed))
    }
    pub fn mic_level(&self) -> f32 {
        f32::from_bits(self.mic_level.load(Relaxed))
    }
    pub fn out_level(&self) -> f32 {
        f32::from_bits(self.out_level.load(Relaxed))
    }
    pub fn note(&self, text: impl Into<String>) {
        if let Ok(mut n) = self.notes.lock() {
            n.push(text.into());
        }
    }
    pub fn take_notes(&self) -> Vec<String> {
        self.notes.lock().map(|mut n| std::mem::take(&mut *n)).unwrap_or_default()
    }

    /// Called from the capture callback with mono samples at `mic_rate`.
    pub fn push_mic(&self, mono: &[f32]) {
        let level = rms(mono);
        // smooth falling edge so the meter doesn't flicker
        let prev = self.mic_level();
        let shown = if level > prev { level } else { prev * 0.85 + level * 0.15 };
        self.mic_level.store(shown.to_bits(), Relaxed);
        if level > self.threshold() {
            self.vad_until.store(now_ms() + VAD_HANGOVER_MS, Relaxed);
        }
        let cap = self.mic_rate.load(Relaxed).max(8000) as usize * MAX_BUFFER_MS / 1000;
        if let Ok(mut q) = self.mic.lock() {
            q.extend(mono.iter().copied());
            while q.len() > cap {
                q.pop_front();
            }
        }
    }

    /// Is the microphone open right now (not muted, and voice activity or push-to-talk)?
    pub fn transmitting(&self) -> bool {
        if self.muted.load(Relaxed) || !self.input_ok.load(Relaxed) {
            return false;
        }
        let now = now_ms();
        if self.ptt.load(Relaxed) { now < self.ptt_until.load(Relaxed) } else { now < self.vad_until.load(Relaxed) }
    }
    pub fn ptt_down(&self, until_release: bool) {
        let hold = if until_release { 60_000 } else { PTT_HOLD_MS };
        self.ptt_until.store(now_ms() + hold, Relaxed);
    }
    pub fn ptt_up(&self) {
        self.ptt_until.store(0, Relaxed);
    }

    /// Fill `buf` (mono f32 at mic_rate) for the encoder; silence when the gate is closed.
    /// Never blocks for long: returns what's buffered, or 10 ms of silence.
    pub fn pull_mic(&self, max: usize) -> Vec<f32> {
        let open = self.transmitting();
        let mut got: Vec<f32> = match self.mic.lock() {
            Ok(mut q) => {
                let n = q.len().min(max);
                q.drain(..n).collect()
            }
            Err(_) => vec![],
        };
        if got.is_empty() {
            let ten_ms = (self.mic_rate.load(Relaxed).max(8000) / 100) as usize;
            got = vec![0.0; ten_ms.min(max).max(1)];
        }
        if !open {
            got.iter_mut().for_each(|s| *s = 0.0);
        }
        got
    }

    /// One 20 ms tick of decoded voice (interleaved stereo i16 @ 48 kHz) per speaking user.
    pub fn push_voice(&self, users: &[(Option<String>, &[i16])]) {
        for (u, _) in users {
            if let Some(u) = u
                && let Ok(mut s) = self.speakers.lock() {
                    s.insert(u.clone(), Instant::now());
                }
        }
        if self.deafened.load(Relaxed) || !self.output_ok.load(Relaxed) {
            self.out_level.store(0f32.to_bits(), Relaxed);
            return;
        }
        let len = users.iter().map(|(_, p)| p.len()).max().unwrap_or(0);
        if len == 0 {
            self.out_level.store((self.out_level() * 0.8).to_bits(), Relaxed);
            return;
        }
        let vol = self.volume();
        let mut mixed = vec![0f32; len];
        for (_, pcm) in users {
            for (m, s) in mixed.iter_mut().zip(pcm.iter()) {
                *m += *s as f32 / 32768.0;
            }
        }
        for m in mixed.iter_mut() {
            *m = (*m * vol).clamp(-1.0, 1.0);
        }
        self.out_level.store(rms(&mixed).to_bits(), Relaxed);
        let rate = self.out_rate.load(Relaxed).max(8000);
        let ch = self.out_channels.load(Relaxed).max(1) as usize;
        let frames = to_device(&mixed, 48_000, rate, ch);
        let cap = rate as usize * ch * MAX_BUFFER_MS / 1000;
        if let Ok(mut q) = self.out.lock() {
            q.extend(frames);
            while q.len() > cap {
                q.pop_front();
            }
        }
    }

    /// Fill a playback buffer (interleaved, device channels); silence on underflow.
    pub fn pull_out(&self, buf: &mut [f32]) {
        let mut q = match self.out.lock() {
            Ok(q) => q,
            Err(_) => {
                buf.iter_mut().for_each(|s| *s = 0.0);
                return;
            }
        };
        for s in buf.iter_mut() {
            *s = q.pop_front().unwrap_or(0.0);
        }
    }

    pub fn is_speaking(&self, user: &str) -> bool {
        self.speakers.lock().ok().and_then(|s| s.get(user).map(|t| t.elapsed() < Duration::from_millis(350))).unwrap_or(false)
    }
    pub fn mark_speaking(&self, user: &str) {
        if let Ok(mut s) = self.speakers.lock() {
            s.insert(user.to_string(), Instant::now());
        }
    }
}

pub fn rms(s: &[f32]) -> f32 {
    if s.is_empty() {
        return 0.0;
    }
    (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt()
}

/// Interleaved stereo at `from` Hz → interleaved `ch` channels at `to` Hz (linear resampling).
pub fn to_device(stereo: &[f32], from: u32, to: u32, ch: usize) -> Vec<f32> {
    let frames = stereo.len() / 2;
    if frames == 0 {
        return vec![];
    }
    let out_frames = ((frames as u64 * to as u64) / from.max(1) as u64).max(1) as usize;
    let mut out = Vec::with_capacity(out_frames * ch);
    for i in 0..out_frames {
        let pos = i as f64 * from as f64 / to as f64;
        let i0 = (pos.floor() as usize).min(frames - 1);
        let i1 = (i0 + 1).min(frames - 1);
        let t = (pos - i0 as f64) as f32;
        let l = stereo[i0 * 2] * (1.0 - t) + stereo[i1 * 2] * t;
        let r = stereo[i0 * 2 + 1] * (1.0 - t) + stereo[i1 * 2 + 1] * t;
        match ch {
            1 => out.push((l + r) * 0.5),
            _ => {
                out.push(l);
                out.push(r);
                out.extend(std::iter::repeat_n(0.0, ch - 2));
            }
        }
    }
    out
}

/// A text meter like `▮▮▮▮▮▯▯▯▯▯` for a 0..1 level (log-ish scale so speech fills it).
pub fn meter(level: f32, width: usize, ascii: bool) -> String {
    let db = 20.0 * level.max(1e-5).log10(); // -100..0
    let frac = ((db + 50.0) / 50.0).clamp(0.0, 1.0);
    let on = (frac * width as f32).round() as usize;
    let (a, b) = if ascii { ('#', '-') } else { ('▮', '▯') };
    std::iter::repeat_n(a, on).chain(std::iter::repeat_n(b, width - on.min(width))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vad_gate_mute_and_ptt() {
        let s = Shared::new(100, "medium");
        s.input_ok.store(true, Relaxed);
        s.mic_rate.store(48_000, Relaxed);
        s.push_mic(&[0.0; 480]);
        assert!(!s.transmitting(), "silence keeps the gate closed");
        s.push_mic(&[0.5; 480]);
        assert!(s.transmitting(), "speech opens it");
        assert!(s.mic_level() > 0.4);
        assert!(s.pull_mic(10_000).iter().any(|x| *x != 0.0));
        s.muted.store(true, Relaxed);
        assert!(!s.transmitting());
        s.push_mic(&[0.5; 480]);
        assert!(s.pull_mic(10_000).iter().all(|x| *x == 0.0), "muted → silence");
        s.muted.store(false, Relaxed);
        s.ptt.store(true, Relaxed);
        assert!(!s.transmitting(), "push-to-talk ignores voice activity");
        s.ptt_down(false);
        assert!(s.transmitting());
        s.ptt_up();
        assert!(!s.transmitting());
        // no data buffered → 10 ms of silence, never blocks
        assert_eq!(s.pull_mic(10_000).len(), 480);
    }

    #[test]
    fn playback_mix_volume_deafen_and_speakers() {
        let s = Shared::new(50, "high");
        s.output_ok.store(true, Relaxed);
        s.out_rate.store(48_000, Relaxed);
        s.out_channels.store(2, Relaxed);
        let a = vec![16384i16; 1920];
        s.push_voice(&[(Some("7".into()), &a), (None, &a)]);
        assert!(s.is_speaking("7") && !s.is_speaking("8"));
        let mut buf = vec![0f32; 4];
        s.pull_out(&mut buf);
        assert!((buf[0] - 0.5).abs() < 0.01, "two voices at 0.5 mixed at 50% volume: {}", buf[0]);
        s.deafened.store(true, Relaxed);
        s.out.lock().unwrap().clear();
        s.push_voice(&[(Some("7".into()), &a)]);
        s.pull_out(&mut buf);
        assert!(buf.iter().all(|x| *x == 0.0), "deafened → nothing played");
    }

    #[test]
    fn resample_and_meter() {
        let st = vec![0.5f32; 960 * 2];
        assert_eq!(to_device(&st, 48_000, 44_100, 2).len(), 882 * 2);
        assert_eq!(to_device(&st, 48_000, 48_000, 1).len(), 960);
        assert_eq!(to_device(&st, 48_000, 48_000, 6).len(), 960 * 6);
        assert_eq!(meter(0.0, 10, true), "----------");
        assert_eq!(meter(1.0, 10, false), "▮▮▮▮▮▮▮▮▮▮");
        assert!(threshold_for("high") < threshold_for("low"));
    }
}
