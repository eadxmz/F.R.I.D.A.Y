use anyhow::{bail, Result};
use std::collections::BTreeMap;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeMedianCut, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

use crate::private_search;
use crate::vision_ocr;

const CF_DIB: u32 = 8;

#[derive(Debug, Clone)]
pub struct DominantColor {
    pub hex: String,
    pub label: String,
    pub coverage_pct: f32,
}

#[derive(Debug, Clone)]
pub struct ImageAnalysisReport {
    pub source_label: String,
    pub width: u32,
    pub height: u32,
    pub aspect_ratio: String,
    pub dhash_hex: String,
    pub mean_luma: f32,
    pub sharpness_score: f32,
    pub palette: Vec<DominantColor>,
    pub exif_hints: Vec<String>,
    pub ocr_text: String,
    pub reverse_lookup_links: Vec<(String, String)>,
    pub web_context_summary: Option<String>,
}

pub fn decode_image_file_bgra(path: &Path) -> Result<(Vec<u8>, u32, u32)> {
    if !path.exists() {
        bail!("Image file not found: {}", path.display());
    }
    let wide: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> Result<(Vec<u8>, u32, u32)> {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let decoder = factory.CreateDecoderFromFilename(
                PCWSTR(wide.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )?;
            let frame = decoder.GetFrame(0)?;
            let mut w = 0u32;
            let mut h = 0u32;
            frame.GetSize(&mut w, &mut h)?;
            if w == 0 || h == 0 {
                bail!("Decoded image has zero dimensions");
            }
            let converter = factory.CreateFormatConverter()?;
            converter.Initialize(
                &frame,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeMedianCut,
            )?;
            let stride = w * 4;
            let mut buf = vec![0u8; (stride * h) as usize];
            converter.CopyPixels(std::ptr::null(), stride, &mut buf)?;
            Ok((buf, w, h))
        })();
        CoUninitialize();
        res
    }
}

pub fn read_clipboard_image_bgra() -> Result<(Vec<u8>, u32, u32)> {
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            bail!("Failed to open clipboard");
        }
        let h = GetClipboardData(CF_DIB);
        if h.is_null() {
            CloseClipboard();
            bail!("Clipboard does not contain an image (CF_DIB)");
        }
        let ptr = GlobalLock(h) as *const u8;
        if ptr.is_null() {
            CloseClipboard();
            bail!("Failed to lock clipboard bitmap handle");
        }

        let hdr = std::ptr::read_unaligned(ptr as *const BITMAPINFOHEADER);
        let w = hdr.biWidth.unsigned_abs();
        let top_down = hdr.biHeight < 0;
        let h_abs = hdr.biHeight.unsigned_abs();
        let bpp = hdr.biBitCount;
        let header_sz = (hdr.biSize as usize).max(std::mem::size_of::<BITMAPINFOHEADER>());

        let res = if (bpp == 24 || bpp == 32) && w > 0 && h_abs > 0 {
            let bytes_px = (bpp / 8) as usize;
            let row_stride = ((w as usize * bytes_px + 3) / 4) * 4;
            let px_base = ptr.add(header_sz);
            let mut bgra = vec![0u8; (w * h_abs * 4) as usize];
            for y in 0..h_abs as usize {
                let src_y = if top_down { y } else { h_abs as usize - 1 - y };
                let src_row = std::slice::from_raw_parts(px_base.add(src_y * row_stride), w as usize * bytes_px);
                for x in 0..w as usize {
                    let s = x * bytes_px;
                    let d = (y * w as usize + x) * 4;
                    bgra[d] = src_row[s];
                    bgra[d + 1] = src_row[s + 1];
                    bgra[d + 2] = src_row[s + 2];
                    bgra[d + 3] = if bytes_px == 4 { src_row[s + 3] } else { 255 };
                }
            }
            Ok((bgra, w, h_abs))
        } else {
            Err(anyhow::anyhow!("Unsupported clipboard DIB bit depth: {}", bpp))
        };

        GlobalUnlock(h);
        CloseClipboard();
        res
    }
}

pub fn analyze_bgra_pixels(
    bgra: &[u8],
    width: u32,
    height: u32,
    source_label: &str,
    exif_hints: Vec<String>,
    run_ocr_and_web: bool,
) -> ImageAnalysisReport {
    let total = (width as usize).saturating_mul(height as usize).max(1);
    let step = (total / 16_000).max(1);

    // 1. Dominant 5-color histogram quantization (3 bits per channel -> 512 buckets)
    let mut buckets: BTreeMap<u16, (u64, u64, u64, u64)> = BTreeMap::new();
    let mut sum_luma = 0.0f64;
    let mut sample_n = 0u64;

    for idx in (0..total).step_by(step) {
        let off = idx * 4;
        if off + 3 >= bgra.len() {
            break;
        }
        let b = bgra[off] as u64;
        let g = bgra[off + 1] as u64;
        let r = bgra[off + 2] as u64;
        sum_luma += (0.299 * r as f64) + (0.587 * g as f64) + (0.114 * b as f64);
        sample_n += 1;

        let key = (((r >> 5) << 6) | ((g >> 5) << 3) | (b >> 5)) as u16;
        let e = buckets.entry(key).or_insert((0, 0, 0, 0));
        e.0 += r;
        e.1 += g;
        e.2 += b;
        e.3 += 1;
    }

    let mut sorted_buckets: Vec<(u64, u8, u8, u8)> = buckets
        .into_values()
        .filter(|v| v.3 > 0)
        .map(|(sr, sg, sb, c)| (c, (sr / c) as u8, (sg / c) as u8, (sb / c) as u8))
        .collect();
    sorted_buckets.sort_by(|a, b| b.0.cmp(&a.0));

    let palette: Vec<DominantColor> = sorted_buckets
        .into_iter()
        .take(5)
        .map(|(cnt, r, g, b)| DominantColor {
            hex: format!("#{:02X}{:02X}{:02X}", r, g, b),
            label: approx_color_name(r, g, b).to_string(),
            coverage_pct: (cnt as f32 / sample_n.max(1) as f32) * 100.0,
        })
        .collect();

    // 2. Perceptual dHash (9x8 grayscale difference gradient)
    let dhash_hex = compute_dhash64(bgra, width, height);

    // 3. Gradient energy / Laplacian-like edge sharpness
    let sharpness = estimate_sharpness(bgra, width, height);
    let mean_luma = (sum_luma / sample_n.max(1) as f64) as f32;

    // 4. OCR & Privacy-preserving Web Visual Lookup descriptors
    let ocr_text = if run_ocr_and_web {
        let (prep, pw, ph, _) = vision_ocr::preprocess_bgra_for_ocr(bgra, width, height);
        vision_ocr::ocr_bgra_buffer(&prep, pw, ph)
            .unwrap_or_default()
            .trim()
            .to_string()
    } else {
        String::new()
    };

    let mut descriptor_terms = Vec::new();
    if !ocr_text.is_empty() {
        for line in ocr_text.lines().take(2) {
            let clean = line.trim();
            if clean.len() >= 3 {
                descriptor_terms.push(clean.to_string());
            }
        }
    } else if let Some(top) = palette.first() {
        descriptor_terms.push(format!("{} visual artwork", top.label));
    }

    let query = descriptor_terms.join(" ").chars().take(120).collect::<String>();
    let enc = simple_url_encode(&query);
    let mut links = vec![
        (
            "Google Lens / Image Upload Lookup".into(),
            "https://lens.google.com/".into(),
        ),
        (
            "TinEye Reverse Image Search".into(),
            "https://tineye.com/".into(),
        ),
        (
            "Yandex Visual Search".into(),
            "https://yandex.com/images/".into(),
        ),
    ];
    if !query.is_empty() {
        links.push((
            format!("Search visual text: \"{}\"", query.chars().take(48).collect::<String>()),
            format!("https://duckduckgo.com/?q={}&iax=images&ia=images", enc),
        ));
    }

    let web_context_summary = if run_ocr_and_web && query.len() >= 5 {
        private_search::search_ephemeral(&query, None)
            .ok()
            .map(|r| r.summary.clone())
    } else {
        None
    };

    ImageAnalysisReport {
        source_label: source_label.to_string(),
        width,
        height,
        aspect_ratio: format_aspect_ratio(width, height),
        dhash_hex,
        mean_luma,
        sharpness_score: sharpness,
        palette,
        exif_hints,
        ocr_text,
        reverse_lookup_links: links,
        web_context_summary,
    }
}

pub fn analyze_image_file(path: &Path, run_web: bool) -> Result<ImageAnalysisReport> {
    let (bgra, w, h) = decode_image_file_bgra(path)?;
    let exif = std::fs::read(path)
        .map(|bytes| extract_jpeg_exif_ascii(&bytes))
        .unwrap_or_default();
    Ok(analyze_bgra_pixels(
        &bgra,
        w,
        h,
        &path.file_name().and_then(|n| n.to_str()).unwrap_or("image"),
        exif,
        run_web,
    ))
}

pub fn analyze_clipboard_or_screen(
    screen_fallback: bool,
    hud_hwnd_raw: isize,
    hud_state: Option<&crate::hud::HudState>,
) -> Result<ImageAnalysisReport> {
    if !screen_fallback {
        if let Ok((bgra, w, h)) = read_clipboard_image_bgra() {
            return Ok(analyze_bgra_pixels(&bgra, w, h, "Clipboard Image", Vec::new(), true));
        }
    }
    if let Some(st) = hud_state {
        crate::hud::set_capture_hide(hud_hwnd_raw, st, true);
    }
    let rect = unsafe {
        windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN),
            bottom: GetSystemMetrics(SM_CYSCREEN),
        }
    };
    let cap = vision_ocr::capture_dxgi_region(rect);
    if let Some(st) = hud_state {
        crate::hud::set_capture_hide(hud_hwnd_raw, st, false);
    }
    let (bgra, w, h) = cap?;
    Ok(analyze_bgra_pixels(&bgra, w, h, "Captured Screen", Vec::new(), true))
}

pub fn compute_dhash64(bgra: &[u8], w: u32, h: u32) -> String {
    if w < 2 || h < 2 || bgra.len() < (w * h * 4) as usize {
        return "0000000000000000".into();
    }
    let mut grid = [0f32; 9 * 8];
    for gy in 0..8 {
        let sy = ((gy as f32 + 0.5) * h as f32 / 8.0).min((h - 1) as f32) as u32;
        for gx in 0..9 {
            let sx = ((gx as f32 + 0.5) * w as f32 / 9.0).min((w - 1) as f32) as u32;
            let off = ((sy * w + sx) * 4) as usize;
            let luma = 0.299 * bgra[off + 2] as f32 + 0.587 * bgra[off + 1] as f32 + 0.114 * bgra[off] as f32;
            grid[gy * 9 + gx] = luma;
        }
    }
    let mut hash = 0u64;
    let mut bit = 0u32;
    for gy in 0..8 {
        for gx in 0..8 {
            if grid[gy * 9 + gx] < grid[gy * 9 + gx + 1] {
                hash |= 1u64 << bit;
            }
            bit += 1;
        }
    }
    format!("{:016x}", hash)
}

fn estimate_sharpness(bgra: &[u8], w: u32, h: u32) -> f32 {
    if w < 4 || h < 4 || bgra.len() < (w * h * 4) as usize {
        return 0.0;
    }
    let step_y = (h / 48).max(1);
    let step_x = (w / 64).max(1);
    let mut acc = 0.0f64;
    let mut cnt = 0u64;
    let luma_at = |x: u32, y: u32| -> f64 {
        let o = ((y * w + x) * 4) as usize;
        0.299 * bgra[o + 2] as f64 + 0.587 * bgra[o + 1] as f64 + 0.114 * bgra[o] as f64
    };
    let mut y = 1;
    while y + 1 < h {
        let mut x = 1;
        while x + 1 < w {
            let dx = (luma_at(x + 1, y) - luma_at(x - 1, y)).abs();
            let dy = (luma_at(x, y + 1) - luma_at(x, y - 1)).abs();
            acc += dx + dy;
            cnt += 1;
            x += step_x;
        }
        y += step_y;
    }
    (acc / cnt.max(1) as f64) as f32
}

fn format_aspect_ratio(w: u32, h: u32) -> String {
    fn gcd(mut a: u32, mut b: u32) -> u32 {
        while b != 0 {
            let t = a % b;
            a = b;
            b = t;
        }
        a.max(1)
    }
    let g = gcd(w, h);
    let rw = w / g;
    let rh = h / g;
    if rw <= 32 && rh <= 32 {
        format!("{}:{}", rw, rh)
    } else {
        format!("{:.2}:1", w as f32 / h.max(1) as f32)
    }
}

fn approx_color_name(r: u8, g: u8, b: u8) -> &'static str {
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    if max_c < 42 {
        return "Charcoal/Black";
    }
    if min_c > 215 {
        return "White";
    }
    if max_c - min_c < 22 {
        return if max_c > 128 { "Light Gray" } else { "Dark Slate" };
    }
    if r >= g && r >= b {
        if g > 140 { "Gold/Yellow" } else if b > 140 { "Magenta" } else { "Red/Warm" }
    } else if g >= r && g >= b {
        if b > 150 { "Teal/Cyan" } else { "Green" }
    } else if g > 150 {
        "Sky Cyan"
    } else {
        "Deep Blue"
    }
}

fn extract_jpeg_exif_ascii(bytes: &[u8]) -> Vec<String> {
    // Quick ASCII metadata probe inside first 32 KB (APP1/EXIF area) without external deps
    let limit = bytes.len().min(32_768);
    let slice = &bytes[..limit];
    let mut hints = Vec::new();
    let mut run = String::new();
    for &b in slice {
        if b.is_ascii_graphic() || b == b' ' {
            run.push(b as char);
        } else {
            if run.len() >= 5 && (run.contains("202") || run.contains("Canon") || run.contains("Nikon") || run.contains("Sony") || run.contains("Apple") || run.contains("Samsung") || run.contains("Google") || run.contains("Adobe")) {
                let s = run.trim().to_string();
                if !hints.contains(&s) && hints.len() < 5 {
                    hints.push(s);
                }
            }
            run.clear();
        }
    }
    hints
}

fn simple_url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_image_palette_and_dhash() {
        let mut bgra = vec![0u8; 64 * 64 * 4];
        for y in 0..64 {
            for x in 0..64 {
                let idx = (y * 64 + x) * 4;
                if x < 32 {
                    bgra[idx] = 248; // Cyan-Blue BGRA (#38BDF8)
                    bgra[idx + 1] = 189;
                    bgra[idx + 2] = 56;
                } else {
                    bgra[idx] = 28; // Dark slate
                    bgra[idx + 1] = 17;
                    bgra[idx + 2] = 11;
                }
                bgra[idx + 3] = 255;
            }
        }
        let rep = analyze_bgra_pixels(&bgra, 64, 64, "synthetic.png", vec![], false);
        assert_eq!((rep.width, rep.height), (64, 64));
        assert_eq!(rep.aspect_ratio, "1:1");
        assert_eq!(rep.dhash_hex.len(), 16);
        assert!(rep.palette.len() >= 2);
        assert!(rep.sharpness_score > 0.0);
    }
}
