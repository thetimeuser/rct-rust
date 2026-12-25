#[cfg(windows)]
use crate::media_meta;
use crate::media_meta::{AudioMetadata, ImageMetadata, VideoMetadata};
#[cfg(windows)]
use anyhow::anyhow;
use anyhow::{bail, Result};
use std::path::Path;
#[cfg(windows)]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
#[cfg(windows)]
use std::thread;
use std::thread::JoinHandle;
#[cfg(windows)]
use std::time::{Duration, Instant};

pub const WAVEFORM_BARS: usize = 104;
pub const EQ_BARS: usize = 42;
#[cfg(windows)]
const OUT_SAMPLE_RATE: u32 = 44100;
#[cfg(windows)]
const OUT_CHANNELS: u16 = 2;
#[cfg(windows)]
const WAVE_SLOTS: usize = 6;
#[cfg(windows)]
const VIDEO_PRESENT_LEAD_US: i64 = 12_000;

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone)]
pub enum MediaCommand {
    TogglePlay,
    Seek(f64),
    SetVolume(f32),
    SetMute(bool),
    SetSpeed(f32),
    SetLoop(bool),
    Stop,
}

#[derive(Debug, Clone)]
pub struct SharedPlaybackState {
    pub playing: Arc<AtomicBool>,
    pub position_ms: Arc<AtomicU32>,
    pub duration_ms: Arc<AtomicU32>,
    pub eq_bars: Arc<Mutex<[f32; EQ_BARS]>>,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub error: Arc<Mutex<Option<String>>>,
}

impl Default for SharedPlaybackState {
    fn default() -> Self {
        Self {
            playing: Arc::new(AtomicBool::new(false)),
            position_ms: Arc::new(AtomicU32::new(0)),
            duration_ms: Arc::new(AtomicU32::new(0)),
            eq_bars: Arc::new(Mutex::new([0.0; EQ_BARS])),
            error: Arc::new(Mutex::new(None)),
        }
    }
}

impl SharedPlaybackState {
    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    pub fn position_secs(&self) -> f64 {
        self.position_ms.load(Ordering::Relaxed) as f64 / 1000.0
    }

    pub fn duration_secs(&self) -> f64 {
        self.duration_ms.load(Ordering::Relaxed) as f64 / 1000.0
    }

    pub fn eq_snapshot(&self) -> [f32; EQ_BARS] {
        self.eq_bars.lock().map(|g| *g).unwrap_or([0.0; EQ_BARS])
    }
}

pub struct VideoFrameBuf {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub seq: u64,
}

pub struct AudioPlayerHandle {
    pub cmd_tx: mpsc::Sender<MediaCommand>,
    pub state: SharedPlaybackState,
    pub metadata: Arc<Mutex<AudioMetadata>>,
    pub waveform: Arc<Mutex<Vec<f32>>>,
    thread: Option<JoinHandle<()>>,
}

impl AudioPlayerHandle {
    pub fn send(&self, cmd: MediaCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn stop(&mut self) {
        let _ = self.cmd_tx.send(MediaCommand::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for AudioPlayerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct VideoPlayerHandle {
    pub cmd_tx: mpsc::Sender<MediaCommand>,
    pub state: SharedPlaybackState,
    pub metadata: Arc<Mutex<VideoMetadata>>,
    pub frame: Arc<Mutex<Option<VideoFrameBuf>>>,
    #[cfg(windows)]
    clock: Arc<VideoClock>,
    stop_flag: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl VideoPlayerHandle {
    pub fn send(&self, cmd: MediaCommand) {
        #[cfg(windows)]
        match cmd {
            MediaCommand::SetVolume(v) => {
                self.clock
                    .volume_bits
                    .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                return;
            }
            MediaCommand::SetMute(m) => {
                self.clock.muted.store(m, Ordering::Relaxed);
                return;
            }
            MediaCommand::SetLoop(l) => {
                self.clock.looping.store(l, Ordering::Relaxed);
                return;
            }
            _ => {}
        }
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        let _ = self.cmd_tx.send(MediaCommand::Stop);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for VideoPlayerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

// ─── Image Decoding via Windows Imaging Component (WIC) ─────────────────────

#[cfg(windows)]
pub fn decode_image_wic(path: &Path) -> Result<(u32, u32, Vec<u8>, ImageMetadata)> {
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICImagingFactory,
        WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
    };
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED, STGM_READ,
    };
    use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;
    use windows::core::{HSTRING, PCWSTR};

    let mut meta = ImageMetadata {
        format_label: path
            .extension()
            .map(|e| e.to_string_lossy().to_uppercase())
            .unwrap_or_else(|| "IMG".to_owned()),
        ..Default::default()
    };

    if meta.format_label == "PNG"
        && let Ok(bytes) = std::fs::read(path)
    {
        media_meta::parse_png_text_tags(&bytes, &mut meta.tags);
    }

    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let need_uninit = hr.is_ok();
        let res = (|| -> Result<(u32, u32, Vec<u8>, ImageMetadata)> {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let path_w = HSTRING::from(path.as_os_str());
            let stream = SHCreateStreamOnFileEx(
                PCWSTR(path_w.as_ptr()),
                STGM_READ.0,
                FILE_ATTRIBUTE_NORMAL.0,
                false,
                None,
            )?;
            let decoder = factory.CreateDecoderFromStream(
                &stream,
                std::ptr::null(),
                WICDecodeMetadataCacheOnLoad,
            )?;
            meta.frames = decoder.GetFrameCount().unwrap_or(1);
            let frame = decoder.GetFrame(0)?;
            let mut w = 0u32;
            let mut h = 0u32;
            frame.GetSize(&mut w, &mut h)?;
            meta.width = w;
            meta.height = h;
            let mut dx = 0.0f64;
            let mut dy = 0.0f64;
            if frame.GetResolution(&mut dx, &mut dy).is_ok() && dx > 0.0 && dy > 0.0 {
                meta.dpi_x = Some(dx);
                meta.dpi_y = Some(dy);
            }
            if let Ok(pf) = frame.GetPixelFormat() {
                meta.pixel_format = format_wic_pixel_format(&pf);
            }

            let converter = factory.CreateFormatConverter()?;
            converter.Initialize(
                &frame,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )?;

            let max_dim = 4096u32;
            let (out_w, out_h, pixels) = if w > max_dim || h > max_dim {
                let scale = (max_dim as f64) / (w.max(h) as f64);
                let nw = ((w as f64 * scale).round() as u32).max(1);
                let nh = ((h as f64 * scale).round() as u32).max(1);
                let scaler = factory.CreateBitmapScaler()?;
                scaler.Initialize(
                    &converter,
                    nw,
                    nh,
                    windows::Win32::Graphics::Imaging::WICBitmapInterpolationModeFant,
                )?;
                let mut buf = vec![0u8; (nw * nh * 4) as usize];
                scaler.CopyPixels(std::ptr::null(), nw * 4, &mut buf)?;
                (nw, nh, buf)
            } else {
                let mut buf = vec![0u8; (w * h * 4) as usize];
                converter.CopyPixels(std::ptr::null(), w * 4, &mut buf)?;
                (w, h, buf)
            };

            Ok((out_w, out_h, pixels, meta))
        })();
        if need_uninit {
            CoUninitialize();
        }
        res
    }
}

#[cfg(windows)]
pub fn decode_image_bytes_wic(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICImagingFactory,
        WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
        WICDecodeMetadataCacheOnLoad,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Shell::SHCreateMemStream;

    if bytes.is_empty() {
        bail!("empty image bytes");
    }
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let need_uninit = hr.is_ok();
        let res = (|| -> Result<(u32, u32, Vec<u8>)> {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let stream = SHCreateMemStream(Some(bytes))
                .ok_or_else(|| anyhow!("SHCreateMemStream failed"))?;
            let decoder = factory.CreateDecoderFromStream(
                &stream,
                std::ptr::null(),
                WICDecodeMetadataCacheOnLoad,
            )?;
            let frame = decoder.GetFrame(0)?;
            let mut w = 0u32;
            let mut h = 0u32;
            frame.GetSize(&mut w, &mut h)?;
            let converter = factory.CreateFormatConverter()?;
            converter.Initialize(
                &frame,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )?;
            let max_dim = 512u32;
            if w > max_dim || h > max_dim {
                let scale = (max_dim as f64) / (w.max(h) as f64);
                let nw = ((w as f64 * scale).round() as u32).max(1);
                let nh = ((h as f64 * scale).round() as u32).max(1);
                let scaler = factory.CreateBitmapScaler()?;
                scaler.Initialize(&converter, nw, nh, WICBitmapInterpolationModeFant)?;
                let mut buf = vec![0u8; (nw * nh * 4) as usize];
                scaler.CopyPixels(std::ptr::null(), nw * 4, &mut buf)?;
                Ok((nw, nh, buf))
            } else {
                let mut buf = vec![0u8; (w * h * 4) as usize];
                converter.CopyPixels(std::ptr::null(), w * 4, &mut buf)?;
                Ok((w, h, buf))
            }
        })();
        if need_uninit {
            CoUninitialize();
        }
        res
    }
}

#[cfg(windows)]
fn format_wic_pixel_format(g: &windows_core::GUID) -> String {
    use windows::Win32::Graphics::Imaging::*;
    if *g == GUID_WICPixelFormat32bppRGBA || *g == GUID_WICPixelFormat32bppBGRA {
        "32-bit RGBA".to_owned()
    } else if *g == GUID_WICPixelFormat24bppBGR || *g == GUID_WICPixelFormat24bppRGB {
        "24-bit RGB".to_owned()
    } else if *g == GUID_WICPixelFormat8bppIndexed {
        "8-bit Indexed".to_owned()
    } else if *g == GUID_WICPixelFormat8bppGray {
        "8-bit Grayscale".to_owned()
    } else if *g == GUID_WICPixelFormat32bppPRGBA || *g == GUID_WICPixelFormat32bppPBGRA {
        "32-bit Premul RGBA".to_owned()
    } else {
        "RGBA".to_owned()
    }
}

#[cfg(not(windows))]
pub fn decode_image_wic(_path: &Path) -> Result<(u32, u32, Vec<u8>, ImageMetadata)> {
    bail!("WIC image preview requires Windows")
}

#[cfg(not(windows))]
pub fn decode_image_bytes_wic(_bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    bail!("WIC image preview requires Windows")
}

// ─── Audio & Video Helpers ───────────────────────────────────────────────────

#[cfg(windows)]
fn compute_waveform(pcm: &[i16], channels: usize, bars: usize) -> Vec<f32> {
    let ch = channels.max(1);
    let total_frames = pcm.len() / ch;
    if total_frames == 0 || bars == 0 {
        return vec![0.12; bars];
    }
    let step = (total_frames / bars).max(1);
    let mut peaks = Vec::with_capacity(bars);
    let mut max_p = 0.01f32;
    for b in 0..bars {
        let start = b * step;
        let end = ((b + 1) * step).min(total_frames);
        let mut sum_sq = 0.0f64;
        let mut count = 0usize;
        let stride = ((end - start) / 256).max(1);
        let mut f = start;
        while f < end {
            let mut m = 0.0f64;
            for c in 0..ch {
                m += (pcm[f * ch + c] as f64 / 32768.0).abs();
            }
            m /= ch as f64;
            sum_sq += m * m;
            count += 1;
            f += stride;
        }
        let rms = if count > 0 {
            (sum_sq / count as f64).sqrt() as f32
        } else {
            0.0
        };
        if rms > max_p {
            max_p = rms;
        }
        peaks.push(rms);
    }
    for p in &mut peaks {
        *p = (*p / max_p).clamp(0.08, 1.0);
    }
    peaks
}

#[cfg(windows)]
fn compute_eq_bars(pcm: &[i16], channels: usize, frame_pos: usize, playing: bool) -> [f32; EQ_BARS] {
    let mut out = [0.0f32; EQ_BARS];
    let ch = channels.max(1);
    let total_frames = pcm.len() / ch;
    if !playing || total_frames < 256 {
        return out;
    }
    let win = 1024usize.min(total_frames);
    let start = frame_pos.min(total_frames.saturating_sub(win));
    for (b, bar) in out.iter_mut().enumerate() {
        let freq_cycles = 1.0 + (b as f32 * 0.65).powf(1.38);
        let mut re = 0.0f32;
        let mut im = 0.0f32;
        let samples = 64usize;
        let step = (win / samples).max(1);
        for k in 0..samples {
            let idx = start + k * step;
            if idx >= total_frames {
                break;
            }
            let mut s = 0.0f32;
            for c in 0..ch {
                s += pcm[idx * ch + c] as f32 / 32768.0;
            }
            s /= ch as f32;
            let phase = std::f32::consts::TAU * freq_cycles * (k as f32) / (samples as f32);
            re += s * phase.cos();
            im += s * phase.sin();
        }
        let mag = (re * re + im * im).sqrt() / (samples as f32 * 0.24);
        *bar = mag.clamp(0.04, 1.0);
    }
    out
}

#[cfg(windows)]
fn codec_name_from_guid(g: &windows_core::GUID) -> String {
    use windows::Win32::Media::MediaFoundation::*;
    if *g == MFAudioFormat_MP3 {
        "MPEG-1 Audio Layer 3 (MP3)".to_owned()
    } else if *g == MFAudioFormat_AAC {
        "AAC".to_owned()
    } else if *g == MFAudioFormat_FLAC {
        "FLAC Lossless".to_owned()
    } else if *g == MFAudioFormat_Opus {
        "Opus".to_owned()
    } else if *g == MFAudioFormat_PCM {
        "PCM".to_owned()
    } else if *g == MFAudioFormat_Float {
        "IEEE Float PCM".to_owned()
    } else if *g == MFAudioFormat_WMAudioV8 || *g == MFAudioFormat_WMAudioV9 {
        "WMA".to_owned()
    } else if *g == MFVideoFormat_H264 {
        "H.264 / AVC".to_owned()
    } else if *g == MFVideoFormat_HEVC {
        "H.265 / HEVC".to_owned()
    } else if *g == MFVideoFormat_VP90 {
        "VP9".to_owned()
    } else if *g == MFVideoFormat_VP80 {
        "VP8".to_owned()
    } else if *g == MFVideoFormat_AV1 {
        "AV1".to_owned()
    } else if *g == MFVideoFormat_WMV3 {
        "WMV3".to_owned()
    } else {
        "Media Stream".to_owned()
    }
}

// ─── Pitch-Preserving Time-Stretcher (WSOLA, pure Rust, zero deps) ──────────

#[cfg_attr(not(windows), allow(dead_code))]
struct WsolaStretcher {
    channels: usize,
    win_frames: usize,
    half: usize,
    search: usize,
    hann: Vec<f32>,
    in_buf: Vec<i16>,
    buf_base_frame: f64,
    ana_pos: f64,
    prev_tail: Vec<f32>,
    natural_ref: Vec<f32>,
    has_prev: bool,
    consumed_frames: f64,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl WsolaStretcher {
    fn new(sample_rate: u32, channels: usize) -> Self {
        let ch = channels.clamp(1, 2);
        let win_frames = ((sample_rate as usize / 28) & !1).max(512);
        let half = win_frames / 2;
        let search = (sample_rate as usize / 200).max(64);
        let hann = (0..win_frames)
            .map(|i| 0.5 * (1.0 - (std::f32::consts::TAU * i as f32 / win_frames as f32).cos()))
            .collect();
        Self {
            channels: ch,
            win_frames,
            half,
            search,
            hann,
            in_buf: Vec::with_capacity(win_frames * ch * 6),
            buf_base_frame: 0.0,
            ana_pos: 0.0,
            prev_tail: vec![0.0; half * ch],
            natural_ref: vec![0.0; half],
            has_prev: false,
            consumed_frames: 0.0,
        }
    }

    fn reset(&mut self) {
        self.in_buf.clear();
        self.buf_base_frame = 0.0;
        self.ana_pos = 0.0;
        self.prev_tail.fill(0.0);
        self.natural_ref.fill(0.0);
        self.has_prev = false;
        self.consumed_frames = 0.0;
    }

    fn push_input(&mut self, samples: &[i16]) {
        let aligned = (samples.len() / self.channels) * self.channels;
        if aligned > 0 {
            self.in_buf.extend_from_slice(&samples[..aligned]);
        }
    }

    fn consumed_input_frames(&self) -> f64 {
        self.consumed_frames
    }

    fn fill_tail_and_ref(&mut self, src_frame: usize) {
        let ch = self.channels;
        let inv_ch = 1.0 / ch as f32;
        for i in 0..self.half {
            let w = self.hann[self.half + i];
            let base = (src_frame + i) * ch;
            let mut mono = 0.0f32;
            for c in 0..ch {
                let s = self.in_buf[base + c] as f32;
                self.prev_tail[i * ch + c] = s * w;
                mono += s;
            }
            self.natural_ref[i] = mono * inv_ch;
        }
    }

    fn find_best_candidate(&self, lo: usize, hi: usize) -> usize {
        let ch = self.channels;
        let half = self.half;
        let inv_ch = 1.0 / ch as f32;

        let score_cand = |cand: usize, stride: usize| -> f32 {
            let mut dot = 0.0f64;
            let mut energy = 0.0f64;
            let mut i = 0;
            while i < half {
                let base = (cand + i) * ch;
                let mut m = 0.0f32;
                for c in 0..ch {
                    m += self.in_buf[base + c] as f32;
                }
                let s = (m * inv_ch) as f64;
                let r = self.natural_ref[i] as f64;
                dot += r * s;
                energy += s * s;
                i += stride;
            }
            if energy < 1e-3 {
                -1.0
            } else {
                (dot / energy.sqrt()) as f32
            }
        };

        let mut best_cand = lo;
        let mut best_score = f32::NEG_INFINITY;
        let mut cand = lo;
        while cand <= hi {
            let sc = score_cand(cand, 2);
            if sc > best_score {
                best_score = sc;
                best_cand = cand;
            }
            cand += 2;
        }

        let r_lo = best_cand.saturating_sub(1).max(lo);
        let r_hi = (best_cand + 1).min(hi);
        let mut fine_best = best_cand;
        let mut fine_score = f32::NEG_INFINITY;
        for c in r_lo..=r_hi {
            let sc = score_cand(c, 1);
            if sc > fine_score {
                fine_score = sc;
                fine_best = c;
            }
        }
        fine_best
    }

    fn process(&mut self, speed: f32, out: &mut Vec<i16>) {
        let speed = speed.clamp(0.5, 2.5);
        let ch = self.channels;
        let in_frames = self.in_buf.len() / ch;

        if (speed - 1.0).abs() < 0.005 {
            if self.has_prev {
                let start = self.ana_pos.round().max(0.0) as usize;
                if in_frames < start + self.half {
                    return;
                }
                for i in 0..self.half {
                    let w = self.hann[i];
                    let base = (start + i) * ch;
                    for c in 0..ch {
                        let v = self.prev_tail[i * ch + c] + self.in_buf[base + c] as f32 * w;
                        out.push(v.round().clamp(-32768.0, 32767.0) as i16);
                    }
                }
                let drop_frames = start + self.half;
                self.in_buf.drain(0..drop_frames * ch);
                self.buf_base_frame += drop_frames as f64;
                self.ana_pos = 0.0;
                self.has_prev = false;
                self.consumed_frames = self.buf_base_frame;
            }
            let avail = self.in_buf.len() / ch;
            if avail > 0 {
                out.extend_from_slice(&self.in_buf[..avail * ch]);
                self.in_buf.clear();
                self.buf_base_frame += avail as f64;
                self.consumed_frames = self.buf_base_frame;
                self.ana_pos = 0.0;
            }
            return;
        }

        if !self.has_prev {
            if in_frames < self.win_frames {
                return;
            }
            out.extend_from_slice(&self.in_buf[..self.half * ch]);
            self.fill_tail_and_ref(self.half);
            self.has_prev = true;
            self.ana_pos = (self.half as f64) * (speed as f64);
            self.consumed_frames = self.buf_base_frame + self.ana_pos;
        }

        loop {
            let cur_frames = self.in_buf.len() / ch;
            let target_u = self.ana_pos.round().max(0.0) as usize;
            if cur_frames < target_u + self.search + self.win_frames {
                break;
            }
            let target = target_u as isize;
            let max_start = (cur_frames - self.win_frames) as isize;
            let lo = (target - self.search as isize).max(0) as usize;
            let hi = (target + self.search as isize).min(max_start) as usize;
            let best_cand = if lo < hi {
                self.find_best_candidate(lo, hi)
            } else {
                lo
            };

            for i in 0..self.half {
                let w = self.hann[i];
                let base = (best_cand + i) * ch;
                for c in 0..ch {
                    let v = self.prev_tail[i * ch + c] + self.in_buf[base + c] as f32 * w;
                    out.push(v.round().clamp(-32768.0, 32767.0) as i16);
                }
            }

            self.fill_tail_and_ref(best_cand + self.half);
            self.ana_pos += (self.half as f64) * (speed as f64);
            self.consumed_frames = self.buf_base_frame + self.ana_pos;

            let safe_drop = (self.ana_pos.floor() as isize - self.search as isize - 4).max(0) as usize;
            if safe_drop >= self.half {
                let max_drop = (self.in_buf.len() / ch).saturating_sub(self.win_frames);
                let drop = safe_drop.min(max_drop);
                if drop >= self.half {
                    self.in_buf.drain(0..drop * ch);
                    self.ana_pos -= drop as f64;
                    self.buf_base_frame += drop as f64;
                }
            }
        }
    }

    fn flush(&mut self, out: &mut Vec<i16>) {
        if self.has_prev {
            for &s in &self.prev_tail {
                out.push(s.round().clamp(-32768.0, 32767.0) as i16);
            }
            self.has_prev = false;
        }
    }
}

#[cfg(windows)]
fn apply_gain_smooth(samples: &mut [i16], channels: usize, cur_gain: &mut f32, target_gain: f32) {
    let ch = channels.max(1);
    let frames = samples.len() / ch;
    if frames == 0 {
        return;
    }
    let start_g = *cur_gain;
    let delta = target_gain - start_g;
    if delta.abs() < 1e-4 {
        if (target_gain - 1.0).abs() >= 1e-4 {
            for s in samples.iter_mut() {
                *s = (*s as f32 * target_gain).round().clamp(-32768.0, 32767.0) as i16;
            }
        }
        *cur_gain = target_gain;
        return;
    }
    let inv_frames = 1.0 / frames as f32;
    for f in 0..frames {
        let g = start_g + delta * ((f + 1) as f32 * inv_frames);
        let base = f * ch;
        for c in 0..ch {
            let s = samples[base + c];
            samples[base + c] = (s as f32 * g).round().clamp(-32768.0, 32767.0) as i16;
        }
    }
    *cur_gain = target_gain;
}

// ─── 6-Slot WinMM waveOut Ring Buffer (Low-Latency, Crackle-Free) ───────────

#[cfg(windows)]
struct WaveOutSink {
    hwo: windows::Win32::Media::Audio::HWAVEOUT,
    hdrs: [windows::Win32::Media::Audio::WAVEHDR; WAVE_SLOTS],
    bufs: [Vec<i16>; WAVE_SLOTS],
    next_slot: usize,
    prepared: [bool; WAVE_SLOTS],
    channels: usize,
    written_out_frames: u64,
}

#[cfg(windows)]
impl WaveOutSink {
    fn open(sample_rate: u32, channels: u16) -> Result<Self> {
        use windows::Win32::Media::Audio::{
            waveOutOpen, CALLBACK_NULL, HWAVEOUT, WAVEFORMATEX, WAVEHDR, WAVE_FORMAT_PCM,
            WAVE_MAPPER,
        };
        let block_align = channels * 2;
        let wfx = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: sample_rate * block_align as u32,
            nBlockAlign: block_align,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut hwo = HWAVEOUT::default();
        let rc = unsafe { waveOutOpen(Some(&mut hwo), WAVE_MAPPER, &wfx, None, None, CALLBACK_NULL) };
        if rc != 0 {
            bail!("waveOutOpen failed (code {rc})");
        }
        Ok(Self {
            hwo,
            hdrs: std::array::from_fn(|_| WAVEHDR::default()),
            bufs: std::array::from_fn(|_| Vec::new()),
            next_slot: 0,
            prepared: [false; WAVE_SLOTS],
            channels: channels.max(1) as usize,
            written_out_frames: 0,
        })
    }

    fn slot_ready(&self, slot: usize) -> bool {
        if !self.prepared[slot] {
            return true;
        }
        (self.hdrs[slot].dwFlags & windows::Win32::Media::Audio::WHDR_DONE) != 0
    }

    fn has_free_slot(&self) -> bool {
        self.slot_ready(self.next_slot)
    }

    fn in_flight_frames(&self) -> usize {
        let mut total = 0usize;
        for i in 0..WAVE_SLOTS {
            if self.prepared[i]
                && (self.hdrs[i].dwFlags & windows::Win32::Media::Audio::WHDR_DONE) == 0
            {
                total += self.bufs[i].len() / self.channels;
            }
        }
        total
    }

    fn played_frames(&self) -> u64 {
        use windows::Win32::Media::Audio::waveOutGetPosition;
        use windows::Win32::Media::{MMTIME, TIME_SAMPLES};
        let mut mmt = MMTIME {
            wType: TIME_SAMPLES,
            ..Default::default()
        };
        let rc = unsafe {
            waveOutGetPosition(self.hwo, &mut mmt, std::mem::size_of::<MMTIME>() as u32)
        };
        if rc == 0 && mmt.wType == TIME_SAMPLES {
            unsafe { mmt.u.sample as u64 }
        } else {
            self.written_out_frames
                .saturating_sub(self.in_flight_frames() as u64)
        }
    }

    fn write_chunk(&mut self, samples: &[i16]) -> bool {
        use windows::Win32::Media::Audio::{waveOutPrepareHeader, waveOutUnprepareHeader, waveOutWrite, WAVEHDR};
        let slot = self.next_slot;
        if !self.slot_ready(slot) {
            return false;
        }
        unsafe {
            let hdr_sz = std::mem::size_of::<WAVEHDR>() as u32;
            if self.prepared[slot] {
                let _ = waveOutUnprepareHeader(self.hwo, &mut self.hdrs[slot], hdr_sz);
                self.prepared[slot] = false;
            }
            self.bufs[slot].clear();
            self.bufs[slot].extend_from_slice(samples);
            let byte_len = (self.bufs[slot].len() * 2) as u32;
            self.hdrs[slot] = WAVEHDR {
                lpData: windows::core::PSTR(self.bufs[slot].as_mut_ptr().cast::<u8>()),
                dwBufferLength: byte_len,
                ..Default::default()
            };
            if waveOutPrepareHeader(self.hwo, &mut self.hdrs[slot], hdr_sz) == 0 {
                self.prepared[slot] = true;
                if waveOutWrite(self.hwo, &mut self.hdrs[slot], hdr_sz) == 0 {
                    self.written_out_frames += (self.bufs[slot].len() / self.channels) as u64;
                }
                self.next_slot = (slot + 1) % WAVE_SLOTS;
                return true;
            }
        }
        false
    }

    fn reset(&mut self) {
        use windows::Win32::Media::Audio::{waveOutReset, waveOutUnprepareHeader, WAVEHDR};
        unsafe {
            let _ = waveOutReset(self.hwo);
            let hdr_sz = std::mem::size_of::<WAVEHDR>() as u32;
            for i in 0..WAVE_SLOTS {
                if self.prepared[i] {
                    let _ = waveOutUnprepareHeader(self.hwo, &mut self.hdrs[i], hdr_sz);
                    self.prepared[i] = false;
                }
            }
            self.next_slot = 0;
            self.written_out_frames = 0;
        }
    }
}

#[cfg(windows)]
impl Drop for WaveOutSink {
    fn drop(&mut self) {
        self.reset();
        unsafe {
            let _ = windows::Win32::Media::Audio::waveOutClose(self.hwo);
        }
    }
}

// ─── Audio Decoding & Playback Thread (Media Foundation + 8-Slot waveOut) ────

#[cfg(windows)]
pub fn spawn_audio_player(path: &Path, ctx: eframe::egui::Context) -> AudioPlayerHandle {
    let path_buf = path.to_path_buf();
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let state = SharedPlaybackState::default();
    let metadata = Arc::new(Mutex::new(AudioMetadata::default()));
    let waveform = Arc::new(Mutex::new(vec![0.14; WAVEFORM_BARS]));

    let state_bg = state.clone();
    let meta_bg = Arc::clone(&metadata);
    let wave_bg = Arc::clone(&waveform);

    let thread = thread::spawn(move || {
        use windows::Win32::Media::MediaFoundation::{
            MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Audio, MFShutdown,
            MFStartup, MFAudioFormat_PCM, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS,
            MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
            MF_PD_DURATION, MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
            MF_SOURCE_READER_MEDIASOURCE, MF_VERSION,
        };
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
        use windows::core::{HSTRING, PCWSTR};

        let mut parsed_meta = AudioMetadata::default();
        media_meta::enrich_audio_metadata_from_file(&path_buf, &mut parsed_meta);
        if let Ok(mut g) = meta_bg.lock() {
            *g = parsed_meta.clone();
        }

        let decode_res: Result<(Vec<i16>, u32, u16)> = unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            let need_uninit = hr.is_ok();
            let mf_ok = MFStartup(MF_VERSION, 0).is_ok();

            let decoded = (|| -> Result<(Vec<i16>, u32, u16)> {
                if !mf_ok {
                    bail!("MFStartup failed");
                }
                let url = HSTRING::from(path_buf.as_os_str());
                let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), None)?;
                let stream_idx = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
                let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
                reader.SetStreamSelection(stream_idx, true)?;

                if let Ok(native) = reader.GetNativeMediaType(stream_idx, 0) {
                    if let Ok(sub) = native.GetGUID(&MF_MT_SUBTYPE)
                        && parsed_meta.codec.is_empty()
                    {
                        parsed_meta.codec = codec_name_from_guid(&sub);
                    }
                    if let Ok(sr) = native.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) {
                        parsed_meta.sample_rate_hz.get_or_insert(sr);
                    }
                    if let Ok(ch) = native.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) {
                        parsed_meta.channels.get_or_insert(ch as u16);
                    }
                    if let Ok(br) = native.GetUINT32(&MF_MT_AVG_BITRATE)
                        && br > 0
                    {
                        parsed_meta.bitrate_kbps.get_or_insert(br / 1000);
                    }
                }
                if let Ok(pv) = reader
                    .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                {
                    let hns: u64 = u64::try_from(&pv).unwrap_or(0);
                    if hns > 0 {
                        parsed_meta.duration_secs = hns as f64 / 10_000_000.0;
                    }
                }

                // Request 16-bit PCM, then ALWAYS read back the actual negotiated format!
                let out_type = MFCreateMediaType()?;
                out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                out_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                out_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                out_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, OUT_CHANNELS as u32)?;
                out_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, OUT_SAMPLE_RATE)?;
                if reader.SetCurrentMediaType(stream_idx, None, &out_type).is_err() {
                    let fallback = MFCreateMediaType()?;
                    fallback.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                    fallback.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                    fallback.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                    reader.SetCurrentMediaType(stream_idx, None, &fallback)?;
                }

                let cur_type = reader.GetCurrentMediaType(stream_idx)?;
                let actual_sr = cur_type
                    .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
                    .unwrap_or(OUT_SAMPLE_RATE)
                    .max(8000);
                let actual_ch = cur_type
                    .GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)
                    .unwrap_or(OUT_CHANNELS as u32)
                    .clamp(1, 2) as u16;

                let mut samples = Vec::<i16>::new();
                loop {
                    let mut flags = 0u32;
                    let mut sample_opt = None;
                    reader.ReadSample(stream_idx, 0, None, Some(&mut flags), None, Some(&mut sample_opt))?;
                    if flags & 0x02 != 0 {
                        break;
                    }
                    if let Some(sample) = sample_opt {
                        let buf = sample.ConvertToContiguousBuffer()?;
                        let mut ptr = std::ptr::null_mut();
                        let mut cur_len = 0u32;
                        buf.Lock(&mut ptr, None, Some(&mut cur_len))?;
                        if !ptr.is_null() && cur_len >= 2 {
                            let slice = std::slice::from_raw_parts(
                                ptr.cast::<i16>(),
                                (cur_len as usize) / 2,
                            );
                            samples.extend_from_slice(slice);
                        }
                        let _ = buf.Unlock();
                    }
                    if samples.len() > (actual_sr as usize) * (actual_ch as usize) * 60 * 25 {
                        break;
                    }
                }
                Ok((samples, actual_sr, actual_ch))
            })();

            if mf_ok {
                let _ = MFShutdown();
            }
            if need_uninit {
                CoUninitialize();
            }
            decoded
        };

        let (pcm, actual_sr, actual_ch) = match decode_res {
            Ok(v) => v,
            Err(e) => {
                if let Ok(mut err) = state_bg.error.lock() {
                    *err = Some(e.to_string());
                }
                ctx.request_repaint();
                return;
            }
        };

        let ch_usize = actual_ch as usize;
        let total_frames = pcm.len() / ch_usize;
        if total_frames > 0 {
            let dur = total_frames as f64 / actual_sr as f64;
            parsed_meta.duration_secs = dur;
            if parsed_meta.bitrate_kbps.is_none()
                && dur > 0.1
                && let Ok(fm) = std::fs::metadata(&path_buf)
            {
                parsed_meta.bitrate_kbps = Some(((fm.len() as f64 * 8.0) / dur / 1000.0) as u32);
            }
        }
        state_bg
            .duration_ms
            .store((parsed_meta.duration_secs * 1000.0) as u32, Ordering::Relaxed);
        if let Ok(mut g) = meta_bg.lock() {
            *g = parsed_meta;
        }
        if let Ok(mut w) = wave_bg.lock() {
            *w = compute_waveform(&pcm, ch_usize, WAVEFORM_BARS);
        }
        ctx.request_repaint();

        let mut sink = WaveOutSink::open(actual_sr, actual_ch).ok();
        let mut playing = true;
        let mut volume = 0.85f32;
        let mut cur_gain = volume;
        let mut muted = false;
        let mut speed = 1.0f32;
        let mut looping = false;
        let mut play_start_frame = 0.0f64;
        let mut feed_frame = 0usize;
        let mut feed_eof = false;
        let mut stretcher = WsolaStretcher::new(actual_sr, ch_usize);
        let mut out_accum: Vec<i16> = Vec::new();
        // Fixed ~20ms chunks for low-latency crackle-free waveOut playback
        let chunk_frames = ((actual_sr as usize) / 50).max(512);
        let chunk_samples = chunk_frames * ch_usize;
        let mut last_ui_repaint = Instant::now();

        let compute_heard_frame = |sink_opt: &Option<WaveOutSink>,
                                   stretcher: &WsolaStretcher,
                                   out_accum: &[i16],
                                   play_start_frame: f64,
                                   speed: f32,
                                   looping: bool|
         -> f64 {
            let raw = if let Some(s) = sink_opt.as_ref() {
                let played = s.played_frames();
                if played > 0 {
                    play_start_frame + (played as f64) * (speed as f64)
                } else {
                    let buffered_out = s.in_flight_frames() + (out_accum.len() / ch_usize);
                    play_start_frame + stretcher.consumed_input_frames()
                        - (buffered_out as f64) * (speed as f64)
                }
            } else {
                play_start_frame
            };
            if total_frames == 0 {
                0.0
            } else if looping {
                raw.rem_euclid(total_frames as f64)
            } else {
                raw.clamp(0.0, total_frames as f64)
            }
        };

        state_bg.playing.store(playing, Ordering::Relaxed);

        loop {
            while let Ok(cmd) = cmd_rx.try_recv() {
                match cmd {
                    MediaCommand::TogglePlay => {
                        let heard = compute_heard_frame(
                            &sink,
                            &stretcher,
                            &out_accum,
                            play_start_frame,
                            speed,
                            looping,
                        );
                        playing = !playing;
                        let target = if playing && heard as usize >= total_frames {
                            0.0
                        } else {
                            heard
                        };
                        if let Some(ref mut s) = sink {
                            s.reset();
                        }
                        stretcher.reset();
                        out_accum.clear();
                        play_start_frame = target;
                        feed_frame = target.round() as usize;
                        if feed_frame >= total_frames {
                            feed_frame = 0;
                        }
                        feed_eof = false;
                        state_bg.playing.store(playing, Ordering::Relaxed);
                        state_bg
                            .position_ms
                            .store(((target / actual_sr as f64) * 1000.0) as u32, Ordering::Relaxed);
                    }
                    MediaCommand::Seek(secs) => {
                        let target_secs = secs.clamp(0.0, total_frames as f64 / actual_sr as f64);
                        let target = target_secs * actual_sr as f64;
                        if let Some(ref mut s) = sink {
                            s.reset();
                        }
                        stretcher.reset();
                        out_accum.clear();
                        play_start_frame = target;
                        feed_frame = (target.round() as usize).min(total_frames);
                        feed_eof = feed_frame >= total_frames && !looping;
                        state_bg
                            .position_ms
                            .store((target_secs * 1000.0) as u32, Ordering::Relaxed);
                    }
                    MediaCommand::SetVolume(v) => volume = v.clamp(0.0, 1.0),
                    MediaCommand::SetMute(m) => muted = m,
                    MediaCommand::SetSpeed(sp) => {
                        let new_speed = sp.clamp(0.5, 2.5);
                        if (new_speed - speed).abs() > 0.001 {
                            let heard = compute_heard_frame(
                                &sink,
                                &stretcher,
                                &out_accum,
                                play_start_frame,
                                speed,
                                looping,
                            );
                            speed = new_speed;
                            if let Some(ref mut s) = sink {
                                s.reset();
                            }
                            stretcher.reset();
                            out_accum.clear();
                            play_start_frame = heard;
                            feed_frame = (heard.round() as usize).min(total_frames);
                            feed_eof = feed_frame >= total_frames && !looping;
                        }
                    }
                    MediaCommand::SetLoop(l) => {
                        looping = l;
                        if looping && feed_eof {
                            feed_eof = false;
                            if feed_frame >= total_frames {
                                feed_frame = 0;
                            }
                        }
                    }
                    MediaCommand::Stop => {
                        state_bg.playing.store(false, Ordering::Relaxed);
                        return;
                    }
                }
            }

            if playing && total_frames > 0 {
                let target_gain = if muted { 0.0 } else { volume };
                if let Some(ref mut s) = sink {
                    // Feed enough PCM into WSOLA so out_accum stays topped up
                    let min_feed_frames = ((chunk_frames as f32 * speed).ceil() as usize)
                        .max(stretcher.win_frames);
                    while out_accum.len() < chunk_samples * 2 && !feed_eof {
                        if feed_frame >= total_frames {
                            if looping {
                                feed_frame = 0;
                                continue;
                            } else {
                                stretcher.flush(&mut out_accum);
                                feed_eof = true;
                                break;
                            }
                        }
                        let take = min_feed_frames.min(total_frames - feed_frame);
                        let start = feed_frame * ch_usize;
                        let end = (feed_frame + take) * ch_usize;
                        stretcher.push_input(&pcm[start..end]);
                        feed_frame += take;
                        stretcher.process(speed, &mut out_accum);
                    }

                    while s.has_free_slot() && !out_accum.is_empty() {
                        let take = chunk_samples.min(out_accum.len());
                        let mut chunk: Vec<i16> = out_accum.drain(0..take).collect();
                        apply_gain_smooth(&mut chunk, ch_usize, &mut cur_gain, target_gain);
                        s.write_chunk(&chunk);
                    }

                    if feed_eof && out_accum.is_empty() && s.in_flight_frames() == 0 {
                        playing = false;
                        state_bg.playing.store(false, Ordering::Relaxed);
                    }
                } else {
                    play_start_frame += (actual_sr as f64 * 0.015) * speed as f64;
                    if play_start_frame as usize >= total_frames {
                        if looping {
                            play_start_frame %= total_frames as f64;
                        } else {
                            play_start_frame = total_frames as f64;
                            playing = false;
                            state_bg.playing.store(false, Ordering::Relaxed);
                        }
                    }
                }

                let heard = compute_heard_frame(
                    &sink,
                    &stretcher,
                    &out_accum,
                    play_start_frame,
                    speed,
                    looping,
                );
                let pos_ms = ((heard / actual_sr as f64) * 1000.0) as u32;
                state_bg.position_ms.store(pos_ms, Ordering::Relaxed);
                let eq = compute_eq_bars(&pcm, ch_usize, heard as usize, playing);
                if let Ok(mut g) = state_bg.eq_bars.lock() {
                    *g = eq;
                }
                if last_ui_repaint.elapsed().as_millis() >= 33 {
                    last_ui_repaint = Instant::now();
                    ctx.request_repaint();
                }
                thread::sleep(Duration::from_millis(6));
            } else {
                if let Ok(mut g) = state_bg.eq_bars.lock() {
                    for bar in g.iter_mut() {
                        *bar *= 0.85;
                    }
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
    });

    AudioPlayerHandle {
        cmd_tx,
        state,
        metadata,
        waveform,
        thread: Some(thread),
    }
}

#[cfg(not(windows))]
pub fn spawn_audio_player(_path: &Path, _ctx: eframe::egui::Context) -> AudioPlayerHandle {
    let (cmd_tx, _) = mpsc::channel();
    AudioPlayerHandle {
        cmd_tx,
        state: SharedPlaybackState::default(),
        metadata: Arc::new(Mutex::new(AudioMetadata::default())),
        waveform: Arc::new(Mutex::new(vec![0.1; WAVEFORM_BARS])),
        thread: None,
    }
}

// ─── Synchronized Dual-Thread Video Player (Master Clock + RGB32 + waveOut) ──

#[cfg(windows)]
struct ClockInner {
    playing: bool,
    base_pts_us: i64,
    speed: f32,
    anchor: Instant,
}

#[cfg(windows)]
struct VideoClock {
    inner: Mutex<ClockInner>,
    seek_gen: AtomicU64,
    volume_bits: AtomicU32,
    muted: AtomicBool,
    looping: AtomicBool,
    stop: AtomicBool,
}

#[cfg(windows)]
impl VideoClock {
    fn new() -> Self {
        Self {
            inner: Mutex::new(ClockInner {
                playing: true,
                base_pts_us: 0,
                speed: 1.0,
                anchor: Instant::now(),
            }),
            seek_gen: AtomicU64::new(0),
            volume_bits: AtomicU32::new(0.85f32.to_bits()),
            muted: AtomicBool::new(false),
            looping: AtomicBool::new(false),
            stop: AtomicBool::new(false),
        }
    }

    fn speed(&self) -> f32 {
        self.inner.lock().map(|g| g.speed).unwrap_or(1.0)
    }

    fn is_playing(&self) -> bool {
        self.inner.lock().map(|g| g.playing).unwrap_or(false)
    }

    fn base_pts_us(&self) -> i64 {
        self.inner.lock().map(|g| g.base_pts_us).unwrap_or(0)
    }

    fn volume(&self) -> f32 {
        if self.muted.load(Ordering::Relaxed) {
            0.0
        } else {
            f32::from_bits(self.volume_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0)
        }
    }

    fn now_us(&self) -> i64 {
        let Ok(g) = self.inner.lock() else {
            return 0;
        };
        if !g.playing {
            return g.base_pts_us;
        }
        let elapsed_us = g.anchor.elapsed().as_micros() as f64;
        g.base_pts_us + (elapsed_us * g.speed as f64) as i64
    }

    fn set_playing(&self, play: bool) {
        if let Ok(mut g) = self.inner.lock() {
            if g.playing {
                let elapsed_us = g.anchor.elapsed().as_micros() as f64;
                g.base_pts_us += (elapsed_us * g.speed as f64) as i64;
            }
            g.anchor = Instant::now();
            g.playing = play;
        }
    }

    fn seek_us(&self, target_us: i64) {
        if let Ok(mut g) = self.inner.lock() {
            g.base_pts_us = target_us.max(0);
            g.anchor = Instant::now();
        }
        self.seek_gen.fetch_add(1, Ordering::Release);
    }

    fn set_speed_and_resync(&self, sp: f32) {
        let clamped = sp.clamp(0.5, 2.5);
        if let Ok(mut g) = self.inner.lock() {
            if g.playing {
                let elapsed_us = g.anchor.elapsed().as_micros() as f64;
                g.base_pts_us += (elapsed_us * g.speed as f64) as i64;
            }
            g.anchor = Instant::now();
            g.speed = clamped;
        }
        self.seek_gen.fetch_add(1, Ordering::Release);
    }

    fn sync_to_audio(&self, audio_us: i64) {
        let Ok(mut g) = self.inner.lock() else {
            return;
        };
        if !g.playing {
            return;
        }
        let elapsed_us = g.anchor.elapsed().as_micros() as f64;
        let cur_us = g.base_pts_us + (elapsed_us * g.speed as f64) as i64;
        let err = audio_us - cur_us;
        if err.abs() > 15_000 {
            if err.abs() > 120_000 {
                g.base_pts_us = audio_us.max(0);
            } else {
                g.base_pts_us = (cur_us + err / 3).max(0);
            }
            g.anchor = Instant::now();
        }
    }
}

#[cfg(windows)]
pub fn spawn_video_player(path: &Path, ctx: eframe::egui::Context) -> VideoPlayerHandle {
    let path_buf = path.to_path_buf();
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let state = SharedPlaybackState::default();
    let metadata = Arc::new(Mutex::new(VideoMetadata::default()));
    let frame_buf = Arc::new(Mutex::new(None));
    let clock = Arc::new(VideoClock::new());
    let stop_flag = Arc::new(AtomicBool::new(false));

    // Coordinator / Video thread
    let clock_v = Arc::clone(&clock);
    let stop_v = Arc::clone(&stop_flag);
    let state_v = state.clone();
    let meta_v = Arc::clone(&metadata);
    let frame_v = Arc::clone(&frame_buf);
    let path_v = path_buf.clone();
    let ctx_v = ctx.clone();

    // Dedicated Audio thread (opens its own read-only MFSourceReader so video never blocks audio!)
    let clock_a = Arc::clone(&clock);
    let stop_a = Arc::clone(&stop_flag);
    let meta_a = Arc::clone(&metadata);
    let path_a = path_buf;

    let audio_thread = thread::spawn(move || {
        use windows::Win32::Media::MediaFoundation::{
            MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Audio, MFShutdown,
            MFStartup, MFAudioFormat_PCM, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS,
            MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_SUBTYPE, MF_SOURCE_READER_ALL_STREAMS,
            MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_VERSION, MF_MT_MAJOR_TYPE,
        };
        use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
        use windows::core::{GUID, HSTRING, PCWSTR};

        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            let need_uninit = hr.is_ok();
            let mf_ok = MFStartup(MF_VERSION, 0).is_ok();
            if mf_ok {
                let url = HSTRING::from(path_a.as_os_str());
                if let Ok(reader) = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), None) {
                    let a_idx = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
                    let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
                    if reader.SetStreamSelection(a_idx, true).is_ok() {
                        if let Ok(native_a) = reader.GetNativeMediaType(a_idx, 0)
                            && let Ok(mut gm) = meta_a.lock()
                        {
                            if let Ok(sub) = native_a.GetGUID(&MF_MT_SUBTYPE) {
                                gm.audio_codec = Some(codec_name_from_guid(&sub));
                            }
                            if let Ok(sr) = native_a.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) {
                                gm.sample_rate_hz = Some(sr);
                            }
                            if let Ok(ch) = native_a.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) {
                                gm.channels = Some(ch as u16);
                            }
                        }

                        // Request 16-bit PCM and ALWAYS read back negotiated SR & channels!
                        let aout = MFCreateMediaType().ok();
                        if let Some(aout) = aout {
                            let _ = aout.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
                            let _ = aout.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM);
                            let _ = aout.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
                            if reader.SetCurrentMediaType(a_idx, None, &aout).is_ok()
                                && let Ok(cur_a) = reader.GetCurrentMediaType(a_idx)
                            {
                                let actual_sr = cur_a
                                    .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
                                    .unwrap_or(OUT_SAMPLE_RATE)
                                    .max(8000);
                                let actual_ch = cur_a
                                    .GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)
                                    .unwrap_or(OUT_CHANNELS as u32)
                                    .clamp(1, 2) as u16;
                                let ch_usize = actual_ch as usize;
                                let target_chunk_frames = ((actual_sr as usize) / 50).max(512);
                                let target_chunk = target_chunk_frames * ch_usize;

                                if let Ok(mut sink) = WaveOutSink::open(actual_sr, actual_ch) {
                                    let mut stretcher = WsolaStretcher::new(actual_sr, ch_usize);
                                    let mut out_accum: Vec<i16> = Vec::with_capacity(target_chunk * 4);
                                    let mut cur_gain = clock_a.volume();
                                    let mut last_seek = clock_a.seek_gen.load(Ordering::Acquire);
                                    let mut was_playing = clock_a.is_playing();
                                    let mut need_resync_on_resume = false;
                                    let mut stream_start_pts_us: Option<i64> = None;
                                    let mut seek_target_us = 0i64;
                                    let mut eof = false;

                                    while !stop_a.load(Ordering::Acquire) && !clock_a.stop.load(Ordering::Relaxed) {
                                        let cur_seek = clock_a.seek_gen.load(Ordering::Acquire);
                                        let playing = clock_a.is_playing();

                                        if cur_seek != last_seek || (playing && need_resync_on_resume) {
                                            last_seek = cur_seek;
                                            need_resync_on_resume = false;
                                            sink.reset();
                                            stretcher.reset();
                                            out_accum.clear();
                                            stream_start_pts_us = None;
                                            eof = false;
                                            let target_us = clock_a.base_pts_us().max(0);
                                            seek_target_us = target_us;
                                            let pv = PROPVARIANT::from(target_us * 10);
                                            let _ = reader.SetCurrentPosition(&GUID::zeroed(), &pv);
                                        }

                                        if !playing {
                                            if was_playing {
                                                sink.reset();
                                                stretcher.reset();
                                                out_accum.clear();
                                                stream_start_pts_us = None;
                                                need_resync_on_resume = true;
                                                was_playing = false;
                                            }
                                            thread::sleep(Duration::from_millis(10));
                                            continue;
                                        }
                                        was_playing = true;

                                        if eof && out_accum.is_empty() {
                                            thread::sleep(Duration::from_millis(15));
                                            continue;
                                        }

                                        let speed = clock_a.speed();

                                        // Keep WSOLA output buffer comfortably fed
                                        if !eof && out_accum.len() < target_chunk * 2 {
                                            let mut a_flags = 0u32;
                                            let mut a_ts = 0i64;
                                            let mut a_sample_opt = None;
                                            if reader
                                                .ReadSample(
                                                    a_idx,
                                                    0,
                                                    None,
                                                    Some(&mut a_flags),
                                                    Some(&mut a_ts),
                                                    Some(&mut a_sample_opt),
                                                )
                                                .is_ok()
                                            {
                                                if a_flags & 0x02 != 0 {
                                                    stretcher.flush(&mut out_accum);
                                                    eof = true;
                                                } else if let Some(a_sample) = a_sample_opt
                                                    && let Ok(abuf) = a_sample.ConvertToContiguousBuffer()
                                                {
                                                    let pkt_pts_us = a_ts / 10;
                                                    let is_preroll = stream_start_pts_us.is_none()
                                                        && pkt_pts_us + 25_000 < seek_target_us;
                                                    if !is_preroll {
                                                        if stream_start_pts_us.is_none() {
                                                            stream_start_pts_us = Some(pkt_pts_us);
                                                        }
                                                        let mut aptr = std::ptr::null_mut();
                                                        let mut alen = 0u32;
                                                        if abuf.Lock(&mut aptr, None, Some(&mut alen)).is_ok()
                                                            && !aptr.is_null()
                                                            && alen >= 2
                                                        {
                                                            let in_pcm = std::slice::from_raw_parts(
                                                                aptr.cast::<i16>(),
                                                                (alen as usize) / 2,
                                                            );
                                                            stretcher.push_input(in_pcm);
                                                            stretcher.process(speed, &mut out_accum);
                                                        }
                                                        let _ = abuf.Unlock();
                                                    }
                                                }
                                            } else {
                                                stretcher.flush(&mut out_accum);
                                                eof = true;
                                            }
                                        }

                                        while sink.has_free_slot() && !out_accum.is_empty() {
                                            if !eof && out_accum.len() < target_chunk {
                                                break;
                                            }
                                            let take = target_chunk.min(out_accum.len());
                                            let mut chunk: Vec<i16> = out_accum.drain(0..take).collect();
                                            apply_gain_smooth(
                                                &mut chunk,
                                                ch_usize,
                                                &mut cur_gain,
                                                clock_a.volume(),
                                            );
                                            sink.write_chunk(&chunk);
                                        }

                                        if let Some(start_us) = stream_start_pts_us {
                                            let out_played = sink.played_frames();
                                            if out_played > 0 {
                                                let played_in_frames =
                                                    (out_played as f64) * (speed as f64);
                                                let heard_media_us = start_us
                                                    + ((played_in_frames / actual_sr as f64)
                                                        * 1_000_000.0)
                                                        as i64;
                                                clock_a.sync_to_audio(heard_media_us);
                                            }
                                        }

                                        if !sink.has_free_slot() || out_accum.len() >= target_chunk * 2 {
                                            thread::sleep(Duration::from_millis(4));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                let _ = MFShutdown();
            }
            if need_uninit {
                CoUninitialize();
            }
        }
    });

    let video_thread = thread::spawn(move || {
        use windows::Win32::Media::MediaFoundation::{
            MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Video,
            MFShutdown, MFStartup, MFVideoFormat_RGB32, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE,
            MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_PD_DURATION,
            MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
            MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE, MF_VERSION,
        };
        use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
        use windows::core::{GUID, HSTRING, PCWSTR};

        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            let need_uninit = hr.is_ok();
            let mf_ok = MFStartup(MF_VERSION, 0).is_ok();

            (|| -> Result<()> {
                if !mf_ok {
                    bail!("MFStartup failed");
                }
                let mut attrs = None;
                MFCreateAttributes(&mut attrs, 1)?;
                let attrs = attrs.ok_or_else(|| anyhow!("MFCreateAttributes returned None"))?;
                attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;

                let url = HSTRING::from(path_v.as_os_str());
                let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), &attrs)?;
                let v_idx = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
                let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
                reader.SetStreamSelection(v_idx, true)?;

                let mut vmeta = VideoMetadata {
                    format_label: path_v
                        .extension()
                        .map(|e| e.to_string_lossy().to_uppercase())
                        .unwrap_or_else(|| "VIDEO".to_owned()),
                    ..Default::default()
                };

                if let Ok(pv) = reader
                    .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                {
                    let hns: u64 = u64::try_from(&pv).unwrap_or(0);
                    vmeta.duration_secs = hns as f64 / 10_000_000.0;
                }

                if let Ok(native_v) = reader.GetNativeMediaType(v_idx, 0) {
                    if let Ok(sub) = native_v.GetGUID(&MF_MT_SUBTYPE) {
                        vmeta.video_codec = codec_name_from_guid(&sub);
                    }
                    if let Ok(sz) = native_v.GetUINT64(&MF_MT_FRAME_SIZE) {
                        vmeta.width = (sz >> 32) as u32;
                        vmeta.height = (sz & 0xFFFF_FFFF) as u32;
                    }
                    if let Ok(fr) = native_v.GetUINT64(&MF_MT_FRAME_RATE) {
                        let num = (fr >> 32) as u32;
                        let den = (fr & 0xFFFF_FFFF) as u32;
                        if den > 0 {
                            vmeta.fps = Some(num as f32 / den as f32);
                        }
                    }
                    if let Ok(br) = native_v.GetUINT32(&MF_MT_AVG_BITRATE)
                        && br > 0
                    {
                        vmeta.bitrate_kbps = Some(br / 1000);
                    }
                }

                let vout = MFCreateMediaType()?;
                vout.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                vout.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
                reader.SetCurrentMediaType(v_idx, None, &vout)?;

                let cur_v = reader.GetCurrentMediaType(v_idx)?;
                if let Ok(sz) = cur_v.GetUINT64(&MF_MT_FRAME_SIZE) {
                    vmeta.width = (sz >> 32) as u32;
                    vmeta.height = (sz & 0xFFFF_FFFF) as u32;
                }
                let default_stride = cur_v
                    .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                    .map(|u| u as i32)
                    .unwrap_or((vmeta.width * 4) as i32);

                let src_w = vmeta.width.max(1) as usize;
                let src_h = vmeta.height.max(1) as usize;
                let step = if src_w > 2560 {
                    3usize
                } else if src_w > 1280 {
                    2usize
                } else {
                    1usize
                };
                let dst_w = src_w.div_ceil(step);
                let dst_h = src_h.div_ceil(step);

                state_v
                    .duration_ms
                    .store((vmeta.duration_secs * 1000.0) as u32, Ordering::Relaxed);
                if let Ok(mut g) = meta_v.lock() {
                    if g.audio_codec.is_some() && vmeta.audio_codec.is_none() {
                        vmeta.audio_codec = g.audio_codec.clone();
                        vmeta.sample_rate_hz = g.sample_rate_hz;
                        vmeta.channels = g.channels;
                    }
                    *g = vmeta;
                }
                ctx_v.request_repaint();

                clock_v.seek_us(0);
                clock_v.set_playing(true);
                state_v.playing.store(true, Ordering::Relaxed);
                let mut seq = 0u64;
                let mut first_frame_shown = false;
                let mut last_ui_pos_ms = 0u32;
                let mut pending_cmds: Vec<MediaCommand> = Vec::new();

                loop {
                    if stop_v.load(Ordering::Acquire) {
                        break;
                    }
                    let mut sought_now = false;
                    while let Ok(cmd) = cmd_rx.try_recv() {
                        pending_cmds.push(cmd);
                    }
                    for cmd in pending_cmds.drain(..) {
                        match cmd {
                            MediaCommand::TogglePlay => {
                                let next = !clock_v.is_playing();
                                clock_v.set_playing(next);
                                state_v.playing.store(next, Ordering::Relaxed);
                            }
                            MediaCommand::Seek(secs) => {
                                let us = (secs.max(0.0) * 1_000_000.0) as i64;
                                clock_v.seek_us(us);
                                let pv = PROPVARIANT::from(us * 10);
                                let _ = reader.SetCurrentPosition(&GUID::zeroed(), &pv);
                                state_v
                                    .position_ms
                                    .store((us / 1000) as u32, Ordering::Relaxed);
                                first_frame_shown = false;
                                sought_now = true;
                            }
                            MediaCommand::SetVolume(v) => {
                                clock_v.volume_bits.store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                            }
                            MediaCommand::SetMute(m) => {
                                clock_v.muted.store(m, Ordering::Relaxed);
                            }
                            MediaCommand::SetSpeed(sp) => {
                                clock_v.set_speed_and_resync(sp);
                            }
                            MediaCommand::SetLoop(l) => {
                                clock_v.looping.store(l, Ordering::Relaxed);
                            }
                            MediaCommand::Stop => {
                                clock_v.stop.store(true, Ordering::Relaxed);
                                state_v.playing.store(false, Ordering::Relaxed);
                                return Ok(());
                            }
                        }
                    }

                    let playing = clock_v.is_playing();
                    if !playing && first_frame_shown && !sought_now {
                        thread::sleep(Duration::from_millis(16));
                        continue;
                    }

                    let mut flags = 0u32;
                    let mut ts = 0i64;
                    let mut sample_opt = None;
                    let v_res = reader.ReadSample(
                        v_idx,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut ts),
                        Some(&mut sample_opt),
                    );
                    if v_res.is_ok() {
                        if flags & 0x02 != 0 {
                            if clock_v.looping.load(Ordering::Relaxed) {
                                clock_v.seek_us(0);
                                let pv = PROPVARIANT::from(0i64);
                                let _ = reader.SetCurrentPosition(&GUID::zeroed(), &pv);
                                continue;
                            } else {
                                clock_v.set_playing(false);
                                state_v.playing.store(false, Ordering::Relaxed);
                                continue;
                            }
                        }

                        let frame_pts_us = (ts.max(0)) / 10;
                        // 1) Drop late frames (>45ms behind) BEFORE locking/converting the frame buffer
                        if playing && first_frame_shown && frame_pts_us + 45_000 < clock_v.now_us() {
                            continue;
                        }

                        // 2) Pre-convert BGRA -> RGBA BEFORE waiting for PTS so presentation happens immediately
                        let mut prepared_rgba: Option<Vec<u8>> = None;
                        if let Some(sample) = sample_opt
                            && let Ok(buf) = sample.ConvertToContiguousBuffer()
                        {
                            let mut ptr = std::ptr::null_mut();
                            let mut cur_len = 0u32;
                            if buf.Lock(&mut ptr, None, Some(&mut cur_len)).is_ok()
                                && !ptr.is_null()
                            {
                                let stride_abs = default_stride.unsigned_abs() as usize;
                                let row_stride = if stride_abs >= src_w * 4 {
                                    stride_abs
                                } else {
                                    src_w * 4
                                };
                                let bottom_up = default_stride < 0;
                                let bytes = std::slice::from_raw_parts(ptr, cur_len as usize);
                                let mut rgba = vec![255u8; dst_w * dst_h * 4];

                                for dy in 0..dst_h {
                                    let sy = (dy * step).min(src_h - 1);
                                    let src_row_idx = if bottom_up { src_h - 1 - sy } else { sy };
                                    let row_start = src_row_idx * row_stride;
                                    if row_start + src_w * 4 > bytes.len() {
                                        continue;
                                    }
                                    let dst_row = &mut rgba[dy * dst_w * 4..(dy + 1) * dst_w * 4];
                                    for dx in 0..dst_w {
                                        let sx = (dx * step).min(src_w - 1);
                                        let si = row_start + sx * 4;
                                        let di = dx * 4;
                                        dst_row[di] = bytes[si + 2];
                                        dst_row[di + 1] = bytes[si + 1];
                                        dst_row[di + 2] = bytes[si];
                                        dst_row[di + 3] = 255;
                                    }
                                }
                                prepared_rgba = Some(rgba);
                            }
                            let _ = buf.Unlock();
                        }

                        // 3) Wait for early frames with present-lead compensation; NEVER break on volume/mute/loop!
                        let mut abort_frame = false;
                        if playing && first_frame_shown {
                            while !stop_v.load(Ordering::Acquire) && clock_v.is_playing() {
                                let cur_us = clock_v.now_us();
                                let diff = (frame_pts_us - VIDEO_PRESENT_LEAD_US) - cur_us;
                                if diff <= 2_000 {
                                    break;
                                }
                                let wait_ms = ((diff / 1000) as u64).clamp(1, 3);
                                thread::sleep(Duration::from_millis(wait_ms));
                                while let Ok(cmd) = cmd_rx.try_recv() {
                                    match cmd {
                                        MediaCommand::SetVolume(v) => {
                                            clock_v
                                                .volume_bits
                                                .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
                                        }
                                        MediaCommand::SetMute(m) => {
                                            clock_v.muted.store(m, Ordering::Relaxed);
                                        }
                                        MediaCommand::SetLoop(l) => {
                                            clock_v.looping.store(l, Ordering::Relaxed);
                                        }
                                        MediaCommand::SetSpeed(sp) => {
                                            clock_v.set_speed_and_resync(sp);
                                        }
                                        other => {
                                            pending_cmds.push(other);
                                            abort_frame = true;
                                        }
                                    }
                                }
                                if abort_frame {
                                    break;
                                }
                            }
                        }
                        if abort_frame {
                            continue;
                        }

                        // 4) Immediately publish the pre-converted frame
                        if let Some(rgba) = prepared_rgba {
                            seq += 1;
                            if let Ok(mut f) = frame_v.lock() {
                                *f = Some(VideoFrameBuf {
                                    width: dst_w as u32,
                                    height: dst_h as u32,
                                    rgba,
                                    seq,
                                });
                            }
                            first_frame_shown = true;
                            let pos_ms = (frame_pts_us / 1000) as u32;
                            if pos_ms != last_ui_pos_ms {
                                last_ui_pos_ms = pos_ms;
                                state_v.position_ms.store(pos_ms, Ordering::Relaxed);
                            }
                            ctx_v.request_repaint();
                        }
                    } else {
                        thread::sleep(Duration::from_millis(10));
                    }
                }
                Ok(())
            })()
            .unwrap_or_else(|e| {
                if let Ok(mut err) = state_v.error.lock() {
                    *err = Some(e.to_string());
                }
                ctx_v.request_repaint();
            });

            clock_v.stop.store(true, Ordering::Relaxed);
            if mf_ok {
                let _ = MFShutdown();
            }
            if need_uninit {
                CoUninitialize();
            }
        }
    });

    VideoPlayerHandle {
        cmd_tx,
        state,
        metadata,
        frame: frame_buf,
        clock,
        stop_flag,
        threads: vec![video_thread, audio_thread],
    }
}

#[cfg(not(windows))]
pub fn spawn_video_player(_path: &Path, _ctx: eframe::egui::Context) -> VideoPlayerHandle {
    let (cmd_tx, _) = mpsc::channel();
    VideoPlayerHandle {
        cmd_tx,
        state: SharedPlaybackState::default(),
        metadata: Arc::new(Mutex::new(VideoMetadata::default())),
        frame: Arc::new(Mutex::new(None)),
        stop_flag: Arc::new(AtomicBool::new(false)),
        threads: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsola_preserves_pitch_and_duration_ratio() {
        let sr = 44100u32;
        let ch = 2usize;
        let secs = 2.0f64;
        let freq = 440.0f64;
        let total_frames = (sr as f64 * secs) as usize;

        let mut input = Vec::with_capacity(total_frames * ch);
        for i in 0..total_frames {
            let s = (std::f64::consts::TAU * freq * (i as f64) / (sr as f64)).sin();
            let v = (s * 16000.0).round() as i16;
            input.push(v);
            input.push(v);
        }

        for speed in [0.75f32, 1.0, 1.25, 1.5, 2.0] {
            let mut stretcher = WsolaStretcher::new(sr, ch);
            let mut out = Vec::new();
            for chunk in input.chunks(2048 * ch) {
                stretcher.push_input(chunk);
                stretcher.process(speed, &mut out);
            }
            stretcher.flush(&mut out);

            let out_frames = out.len() / ch;
            let expected_frames = total_frames as f64 / speed as f64;
            let dur_ratio_err = (out_frames as f64 - expected_frames).abs() / expected_frames;
            assert!(
                dur_ratio_err <= 0.05,
                "speed={speed}: out_frames={out_frames}, expected={expected_frames:.0}, err={dur_ratio_err:.3}"
            );

            if (speed - 1.0).abs() > 0.01 {
                let consumed_err = (stretcher.consumed_input_frames() - total_frames as f64).abs();
                assert!(
                    consumed_err <= (stretcher.win_frames + stretcher.search) as f64,
                    "speed={speed}: consumed={}, total={total_frames}",
                    stretcher.consumed_input_frames()
                );
            }

            // Estimate pitch via positive-going zero-crossings on the middle 50% (left channel)
            let start = out_frames / 4;
            let end = (out_frames * 3) / 4;
            let mut crossings = 0usize;
            for i in (start + 1)..end {
                let prev = out[(i - 1) * ch];
                let curr = out[i * ch];
                if prev <= 0 && curr > 0 {
                    crossings += 1;
                }
            }
            let window_secs = (end - start) as f64 / sr as f64;
            let est_freq = crossings as f64 / window_secs;
            assert!(
                (est_freq - freq).abs() <= 18.0,
                "speed={speed}: est_freq={est_freq:.2} Hz (expected {freq} Hz)"
            );
        }
    }
}
