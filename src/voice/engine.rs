//! Real voice: the songbird driver speaks Discord's voice protocol (voice WebSocket v8,
//! UDP/RTP, Opus, transport encryption and DAVE end-to-end encryption); cpal captures
//! the microphone and plays everyone else.
//!
//! Threads: one audio thread owns the cpal streams (they aren't `Send` everywhere), one
//! tokio task owns the songbird driver. They meet in [`Shared`] — ring buffers + atomics —
//! so nothing ever blocks the UI. Missing devices are reported, never fatal.

use std::io::{Read, Seek, SeekFrom};
use std::num::NonZeroU64;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use songbird::driver::retry::Retry;
use songbird::driver::{Channels, DecodeConfig, DecodeMode, SampleRate};
use songbird::events::{CoreEvent, Event, EventContext, EventHandler};
use songbird::id::{ChannelId, GuildId, UserId};
use songbird::input::{Input, RawAdapter};
use songbird::{Config as SbConfig, ConnectionInfo, Driver};
use songbird::input::core::io::MediaSource;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::shared::Shared;
use super::{VoiceEvent, VoiceInfo};

// ----------------------------------------------------------------------------- devices
fn host_devices(input: bool) -> Vec<String> {
    let host = cpal::default_host();
    let list = if input { host.input_devices() } else { host.output_devices() };
    let mut names: Vec<String> = list.map(|it| it.map(|d| d.to_string()).collect()).unwrap_or_default();
    names.dedup();
    names
}

/// (microphones, outputs) — names as the OS shows them.
pub fn list_devices() -> (Vec<String>, Vec<String>) {
    (host_devices(true), host_devices(false))
}

fn pick(input: bool, name: &str) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if name != "default" && !name.is_empty() {
        let list = if input { host.input_devices() } else { host.output_devices() };
        if let Ok(mut it) = list
            && let Some(d) = it.find(|d| d.to_string() == name) {
                return Some(d);
            }
    }
    if input { host.default_input_device() } else { host.default_output_device() }
}

// ----------------------------------------------------------------------------- audio thread
/// Owns the cpal streams on their own thread; dropping it stops capture and playback.
pub struct AudioHandle {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for AudioHandle {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

macro_rules! input_stream {
    ($dev:expr, $cfg:expr, $t:ty, $shared:expr, $ch:expr) => {{
        let sh = $shared.clone();
        let ch = $ch as usize;
        $dev.build_input_stream::<$t, _, _>(
            $cfg,
            move |data: &[$t], _| {
                let mono: Vec<f32> = data
                    .chunks(ch.max(1))
                    .map(|fr| fr.iter().map(|s| <f32 as cpal::FromSample<$t>>::from_sample_(*s)).sum::<f32>() / fr.len().max(1) as f32)
                    .collect();
                sh.push_mic(&mono);
            },
            {
                let sh = $shared.clone();
                move |e| sh.note(format!("microphone error: {e}"))
            },
            None,
        )
    }};
}

macro_rules! output_stream {
    ($dev:expr, $cfg:expr, $t:ty, $shared:expr) => {{
        let sh = $shared.clone();
        let mut tmp: Vec<f32> = vec![];
        $dev.build_output_stream::<$t, _, _>(
            $cfg,
            move |data: &mut [$t], _| {
                tmp.resize(data.len(), 0.0);
                sh.pull_out(&mut tmp);
                for (d, s) in data.iter_mut().zip(tmp.iter()) {
                    *d = <$t as cpal::FromSample<f32>>::from_sample_(*s);
                }
            },
            {
                let sh = $shared.clone();
                move |e| sh.note(format!("audio output error: {e}"))
            },
            None,
        )
    }};
}

fn open_input(shared: &Arc<Shared>, name: &str) -> Result<cpal::Stream, String> {
    if name == "none" {
        return Err("microphone turned off in Settings".into());
    }
    let dev = pick(true, name).ok_or("no microphone found")?;
    let sc = dev.default_input_config().map_err(|e| format!("microphone: {e}"))?;
    let cfg: cpal::StreamConfig = sc.config();
    shared.mic_rate.store(cfg.sample_rate, Relaxed);
    let ch = cfg.channels;
    let stream = match sc.sample_format() {
        cpal::SampleFormat::F32 => input_stream!(dev, cfg, f32, shared, ch),
        cpal::SampleFormat::I16 => input_stream!(dev, cfg, i16, shared, ch),
        cpal::SampleFormat::U16 => input_stream!(dev, cfg, u16, shared, ch),
        cpal::SampleFormat::I32 => input_stream!(dev, cfg, i32, shared, ch),
        other => return Err(format!("microphone sample format {other:?} isn't supported")),
    }
    .map_err(|e| format!("microphone: {e}"))?;
    stream.play().map_err(|e| format!("microphone: {e}"))?;
    Ok(stream)
}

fn open_output(shared: &Arc<Shared>, name: &str) -> Result<cpal::Stream, String> {
    if name == "none" {
        return Err("audio output turned off in Settings".into());
    }
    let dev = pick(false, name).ok_or("no audio output found")?;
    let sc = dev.default_output_config().map_err(|e| format!("output: {e}"))?;
    let cfg: cpal::StreamConfig = sc.config();
    shared.out_rate.store(cfg.sample_rate, Relaxed);
    shared.out_channels.store(cfg.channels as u32, Relaxed);
    let stream = match sc.sample_format() {
        cpal::SampleFormat::F32 => output_stream!(dev, cfg, f32, shared),
        cpal::SampleFormat::I16 => output_stream!(dev, cfg, i16, shared),
        cpal::SampleFormat::U16 => output_stream!(dev, cfg, u16, shared),
        cpal::SampleFormat::I32 => output_stream!(dev, cfg, i32, shared),
        other => return Err(format!("output sample format {other:?} isn't supported")),
    }
    .map_err(|e| format!("output: {e}"))?;
    stream.play().map_err(|e| format!("output: {e}"))?;
    Ok(stream)
}

impl AudioHandle {
    /// Start capture (and playback if `playback`) on a dedicated thread. Problems become notes
    /// in `shared` and `input_ok` / `output_ok` stay false — the call goes on without them.
    pub fn start(shared: Arc<Shared>, input: &str, output: &str, playback: bool) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (input, output) = (input.to_string(), output.to_string());
        let st = stop.clone();
        let thread = std::thread::Builder::new()
            .name("xx-kaori-audio".into())
            .spawn(move || {
                let _in = match open_input(&shared, &input) {
                    Ok(s) => {
                        shared.input_ok.store(true, Relaxed);
                        Some(s)
                    }
                    Err(e) => {
                        shared.note(format!("{e} — listen-only"));
                        None
                    }
                };
                let _out = if playback {
                    match open_output(&shared, &output) {
                        Ok(s) => {
                            shared.output_ok.store(true, Relaxed);
                            Some(s)
                        }
                        Err(e) => {
                            shared.note(format!("{e} — you won't hear others"));
                            None
                        }
                    }
                } else {
                    None
                };
                while !st.load(Relaxed) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                shared.input_ok.store(false, Relaxed);
                shared.output_ok.store(false, Relaxed);
            })
            .ok();
        Self { stop, thread }
    }
}

// ----------------------------------------------------------------------------- mic → songbird
/// Live microphone as a never-ending raw f32 PCM stream for songbird's encoder.
struct MicSource(Arc<Shared>);

impl Read for MicSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let max = buf.len() / 4;
        if max == 0 {
            return Ok(0);
        }
        // wait briefly for real samples so we don't pad with silence needlessly
        for _ in 0..4 {
            if self.0.mic.lock().map(|q| !q.is_empty()).unwrap_or(true) {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let samples = self.0.pull_mic(max);
        for (i, s) in samples.iter().enumerate() {
            buf[i * 4..i * 4 + 4].copy_from_slice(&s.to_le_bytes());
        }
        Ok(samples.len() * 4)
    }
}

impl Seek for MicSource {
    fn seek(&mut self, _: SeekFrom) -> std::io::Result<u64> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

impl MediaSource for MicSource {
    fn is_seekable(&self) -> bool {
        false
    }
    fn byte_len(&self) -> Option<u64> {
        None
    }
}

// ----------------------------------------------------------------------------- events
struct Handler {
    shared: Arc<Shared>,
    tx: UnboundedSender<VoiceEvent>,
}

#[async_trait::async_trait]
impl EventHandler for Handler {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<Event> {
        match ctx {
            EventContext::SpeakingStateUpdate(s) => {
                if let (Some(u), Ok(mut m)) = (s.user_id, self.shared.ssrc_users.lock()) {
                    m.insert(s.ssrc, u.0.to_string());
                }
            }
            EventContext::VoiceTick(tick) => {
                let users = self.shared.ssrc_users.lock().map(|m| m.clone()).unwrap_or_default();
                let voices: Vec<(Option<String>, &[i16])> = tick
                    .speaking
                    .iter()
                    .filter_map(|(ssrc, d)| d.decoded_voice.as_deref().map(|pcm| (users.get(ssrc).cloned(), pcm)))
                    .collect();
                self.shared.push_voice(&voices);
            }
            EventContext::DriverConnect(_) => {
                let _ = self.tx.send(VoiceEvent::Connected);
            }
            EventContext::DriverReconnect(_) => {
                let _ = self.tx.send(VoiceEvent::Info("voice reconnected".into()));
            }
            EventContext::DriverDisconnect(d) => {
                let why = d.reason.map(|r| format!("{r:?}")).unwrap_or_else(|| "closed".into());
                let _ = self.tx.send(VoiceEvent::Disconnected(why));
            }
            _ => {}
        }
        None
    }
}

// ----------------------------------------------------------------------------- the link
enum Cmd {
    Leave,
}

/// One live voice connection. Drop or [`VoiceLink::leave`] to hang up.
pub struct VoiceLink {
    cmd: UnboundedSender<Cmd>,
    _audio: AudioHandle,
}

fn nz(s: &str, what: &str) -> Result<NonZeroU64, String> {
    s.parse::<u64>().ok().and_then(NonZeroU64::new).ok_or_else(|| format!("bad {what} id {s:?}"))
}

impl VoiceLink {
    /// Connect to the voice server Discord assigned (VOICE_SERVER_UPDATE + our session id).
    /// Progress and failures arrive as [`VoiceEvent`]s on `events`. Must run inside tokio.
    pub fn start(info: VoiceInfo, shared: Arc<Shared>, input: &str, output: &str, events: UnboundedSender<VoiceEvent>) -> Result<Self, String> {
        let conn = ConnectionInfo {
            channel_id: ChannelId::from(nz(&info.channel_id, "channel")?),
            endpoint: info.endpoint.trim_start_matches("wss://").trim_end_matches(":443").to_string(),
            guild_id: GuildId::from(nz(&info.guild_id, "server")?),
            session_id: info.session_id.clone(),
            token: info.token.clone(),
            user_id: UserId::from(nz(&info.user_id, "user")?),
        };
        let audio = AudioHandle::start(shared.clone(), input, output, true);
        let (cmd_tx, cmd_rx) = unbounded_channel();
        let config = SbConfig::default()
            .decode_mode(DecodeMode::Decode(DecodeConfig::new(Channels::Stereo, SampleRate::Hz48000)))
            // a couple of quick retries, then report and fall back instead of hanging
            .driver_retry(Retry { retry_limit: std::num::NonZeroU8::new(2), ..Default::default() });
        tokio::spawn(run(conn, config, shared, events, cmd_rx));
        Ok(Self { cmd: cmd_tx, _audio: audio })
    }

    pub fn leave(self) {
        let _ = self.cmd.send(Cmd::Leave);
    }
}

async fn run(conn: ConnectionInfo, config: SbConfig, shared: Arc<Shared>, events: UnboundedSender<VoiceEvent>, mut cmds: UnboundedReceiver<Cmd>) {
    let mut driver = Driver::new(config);
    for ev in [CoreEvent::SpeakingStateUpdate, CoreEvent::VoiceTick, CoreEvent::DriverConnect, CoreEvent::DriverReconnect, CoreEvent::DriverDisconnect] {
        driver.add_global_event(Event::Core(ev), Handler { shared: shared.clone(), tx: events.clone() });
    }
    let connect = driver.connect(conn);
    match tokio::time::timeout(Duration::from_secs(20), connect).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            let _ = events.send(VoiceEvent::Failed(format!("voice connection failed: {e}")));
            return;
        }
        Err(_) => {
            let _ = events.send(VoiceEvent::Failed("voice server didn't answer in 20 s".into()));
            return;
        }
    }
    // give the audio thread a moment to open the microphone, then start sending it
    for _ in 0..20 {
        if shared.input_ok.load(Relaxed) || !shared.notes.lock().map(|n| n.is_empty()).unwrap_or(true) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if shared.input_ok.load(Relaxed) {
        let rate = shared.mic_rate.load(Relaxed).max(8000);
        driver.play_input(Input::from(RawAdapter::new(MicSource(shared.clone()), rate, 1)));
    }
    // Gate: mute the driver while we're silent so others don't see a permanent speaking ring.
    let mut gate = tokio::time::interval(Duration::from_millis(20));
    let mut open = false;
    driver.mute(true);
    loop {
        tokio::select! {
            c = cmds.recv() => match c {
                Some(Cmd::Leave) | None => break,
            },
            _ = gate.tick() => {
                let now = shared.transmitting();
                if now != open {
                    open = now;
                    driver.mute(!open);
                }
            }
        }
    }
    driver.leave();
    let _ = events.send(VoiceEvent::Disconnected("left".into()));
}
