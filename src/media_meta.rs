#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Audio,
    Video,
    Image,
}

pub fn classify_media_kind(name: &str) -> Option<MediaKind> {
    let base = name.rsplit('/').next().unwrap_or(name).to_lowercase();
    let (_, ext) = base.rsplit_once('.')?;
    match ext {
        "mp3" | "wav" | "flac" | "ogg" | "opus" | "m4a" | "aac" | "wma" => Some(MediaKind::Audio),
        "mp4" | "m4v" | "mkv" | "mov" | "avi" | "wmv" | "webm" => Some(MediaKind::Video),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "tif" | "tiff" => {
            Some(MediaKind::Image)
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Default)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct AudioMetadata {
    pub format_label: String,
    pub codec: String,
    pub bitrate_kbps: Option<u32>,
    pub sample_rate_hz: Option<u32>,
    pub channels: Option<u16>,
    pub duration_secs: f64,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub year: Option<String>,
    pub genre: Option<String>,
    pub track: Option<String>,
    pub encoder: Option<String>,
    pub cover_art: Option<Vec<u8>>,
    pub tags: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct VideoMetadata {
    pub format_label: String,
    pub video_codec: String,
    pub audio_codec: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: Option<f32>,
    pub duration_secs: f64,
    pub bitrate_kbps: Option<u32>,
    pub sample_rate_hz: Option<u32>,
    pub channels: Option<u16>,
}

#[derive(Debug, Clone, Default)]
pub struct ImageMetadata {
    pub format_label: String,
    pub pixel_format: String,
    pub width: u32,
    pub height: u32,
    pub dpi_x: Option<f64>,
    pub dpi_y: Option<f64>,
    pub frames: u32,
    pub tags: Vec<(String, String)>,
}

fn push_tag(tags: &mut Vec<(String, String)>, key: impl Into<String>, value: impl Into<String>) {
    let k = key.into();
    let v = value.into().trim().trim_matches('\0').to_owned();
    if !v.is_empty() && !tags.iter().any(|(ek, _)| ek == &k) {
        tags.push((k, v));
    }
}

fn decode_synchsafe_u32(b: &[u8]) -> u32 {
    if b.len() < 4 {
        return 0;
    }
    ((b[0] as u32 & 0x7F) << 21)
        | ((b[1] as u32 & 0x7F) << 14)
        | ((b[2] as u32 & 0x7F) << 7)
        | (b[3] as u32 & 0x7F)
}

fn decode_id3_text(data: &[u8]) -> String {
    if data.is_empty() {
        return String::new();
    }
    let encoding = data[0];
    let payload = &data[1..];
    match encoding {
        0 => payload.iter().map(|&b| b as char).collect::<String>(), // ISO-8859-1
        1 => {
            // UTF-16 with BOM
            if payload.len() < 2 {
                return String::new();
            }
            let (le, rest) = if payload[0] == 0xFF && payload[1] == 0xFE {
                (true, &payload[2..])
            } else if payload[0] == 0xFE && payload[1] == 0xFF {
                (false, &payload[2..])
            } else {
                (true, payload)
            };
            let u16s: Vec<u16> = rest
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| if le { u16::from_le_bytes(*c) } else { u16::from_be_bytes(*c) })
                .take_while(|&v| v != 0)
                .collect();
            String::from_utf16_lossy(&u16s)
        }
        2 => {
            // UTF-16BE
            let u16s: Vec<u16> = payload
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_be_bytes(*c))
                .take_while(|&v| v != 0)
                .collect();
            String::from_utf16_lossy(&u16s)
        }
        3 => String::from_utf8_lossy(payload).trim_end_matches('\0').to_owned(), // UTF-8
        _ => String::from_utf8_lossy(data).trim_end_matches('\0').to_owned(),
    }
    .trim()
    .trim_matches('\0')
    .to_owned()
}

fn parse_apic_image(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 8 {
        return None;
    }
    let enc = data[0];
    let mut i = 1usize;
    // Skip MIME type (null-terminated ASCII)
    while i < data.len() && data[i] != 0 {
        i += 1;
    }
    i += 2; // skip null + picture type byte
    if i >= data.len() {
        return None;
    }
    // Skip description (encoding-aware null terminator)
    if enc == 1 || enc == 2 {
        while i + 1 < data.len() && !(data[i] == 0 && data[i + 1] == 0) {
            i += 2;
        }
        i += 2;
    } else {
        while i < data.len() && data[i] != 0 {
            i += 1;
        }
        i += 1;
    }
    if i >= data.len() {
        return None;
    }
    Some(data[i..].to_vec())
}

pub fn parse_id3_and_mp3(bytes: &[u8], meta: &mut AudioMetadata) {
    let mut audio_start = 0usize;

    // ID3v2
    if bytes.len() >= 10 && &bytes[0..3] == b"ID3" {
        let ver_major = bytes[3];
        let flags = bytes[5];
        let tag_size = decode_synchsafe_u32(&bytes[6..10]) as usize;
        let tag_end = (10 + tag_size).min(bytes.len());
        audio_start = tag_end;
        push_tag(&mut meta.tags, "ID3", format!("v2.{ver_major}.{}", bytes[4]));

        let mut pos = 10usize;
        if flags & 0x40 != 0 && pos + 4 <= tag_end {
            let ext_sz = if ver_major == 4 {
                decode_synchsafe_u32(&bytes[pos..pos + 4]) as usize
            } else {
                u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
                    as usize
            };
            pos = pos.saturating_add(ext_sz);
        }

        while pos + 10 <= tag_end {
            let frame_id = &bytes[pos..pos + 4];
            if frame_id[0] == 0 {
                break;
            }
            let frame_size = if ver_major == 4 {
                decode_synchsafe_u32(&bytes[pos + 4..pos + 8]) as usize
            } else {
                u32::from_be_bytes([
                    bytes[pos + 4],
                    bytes[pos + 5],
                    bytes[pos + 6],
                    bytes[pos + 7],
                ]) as usize
            };
            if frame_size == 0 || pos + 10 + frame_size > tag_end {
                break;
            }
            let payload = &bytes[pos + 10..pos + 10 + frame_size];
            match frame_id {
                b"TIT2" => {
                    let v = decode_id3_text(payload);
                    if !v.is_empty() {
                        meta.title = Some(v.clone());
                        push_tag(&mut meta.tags, "Title", v);
                    }
                }
                b"TPE1" => {
                    let v = decode_id3_text(payload);
                    if !v.is_empty() {
                        meta.artist = Some(v.clone());
                        push_tag(&mut meta.tags, "Artist", v);
                    }
                }
                b"TALB" => {
                    let v = decode_id3_text(payload);
                    if !v.is_empty() {
                        meta.album = Some(v.clone());
                        push_tag(&mut meta.tags, "Album", v);
                    }
                }
                b"TDRC" | b"TYER" => {
                    let v = decode_id3_text(payload);
                    if !v.is_empty() {
                        meta.year = Some(v.clone());
                        push_tag(&mut meta.tags, "Year", v);
                    }
                }
                b"TCON" => {
                    let v = decode_id3_text(payload);
                    if !v.is_empty() {
                        meta.genre = Some(v.clone());
                        push_tag(&mut meta.tags, "Genre", v);
                    }
                }
                b"TRCK" => {
                    let v = decode_id3_text(payload);
                    if !v.is_empty() {
                        meta.track = Some(v.clone());
                        push_tag(&mut meta.tags, "Track", v);
                    }
                }
                b"TSSE" | b"TENC" => {
                    let v = decode_id3_text(payload);
                    if !v.is_empty() {
                        meta.encoder = Some(v.clone());
                        push_tag(&mut meta.tags, "Encoder", v);
                    }
                }
                b"COMM" if payload.len() > 4 => {
                    let enc = payload[0];
                    let mut i = 4usize;
                    if enc == 1 || enc == 2 {
                        while i + 1 < payload.len() && !(payload[i] == 0 && payload[i + 1] == 0) {
                            i += 2;
                        }
                        i += 2;
                    } else {
                        while i < payload.len() && payload[i] != 0 {
                            i += 1;
                        }
                        i += 1;
                    }
                    if i < payload.len() {
                        let mut tmp = vec![enc];
                        tmp.extend_from_slice(&payload[i..]);
                        let v = decode_id3_text(&tmp);
                        if !v.is_empty() {
                            push_tag(&mut meta.tags, "Comment", v);
                        }
                    }
                }
                b"APIC" if meta.cover_art.is_none() => {
                    if let Some(img) = parse_apic_image(payload) {
                        meta.cover_art = Some(img);
                    }
                }
                _ => {
                    if frame_id[0] == b'T'
                        && let Ok(k) = std::str::from_utf8(frame_id)
                    {
                        let v = decode_id3_text(payload);
                        if !v.is_empty() {
                            push_tag(&mut meta.tags, k, v);
                        }
                    }
                }
            }
            pos += 10 + frame_size;
        }
    }

    // ID3v1 fallback at tail
    if bytes.len() >= 128 && &bytes[bytes.len() - 128..bytes.len() - 125] == b"TAG" {
        let tail = &bytes[bytes.len() - 128..];
        let s = |a: usize, b: usize| {
            String::from_utf8_lossy(&tail[a..b])
                .trim_matches(['\0', ' '])
                .to_owned()
        };
        if meta.title.is_none() {
            let v = s(3, 33);
            if !v.is_empty() {
                meta.title = Some(v.clone());
                push_tag(&mut meta.tags, "Title", v);
            }
        }
        if meta.artist.is_none() {
            let v = s(33, 63);
            if !v.is_empty() {
                meta.artist = Some(v.clone());
                push_tag(&mut meta.tags, "Artist", v);
            }
        }
        if meta.album.is_none() {
            let v = s(63, 93);
            if !v.is_empty() {
                meta.album = Some(v.clone());
                push_tag(&mut meta.tags, "Album", v);
            }
        }
        if meta.year.is_none() {
            let v = s(93, 97);
            if !v.is_empty() {
                meta.year = Some(v.clone());
                push_tag(&mut meta.tags, "Year", v);
            }
        }
    }

    // First MPEG-1 Layer III frame header scan for bitrate / sample rate / channel mode
    let scan_end = (audio_start + 32768).min(bytes.len().saturating_sub(4));
    const BITRATES_L3: [u32; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    const SAMPLE_RATES_V1: [u32; 4] = [44100, 48000, 32000, 0];
    for i in audio_start..scan_end {
        if bytes[i] == 0xFF && (bytes[i + 1] & 0xE0) == 0xE0 {
            let version_bits = (bytes[i + 1] >> 3) & 0x03;
            let layer_bits = (bytes[i + 1] >> 1) & 0x03;
            let br_idx = ((bytes[i + 2] >> 4) & 0x0F) as usize;
            let sr_idx = ((bytes[i + 2] >> 2) & 0x03) as usize;
            let mode_bits = (bytes[i + 3] >> 6) & 0x03;
            if version_bits == 3 && layer_bits == 1 && BITRATES_L3[br_idx] > 0 && SAMPLE_RATES_V1[sr_idx] > 0 {
                meta.bitrate_kbps.get_or_insert(BITRATES_L3[br_idx]);
                meta.sample_rate_hz.get_or_insert(SAMPLE_RATES_V1[sr_idx]);
                meta.channels.get_or_insert(if mode_bits == 3 { 1 } else { 2 });
                if meta.codec.is_empty() {
                    meta.codec = "MPEG-1 Audio Layer 3 (MP3)".to_owned();
                }
                break;
            }
        }
    }
}

pub fn parse_wav_metadata(bytes: &[u8], meta: &mut AudioMetadata) {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return;
    }
    meta.format_label = "WAV".to_owned();
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let data_start = pos + 8;
        let data_end = data_start.saturating_add(size).min(bytes.len());
        let data = &bytes[data_start..data_end];
        if id == b"fmt " && data.len() >= 16 {
            let fmt_tag = u16::from_le_bytes([data[0], data[1]]);
            let channels = u16::from_le_bytes([data[2], data[3]]);
            let sample_rate = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
            let byte_rate = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);
            let bits = u16::from_le_bytes([data[14], data[15]]);
            meta.channels = Some(channels);
            meta.sample_rate_hz = Some(sample_rate);
            if byte_rate > 0 {
                meta.bitrate_kbps = Some((byte_rate * 8) / 1000);
            }
            meta.codec = match fmt_tag {
                1 => format!("PCM {bits}-bit"),
                3 => format!("IEEE Float {bits}-bit"),
                _ => format!("WAVE (tag {fmt_tag})"),
            };
        } else if id == b"LIST" && data.len() > 4 && &data[0..4] == b"INFO" {
            let mut p = 4usize;
            while p + 8 <= data.len() {
                let k = &data[p..p + 4];
                let sz = u32::from_le_bytes([data[p + 4], data[p + 5], data[p + 6], data[p + 7]])
                    as usize;
                let s = p + 8;
                let e = s.saturating_add(sz).min(data.len());
                let val = String::from_utf8_lossy(&data[s..e])
                    .trim_matches(['\0', ' '])
                    .to_owned();
                if !val.is_empty() {
                    let label = match k {
                        b"INAM" => "Title",
                        b"IART" => "Artist",
                        b"IPRD" => "Album",
                        b"ICRD" => "Year",
                        b"IGNR" => "Genre",
                        b"ISFT" => "Encoder",
                        _ => std::str::from_utf8(k).unwrap_or("INFO"),
                    };
                    push_tag(&mut meta.tags, label, val);
                }
                p = s + sz + (sz & 1);
            }
        }
        pos = data_start + size + (size & 1);
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_flac_metadata(bytes: &[u8], meta: &mut AudioMetadata) {
    if bytes.len() < 42 || &bytes[0..4] != b"fLaC" {
        return;
    }
    meta.format_label = "FLAC".to_owned();
    meta.codec = "FLAC Lossless".to_owned();
    let mut pos = 4usize;
    while pos + 4 <= bytes.len() {
        let header = bytes[pos];
        let is_last = (header & 0x80) != 0;
        let block_type = header & 0x7F;
        let len = ((bytes[pos + 1] as usize) << 16)
            | ((bytes[pos + 2] as usize) << 8)
            | (bytes[pos + 3] as usize);
        let data_start = pos + 4;
        let data_end = data_start.saturating_add(len).min(bytes.len());
        let data = &bytes[data_start..data_end];
        if block_type == 0 && data.len() >= 18 {
            // STREAMINFO
            let sr = ((data[10] as u32) << 12)
                | ((data[11] as u32) << 4)
                | ((data[12] as u32) >> 4);
            let ch = (((data[12] >> 1) & 0x07) as u16) + 1;
            let bps = ((((data[12] & 0x01) as u16) << 4) | (((data[13] >> 4) & 0x0F) as u16)) + 1;
            let total_samples = (((data[13] & 0x0F) as u64) << 32)
                | ((data[14] as u64) << 24)
                | ((data[15] as u64) << 16)
                | ((data[16] as u64) << 8)
                | (data[17] as u64);
            if sr > 0 {
                meta.sample_rate_hz = Some(sr);
                meta.channels = Some(ch);
                if total_samples > 0 {
                    let dur = total_samples as f64 / sr as f64;
                    meta.duration_secs = dur;
                    if dur > 0.1 {
                        meta.bitrate_kbps = Some(((bytes.len() as f64 * 8.0) / dur / 1000.0) as u32);
                    }
                }
                push_tag(&mut meta.tags, "Bit depth", format!("{bps}-bit"));
            }
        } else if block_type == 4 && data.len() >= 8 {
            // VORBIS_COMMENT
            let vlen = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
            let mut p = 4usize.saturating_add(vlen);
            if p + 4 <= data.len() {
                let count =
                    u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
                p += 4;
                for _ in 0..count.min(64) {
                    if p + 4 > data.len() {
                        break;
                    }
                    let clen =
                        u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]])
                            as usize;
                    p += 4;
                    if p + clen > data.len() {
                        break;
                    }
                    if let Ok(entry) = std::str::from_utf8(&data[p..p + clen])
                        && let Some((k, v)) = entry.split_once('=')
                    {
                        match k.to_ascii_uppercase().as_str() {
                            "TITLE" => meta.title = Some(v.to_owned()),
                            "ARTIST" => meta.artist = Some(v.to_owned()),
                            "ALBUM" => meta.album = Some(v.to_owned()),
                            "DATE" | "YEAR" => meta.year = Some(v.to_owned()),
                            "GENRE" => meta.genre = Some(v.to_owned()),
                            "TRACKNUMBER" => meta.track = Some(v.to_owned()),
                            _ => {}
                        }
                        push_tag(&mut meta.tags, k, v);
                    }
                    p += clen;
                }
            }
        }
        pos = data_end;
        if is_last {
            break;
        }
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn enrich_audio_metadata_from_file(path: &std::path::Path, meta: &mut AudioMetadata) {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_uppercase())
        .unwrap_or_default();
    if meta.format_label.is_empty() {
        meta.format_label = ext.clone();
    }
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    match ext.as_str() {
        "MP3" => parse_id3_and_mp3(&bytes, meta),
        "WAV" => parse_wav_metadata(&bytes, meta),
        "FLAC" => parse_flac_metadata(&bytes, meta),
        _ => {
            if bytes.len() >= 10 && &bytes[0..3] == b"ID3" {
                parse_id3_and_mp3(&bytes, meta);
            }
        }
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_png_text_tags(bytes: &[u8], tags: &mut Vec<(String, String)>) {
    if bytes.len() < 8 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return;
    }
    let mut pos = 8usize;
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([
            bytes[pos],
            bytes[pos + 1],
            bytes[pos + 2],
            bytes[pos + 3],
        ]) as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let ds = pos + 8;
        let de = ds.saturating_add(len).min(bytes.len());
        if kind == b"tEXt"
            && let Some(nul) = bytes[ds..de].iter().position(|&b| b == 0)
        {
            let k = String::from_utf8_lossy(&bytes[ds..ds + nul]).into_owned();
            let v = String::from_utf8_lossy(&bytes[ds + nul + 1..de]).into_owned();
            push_tag(tags, k, v);
        } else if kind == b"IEND" {
            break;
        }
        pos = de.saturating_add(4);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_media_extensions() {
        assert_eq!(classify_media_kind("/root/test.mp3"), Some(MediaKind::Audio));
        assert_eq!(classify_media_kind("clip.MP4"), Some(MediaKind::Video));
        assert_eq!(classify_media_kind("photo.webp"), Some(MediaKind::Image));
        assert_eq!(classify_media_kind("main.rs"), None);
    }

    #[test]
    fn id3v2_title_and_artist_parse() {
        let mut tag = Vec::new();
        tag.extend_from_slice(b"ID3");
        tag.extend_from_slice(&[3, 0, 0]);
        let mut body = Vec::new();
        for (id, text) in [(b"TIT2", "Hello"), (b"TPE1", "World")] {
            let mut payload = vec![3u8]; // UTF-8
            payload.extend_from_slice(text.as_bytes());
            body.extend_from_slice(id);
            body.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            body.extend_from_slice(&[0, 0]);
            body.extend_from_slice(&payload);
        }
        let sz = body.len() as u32;
        tag.extend_from_slice(&[
            ((sz >> 21) & 0x7F) as u8,
            ((sz >> 14) & 0x7F) as u8,
            ((sz >> 7) & 0x7F) as u8,
            (sz & 0x7F) as u8,
        ]);
        tag.extend_from_slice(&body);

        let mut meta = AudioMetadata::default();
        parse_id3_and_mp3(&tag, &mut meta);
        assert_eq!(meta.title.as_deref(), Some("Hello"));
        assert_eq!(meta.artist.as_deref(), Some("World"));
    }

    #[test]
    fn wav_header_parse() {
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&44u32.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
        wav.extend_from_slice(&44100u32.to_le_bytes());
        wav.extend_from_slice(&(44100u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&8u32.to_le_bytes());
        wav.extend_from_slice(&[0u8; 8]);
        let mut meta = AudioMetadata::default();
        parse_wav_metadata(&wav, &mut meta);
        assert_eq!(meta.sample_rate_hz, Some(44100));
        assert_eq!(meta.channels, Some(2));
        assert_eq!(meta.bitrate_kbps, Some(1411));
        assert_eq!(meta.codec, "PCM 16-bit");
    }
}
