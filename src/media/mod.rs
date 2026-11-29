//! Images & GIFs: safe decoding, truecolor half-block / ASCII rendering for the TUI,
//! Kitty / iTerm2 / Sixel escapes for the full-screen viewer, upload checks.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use image::codecs::gif::{GifDecoder, GifEncoder};
use image::{AnimationDecoder, DynamicImage, ImageFormat, Rgb, RgbImage, RgbaImage};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

pub mod cache;

pub const MAX_BYTES: usize = 25 * 1024 * 1024;
pub const MAX_SIDE_IN: u32 = 8000;
pub const MAX_FRAMES: usize = 240;
pub const MAX_SIDE_OUT: u32 = 480;
pub const UPLOAD_LIMIT: u64 = 10 * 1024 * 1024;
const RAMP: &[u8] = b" .:-=+*#%@";

#[derive(Debug, thiserror::Error, PartialEq)]
#[error("{0}")]
pub struct MediaError(pub String);

#[derive(Debug, Clone)]
pub struct Decoded {
    pub frames: Vec<RgbImage>,
    pub delays: Vec<Duration>,
    pub width: u32,
    pub height: u32,
    pub format: &'static str,
}

impl Decoded {
    pub fn animated(&self) -> bool {
        self.frames.len() > 1
    }
}

pub fn sniff(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if data.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpeg")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("gif")
    } else if data.len() > 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

fn flatten(rgba: &RgbaImage) -> RgbImage {
    let mut out = RgbImage::new(rgba.width(), rgba.height());
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = p[3] as u32;
        out.put_pixel(x, y, Rgb([(p[0] as u32 * a / 255) as u8, (p[1] as u32 * a / 255) as u8, (p[2] as u32 * a / 255) as u8]));
    }
    out
}

fn shrink(img: RgbImage) -> RgbImage {
    if img.width() <= MAX_SIDE_OUT && img.height() <= MAX_SIDE_OUT {
        return img;
    }
    DynamicImage::ImageRgb8(img).thumbnail(MAX_SIDE_OUT, MAX_SIDE_OUT).to_rgb8()
}

fn limits() -> image::Limits {
    let mut l = image::Limits::default();
    l.max_image_width = Some(MAX_SIDE_IN);
    l.max_image_height = Some(MAX_SIDE_IN);
    l.max_alloc = Some(512 * 1024 * 1024);
    l
}

/// Decode PNG/JPEG/GIF/WebP with size, pixel and frame limits.
pub fn decode(data: &[u8]) -> Result<Decoded, MediaError> {
    if data.len() > MAX_BYTES {
        return Err(MediaError("image too large".into()));
    }
    let fmt = sniff(data).ok_or_else(|| MediaError("not a PNG/JPEG/GIF/WebP image".into()))?;
    let bad = |e: image::ImageError| MediaError(format!("cannot decode image: {e}"));
    if fmt == "gif" {
        let mut dec = GifDecoder::new(Cursor::new(data)).map_err(bad)?;
        image::ImageDecoder::set_limits(&mut dec, limits()).map_err(bad)?;
        let (w, h) = image::ImageDecoder::dimensions(&dec);
        let mut frames = vec![];
        let mut delays = vec![];
        for f in dec.into_frames().take(MAX_FRAMES) {
            let f = f.map_err(bad)?;
            let (num, den) = f.delay().numer_denom_ms();
            let ms = num.checked_div(den).map(|v| v.max(20)).unwrap_or(100);
            delays.push(Duration::from_millis(ms as u64));
            frames.push(shrink(flatten(&f.into_buffer())));
        }
        if frames.is_empty() {
            return Err(MediaError("GIF has no frames".into()));
        }
        return Ok(Decoded { frames, delays, width: w, height: h, format: "gif" });
    }
    let format = match fmt {
        "png" => ImageFormat::Png,
        "jpeg" => ImageFormat::Jpeg,
        _ => ImageFormat::WebP,
    };
    let mut reader = image::ImageReader::with_format(Cursor::new(data), format);
    reader.limits(limits());
    let img = reader.decode().map_err(bad)?;
    let (w, h) = (img.width(), img.height());
    Ok(Decoded { frames: vec![shrink(flatten(&img.to_rgba8()))], delays: vec![Duration::from_millis(100)], width: w, height: h, format: fmt })
}

/// Fit into `cols` x `rows` cells (2 vertical pixels per cell).
pub fn fit(img: &RgbImage, cols: u16, rows: u16) -> RgbImage {
    let (cols, rows) = (cols.max(1) as f64, rows.max(1) as f64 * 2.0);
    let (w, h) = (img.width() as f64, img.height() as f64);
    let scale = (cols / w).min(rows / h);
    let (nw, nh) = (((w * scale) as u32).max(1), ((h * scale) as u32).max(2));
    image::imageops::resize(img, nw, nh, image::imageops::FilterType::Triangle)
}

/// Truecolor half-block rows ("▀": fg = top pixel, bg = bottom pixel).
pub fn halfblock(img: &RgbImage, cols: u16, rows: u16) -> Vec<Line<'static>> {
    let f = fit(img, cols, rows);
    let mut lines = vec![];
    for y in (0..f.height()).step_by(2) {
        let spans: Vec<Span<'static>> = (0..f.width())
            .map(|x| {
                let t = f.get_pixel(x, y);
                let b = if y + 1 < f.height() { *f.get_pixel(x, y + 1) } else { Rgb([0, 0, 0]) };
                Span::styled("▀", Style::new().fg(Color::Rgb(t[0], t[1], t[2])).bg(Color::Rgb(b[0], b[1], b[2])))
            })
            .collect();
        lines.push(Line::from(spans));
    }
    lines
}

/// Monochrome ASCII for 16-colour consoles.
pub fn ascii(img: &RgbImage, cols: u16, rows: u16) -> Vec<String> {
    let (cols, rows) = (cols.max(1) as f64, rows.max(1) as f64);
    let (w, h) = (img.width() as f64, img.height() as f64);
    let scale = (cols / w).min(rows / (h / 2.0)).min(1.0);
    let (nw, nh) = (((w * scale) as u32).max(1), ((h * scale / 2.0) as u32).max(1));
    let small = image::imageops::resize(&DynamicImage::ImageRgb8(img.clone()).to_luma8(), nw, nh, image::imageops::FilterType::Triangle);
    (0..nh)
        .map(|y| {
            (0..nw).map(|x| RAMP[small.get_pixel(x, y)[0] as usize * (RAMP.len() - 1) / 255] as char).collect::<String>().trim_end().to_string()
        })
        .collect()
}

// ----------------------------------------------------------------------------- protocols
pub fn detect_graphics(env: &HashMap<String, String>) -> Option<&'static str> {
    let get = |k: &str| env.get(k).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    match get("XX_KAORI_GRAPHICS").as_str() {
        "kitty" => return Some("kitty"),
        "iterm2" => return Some("iterm2"),
        "sixel" => return Some("sixel"),
        "none" | "off" | "halfblock" => return None,
        _ => {}
    }
    let (term, prog) = (get("TERM"), get("TERM_PROGRAM"));
    if env.contains_key("KITTY_WINDOW_ID") || term == "xterm-kitty" || prog == "ghostty" || term == "xterm-ghostty" {
        Some("kitty")
    } else if prog == "iterm.app" || prog == "wezterm" || get("LC_TERMINAL") == "iterm2" {
        Some("iterm2")
    } else if term.contains("sixel") || term.starts_with("foot") || term == "mlterm" {
        Some("sixel")
    } else {
        None
    }
}

fn png(img: &RgbImage) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    let _ = DynamicImage::ImageRgb8(img.clone()).write_to(&mut out, ImageFormat::Png);
    out.into_inner()
}

pub fn kitty_escape(img: &RgbImage, cols: u16, rows: u16) -> String {
    let data = STANDARD.encode(png(img));
    let chunks: Vec<&str> = data.as_bytes().chunks(4096).map(|c| std::str::from_utf8(c).unwrap_or("")).collect();
    let mut out = String::new();
    for (i, c) in chunks.iter().enumerate() {
        let more = u8::from(i + 1 < chunks.len());
        if i == 0 {
            out.push_str(&format!("\x1b_Ga=T,f=100,c={cols},r={rows},q=2,m={more};{c}\x1b\\"));
        } else {
            out.push_str(&format!("\x1b_Gm={more};{c}\x1b\\"));
        }
    }
    out
}

pub fn iterm2_escape(img: &RgbImage, cols: u16) -> String {
    let data = png(img);
    format!("\x1b]1337;File=inline=1;size={};width={cols};preserveAspectRatio=1:{}\x07", data.len(), STANDARD.encode(&data))
}

/// Sixel with a 6x6x6 colour cube (216 registers), RLE-compressed.
pub fn sixel_escape(img: &RgbImage) -> String {
    let (w, h) = (img.width(), img.height());
    let q = |v: u8| (v as u32 * 5 + 127) / 255;
    let idx = |p: &Rgb<u8>| (q(p[0]) * 36 + q(p[1]) * 6 + q(p[2])) as usize;
    let mut used = [false; 216];
    for p in img.pixels() {
        used[idx(p)] = true;
    }
    let mut out = format!("\x1bPq\"1;1;{w};{h}");
    for (i, u) in used.iter().enumerate() {
        if *u {
            let (r, g, b) = (i / 36, (i / 6) % 6, i % 6);
            out.push_str(&format!("#{i};2;{};{};{}", r * 20, g * 20, b * 20));
        }
    }
    for band in (0..h).step_by(6) {
        for (c, u) in used.iter().enumerate() {
            if !*u {
                continue;
            }
            let row: String = (0..w)
                .map(|x| {
                    let mut bits = 0u8;
                    for dy in 0..6 {
                        let y = band + dy;
                        if y < h && idx(img.get_pixel(x, y)) == c {
                            bits |= 1 << dy;
                        }
                    }
                    (63 + bits) as char
                })
                .collect();
            if row.chars().any(|ch| ch != '?') {
                out.push_str(&format!("#{c}{}$", rle(&row)));
            }
        }
        out.push('-');
    }
    out.push_str("\x1b\\");
    out
}

fn rle(row: &str) -> String {
    let chars: Vec<char> = row.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let mut j = i;
        while j < chars.len() && chars[j] == chars[i] {
            j += 1;
        }
        let n = j - i;
        if n > 3 { out.push_str(&format!("!{n}{}", chars[i])) } else { out.extend(std::iter::repeat_n(chars[i], n)) }
        i = j;
    }
    out
}

pub fn graphics_escape(proto: &str, img: &RgbImage, cols: u16, rows: u16) -> String {
    let fitted = DynamicImage::ImageRgb8(img.clone()).thumbnail(cols as u32 * 10, rows as u32 * 20).to_rgb8();
    match proto {
        "kitty" => kitty_escape(&fitted, cols, rows),
        "iterm2" => iterm2_escape(&fitted, cols),
        _ => sixel_escape(&fitted),
    }
}

// ----------------------------------------------------------------------------- uploads
/// Read an image, centre-crop it square, scale to ≤512 px and return a PNG data URI
/// (the format Discord's PATCH /users/@me expects).
pub fn avatar_data_uri(path: &Path) -> Result<String, MediaError> {
    check_upload(path)?;
    let bytes = std::fs::read(path).map_err(|e| MediaError(e.to_string()))?;
    let d = decode(&bytes)?;
    let png = square_png(&d.frames[0], 512)?;
    use base64::Engine;
    Ok(format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)))
}

pub fn square_png(img: &RgbImage, max: u32) -> Result<Vec<u8>, MediaError> {
    let side = img.width().min(img.height()).max(1);
    let (x, y) = ((img.width() - side) / 2, (img.height() - side) / 2);
    let crop = image::imageops::crop_imm(img, x, y, side, side).to_image();
    let target = side.min(max);
    let scaled = image::imageops::resize(&crop, target, target, image::imageops::FilterType::Triangle);
    let mut out = std::io::Cursor::new(Vec::new());
    scaled.write_to(&mut out, image::ImageFormat::Png).map_err(|e| MediaError(e.to_string()))?;
    Ok(out.into_inner())
}

/// Symmetric 5×5 "pixel avatar" seeded by a user id, scaled to `px`×`px`.
pub fn identicon(seed: &str, color: (u8, u8, u8), bg: (u8, u8, u8), px: u32) -> RgbImage {
    let h = seed.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    let px = px.max(5);
    let cell = px / 5;
    let mut img = RgbImage::from_pixel(px, px, image::Rgb([bg.0, bg.1, bg.2]));
    for row in 0..5u32 {
        for col in 0..3u32 {
            if (h >> (row * 3 + col)) & 1 == 1 {
                for c in [col, 4 - col] {
                    for y in row * cell..(row + 1) * cell {
                        for x in c * cell..(c + 1) * cell {
                            img.put_pixel(x.min(px - 1), y.min(px - 1), image::Rgb([color.0, color.1, color.2]));
                        }
                    }
                }
            }
        }
    }
    img
}

/// Crop for the zoomable viewer: `zoom` ≥ 1, `pan` in -1..1 of the free space.
pub fn zoom_crop(img: &RgbImage, zoom: f32, pan: (f32, f32)) -> RgbImage {
    let z = zoom.max(1.0);
    let (w, h) = (((img.width() as f32 / z).round() as u32).max(1), ((img.height() as f32 / z).round() as u32).max(1));
    let (fx, fy) = ((img.width() - w) as f32, (img.height() - h) as f32);
    let x = (fx * (pan.0.clamp(-1.0, 1.0) + 1.0) / 2.0).round() as u32;
    let y = (fy * (pan.1.clamp(-1.0, 1.0) + 1.0) / 2.0).round() as u32;
    image::imageops::crop_imm(img, x.min(img.width() - w), y.min(img.height() - h), w, h).to_image()
}

pub fn check_upload(path: &Path) -> Result<&'static str, MediaError> {
    let meta = std::fs::metadata(path).map_err(|_| MediaError(format!("{} is not a file", path.display())))?;
    if !meta.is_file() {
        return Err(MediaError(format!("{} is not a file", path.display())));
    }
    if meta.len() == 0 {
        return Err(MediaError("the file is empty".into()));
    }
    if meta.len() > UPLOAD_LIMIT {
        return Err(MediaError(format!("{:.1} MB is over Discord's 10 MB upload limit", meta.len() as f64 / 1048576.0)));
    }
    let mut head = [0u8; 16];
    let n = std::fs::File::open(path).and_then(|mut f| std::io::Read::read(&mut f, &mut head)).unwrap_or(0);
    Ok(match sniff(&head[..n]) {
        Some("png") => "image/png",
        Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        _ => "application/octet-stream",
    })
}

pub fn is_image_path(p: &Path) -> bool {
    matches!(p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("png" | "jpg" | "jpeg" | "gif" | "webp"))
}

/// Generated PNG/GIF for the offline demo (no network needed).
pub fn demo_image(seed: u32, w: u32, h: u32, frames: u32) -> Vec<u8> {
    let make = |f: u32| {
        RgbImage::from_fn(w, h, |x, y| {
            Rgb([
                ((x * 255 / w + seed * 40 + f * 20) % 256) as u8,
                ((y * 255 / h + f * 30) % 256) as u8,
                ((128 + seed * 60 + (x + y + f * 6) * 2) % 256) as u8,
            ])
        })
    };
    let mut out = Cursor::new(Vec::new());
    if frames > 1 {
        let mut enc = GifEncoder::new(&mut out);
        let _ = enc.set_repeat(image::codecs::gif::Repeat::Infinite);
        for f in 0..frames {
            let rgba = DynamicImage::ImageRgb8(make(f)).to_rgba8();
            let _ = enc.encode_frame(image::Frame::from_parts(rgba, 0, 0, image::Delay::from_numer_denom_ms(90, 1)));
        }
        drop(enc);
    } else {
        let _ = DynamicImage::ImageRgb8(make(0)).write_to(&mut out, ImageFormat::Png);
    }
    out.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avatar_png_identicon_and_zoom() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.png");
        std::fs::write(&p, demo_image(3, 300, 200, 1)).unwrap();
        let uri = avatar_data_uri(&p).unwrap();
        assert!(uri.starts_with("data:image/png;base64,"));
        let png = STANDARD.decode(uri.trim_start_matches("data:image/png;base64,")).unwrap();
        let img = image::load_from_memory(&png).unwrap();
        assert_eq!((img.width(), img.height()), (200, 200), "centre-cropped square");
        assert!(avatar_data_uri(&dir.path().join("nope.txt")).is_err());
        let id = identicon("1234", (255, 0, 0), (0, 0, 0), 50);
        assert_eq!(id.dimensions(), (50, 50));
        for y in 0..50 {
            for x in 0..25 {
                assert_eq!(id.get_pixel(x, y), id.get_pixel(49 - x, y), "mirror-symmetric");
            }
        }
        assert_ne!(identicon("1", (255, 0, 0), (0, 0, 0), 50), identicon("2", (255, 0, 0), (0, 0, 0), 50));
        let src = RgbImage::new(400, 200);
        assert_eq!(zoom_crop(&src, 2.0, (0.0, 0.0)).dimensions(), (200, 100));
        assert_eq!(zoom_crop(&src, 1.0, (1.0, 1.0)).dimensions(), (400, 200));
        assert_eq!(zoom_crop(&src, 8.0, (1.0, -1.0)).dimensions(), (50, 25));
    }

    #[test]
    fn decode_png_gif_and_reject_junk() {
        let d = decode(&demo_image(1, 96, 64, 1)).unwrap();
        assert_eq!((d.width, d.height, d.format, d.animated()), (96, 64, "png", false));
        let g = decode(&demo_image(2, 40, 30, 5)).unwrap();
        assert!(g.animated() && g.frames.len() == 5 && g.delays[0] >= Duration::from_millis(20));
        assert!(decode(b"<html>").is_err());
        assert!(decode(b"\x89PNG\r\n\x1a\n\0\0\0\0").is_err());
        // a 9000x9000 PNG header is refused by the limits (decompression bomb guard)
        let mut big = Cursor::new(Vec::new());
        image::GrayImage::new(9000, 9000).write_to(&mut big, ImageFormat::Png).unwrap();
        assert!(decode(big.get_ref()).is_err());
    }

    #[test]
    fn renderers_and_protocols() {
        let d = decode(&demo_image(3, 96, 64, 1)).unwrap();
        let hb = halfblock(&d.frames[0], 20, 6);
        assert!(hb.len() <= 6 && hb[0].spans.len() <= 20 && hb[0].spans[0].content == "▀");
        let a = ascii(&d.frames[0], 20, 6);
        assert!(a.len() <= 6 && a.iter().all(|l| l.bytes().all(|b| RAMP.contains(&b))));
        assert!(kitty_escape(&d.frames[0], 10, 5).starts_with("\x1b_Ga=T,f=100"));
        assert!(iterm2_escape(&d.frames[0], 10).starts_with("\x1b]1337;File=inline=1"));
        let s = sixel_escape(&d.frames[0]);
        assert!(s.starts_with("\x1bPq\"1;1;96;64") && s.ends_with("\x1b\\"));
        let e = |p: &[(&str, &str)]| p.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<HashMap<_, _>>();
        assert_eq!(detect_graphics(&e(&[("KITTY_WINDOW_ID", "1")])), Some("kitty"));
        assert_eq!(detect_graphics(&e(&[("TERM_PROGRAM", "iTerm.app")])), Some("iterm2"));
        assert_eq!(detect_graphics(&e(&[("TERM", "foot")])), Some("sixel"));
        assert_eq!(detect_graphics(&e(&[("TERM", "xterm-256color")])), None);
        assert_eq!(detect_graphics(&e(&[("XX_KAORI_GRAPHICS", "none"), ("KITTY_WINDOW_ID", "1")])), None);
    }

    #[test]
    fn upload_checks() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.png");
        std::fs::write(&p, demo_image(1, 8, 8, 1)).unwrap();
        assert_eq!(check_upload(&p).unwrap(), "image/png");
        let e = dir.path().join("e.png");
        std::fs::write(&e, b"").unwrap();
        assert!(check_upload(&e).unwrap_err().0.contains("empty"));
        assert!(check_upload(&dir.path().join("missing.png")).is_err());
        assert!(is_image_path(&p) && !is_image_path(Path::new("a.txt")));
    }
}
