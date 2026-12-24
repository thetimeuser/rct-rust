use anyhow::Result;
use chrono::{DateTime, Datelike, Timelike, Utc};
use flate2::write::{DeflateEncoder, GzEncoder};
use flate2::Compression;
use std::io::{Seek, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    TarGz,
}

impl ArchiveFormat {
    pub fn extension(self) -> &'static str {
        match self {
            ArchiveFormat::Zip => "zip",
            ArchiveFormat::TarGz => "tar.gz",
        }
    }
}

fn dos_datetime(mtime: Option<u32>) -> (u16, u16) {
    let dt = mtime
        .and_then(|ts| DateTime::<Utc>::from_timestamp(ts as i64, 0))
        .unwrap_or_else(Utc::now);
    let year = dt.year().clamp(1980, 2107) as u16;
    let month = dt.month() as u16;
    let day = dt.day() as u16;
    let hour = dt.hour() as u16;
    let minute = dt.minute() as u16;
    let sec = (dt.second() / 2) as u16;
    let time = (hour << 11) | (minute << 5) | sec;
    let date = ((year - 1980) << 9) | (month << 5) | day;
    (time, date)
}

fn normalize_archive_path(rel_path: &str, is_dir: bool) -> String {
    let clean = rel_path
        .replace('\\', "/")
        .trim_start_matches('/')
        .trim_end_matches('/')
        .to_owned();
    if is_dir && !clean.is_empty() {
        format!("{clean}/")
    } else {
        clean
    }
}

struct ZipEntryMeta {
    name: Vec<u8>,
    method: u16,
    crc32: u32,
    compressed_size: u32,
    uncompressed_size: u32,
    dos_time: u16,
    dos_date: u16,
    external_attrs: u32,
    local_header_offset: u32,
}

/// Minimal pure-Rust PKZIP 2.0 writer with UTF-8 flag (bit 11) and DEFLATE compression.
pub struct ZipFileWriter<W: Write + Seek> {
    inner: W,
    entries: Vec<ZipEntryMeta>,
}

impl<W: Write + Seek> ZipFileWriter<W> {
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            entries: Vec::new(),
        }
    }

    pub fn add_dir(&mut self, rel_path: &str, mtime: Option<u32>) -> Result<()> {
        let name = normalize_archive_path(rel_path, true);
        if name.is_empty() {
            return Ok(());
        }
        let name_bytes = name.as_bytes().to_vec();
        let offset = self.inner.stream_position()? as u32;
        let (dos_time, dos_date) = dos_datetime(mtime);
        let flags: u16 = 0x0800; // UTF-8

        write_local_header(&mut self.inner, &name_bytes, flags, 0, dos_time, dos_date, 0, 0, 0)?;

        self.entries.push(ZipEntryMeta {
            name: name_bytes,
            method: 0,
            crc32: 0,
            compressed_size: 0,
            uncompressed_size: 0,
            dos_time,
            dos_date,
            external_attrs: 0x10, // DOS directory attribute
            local_header_offset: offset,
        });
        Ok(())
    }

    pub fn add_file(&mut self, rel_path: &str, data: &[u8], mtime: Option<u32>) -> Result<()> {
        let name = normalize_archive_path(rel_path, false);
        if name.is_empty() {
            return Ok(());
        }
        let name_bytes = name.as_bytes().to_vec();
        let crc = crc32fast::hash(data);
        let uncompressed_size = u32::try_from(data.len())
            .map_err(|_| anyhow::anyhow!("Файл слишком велик для ZIP (>4 ГБ): {name}"))?;

        let (method, payload): (u16, Vec<u8>) = if data.is_empty() {
            (0, Vec::new())
        } else {
            let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(data)?;
            let deflated = encoder.finish()?;
            if deflated.len() < data.len() {
                (8, deflated)
            } else {
                (0, data.to_vec())
            }
        };

        let compressed_size = u32::try_from(payload.len())
            .map_err(|_| anyhow::anyhow!("Сжатые данные слишком велики для ZIP (>4 ГБ): {name}"))?;
        let offset = u32::try_from(self.inner.stream_position()?)
            .map_err(|_| anyhow::anyhow!("ZIP архив превысил лимит 4 ГБ"))?;
        let (dos_time, dos_date) = dos_datetime(mtime);
        let flags: u16 = 0x0800; // UTF-8

        write_local_header(
            &mut self.inner,
            &name_bytes,
            flags,
            method,
            dos_time,
            dos_date,
            crc,
            compressed_size,
            uncompressed_size,
        )?;
        self.inner.write_all(&payload)?;

        self.entries.push(ZipEntryMeta {
            name: name_bytes,
            method,
            crc32: crc,
            compressed_size,
            uncompressed_size,
            dos_time,
            dos_date,
            external_attrs: 0x20, // DOS archive attribute
            local_header_offset: offset,
        });
        Ok(())
    }

    pub fn finish(mut self) -> Result<W> {
        let cd_offset = u32::try_from(self.inner.stream_position()?)
            .map_err(|_| anyhow::anyhow!("ZIP архив превысил лимит 4 ГБ"))?;
        let flags: u16 = 0x0800;

        for e in &self.entries {
            self.inner.write_all(&0x0201_4b50u32.to_le_bytes())?; // central header sig
            self.inner.write_all(&20u16.to_le_bytes())?; // version made by
            self.inner.write_all(&20u16.to_le_bytes())?; // version needed
            self.inner.write_all(&flags.to_le_bytes())?;
            self.inner.write_all(&e.method.to_le_bytes())?;
            self.inner.write_all(&e.dos_time.to_le_bytes())?;
            self.inner.write_all(&e.dos_date.to_le_bytes())?;
            self.inner.write_all(&e.crc32.to_le_bytes())?;
            self.inner.write_all(&e.compressed_size.to_le_bytes())?;
            self.inner.write_all(&e.uncompressed_size.to_le_bytes())?;
            self.inner.write_all(&(e.name.len() as u16).to_le_bytes())?;
            self.inner.write_all(&0u16.to_le_bytes())?; // extra len
            self.inner.write_all(&0u16.to_le_bytes())?; // comment len
            self.inner.write_all(&0u16.to_le_bytes())?; // disk start
            self.inner.write_all(&0u16.to_le_bytes())?; // internal attrs
            self.inner.write_all(&e.external_attrs.to_le_bytes())?;
            self.inner.write_all(&e.local_header_offset.to_le_bytes())?;
            self.inner.write_all(&e.name)?;
        }

        let cd_end = self.inner.stream_position()?;
        let cd_size = u32::try_from(cd_end.saturating_sub(cd_offset as u64))
            .map_err(|_| anyhow::anyhow!("Центральный каталог ZIP слишком велик"))?;
        let count = u16::try_from(self.entries.len())
            .map_err(|_| anyhow::anyhow!("Слишком много файлов для ZIP (>65535)"))?;

        self.inner.write_all(&0x0605_4b50u32.to_le_bytes())?; // EOCD sig
        self.inner.write_all(&0u16.to_le_bytes())?; // disk number
        self.inner.write_all(&0u16.to_le_bytes())?; // cd start disk
        self.inner.write_all(&count.to_le_bytes())?; // entries on disk
        self.inner.write_all(&count.to_le_bytes())?; // total entries
        self.inner.write_all(&cd_size.to_le_bytes())?;
        self.inner.write_all(&cd_offset.to_le_bytes())?;
        self.inner.write_all(&0u16.to_le_bytes())?; // comment len

        self.inner.flush()?;
        Ok(self.inner)
    }
}

#[allow(clippy::too_many_arguments)]
fn write_local_header<W: Write>(
    w: &mut W,
    name: &[u8],
    flags: u16,
    method: u16,
    dos_time: u16,
    dos_date: u16,
    crc32: u32,
    compressed_size: u32,
    uncompressed_size: u32,
) -> Result<()> {
    w.write_all(&0x0403_4b50u32.to_le_bytes())?;
    w.write_all(&20u16.to_le_bytes())?; // version needed
    w.write_all(&flags.to_le_bytes())?;
    w.write_all(&method.to_le_bytes())?;
    w.write_all(&dos_time.to_le_bytes())?;
    w.write_all(&dos_date.to_le_bytes())?;
    w.write_all(&crc32.to_le_bytes())?;
    w.write_all(&compressed_size.to_le_bytes())?;
    w.write_all(&uncompressed_size.to_le_bytes())?;
    w.write_all(&(name.len() as u16).to_le_bytes())?;
    w.write_all(&0u16.to_le_bytes())?; // extra len
    w.write_all(name)?;
    Ok(())
}

/// Pure-Rust POSIX USTAR `.tar.gz` writer.
pub struct TarGzWriter<W: Write> {
    gz: GzEncoder<W>,
}

impl<W: Write> TarGzWriter<W> {
    pub fn new(inner: W) -> Self {
        Self {
            gz: GzEncoder::new(inner, Compression::default()),
        }
    }

    pub fn add_dir(&mut self, rel_path: &str, mtime: Option<u32>) -> Result<()> {
        let name = normalize_archive_path(rel_path, true);
        if name.is_empty() {
            return Ok(());
        }
        let header = build_ustar_header(&name, 0, 0o755, b'5', mtime.unwrap_or(0))?;
        self.gz.write_all(&header)?;
        Ok(())
    }

    pub fn add_file(&mut self, rel_path: &str, data: &[u8], mode: u32, mtime: Option<u32>) -> Result<()> {
        let name = normalize_archive_path(rel_path, false);
        if name.is_empty() {
            return Ok(());
        }
        let header = build_ustar_header(&name, data.len() as u64, mode & 0o7777, b'0', mtime.unwrap_or(0))?;
        self.gz.write_all(&header)?;
        self.gz.write_all(data)?;
        let rem = data.len() % 512;
        if rem != 0 {
            let pad = [0u8; 512];
            self.gz.write_all(&pad[..512 - rem])?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<W> {
        let end_blocks = [0u8; 1024];
        self.gz.write_all(&end_blocks)?;
        let mut inner = self.gz.finish()?;
        inner.flush()?;
        Ok(inner)
    }
}

fn split_ustar_path(path: &str) -> Result<(&str, &str)> {
    if path.len() <= 100 {
        return Ok(("", path));
    }
    for (idx, ch) in path.char_indices() {
        if ch == '/' && idx <= 155 && path.len() - idx - 1 <= 100 {
            return Ok((&path[..idx], &path[idx + 1..]));
        }
    }
    anyhow::bail!("Путь слишком длинный для формата tar/ustar: {path}")
}

fn write_octal(buf: &mut [u8], val: u64) {
    let digits = buf.len() - 1;
    let formatted = format!("{val:0digits$o}");
    let bytes = formatted.as_bytes();
    let copy_len = bytes.len().min(digits);
    let src_start = bytes.len() - copy_len;
    buf[..copy_len].copy_from_slice(&bytes[src_start..]);
    buf[copy_len] = 0;
}

fn build_ustar_header(name: &str, size: u64, mode: u32, typeflag: u8, mtime: u32) -> Result<[u8; 512]> {
    let (prefix, short_name) = split_ustar_path(name)?;
    let mut header = [0u8; 512];

    header[..short_name.len()].copy_from_slice(short_name.as_bytes());
    write_octal(&mut header[100..108], mode as u64);
    write_octal(&mut header[108..116], 0); // uid
    write_octal(&mut header[116..124], 0); // gid
    write_octal(&mut header[124..136], size);
    write_octal(&mut header[136..148], mtime as u64);
    header[148..156].fill(b' ');
    header[156] = typeflag;
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    if !prefix.is_empty() {
        header[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    }

    let chksum: u32 = header.iter().map(|&b| b as u32).sum();
    let chksum_str = format!("{chksum:06o}\0 ");
    header[148..156].copy_from_slice(chksum_str.as_bytes());
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::{DeflateDecoder, GzDecoder};
    use std::io::{Cursor, Read};

    #[test]
    fn zip_writer_roundtrip_with_utf8_filename() {
        let mut cursor = Cursor::new(Vec::<u8>::new());
        {
            let mut z = ZipFileWriter::new(&mut cursor);
            z.add_dir("папка", Some(1_700_000_000)).unwrap();
            let payload = b"hello world hello world hello world hello world 12345";
            z.add_file("папка/привет.txt", payload, Some(1_700_000_000))
                .unwrap();
            z.finish().unwrap();
        }
        let bytes = cursor.into_inner();
        assert_eq!(&bytes[0..4], &0x0403_4b50u32.to_le_bytes());

        // Locate second local header (file entry) after directory header
        let dir_name_len = u16::from_le_bytes([bytes[26], bytes[27]]) as usize;
        let file_off = 30 + dir_name_len;
        assert_eq!(&bytes[file_off..file_off + 4], &0x0403_4b50u32.to_le_bytes());
        let flags = u16::from_le_bytes([bytes[file_off + 6], bytes[file_off + 7]]);
        assert_eq!(flags & 0x0800, 0x0800, "UTF-8 flag must be set");
        let method = u16::from_le_bytes([bytes[file_off + 8], bytes[file_off + 9]]);
        let comp_sz = u32::from_le_bytes([
            bytes[file_off + 18],
            bytes[file_off + 19],
            bytes[file_off + 20],
            bytes[file_off + 21],
        ]) as usize;
        let fname_len = u16::from_le_bytes([bytes[file_off + 26], bytes[file_off + 27]]) as usize;
        let fname = std::str::from_utf8(&bytes[file_off + 30..file_off + 30 + fname_len]).unwrap();
        assert_eq!(fname, "папка/привет.txt");

        let data_slice = &bytes[file_off + 30 + fname_len..file_off + 30 + fname_len + comp_sz];
        let decoded = if method == 8 {
            let mut out = Vec::new();
            DeflateDecoder::new(data_slice).read_to_end(&mut out).unwrap();
            out
        } else {
            data_slice.to_vec()
        };
        assert_eq!(decoded, b"hello world hello world hello world hello world 12345");
    }

    #[test]
    fn tar_gz_writer_roundtrip() {
        let mut out_gz = Vec::new();
        {
            let mut t = TarGzWriter::new(&mut out_gz);
            t.add_dir("proj", Some(1_700_000_000)).unwrap();
            t.add_file("proj/main.rs", b"fn main() {}\n", 0o644, Some(1_700_000_000))
                .unwrap();
            t.finish().unwrap();
        }
        let mut tar = Vec::new();
        GzDecoder::new(out_gz.as_slice()).read_to_end(&mut tar).unwrap();
        assert_eq!(tar.len() % 512, 0);
        assert_eq!(&tar[257..263], b"ustar\0");
        assert_eq!(tar[156], b'5');

        let file_hdr = &tar[512..1024];
        let name = std::str::from_utf8(&file_hdr[..12]).unwrap();
        assert_eq!(name, "proj/main.rs");
        assert_eq!(file_hdr[156], b'0');
        assert_eq!(&tar[1024..1037], b"fn main() {}\n");
    }
}
