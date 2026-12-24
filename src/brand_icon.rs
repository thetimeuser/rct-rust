use anyhow::{anyhow, bail, Result};
use eframe::egui::{self, ColorImage, IconData, TextureHandle, TextureOptions};
use flate2::read::ZlibDecoder;
use std::io::Read;

const LOGO_PNG: &[u8] = include_bytes!("../assets/logo_128.png");

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let a = a as i32;
    let b = b as i32;
    let c = c as i32;
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

/// Decodes the embedded 8-bit non-interlaced RGB/RGBA `assets/logo_128.png` into RGBA pixels.
pub fn decode_logo_rgba() -> Result<(u32, u32, Vec<u8>)> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if LOGO_PNG.len() < 8 || &LOGO_PNG[..8] != PNG_SIG {
        bail!("invalid PNG signature");
    }

    let mut pos = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut color_type = 0u8;
    let mut idat = Vec::new();

    while pos + 12 <= LOGO_PNG.len() {
        let len = u32::from_be_bytes(LOGO_PNG[pos..pos + 4].try_into()?) as usize;
        let kind = &LOGO_PNG[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start
            .checked_add(len)
            .ok_or_else(|| anyhow!("PNG chunk overflow"))?;
        let chunk_end = data_end
            .checked_add(4)
            .ok_or_else(|| anyhow!("PNG CRC overflow"))?;
        if chunk_end > LOGO_PNG.len() {
            bail!("truncated PNG chunk");
        }
        let data = &LOGO_PNG[data_start..data_end];
        match kind {
            b"IHDR" => {
                if data.len() != 13 {
                    bail!("invalid IHDR length");
                }
                width = u32::from_be_bytes(data[0..4].try_into()?);
                height = u32::from_be_bytes(data[4..8].try_into()?);
                let bit_depth = data[8];
                color_type = data[9];
                let compression = data[10];
                let filter = data[11];
                let interlace = data[12];
                if bit_depth != 8 || compression != 0 || filter != 0 || interlace != 0 {
                    bail!(
                        "unsupported PNG format: bit_depth={bit_depth} comp={compression} filter={filter} interlace={interlace}"
                    );
                }
                if color_type != 6 && color_type != 2 {
                    bail!("unsupported PNG color type: {color_type}");
                }
            }
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
        pos = chunk_end;
    }

    if width == 0 || height == 0 || idat.is_empty() {
        bail!("missing IHDR or IDAT chunks");
    }

    let bpp: usize = if color_type == 6 { 4 } else { 3 };
    let stride = (width as usize) * bpp;
    let expected = (stride + 1) * (height as usize);
    let mut raw = Vec::with_capacity(expected);
    ZlibDecoder::new(idat.as_slice()).read_to_end(&mut raw)?;
    if raw.len() != expected {
        bail!("decompressed size mismatch: got {}, expected {expected}", raw.len());
    }

    let mut unfilt = vec![0u8; stride * (height as usize)];
    for y in 0..height as usize {
        let filter = raw[y * (stride + 1)];
        let src = &raw[y * (stride + 1) + 1..(y + 1) * (stride + 1)];
        let row_off = y * stride;
        for x in 0..stride {
            let a = if x >= bpp { unfilt[row_off + x - bpp] } else { 0 };
            let b = if y > 0 { unfilt[row_off - stride + x] } else { 0 };
            let c = if y > 0 && x >= bpp {
                unfilt[row_off - stride + x - bpp]
            } else {
                0
            };
            unfilt[row_off + x] = match filter {
                0 => src[x],
                1 => src[x].wrapping_add(a),
                2 => src[x].wrapping_add(b),
                3 => src[x].wrapping_add((((a as u16) + (b as u16)) / 2) as u8),
                4 => src[x].wrapping_add(paeth(a, b, c)),
                _ => bail!("unknown PNG filter type: {filter}"),
            };
        }
    }

    let rgba = if color_type == 6 {
        unfilt
    } else {
        let mut out = Vec::with_capacity((width as usize) * (height as usize) * 4);
        for px in unfilt.as_chunks::<3>().0 {
            out.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
        out
    };

    Ok((width, height, rgba))
}

pub fn window_icon() -> Option<IconData> {
    let (width, height, rgba) = decode_logo_rgba().ok()?;
    Some(IconData {
        rgba,
        width,
        height,
    })
}

pub fn logo_texture(ctx: &egui::Context) -> Option<TextureHandle> {
    let key = egui::Id::unique("rct_brand_logo_tex");
    if let Some(tex) = ctx.data(|d| d.get_temp::<TextureHandle>(key)) {
        return Some(tex);
    }
    let (w, h, rgba) = decode_logo_rgba().ok()?;
    let img = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
    let tex = ctx.load_texture("rct_brand_logo", img, TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(key, tex.clone()));
    Some(tex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logo_png_decodes_valid_rgba() {
        let (w, h, rgba) = decode_logo_rgba().expect("logo_128.png should decode cleanly");
        assert_eq!(w, 128);
        assert_eq!(h, 128);
        assert_eq!(rgba.len(), 128 * 128 * 4);
        let has_transparent = rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 0);
        let has_opaque = rgba.as_chunks::<4>().0.iter().any(|p| p[3] > 200);
        assert!(has_transparent, "expected transparent background pixels");
        assert!(has_opaque, "expected opaque logo pixels");
    }
}
