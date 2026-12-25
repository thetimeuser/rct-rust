use crate::media_meta::{
    self, AudioMetadata, ImageMetadata, VideoMetadata,
};
use anyhow::{anyhow, bail, Result};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub const WAVEFORM_BARS: usize = 104;
pub const EQ_BARS: usize = 42;
const OUT_SAMPLE_RATE: u32 = 44100;
const OUT_CHANNELS: u16 = 2;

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
    thread: Option<JoinHandle<()>>,
}

impl VideoPlayerHandle {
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
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED, STGM_READ,
    };
    use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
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

            // Limit oversized textures safely while keeping full source resolution metadata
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

fn compute_waveform(pcm_stereo: &[i16], bars: usize) -> Vec<f32> {
    let total_frames = pcm_stereo.len() / 2;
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
            let l = pcm_stereo[f * 2] as f64 / 32768.0;
            let r = pcm_stereo[f * 2 + 1] as f64 / 32768.0;
            let m = 0.5 * (l.abs() + r.abs());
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

fn compute_eq_bars(pcm_stereo: &[i16], frame_pos: usize, playing: bool) -> [f32; EQ_BARS] {
    let mut out = [0.0f32; EQ_BARS];
    let total_frames = pcm_stereo.len() / 2;
    if !playing || total_frames < 256 {
        return out;
    }
    let win = 1024usize.min(total_frames);
    let start = frame_pos.min(total_frames.saturating_sub(win));
    // Compute band energies across pseudo-logarithmic frequency buckets using lightweight DFT bins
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
            let s = (pcm_stereo[idx * 2] as f32 + pcm_stereo[idx * 2 + 1] as f32) / 65536.0;
            let phase = std::f32::consts::TAU * freq_cycles * (k as f32) / (samples as f32);
            re += s * phase.cos();
            im += s * phase.sin();
        }
        let mag = (re * re + im * im).sqrt() / (samples as f32 * 0.24);
        *bar = mag.clamp(0.04, 1.0);
    }
    out
}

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

// ─── WinMM waveOut Output Wrapper ────────────────────────────────────────────

#[cfg(windows)]
struct WaveOutSink {
    hwo: windows::Win32::Media::Audio::HWAVEOUT,
    hdrs: [windows::Win32::Media::Audio::WAVEHDR; 3],
    bufs: [Vec<i16>; 3],
    next_slot: usize,
    prepared: [bool; 3],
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
            hdrs: [WAVEHDR::default(), WAVEHDR::default(), WAVEHDR::default()],
            bufs: [Vec::new(), Vec::new(), Vec::new()],
            next_slot: 0,
            prepared: [false; 3],
        })
    }

    fn slot_ready(&self, slot: usize) -> bool {
        if !self.prepared[slot] {
            return true;
        }
        (self.hdrs[slot].dwFlags & windows::Win32::Media::Audio::WHDR_DONE) != 0
    }

    fn write_chunk(&mut self, samples: &[i16]) -> bool {
        use windows::Win32::Media::Audio::{waveOutPrepareHeader, waveOutUnprepareHeader, waveOutWrite};
        let slot = self.next_slot;
        if !self.slot_ready(slot) {
            return false;
        }
        unsafe {
            if self.prepared[slot] {
                let _ = waveOutUnprepareHeader(
                    self.hwo,
                    &mut self.hdrs[slot],
                    std::mem::size_of::<windows::Win32::Media::Audio::WAVEHDR>() as u32,
                );
                self.prepared[slot] = false;
            }
            self.bufs[slot].clear();
            self.bufs[slot].extend_from_slice(samples);
            let byte_len = (self.bufs[slot].len() * 2) as u32;
            self.hdrs[slot] = windows::Win32::Media::Audio::WAVEHDR {
                lpData: windows::core::PSTR(self.bufs[slot].as_mut_ptr().cast::<u8>()),
                dwBufferLength: byte_len,
                ..Default::default()
            };
            let hdr_sz = std::mem::size_of::<windows::Win32::Media::Audio::WAVEHDR>() as u32;
            if waveOutPrepareHeader(self.hwo, &mut self.hdrs[slot], hdr_sz) == 0 {
                self.prepared[slot] = true;
                let _ = waveOutWrite(self.hwo, &mut self.hdrs[slot], hdr_sz);
                self.next_slot = (slot + 1) % 3;
                return true;
            }
        }
        false
    }

    fn reset(&mut self) {
        use windows::Win32::Media::Audio::{waveOutReset, waveOutUnprepareHeader};
        unsafe {
            let _ = waveOutReset(self.hwo);
            let hdr_sz = std::mem::size_of::<windows::Win32::Media::Audio::WAVEHDR>() as u32;
            for i in 0..3 {
                if self.prepared[i] {
                    let _ = waveOutUnprepareHeader(self.hwo, &mut self.hdrs[i], hdr_sz);
                    self.prepared[i] = false;
                }
            }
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

// ─── Audio Decoding & Playback Thread (Media Foundation + waveOut) ───────────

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
            MF_PD_DURATION, MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READER_MEDIASOURCE,
            MF_VERSION,
        };
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
        use windows::core::{HSTRING, PCWSTR};

        // Enrich metadata from file tags first (ID3v2, WAV INFO, FLAC Vorbis comments, APIC cover art)
        let mut parsed_meta = AudioMetadata::default();
        media_meta::enrich_audio_metadata_from_file(&path_buf, &mut parsed_meta);
        if let Ok(mut g) = meta_bg.lock() {
            *g = parsed_meta.clone();
        }

        let pcm: Vec<i16> = unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            let need_uninit = hr.is_ok();
            let mf_ok = MFStartup(MF_VERSION, 0).is_ok();

            let decoded = (|| -> Result<Vec<i16>> {
                if !mf_ok {
                    bail!("MFStartup failed");
                }
                let url = HSTRING::from(path_buf.as_os_str());
                let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), None)?;
                let stream_idx = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

                // Read native metadata before configuring PCM output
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

                // Request decoded 16-bit stereo 44.1 kHz PCM
                let out_type = MFCreateMediaType()?;
                out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                out_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                out_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                out_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, OUT_CHANNELS as u32)?;
                out_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, OUT_SAMPLE_RATE)?;
                reader.SetCurrentMediaType(stream_idx, None, &out_type)?;

                let mut samples = Vec::<i16>::new();
                loop {
                    let mut flags = 0u32;
                    let mut sample_opt = None;
                    reader.ReadSample(stream_idx, 0, None, Some(&mut flags), None, Some(&mut sample_opt))?;
                    if flags & 0x02 != 0 {
                        // MF_SOURCE_READERF_ENDOFSTREAM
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
                    // Safety cap: ~25 minutes of stereo 44.1 kHz (~260 MB)
                    if samples.len() > 44100 * 2 * 60 * 25 {
                        break;
                    }
                }
                Ok(samples)
            })();

            if mf_ok {
                let _ = MFShutdown();
            }
            if need_uninit {
                CoUninitialize();
            }

            match decoded {
                Ok(s) => s,
                Err(e) => {
                    if let Ok(mut err) = state_bg.error.lock() {
                        *err = Some(e.to_string());
                    }
                    ctx.request_repaint();
                    return;
                }
            }
        };

        let total_frames = pcm.len() / 2;
        if total_frames > 0 {
            let dur = total_frames as f64 / OUT_SAMPLE_RATE as f64;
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
            *w = compute_waveform(&pcm, WAVEFORM_BARS);
        }
        ctx.request_repaint();

        let mut sink = WaveOutSink::open(OUT_SAMPLE_RATE, OUT_CHANNELS).ok();
        let mut playing = true;
        let mut volume = 0.85f32;
        let mut muted = false;
        let mut speed = 1.0f32;
        let mut looping = false;
        let mut cursor_f = 0.0f64;
        let chunk_frames = 2048usize;
        let mut scratch = vec![0i16; chunk_frames * 2];
        let mut last_ui_repaint = Instant::now();

        state_bg.playing.store(playing, Ordering::Relaxed);

        loop {
            while let Ok(cmd) = cmd_rx.try_recv() {
                match cmd {
                    MediaCommand::TogglePlay => {
                        playing = !playing;
                        if playing && cursor_f as usize >= total_frames {
                            cursor_f = 0.0;
                        }
                        state_bg.playing.store(playing, Ordering::Relaxed);
                        if !playing
                            && let Some(ref mut s) = sink
                        {
                            s.reset();
                        }
                    }
                    MediaCommand::Seek(secs) => {
                        let target = secs.clamp(0.0, total_frames as f64 / OUT_SAMPLE_RATE as f64);
                        cursor_f = target * OUT_SAMPLE_RATE as f64;
                        if let Some(ref mut s) = sink {
                            s.reset();
                        }
                        state_bg
                            .position_ms
                            .store((target * 1000.0) as u32, Ordering::Relaxed);
                    }
                    MediaCommand::SetVolume(v) => volume = v.clamp(0.0, 1.0),
                    MediaCommand::SetMute(m) => muted = m,
                    MediaCommand::SetSpeed(sp) => speed = sp.clamp(0.5, 2.5),
                    MediaCommand::SetLoop(l) => looping = l,
                    MediaCommand::Stop => {
                        state_bg.playing.store(false, Ordering::Relaxed);
                        return;
                    }
                }
            }

            if playing && total_frames > 0 {
                let gain = if muted { 0.0 } else { volume };
                if let Some(ref mut s) = sink {
                    if s.slot_ready(s.next_slot) {
                        let mut produced = 0usize;
                        for i in 0..chunk_frames {
                            let idx = cursor_f as usize;
                            if idx >= total_frames {
                                if looping {
                                    cursor_f = 0.0;
                                    continue;
                                } else {
                                    playing = false;
                                    state_bg.playing.store(false, Ordering::Relaxed);
                                    break;
                                }
                            }
                            let l = (pcm[idx * 2] as f32 * gain).clamp(-32768.0, 32767.0) as i16;
                            let r = (pcm[idx * 2 + 1] as f32 * gain).clamp(-32768.0, 32767.0) as i16;
                            scratch[i * 2] = l;
                            scratch[i * 2 + 1] = r;
                            cursor_f += speed as f64;
                            produced += 1;
                        }
                        if produced > 0 {
                            s.write_chunk(&scratch[..produced * 2]);
                        }
                    }
                } else {
                    // Fallback silent timer if no audio device is present
                    cursor_f += (OUT_SAMPLE_RATE as f64 * 0.015) * speed as f64;
                    if cursor_f as usize >= total_frames {
                        if looping {
                            cursor_f = 0.0;
                        } else {
                            cursor_f = total_frames as f64;
                            playing = false;
                            state_bg.playing.store(false, Ordering::Relaxed);
                        }
                    }
                }

                let pos_ms = ((cursor_f / OUT_SAMPLE_RATE as f64) * 1000.0) as u32;
                state_bg.position_ms.store(pos_ms, Ordering::Relaxed);
                let eq = compute_eq_bars(&pcm, cursor_f as usize, playing);
                if let Ok(mut g) = state_bg.eq_bars.lock() {
                    *g = eq;
                }
                if last_ui_repaint.elapsed().as_millis() >= 33 {
                    last_ui_repaint = Instant::now();
                    ctx.request_repaint();
                }
                thread::sleep(Duration::from_millis(12));
            } else {
                if let Ok(mut g) = state_bg.eq_bars.lock() {
                    for bar in g.iter_mut() {
                        *bar *= 0.85;
                    }
                }
                thread::sleep(Duration::from_millis(25));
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

// ─── Video Playback Thread (Windows Media Foundation RGB32 + waveOut) ────────

#[cfg(windows)]
pub fn spawn_video_player(path: &Path, ctx: eframe::egui::Context) -> VideoPlayerHandle {
    let path_buf = path.to_path_buf();
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let state = SharedPlaybackState::default();
    let metadata = Arc::new(Mutex::new(VideoMetadata::default()));
    let frame_buf = Arc::new(Mutex::new(None));

    let state_bg = state.clone();
    let meta_bg = Arc::clone(&metadata);
    let frame_bg = Arc::clone(&frame_buf);

    let thread = thread::spawn(move || {
        use windows::Win32::Media::MediaFoundation::{
            MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Audio,
            MFMediaType_Video, MFShutdown, MFStartup, MFAudioFormat_PCM, MFVideoFormat_RGB32,
            MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
            MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
            MF_PD_DURATION, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
            MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
            MF_SOURCE_READER_MEDIASOURCE, MF_VERSION,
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

                let url = HSTRING::from(path_buf.as_os_str());
                let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), &attrs)?;

                let v_idx = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
                let a_idx = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

                let mut vmeta = VideoMetadata {
                    format_label: path_buf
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

                // Configure video output as RGB32 (BGRA)
                let vout = MFCreateMediaType()?;
                vout.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                vout.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
                reader.SetCurrentMediaType(v_idx, None, &vout)?;

                // Update actual negotiated video size
                if let Ok(cur_v) = reader.GetCurrentMediaType(v_idx)
                    && let Ok(sz) = cur_v.GetUINT64(&MF_MT_FRAME_SIZE)
                {
                    vmeta.width = (sz >> 32) as u32;
                    vmeta.height = (sz & 0xFFFF_FFFF) as u32;
                }

                // Optionally configure audio stream
                let mut has_audio = false;
                if let Ok(native_a) = reader.GetNativeMediaType(a_idx, 0) {
                    if let Ok(sub) = native_a.GetGUID(&MF_MT_SUBTYPE) {
                        vmeta.audio_codec = Some(codec_name_from_guid(&sub));
                    }
                    if let Ok(sr) = native_a.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) {
                        vmeta.sample_rate_hz = Some(sr);
                    }
                    if let Ok(ch) = native_a.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) {
                        vmeta.channels = Some(ch as u16);
                    }
                    let aout = MFCreateMediaType()?;
                    aout.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                    aout.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                    aout.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                    aout.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, OUT_CHANNELS as u32)?;
                    aout.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, OUT_SAMPLE_RATE)?;
                    if reader.SetCurrentMediaType(a_idx, None, &aout).is_ok() {
                        has_audio = true;
                    }
                }

                state_bg
                    .duration_ms
                    .store((vmeta.duration_secs * 1000.0) as u32, Ordering::Relaxed);
                let frame_w = vmeta.width.max(1);
                let frame_h = vmeta.height.max(1);
                let frame_delay = Duration::from_secs_f32(
                    1.0 / vmeta.fps.unwrap_or(24.0).clamp(5.0, 60.0),
                );
                if let Ok(mut g) = meta_bg.lock() {
                    *g = vmeta;
                }
                ctx.request_repaint();

                let mut sink = if has_audio {
                    WaveOutSink::open(OUT_SAMPLE_RATE, OUT_CHANNELS).ok()
                } else {
                    None
                };

                let mut playing = true;
                let mut volume = 0.85f32;
                let mut muted = false;
                let mut speed = 1.0f32;
                let mut looping = false;
                let mut seq = 0u64;
                let mut last_frame_time = Instant::now();
                let mut first_frame_shown = false;
                state_bg.playing.store(true, Ordering::Relaxed);

                loop {
                    while let Ok(cmd) = cmd_rx.try_recv() {
                        match cmd {
                            MediaCommand::TogglePlay => {
                                playing = !playing;
                                state_bg.playing.store(playing, Ordering::Relaxed);
                                if !playing
                                    && let Some(ref mut s) = sink
                                {
                                    s.reset();
                                }
                            }
                            MediaCommand::Seek(secs) => {
                                let hns = (secs.max(0.0) * 10_000_000.0) as i64;
                                let pv = PROPVARIANT::from(hns);
                                let _ = reader.SetCurrentPosition(&GUID::zeroed(), &pv);
                                if let Some(ref mut s) = sink {
                                    s.reset();
                                }
                                state_bg
                                    .position_ms
                                    .store((secs.max(0.0) * 1000.0) as u32, Ordering::Relaxed);
                                first_frame_shown = false;
                            }
                            MediaCommand::SetVolume(v) => volume = v.clamp(0.0, 1.0),
                            MediaCommand::SetMute(m) => muted = m,
                            MediaCommand::SetSpeed(sp) => speed = sp.clamp(0.5, 2.5),
                            MediaCommand::SetLoop(l) => looping = l,
                            MediaCommand::Stop => {
                                state_bg.playing.store(false, Ordering::Relaxed);
                                return Ok(());
                            }
                        }
                    }

                    if !playing && first_frame_shown {
                        thread::sleep(Duration::from_millis(25));
                        continue;
                    }

                    // Pull video frame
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
                            if looping {
                                let pv = PROPVARIANT::from(0i64);
                                let _ = reader.SetCurrentPosition(&GUID::zeroed(), &pv);
                                if let Some(ref mut s) = sink {
                                    s.reset();
                                }
                                continue;
                            } else {
                                playing = false;
                                state_bg.playing.store(false, Ordering::Relaxed);
                                continue;
                            }
                        }
                        if let Some(sample) = sample_opt
                            && let Ok(buf) = sample.ConvertToContiguousBuffer()
                        {
                            let mut ptr = std::ptr::null_mut();
                            let mut cur_len = 0u32;
                            if buf.Lock(&mut ptr, None, Some(&mut cur_len)).is_ok()
                                && !ptr.is_null()
                            {
                                let expected = (frame_w * frame_h * 4) as usize;
                                let copy_len = expected.min(cur_len as usize);
                                let bgra = std::slice::from_raw_parts(ptr, copy_len);
                                let mut rgba = vec![255u8; expected];
                                for (dst, src) in rgba
                                    .as_chunks_mut::<4>()
                                    .0
                                    .iter_mut()
                                    .zip(bgra.as_chunks::<4>().0.iter())
                                {
                                    dst[0] = src[2];
                                    dst[1] = src[1];
                                    dst[2] = src[0];
                                    dst[3] = 255;
                                }
                                seq += 1;
                                if let Ok(mut f) = frame_bg.lock() {
                                    *f = Some(VideoFrameBuf {
                                        width: frame_w,
                                        height: frame_h,
                                        rgba,
                                        seq,
                                    });
                                }
                                first_frame_shown = true;
                                state_bg
                                    .position_ms
                                    .store((ts.max(0) / 10_000) as u32, Ordering::Relaxed);
                                ctx.request_repaint();
                            }
                            let _ = buf.Unlock();
                        }
                    }

                    // Drain available audio packet if video has audio
                    if has_audio && let Some(ref mut s) = sink && s.slot_ready(s.next_slot) {
                        let mut a_flags = 0u32;
                        let mut a_sample_opt = None;
                        if reader
                            .ReadSample(a_idx, 0, None, Some(&mut a_flags), None, Some(&mut a_sample_opt))
                            .is_ok()
                            && let Some(a_sample) = a_sample_opt
                            && let Ok(abuf) = a_sample.ConvertToContiguousBuffer()
                        {
                            let mut aptr = std::ptr::null_mut();
                            let mut alen = 0u32;
                            if abuf.Lock(&mut aptr, None, Some(&mut alen)).is_ok()
                                && !aptr.is_null()
                                && alen >= 2
                            {
                                let gain = if muted { 0.0 } else { volume };
                                let in_pcm = std::slice::from_raw_parts(
                                    aptr.cast::<i16>(),
                                    (alen as usize) / 2,
                                );
                                let out_pcm: Vec<i16> = in_pcm
                                    .iter()
                                    .map(|&v| (v as f32 * gain).clamp(-32768.0, 32767.0) as i16)
                                    .collect();
                                s.write_chunk(&out_pcm);
                            }
                            let _ = abuf.Unlock();
                        }
                    }

                    let target_delay = frame_delay.div_f32(speed);
                    let elapsed = last_frame_time.elapsed();
                    if elapsed < target_delay {
                        thread::sleep(target_delay - elapsed);
                    }
                    last_frame_time = Instant::now();
                }
            })()
            .unwrap_or_else(|e| {
                if let Ok(mut err) = state_bg.error.lock() {
                    *err = Some(e.to_string());
                }
                ctx.request_repaint();
            });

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
        thread: Some(thread),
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
        thread: None,
    }
}
