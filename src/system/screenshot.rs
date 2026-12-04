//! Pure-Rust Native Island Screenshot Exporter
//! Captures the live PixelBuffer containing real optical background blur
//! and exports it as an un-premultiplied 32-bit RGBA PNG with true alpha transparency.

use std::fs::{create_dir_all, File};
use std::io::Write;
use std::path::PathBuf;

/// Calculates CRC-32 (IEEE 802.3 standard)
fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Calculates Adler-32 (RFC 1950 standard)
fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + b as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

/// Encodes raw RGBA scanlines into a standard 32-bit PNG byte stream.
pub fn encode_rgba_to_png(width: u32, height: u32, rgba_pixels: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8);
    ihdr.push(6);
    ihdr.push(0);
    ihdr.push(0);
    ihdr.push(0);
    write_chunk(&mut out, b"IHDR", &ihdr);

    let row_len = (width as usize) * 4;
    let mut filtered_scanlines = Vec::with_capacity((height as usize) * (row_len + 1));
    for y in 0..height as usize {
        filtered_scanlines.push(0);
        let start = y * row_len;
        let end = start + row_len;
        if end <= rgba_pixels.len() {
            filtered_scanlines.extend_from_slice(&rgba_pixels[start..end]);
        }
    }

    let mut zlib_stream = Vec::new();
    zlib_stream.push(0x78);
    zlib_stream.push(0x01);

    let mut pos = 0;
    while pos < filtered_scanlines.len() {
        let chunk_len = (filtered_scanlines.len() - pos).min(65535);
        let is_last = (pos + chunk_len) == filtered_scanlines.len();

        zlib_stream.push(if is_last { 0x01 } else { 0x00 });
        zlib_stream.extend_from_slice(&(chunk_len as u16).to_le_bytes());
        zlib_stream.extend_from_slice(&(!(chunk_len as u16)).to_le_bytes());
        zlib_stream.extend_from_slice(&filtered_scanlines[pos..pos + chunk_len]);

        pos += chunk_len;
    }

    let checksum = adler32(&filtered_scanlines);
    zlib_stream.extend_from_slice(&checksum.to_be_bytes());
    write_chunk(&mut out, b"IDAT", &zlib_stream);
    write_chunk(&mut out, b"IEND", &[]);
    out
}

fn write_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);

    let mut crc_buf = Vec::with_capacity(4 + data.len());
    crc_buf.extend_from_slice(chunk_type);
    crc_buf.extend_from_slice(data);
    let crc = crc32(&crc_buf);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Saves the live PixelBuffer to ~/Pictures/NotDynamicIsland as a transparent PNG.
pub fn save_island_screenshot(pixels: &[u32], full_w: usize, full_h: usize) -> Option<PathBuf> {
    if pixels.is_empty() || full_w == 0 || full_h == 0 {
        return None;
    }

    let mut min_x = full_w;
    let mut max_x = 0;
    let mut min_y = full_h;
    let mut max_y = 0;
    let mut has_visible = false;

    for y in 0..full_h {
        for x in 0..full_w {
            let p = pixels[y * full_w + x];
            let a = ((p >> 24) & 0xFF) as u8;
            if a > 8 {
                has_visible = true;
                if x < min_x { min_x = x; }
                if x > max_x { max_x = x; }
                if y < min_y { min_y = y; }
                if y > max_y { max_y = y; }
            }
        }
    }

    if !has_visible {
        min_x = 0;
        max_x = full_w - 1;
        max_y = full_h - 1;
    }

    let crop_x0 = min_x.saturating_sub(16);
    let crop_x1 = (max_x + 16).min(full_w - 1);
    let crop_y0 = 0usize;
    let crop_y1 = (max_y + 16).min(full_h - 1);

    let crop_w = (crop_x1 - crop_x0 + 1) as u32;
    let crop_h = (crop_y1 - crop_y0 + 1) as u32;

    let mut rgba = Vec::with_capacity((crop_w as usize) * (crop_h as usize) * 4);
    for y in crop_y0..=crop_y1 {
        for x in crop_x0..=crop_x1 {
            let p = pixels[y * full_w + x];
            let a = ((p >> 24) & 0xFF) as u8;
            let r_pre = ((p >> 16) & 0xFF) as u32;
            let g_pre = ((p >> 8) & 0xFF) as u32;
            let b_pre = (p & 0xFF) as u32;

            if a > 0 {
                let r = (r_pre * 255 / a as u32).min(255) as u8;
                let g = (g_pre * 255 / a as u32).min(255) as u8;
                let b = (b_pre * 255 / a as u32).min(255) as u8;
                rgba.push(r);
                rgba.push(g);
                rgba.push(b);
                rgba.push(a);
            } else {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }

    let png_bytes = encode_rgba_to_png(crop_w, crop_h, &rgba);
    let target_dir = crate::system::pictures_dir().join("NotDynamicIsland");
    if create_dir_all(&target_dir).is_err() {
        return None;
    }

    let epoch_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let target_path = target_dir.join(format!("island_snapshot_{}.png", epoch_secs));
    if let Ok(mut file) = File::create(&target_path) {
        if file.write_all(&png_bytes).is_ok() {
            return Some(target_path);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_png_encoder_valid_signature_and_chunks() {
        let rgba = [255, 0, 0, 255, 0, 255, 0, 128];
        let png = encode_rgba_to_png(2, 1, &rgba);
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        let len = png.len();
        assert_eq!(&png[len - 8..len - 4], b"IEND");
    }
}
