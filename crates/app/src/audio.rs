//! Audio decoding (symphonia), non-destructive trim/speed/volume, multi-voice overlap mixer,
//! independent mic vs local monitor gains, seek/pause/loop, and Auto Push-to-Talk sync.

use crate::hotkeys;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use shared_ring::SHARED_RING_FILE_PATH;
use std::collections::VecDeque;
use std::f32::consts::PI;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub const DEFAULT_RATE: u32 = 48_000;
const TICK_MS: u64 = 10;
const PREBUFFER_MS: u64 = 60;
const MAX_OVERLAP_VOICES: usize = 8;

#[derive(Clone, Copy, Debug)]
pub struct ClipPlayOpts {
    pub volume: f32,
    pub trim_start_sec: f32,
    pub trim_end_sec: f32,
    pub speed: f32,
    pub fade_in_sec: f32,
    pub fade_out_sec: f32,
}

impl Default for ClipPlayOpts {
    fn default() -> Self {
        Self {
            volume: 1.0,
            trim_start_sec: 0.0,
            trim_end_sec: 0.0,
            speed: 1.0,
            fade_in_sec: 0.0,
            fade_out_sec: 0.0,
        }
    }
}

#[derive(Clone)]
pub struct DecodedClip {
    pub id: String,
    pub name: String,
    /// Interleaved stereo f32 PCM samples at `sample_rate`.
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub duration_sec: f32,
}

pub fn probe_duration(path: &Path) -> Result<f32, String> {
    let clip = decode_and_prepare(path, DEFAULT_RATE, false, ClipPlayOpts::default())?;
    Ok(clip.duration_sec)
}

pub fn generate_beep(id: String, freq_hz: f32, duration_sec: f32, target_rate: u32) -> DecodedClip {
    let rate = target_rate.max(8_000);
    let frames = (rate as f32 * duration_sec).max(1.0) as usize;
    let fade = (frames / 20).clamp(1, 240);
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let env = if i < fade {
            i as f32 / fade as f32
        } else if i + fade > frames {
            (frames - i) as f32 / fade as f32
        } else {
            1.0
        };
        let s = 0.25 * env * (2.0 * PI * freq_hz * (i as f32) / rate as f32).sin();
        samples.push(s);
        samples.push(s);
    }
    DecodedClip {
        id,
        name: "ทดสอบ Beep 440 Hz".to_string(),
        samples,
        sample_rate: rate,
        duration_sec,
    }
}

pub fn decode_and_prepare(
    path: &Path,
    target_rate: u32,
    normalize: bool,
    opts: ClipPlayOpts,
) -> Result<DecodedClip, String> {
    let file = File::open(path).map_err(|e| format!("เปิดไฟล์ไม่สำเร็จ: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| format!("ไม่รองรับรูปแบบไฟล์นี้: {e}"))?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| "ไม่พบแทร็กเสียงในไฟล์".to_string())?;
    let track_id = track.id;
    let codec_params = track.codec_params.clone();

    let mut decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|e| format!("สร้างตัวถอดเสียงไม่สำเร็จ: {e}"))?;

    let mut src_rate = codec_params.sample_rate.unwrap_or(target_rate);
    let mut stereo: Vec<f32> = Vec::new();
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(ref e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => break,
            Err(_) => break,
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymError::DecodeError(_)) => continue,
            Err(_) => break,
        };
        let spec = *decoded.spec();
        src_rate = spec.rate;
        let ch = spec.channels.count().max(1);
        let frames = decoded.frames();

        let buf = sample_buf
            .get_or_insert_with(|| SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
        if buf.capacity() < frames * ch {
            *buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        }
        buf.copy_interleaved_ref(decoded);
        let data = buf.samples();
        for f in 0..frames {
            let base = f * ch;
            let l = data[base];
            let r = if ch >= 2 { data[base + 1] } else { l };
            stereo.push(l);
            stereo.push(r);
        }
    }

    if stereo.is_empty() {
        return Err("ไฟล์เสียงไม่มีข้อมูล".to_string());
    }

    // Apply non-destructive start/end trim at source sample rate.
    let total_src_frames = stereo.len() / 2;
    let start_frame = ((opts.trim_start_sec.max(0.0) * src_rate as f32).round() as usize)
        .min(total_src_frames.saturating_sub(1));
    let end_frame = if opts.trim_end_sec > opts.trim_start_sec + 0.05 {
        ((opts.trim_end_sec * src_rate as f32).round() as usize).clamp(start_frame + 1, total_src_frames)
    } else {
        total_src_frames
    };
    let trimmed = &stereo[start_frame * 2..end_frame * 2];

    // Apply sample-rate conversion + speed/pitch factor in a single pass using Lanczos-3 windowed sinc.
    let speed = opts.speed.clamp(0.5, 2.0);
    let effective_src_rate = ((src_rate as f64) * (speed as f64)).round().max(4_000.0) as u32;
    let mut out = if effective_src_rate != target_rate && target_rate >= 8_000 {
        resample_stereo_hq(trimmed, effective_src_rate, target_rate)
    } else {
        trimmed.to_vec()
    };

    if normalize {
        // Leave ~1.4 dB headroom (0.85) so Discord/Opus never clips transient peaks.
        normalize_peak(&mut out, 0.85);
    }

    let vol = opts.volume.clamp(0.05, 2.0);
    if (vol - 1.0).abs() > 0.005 {
        for s in &mut out {
            *s = shared_ring::soft_limit(*s * vol);
        }
    }

    apply_fades(&mut out, target_rate, opts.fade_in_sec, opts.fade_out_sec);

    let duration_sec = (out.len() / 2) as f32 / target_rate as f32;
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("clip")
        .to_string();
    Ok(DecodedClip {
        id: path.to_string_lossy().to_string(),
        name,
        samples: out,
        sample_rate: target_rate,
        duration_sec,
    })
}

/// Apply smooth linear fade-in and fade-out ramps on interleaved stereo PCM.
pub fn apply_fades(samples: &mut [f32], sample_rate: u32, fade_in_sec: f32, fade_out_sec: f32) {
    let total_frames = samples.len() / 2;
    if total_frames == 0 || sample_rate == 0 {
        return;
    }
    let in_frames = ((fade_in_sec.max(0.0) * sample_rate as f32).round() as usize).min(total_frames);
    for f in 0..in_frames {
        let g = f as f32 / in_frames.max(1) as f32;
        samples[f * 2] *= g;
        samples[f * 2 + 1] *= g;
    }
    let out_frames =
        ((fade_out_sec.max(0.0) * sample_rate as f32).round() as usize).min(total_frames);
    let out_start = total_frames.saturating_sub(out_frames);
    for f in out_start..total_frames {
        let rem = total_frames - 1 - f;
        let g = rem as f32 / out_frames.max(1) as f32;
        samples[f * 2] *= g;
        samples[f * 2 + 1] *= g;
    }
}

/// Decode an audio file and downsample its envelope into `bar_count` normalized peaks (0.0..=1.0).
pub fn compute_waveform(path: &Path, bar_count: usize) -> Result<(Vec<f32>, f32), String> {
    let clip = decode_and_prepare(path, DEFAULT_RATE, false, ClipPlayOpts::default())?;
    let total_frames = clip.samples.len() / 2;
    if total_frames == 0 || bar_count == 0 {
        return Ok((vec![0.0; bar_count], 0.0));
    }
    let mut bars = vec![0.0f32; bar_count];
    let frames_per_bar = (total_frames as f64 / bar_count as f64).max(1.0);
    let mut global_peak = 0.001f32;
    for (b, slot) in bars.iter_mut().enumerate() {
        let start = ((b as f64) * frames_per_bar) as usize;
        let end = (((b + 1) as f64) * frames_per_bar).ceil() as usize;
        let end = end.min(total_frames).max(start + 1).min(total_frames);
        let mut p = 0.0f32;
        for f in start..end {
            let l = clip.samples[f * 2].abs();
            let r = clip.samples[f * 2 + 1].abs();
            p = p.max(l.max(r));
        }
        *slot = p;
        global_peak = global_peak.max(p);
    }
    for b in &mut bars {
        *b = (*b / global_peak).clamp(0.03, 1.0);
    }
    Ok((bars, clip.duration_sec))
}

/// Render edited audio (trim, speed, volume, fade-in/out) to a standard 16-bit stereo WAV file.
pub fn export_edited_wav(
    src_path: &Path,
    dst_path: &Path,
    target_rate: u32,
    normalize: bool,
    opts: ClipPlayOpts,
) -> Result<(), String> {
    let clip = decode_and_prepare(src_path, target_rate, normalize, opts)?;
    write_wav_16bit_stereo(dst_path, &clip.samples, clip.sample_rate)
}

pub fn write_wav_16bit_stereo(path: &Path, samples: &[f32], sample_rate: u32) -> Result<(), String> {
    use std::io::Write;
    let num_samples = samples.len();
    let data_bytes = (num_samples * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let byte_rate = sample_rate * 2 * 2;
    let mut f = File::create(path).map_err(|e| format!("สร้างไฟล์ WAV ไม่สำเร็จ: {e}"))?;
    let mut hdr = Vec::with_capacity(44);
    hdr.extend_from_slice(b"RIFF");
    hdr.extend_from_slice(&riff_size.to_le_bytes());
    hdr.extend_from_slice(b"WAVE");
    hdr.extend_from_slice(b"fmt ");
    hdr.extend_from_slice(&16u32.to_le_bytes());
    hdr.extend_from_slice(&1u16.to_le_bytes()); // PCM
    hdr.extend_from_slice(&2u16.to_le_bytes()); // Stereo
    hdr.extend_from_slice(&sample_rate.to_le_bytes());
    hdr.extend_from_slice(&byte_rate.to_le_bytes());
    hdr.extend_from_slice(&4u16.to_le_bytes()); // Block align
    hdr.extend_from_slice(&16u16.to_le_bytes()); // Bits per sample
    hdr.extend_from_slice(b"data");
    hdr.extend_from_slice(&data_bytes.to_le_bytes());
    f.write_all(&hdr).map_err(|e| e.to_string())?;

    let mut pcm = Vec::with_capacity(num_samples * 2);
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        pcm.extend_from_slice(&v.to_le_bytes());
    }
    f.write_all(&pcm).map_err(|e| e.to_string())?;
    Ok(())
}

/// High-fidelity Lanczos-3 windowed-sinc resampler for interleaved stereo f32 PCM.
/// Preserves high-frequency clarity on 44.1 -> 48 kHz conversion and applies anti-aliasing
/// cutoff when downsampling (e.g. 96 -> 48 kHz or speed > 1.0x).
pub fn resample_stereo_hq(input: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    let in_frames = input.len() / 2;
    if in_frames == 0 || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate {
        return input.to_vec();
    }
    let out_frames = ((in_frames as f64) * (dst_rate as f64) / (src_rate as f64))
        .round()
        .max(1.0) as usize;
    let ratio = (src_rate as f64) / (dst_rate as f64);
    let cutoff = (dst_rate as f64 / src_rate as f64).min(1.0);
    let a = 3.0f64;
    let radius = (a / cutoff).ceil() as isize;
    let max_idx = (in_frames - 1) as isize;
    let mut out = Vec::with_capacity(out_frames * 2);

    #[inline]
    fn sinc(x: f64) -> f64 {
        if x.abs() < 1e-9 {
            1.0
        } else {
            let px = std::f64::consts::PI * x;
            px.sin() / px
        }
    }

    for i in 0..out_frames {
        let pos = (i as f64) * ratio;
        let center = pos.floor() as isize;
        let mut sum_l = 0.0f64;
        let mut sum_r = 0.0f64;
        let mut w_sum = 0.0f64;

        for k in (center - radius + 1)..=(center + radius) {
            let d = (pos - k as f64) * cutoff;
            if d.abs() < a {
                let w = sinc(d) * sinc(d / a);
                let clamped = k.clamp(0, max_idx) as usize;
                sum_l += (input[clamped * 2] as f64) * w;
                sum_r += (input[clamped * 2 + 1] as f64) * w;
                w_sum += w;
            }
        }
        if w_sum.abs() > 1e-9 {
            out.push((sum_l / w_sum) as f32);
            out.push((sum_r / w_sum) as f32);
        } else {
            let clamped = center.clamp(0, max_idx) as usize;
            out.push(input[clamped * 2]);
            out.push(input[clamped * 2 + 1]);
        }
    }
    out
}

/// Kept as an alias to the high-fidelity resampler for callers/tests.
pub fn resample_stereo_linear(input: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    resample_stereo_hq(input, src_rate, dst_rate)
}

/// Peak-normalize PCM samples to `target_peak` (avoids clipping loud clips or boosting near-silence).
pub fn normalize_peak(samples: &mut [f32], target_peak: f32) {
    let peak = samples.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));
    if peak > 0.001 {
        let scale = (target_peak / peak).min(8.0);
        for s in samples.iter_mut() {
            *s = (*s * scale).clamp(-1.0, 1.0);
        }
    }
}

enum PlayerCmd {
    Play(DecodedClip),
    Stop,
    TogglePause,
    SeekFraction(f32),
    SetMicGain(f32),
    SetMonitorGain(f32),
    SetInjectMic(bool),
    SetMonitorLocal(bool),
    SetMuteMic(bool),
    SetOverlap(bool),
    SetLoop(bool),
    SetPttVk(Option<u32>),
    ReloadRing,
}

#[derive(Default)]
pub struct PlayerSharedState {
    pub is_playing: AtomicBool,
    pub is_paused: AtomicBool,
    pub progress_ms: AtomicU32,
    pub duration_ms: AtomicU32,
    pub peak_level_bits: AtomicU32,
    pub apo_heartbeat: AtomicU64,
    pub apo_mic_rate: AtomicU32,
    pub ring_is_shared: AtomicBool,
}

impl PlayerSharedState {
    pub fn peak_level(&self) -> f32 {
        f32::from_bits(self.peak_level_bits.load(Ordering::Relaxed))
    }
}

pub struct PlayerInit {
    pub mic_gain: f32,
    pub monitor_gain: f32,
    pub inject_mic: bool,
    pub monitor_local: bool,
    pub mute_mic: bool,
    pub overlap_mode: bool,
    pub loop_mode: bool,
    pub ptt_vk: Option<u32>,
}

pub struct AudioPlayer {
    tx: Sender<PlayerCmd>,
    pub state: Arc<PlayerSharedState>,
    pub active_clip_id: Arc<Mutex<Option<String>>>,
    pub active_clip_name: Arc<Mutex<Option<String>>>,
}

impl AudioPlayer {
    pub fn start(init: PlayerInit) -> Self {
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(PlayerSharedState::default());
        let active_clip_id = Arc::new(Mutex::new(None));
        let active_clip_name = Arc::new(Mutex::new(None));

        let st = Arc::clone(&state);
        let active_id = Arc::clone(&active_clip_id);
        let active_name = Arc::clone(&active_clip_name);
        thread::Builder::new()
            .name("freesoundpad-audio".into())
            .spawn(move || {
                playback_loop(rx, st, active_id, active_name, init);
            })
            .expect("spawn audio thread");

        Self {
            tx,
            state,
            active_clip_id,
            active_clip_name,
        }
    }

    pub fn play(&self, clip: DecodedClip) {
        let _ = self.tx.send(PlayerCmd::Play(clip));
    }

    pub fn stop(&self) {
        let _ = self.tx.send(PlayerCmd::Stop);
    }

    pub fn toggle_pause(&self) {
        let _ = self.tx.send(PlayerCmd::TogglePause);
    }

    pub fn seek_fraction(&self, frac: f32) {
        let _ = self.tx.send(PlayerCmd::SeekFraction(frac.clamp(0.0, 1.0)));
    }

    pub fn set_mic_gain(&self, g: f32) {
        let _ = self.tx.send(PlayerCmd::SetMicGain(g));
    }

    pub fn set_monitor_gain(&self, g: f32) {
        let _ = self.tx.send(PlayerCmd::SetMonitorGain(g));
    }

    pub fn set_inject_mic(&self, on: bool) {
        let _ = self.tx.send(PlayerCmd::SetInjectMic(on));
    }

    pub fn set_monitor_local(&self, on: bool) {
        let _ = self.tx.send(PlayerCmd::SetMonitorLocal(on));
    }

    pub fn set_mute_mic(&self, on: bool) {
        let _ = self.tx.send(PlayerCmd::SetMuteMic(on));
    }

    pub fn set_overlap(&self, on: bool) {
        let _ = self.tx.send(PlayerCmd::SetOverlap(on));
    }

    pub fn set_loop(&self, on: bool) {
        let _ = self.tx.send(PlayerCmd::SetLoop(on));
    }

    pub fn set_ptt_vk(&self, vk: Option<u32>) {
        let _ = self.tx.send(PlayerCmd::SetPttVk(vk));
    }

    pub fn reload_ring(&self) {
        let _ = self.tx.send(PlayerCmd::ReloadRing);
    }
}

fn open_ring(state: &PlayerSharedState) -> Option<shared_ring::win::SharedRingFile> {
    #[cfg(windows)]
    {
        let shared_path = Path::new(SHARED_RING_FILE_PATH);
        if let Ok(ring) =
            shared_ring::win::SharedRingFile::open_or_create(shared_path, DEFAULT_RATE, 2)
        {
            state.ring_is_shared.store(true, Ordering::Release);
            return Some(ring);
        }
        let fallback = fallback_ring_path();
        state.ring_is_shared.store(false, Ordering::Release);
        shared_ring::win::SharedRingFile::open_or_create(&fallback, DEFAULT_RATE, 2).ok()
    }
    #[cfg(not(windows))]
    {
        let _ = state;
        None
    }
}

fn fallback_ring_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("FreeSoundpad").join("ring.shm")
}

struct LocalMonitor {
    queue: Arc<Mutex<VecDeque<f32>>>,
    gain: Arc<AtomicU32>,
    sample_rate: u32,
    _stream: cpal::Stream,
}

impl LocalMonitor {
    fn try_open() -> Option<Self> {
        let host = cpal::default_host();
        let device = host.default_output_device()?;
        let supported = device.default_output_config().ok()?;
        let out_rate = supported.sample_rate().0;
        let out_ch = supported.channels() as usize;
        let queue: Arc<Mutex<VecDeque<f32>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(96_000)));
        let gain = Arc::new(AtomicU32::new(0.45f32.to_bits()));

        let q = Arc::clone(&queue);
        let g = Arc::clone(&gain);
        let config: cpal::StreamConfig = supported.clone().into();
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => device.build_output_stream(
                &config,
                move |data: &mut [f32], _| fill_monitor_f32(data, out_ch, &q, &g),
                |_| {},
                None,
            ),
            cpal::SampleFormat::I16 => device.build_output_stream(
                &config,
                move |data: &mut [i16], _| {
                    let mut tmp = vec![0.0f32; data.len()];
                    fill_monitor_f32(&mut tmp, out_ch, &q, &g);
                    for (dst, src) in data.iter_mut().zip(tmp.iter()) {
                        *dst = (src.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                    }
                },
                |_| {},
                None,
            ),
            _ => return None,
        }
        .ok()?;
        stream.play().ok()?;

        Some(Self {
            queue,
            gain,
            sample_rate: out_rate,
            _stream: stream,
        })
    }

    fn push_stereo(&self, stereo: &[f32], src_rate: u32, gain_val: f32) {
        self.gain
            .store(gain_val.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
        let resampled = if self.sample_rate != src_rate && src_rate >= 8_000 {
            resample_stereo_linear(stereo, src_rate, self.sample_rate)
        } else {
            stereo.to_vec()
        };
        if let Ok(mut q) = self.queue.lock() {
            let max_len = (self.sample_rate as usize) * 2 / 4;
            if q.len() > max_len {
                let drop_n = q.len() - max_len;
                q.drain(..drop_n);
            }
            q.extend(resampled);
        }
    }

    fn set_gain(&self, gain_val: f32) {
        self.gain
            .store(gain_val.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
    }

    fn clear(&self) {
        if let Ok(mut q) = self.queue.lock() {
            q.clear();
        }
    }
}

fn fill_monitor_f32(
    data: &mut [f32],
    out_ch: usize,
    queue: &Arc<Mutex<VecDeque<f32>>>,
    gain: &Arc<AtomicU32>,
) {
    let g = f32::from_bits(gain.load(Ordering::Relaxed));
    let mut q = match queue.lock() {
        Ok(guard) => guard,
        Err(_) => {
            data.fill(0.0);
            return;
        }
    };
    let frames = data.len() / out_ch.max(1);
    for f in 0..frames {
        let l = q.pop_front().unwrap_or(0.0) * g;
        let r = q.pop_front().unwrap_or(0.0) * g;
        for c in 0..out_ch {
            let v = if c == 0 {
                l
            } else if c == 1 {
                r
            } else {
                (l + r) * 0.5
            };
            data[f * out_ch + c] = v.clamp(-1.0, 1.0);
        }
    }
}

struct ActiveVoice {
    clip: DecodedClip,
    pos: usize,
}

fn sync_ptt(held_vk: &mut Option<u32>, target_vk: Option<u32>, should_hold: bool) {
    let desired = if should_hold { target_vk } else { None };
    if *held_vk != desired {
        if let Some(old) = held_vk.take() {
            hotkeys::send_key_state(old, false);
        }
        if let Some(new_vk) = desired {
            hotkeys::send_key_state(new_vk, true);
            *held_vk = Some(new_vk);
        }
    }
}

fn playback_loop(
    rx: Receiver<PlayerCmd>,
    state: Arc<PlayerSharedState>,
    active_clip_id: Arc<Mutex<Option<String>>>,
    active_clip_name: Arc<Mutex<Option<String>>>,
    init: PlayerInit,
) {
    let mut mic_gain = init.mic_gain.clamp(0.0, 2.0);
    let mut monitor_gain = init.monitor_gain.clamp(0.0, 2.0);
    let mut inject_mic = init.inject_mic;
    let mut monitor_local = init.monitor_local;
    let mut mute_mic = init.mute_mic;
    let mut overlap_mode = init.overlap_mode;
    let mut loop_mode = init.loop_mode;
    let mut ptt_vk = init.ptt_vk;
    let mut held_ptt_vk: Option<u32> = None;

    let mut ring = open_ring(&state);
    if let Some(r) = ring.as_ref() {
        r.buffer().set_gain(mic_gain);
        r.buffer().set_active(inject_mic);
        r.buffer().set_mute_mic_while_playing(mute_mic);
    }

    let mut monitor = if monitor_local {
        LocalMonitor::try_open()
    } else {
        None
    };
    if let Some(m) = monitor.as_ref() {
        m.set_gain(monitor_gain);
    }

    let mut voices: Vec<ActiveVoice> = Vec::new();
    let mut paused = false;
    let mut next_tick = Instant::now();
    let mut mix_buf: Vec<f32> = Vec::new();

    loop {
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                PlayerCmd::Play(clip) => {
                    let was_empty = voices.is_empty();
                    if !overlap_mode {
                        if !was_empty {
                            voices.clear();
                            if let Some(r) = ring.as_ref() {
                                r.buffer().request_clear();
                            }
                            thread::sleep(Duration::from_millis(18));
                        }
                        if let Some(m) = monitor.as_ref() {
                            m.clear();
                        }
                    } else if voices.len() >= MAX_OVERLAP_VOICES {
                        voices.remove(0);
                    }

                    if let Ok(mut id) = active_clip_id.lock() {
                        *id = Some(clip.id.clone());
                    }
                    if let Ok(mut nm) = active_clip_name.lock() {
                        *nm = Some(clip.name.clone());
                    }
                    state
                        .duration_ms
                        .store((clip.duration_sec * 1000.0) as u32, Ordering::Relaxed);
                    state.progress_ms.store(0, Ordering::Relaxed);

                    voices.push(ActiveVoice { clip, pos: 0 });
                    paused = false;
                    state.is_paused.store(false, Ordering::Release);
                    state.is_playing.store(true, Ordering::Release);
                    if was_empty || !overlap_mode {
                        next_tick = Instant::now() - Duration::from_millis(PREBUFFER_MS);
                    }
                }
                PlayerCmd::Stop => {
                    voices.clear();
                    paused = false;
                    state.is_playing.store(false, Ordering::Release);
                    state.is_paused.store(false, Ordering::Release);
                    state.progress_ms.store(0, Ordering::Relaxed);
                    state.peak_level_bits.store(0, Ordering::Relaxed);
                    if let Ok(mut id) = active_clip_id.lock() {
                        *id = None;
                    }
                    if let Ok(mut nm) = active_clip_name.lock() {
                        *nm = None;
                    }
                    if let Some(r) = ring.as_ref() {
                        r.buffer().request_clear();
                    }
                    if let Some(m) = monitor.as_ref() {
                        m.clear();
                    }
                }
                PlayerCmd::TogglePause => {
                    if !voices.is_empty() {
                        paused = !paused;
                        state.is_paused.store(paused, Ordering::Release);
                        if paused {
                            state.peak_level_bits.store(0, Ordering::Relaxed);
                            if let Some(m) = monitor.as_ref() {
                                m.clear();
                            }
                            if let Some(r) = ring.as_ref() {
                                r.buffer().request_clear();
                            }
                        } else {
                            next_tick = Instant::now() - Duration::from_millis(PREBUFFER_MS);
                        }
                    }
                }
                PlayerCmd::SeekFraction(frac) => {
                    if let Some(v) = voices.last_mut() {
                        let total_frames = v.clip.samples.len() / 2;
                        let target_frame =
                            ((total_frames as f32) * frac.clamp(0.0, 1.0)).round() as usize;
                        v.pos = (target_frame.min(total_frames)) * 2;
                        if let Some(m) = monitor.as_ref() {
                            m.clear();
                        }
                        if let Some(r) = ring.as_ref() {
                            r.buffer().request_clear();
                        }
                        thread::sleep(Duration::from_millis(14));
                        next_tick = Instant::now() - Duration::from_millis(PREBUFFER_MS);
                    }
                }
                PlayerCmd::SetMicGain(g) => {
                    mic_gain = g.clamp(0.0, 2.0);
                    if let Some(r) = ring.as_ref() {
                        r.buffer().set_gain(mic_gain);
                    }
                }
                PlayerCmd::SetMonitorGain(g) => {
                    monitor_gain = g.clamp(0.0, 2.0);
                    if let Some(m) = monitor.as_ref() {
                        m.set_gain(monitor_gain);
                    }
                }
                PlayerCmd::SetInjectMic(on) => {
                    inject_mic = on;
                    if let Some(r) = ring.as_ref() {
                        r.buffer().set_active(on);
                    }
                }
                PlayerCmd::SetMonitorLocal(on) => {
                    monitor_local = on;
                    if on && monitor.is_none() {
                        monitor = LocalMonitor::try_open();
                        if let Some(m) = monitor.as_ref() {
                            m.set_gain(monitor_gain);
                        }
                    } else if !on {
                        if let Some(m) = monitor.as_ref() {
                            m.clear();
                        }
                    }
                }
                PlayerCmd::SetMuteMic(on) => {
                    mute_mic = on;
                    if let Some(r) = ring.as_ref() {
                        r.buffer().set_mute_mic_while_playing(on);
                    }
                }
                PlayerCmd::SetOverlap(on) => {
                    overlap_mode = on;
                }
                PlayerCmd::SetLoop(on) => {
                    loop_mode = on;
                }
                PlayerCmd::SetPttVk(vk) => {
                    ptt_vk = vk;
                }
                PlayerCmd::ReloadRing => {
                    ring = open_ring(&state);
                    if let Some(r) = ring.as_ref() {
                        r.buffer().set_gain(mic_gain);
                        r.buffer().set_active(inject_mic);
                        r.buffer().set_mute_mic_while_playing(mute_mic);
                    }
                }
            }
        }

        if let Some(r) = ring.as_ref() {
            state
                .apo_heartbeat
                .store(r.buffer().apo_heartbeat(), Ordering::Release);
            state
                .apo_mic_rate
                .store(r.buffer().apo_mic_rate(), Ordering::Release);
        }

        let active_now = !voices.is_empty() && !paused;
        sync_ptt(&mut held_ptt_vk, ptt_vk, active_now && inject_mic);

        if active_now {
            let now = Instant::now();
            if next_tick + Duration::from_millis(200) < now {
                next_tick = now;
            }
            let rate = voices
                .last()
                .map(|v| v.clip.sample_rate)
                .unwrap_or(DEFAULT_RATE)
                .max(8_000);
            let chunk_frames = ((rate as usize) * (TICK_MS as usize)) / 1000;
            let chunk_samples = chunk_frames.max(1) * 2;
            mix_buf.resize(chunk_samples, 0.0);

            while now >= next_tick && !voices.is_empty() {
                mix_buf.fill(0.0);
                let mut max_written = 0usize;

                for v in voices.iter_mut() {
                    let avail = v.clip.samples.len().saturating_sub(v.pos);
                    let take = avail.min(chunk_samples);
                    for i in 0..take {
                        mix_buf[i] += v.clip.samples[v.pos + i];
                    }
                    v.pos += take;
                    max_written = max_written.max(take);

                    if v.pos >= v.clip.samples.len() && loop_mode && !overlap_mode {
                        v.pos = 0;
                    }
                }

                // Soft-limit mixed output (prevents harsh clipping on overlap) and compute peak meter.
                let mut peak = 0.0f32;
                for s in &mut mix_buf[..max_written] {
                    *s = shared_ring::soft_limit(*s);
                    peak = peak.max(s.abs());
                }
                state.peak_level_bits.store(peak.to_bits(), Ordering::Relaxed);

                if max_written > 0 {
                    let slice = &mix_buf[..max_written];
                    if inject_mic {
                        if let Some(r) = ring.as_mut() {
                            r.buffer_mut().write(slice);
                        }
                    }
                    if monitor_local {
                        if let Some(m) = monitor.as_ref() {
                            m.push_stereo(slice, rate, monitor_gain);
                        }
                    }
                }

                voices.retain(|v| v.pos < v.clip.samples.len());
                next_tick += Duration::from_millis(TICK_MS);
            }

            if let Some(primary) = voices.last() {
                let pos_ms = ((primary.pos / 2) as u64 * 1000) / (primary.clip.sample_rate.max(1) as u64);
                let dur_ms = (primary.clip.duration_sec * 1000.0) as u32;
                state.progress_ms.store(pos_ms as u32, Ordering::Relaxed);
                state.duration_ms.store(dur_ms, Ordering::Relaxed);
            } else {
                state.is_playing.store(false, Ordering::Release);
                state.progress_ms.store(0, Ordering::Relaxed);
                state.peak_level_bits.store(0, Ordering::Relaxed);
                if let Ok(mut id) = active_clip_id.lock() {
                    *id = None;
                }
                if let Ok(mut nm) = active_clip_name.lock() {
                    *nm = None;
                }
            }
            thread::sleep(Duration::from_millis(4));
        } else {
            thread::sleep(Duration::from_millis(25));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_stereo_linearly() {
        let mut src = Vec::new();
        for i in 0..441 {
            let v = i as f32 / 441.0;
            src.push(v);
            src.push(-v);
        }
        let dst = resample_stereo_linear(&src, 44_100, 48_000);
        let frames = dst.len() / 2;
        assert_eq!(frames, 480);
        assert!((dst[0] - 0.0).abs() < 1e-4);
        assert!((dst[frames * 2 - 2] + dst[frames * 2 - 1]).abs() < 1e-5);
    }

    #[test]
    fn normalizes_peak_safely() {
        let mut samples = vec![0.1f32, -0.2, 0.05, -0.05];
        normalize_peak(&mut samples, 0.90);
        let peak = samples.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
        assert!((peak - 0.90).abs() < 1e-5);

        let mut silence = vec![0.0f32; 8];
        normalize_peak(&mut silence, 0.90);
        assert!(silence.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn speed_resample_halves_duration_at_2x() {
        let clip = generate_beep("b".into(), 440.0, 1.0, 48_000);
        let fast = resample_stereo_linear(&clip.samples, 96_000, 48_000);
        assert_eq!(fast.len() / 2, 24_000);
    }

    #[test]
    fn fades_and_exports_valid_wav() {
        let mut samples = vec![1.0f32; 480 * 2]; // 10 ms at 48kHz
        apply_fades(&mut samples, 48_000, 0.005, 0.005);
        assert_eq!(samples[0], 0.0);
        assert_eq!(samples[samples.len() - 1], 0.0);

        let tmp = std::env::temp_dir().join(format!("kadence_wav_test_{}.wav", std::process::id()));
        write_wav_16bit_stereo(&tmp, &samples, 48_000).unwrap();
        let bytes = std::fs::read(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(bytes.len(), 44 + samples.len() * 2);
    }
}
