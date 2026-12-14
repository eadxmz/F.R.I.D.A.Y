use anyhow::{bail, Context, Result};
use std::collections::HashSet;
use windows::core::Interface;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Security::Cryptography::CryptographicBuffer;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIOutput1, DXGI_OUTDUPL_FRAME_INFO};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationTextPattern, IUIAutomationValuePattern,
    TreeScope_Descendants, UIA_TextPatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

const CF_UNICODETEXT: u32 = 13;

pub fn capture_dxgi_region(region: RECT) -> Result<(Vec<u8>, u32, u32)> {
    unsafe {
        let mut device = None;
        let mut ctx = None;

        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            None,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )
        .context("D3D11CreateDevice failed")?;

        let device = device.context("Missing D3D11 device")?;
        let ctx = ctx.context("Missing D3D11 context")?;

        let dxgi_device: IDXGIDevice = device.cast()?;
        let adapter = dxgi_device.GetAdapter()?;
        let output = adapter.EnumOutputs(0)?;
        let output1: IDXGIOutput1 = output.cast()?;
        let dupl = output1
            .DuplicateOutput(&device)
            .context("DXGI DuplicateOutput failed")?;

        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut desktop_res = None;
        dupl.AcquireNextFrame(250, &mut frame_info, &mut desktop_res)
            .context("DXGI AcquireNextFrame timed out")?;

        let desktop_res = desktop_res.context("No desktop resource acquired")?;
        let tex: ID3D11Texture2D = desktop_res.cast()?;

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.BindFlags = 0;
        desc.MiscFlags = 0;
        desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;

        let mut staging = None;
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.context("Failed to create staging texture")?;
        ctx.CopyResource(&staging, &tex);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;

        let crop_x = region.left.max(0) as u32;
        let crop_y = region.top.max(0) as u32;
        let crop_w = ((region.right - region.left).max(1) as u32).min(desc.Width - crop_x);
        let crop_h = ((region.bottom - region.top).max(1) as u32).min(desc.Height - crop_y);

        let mut cropped_bgra = Vec::with_capacity((crop_w * crop_h * 4) as usize);
        let src_base = mapped.pData as *const u8;
        for row in 0..crop_h {
            let row_ptr = src_base.add(((crop_y + row) * mapped.RowPitch + crop_x * 4) as usize);
            let slice = std::slice::from_raw_parts(row_ptr, (crop_w * 4) as usize);
            cropped_bgra.extend_from_slice(slice);
        }

        ctx.Unmap(&staging, 0);
        let _ = dupl.ReleaseFrame();

        Ok((cropped_bgra, crop_w, crop_h))
    }
}

pub fn ocr_bgra_buffer(bgra: &[u8], width: u32, height: u32) -> Result<String> {
    let ibuf =
        CryptographicBuffer::CreateFromByteArray(bgra).context("Failed to create WinRT IBuffer")?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &ibuf,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
        BitmapAlphaMode::Premultiplied,
    )?;

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .context("Offline Windows OCR language pack not installed")?;
    let result = engine.RecognizeAsync(&bitmap)?.get()?;
    Ok(result.Text()?.to_string())
}

#[derive(Debug, Clone)]
pub struct OcrLineRect {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct OcrWordBox {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ScreenReadReport {
    pub window_title: String,
    pub uia_text: String,
    pub ocr_text: String,
    pub combined_text: String,
    pub dark_mode_inverted: bool,
}

/// Layer 2 pure-Rust preprocessing: auto-invert dark-mode regions, contrast stretch,
/// and 2x bilinear upscale on small captures so tiny formulas/code recognize crisply.
pub fn preprocess_bgra_for_ocr(bgra: &[u8], width: u32, height: u32) -> (Vec<u8>, u32, u32, bool) {
    let px_count = (width as usize).saturating_mul(height as usize);
    if px_count == 0 || bgra.len() < px_count * 4 {
        return (bgra.to_vec(), width, height, false);
    }

    // 1. Sample luma histogram across grid to detect dark mode & percentiles in O(pixels/4)
    let mut hist = [0u32; 256];
    let mut sum_luma = 0u64;
    let mut samples = 0u64;
    let step = (px_count / 24_000).max(1);
    for idx in (0..px_count).step_by(step) {
        let off = idx * 4;
        let b = bgra[off] as u32;
        let g = bgra[off + 1] as u32;
        let r = bgra[off + 2] as u32;
        let luma = ((29 * b + 150 * g + 77 * r) >> 8).min(255) as usize;
        hist[luma] += 1;
        sum_luma += luma as u64;
        samples += 1;
    }

    let mean_luma = if samples > 0 {
        sum_luma as f32 / samples as f32
    } else {
        128.0
    };
    let dark_mode = mean_luma < 112.0;

    // Find 4th & 96th percentile luminance bounds
    let low_target = (samples as f32 * 0.04) as u32;
    let high_target = (samples as f32 * 0.96) as u32;
    let mut acc = 0u32;
    let mut p_low = 0u8;
    let mut p_high = 255u8;
    for (v, &c) in hist.iter().enumerate() {
        acc += c;
        if acc <= low_target {
            p_low = v as u8;
        }
        if acc >= high_target {
            p_high = v as u8;
            break;
        }
    }
    let range = (p_high.saturating_sub(p_low)).max(24) as f32;

    let mut enhanced = vec![0u8; px_count * 4];
    for idx in 0..px_count {
        let off = idx * 4;
        for ch in 0..3 {
            let mut val = bgra[off + ch];
            if dark_mode {
                val = 255 - val;
            }
            let stretched = if dark_mode {
                let lo = 255.0 - p_high as f32;
                ((val as f32 - lo) * 255.0 / range).clamp(0.0, 255.0) as u8
            } else {
                ((val as f32 - p_low as f32) * 255.0 / range).clamp(0.0, 255.0) as u8
            };
            enhanced[off + ch] = stretched;
        }
        enhanced[off + 3] = 255;
    }

    // 2. 2x bilinear upscale when image dimensions are moderate (improves subscript/font OCR)
    if width <= 1600 && height <= 1000 {
        let nw = width * 2;
        let nh = height * 2;
        let mut up = vec![0u8; (nw * nh * 4) as usize];
        for ny in 0..nh {
            let sy = (ny as f32 * 0.5).min((height - 1) as f32);
            let y0 = sy.floor() as u32;
            let y1 = (y0 + 1).min(height - 1);
            let fy = sy - y0 as f32;
            for nx in 0..nw {
                let sx = (nx as f32 * 0.5).min((width - 1) as f32);
                let x0 = sx.floor() as u32;
                let x1 = (x0 + 1).min(width - 1);
                let fx = sx - x0 as f32;

                let p00 = ((y0 * width + x0) * 4) as usize;
                let p10 = ((y0 * width + x1) * 4) as usize;
                let p01 = ((y1 * width + x0) * 4) as usize;
                let p11 = ((y1 * width + x1) * 4) as usize;
                let dst = ((ny * nw + nx) * 4) as usize;
                for c in 0..3 {
                    let v0 = enhanced[p00 + c] as f32 * (1.0 - fx) + enhanced[p10 + c] as f32 * fx;
                    let v1 = enhanced[p01 + c] as f32 * (1.0 - fx) + enhanced[p11 + c] as f32 * fx;
                    up[dst + c] = (v0 * (1.0 - fy) + v1 * fy).round().clamp(0.0, 255.0) as u8;
                }
                up[dst + 3] = 255;
            }
        }
        return (up, nw, nh, dark_mode);
    }

    (enhanced, width, height, dark_mode)
}

/// Layer 3: Reconstruct math formulas, superscripts (x^2), subscripts (H_2O),
/// and multi-column reading order from WinRT OCR bounding boxes.
pub fn reconstruct_math_and_layout(words: &[OcrWordBox]) -> String {
    if words.is_empty() {
        return String::new();
    }
    let mut sorted = words.to_vec();
    // Cluster larger baseline glyphs before tiny superscripts/subscripts so small digits
    // never hijack a separate row.
    sorted.sort_by(|a, b| {
        b.height
            .partial_cmp(&a.height)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.y.partial_cmp(&b.y).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
    });

    // Cluster words into horizontal baseline rows
    let mut rows: Vec<Vec<OcrWordBox>> = Vec::new();
    for w in sorted {
        let w_mid = w.y + w.height * 0.5;
        let placed = rows
            .iter_mut()
            .filter_map(|row| {
                let row_top = row.iter().map(|r| r.y).fold(f32::MAX, f32::min);
                let row_bot = row.iter().map(|r| r.y + r.height).fold(f32::MIN, f32::max);
                let ref_h = row.iter().map(|r| r.height).fold(0.0f32, f32::max).max(10.0);
                let ref_mid = (row_top + row_bot) * 0.5;
                let dist = (w_mid - ref_mid).abs();
                let band_ok = w.y + w.height >= row_top - ref_h * 0.45
                    && w.y <= row_bot + ref_h * 0.45
                    && dist <= ref_h.max(w.height) * 0.85;
                band_ok.then_some((dist, row))
            })
            .min_by(|(da, _), (db, _)| da.partial_cmp(db).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(_, r)| r);
        if let Some(r) = placed {
            r.push(w);
        } else {
            rows.push(vec![w]);
        }
    }
    rows.sort_by(|a, b| {
        let ay = a.iter().map(|w| w.y).fold(f32::MAX, f32::min);
        let by = b.iter().map(|w| w.y).fold(f32::MAX, f32::min);
        ay.partial_cmp(&by).unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut out_lines = Vec::new();
    for mut row in rows {
        row.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
        let normal_h = row
            .iter()
            .map(|w| w.height)
            .fold(0.0f32, f32::max)
            .max(10.0);
        let baseline_mid = row
            .iter()
            .filter(|w| w.height >= normal_h * 0.78)
            .map(|w| w.y + w.height * 0.5)
            .next()
            .unwrap_or_else(|| row[0].y + row[0].height * 0.5);

        let mut line = String::new();
        for (idx, w) in row.iter().enumerate() {
            let txt = normalize_ocr_math_symbols(w.text.trim());
            if txt.is_empty() {
                continue;
            }
            let w_mid = w.y + w.height * 0.5;
            let is_small = w.height < normal_h * 0.74 && txt.len() <= 5;
            if is_small && idx > 0 && w_mid < baseline_mid - normal_h * 0.22 {
                line.push_str(&format!("^{}", txt));
            } else if is_small && idx > 0 && w_mid > baseline_mid + normal_h * 0.22 {
                line.push_str(&format!("_{}", txt));
            } else {
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(&txt);
            }
        }
        if !line.trim().is_empty() {
            out_lines.push(line.trim().to_string());
        }
    }

    out_lines.join("\n")
}

pub fn normalize_ocr_math_symbols(s: &str) -> String {
    s.replace('×', "*")
        .replace('÷', "/")
        .replace('−', "-")
        .replace('–', "-")
        .replace('²', "^2")
        .replace('³', "^3")
        .replace('√', "sqrt")
        .replace('π', "pi")
        .replace('°', " deg ")
}

/// Layer 1: Extract direct UIAutomation accessibility text from foreground app/browser/PDF
/// (never reading F.R.I.D.A.Y. itself).
pub fn extract_foreground_uia_text() -> Option<(String, String)> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == std::process::id() {
            return None;
        }

        let mut tbuf = [0u16; 256];
        let tlen = GetWindowTextW(fg, &mut tbuf);
        let title = if tlen > 0 {
            String::from_utf16_lossy(&tbuf[..tlen as usize])
        } else {
            String::new()
        };

        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let extracted = (|| -> Option<String> {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let root = uia.ElementFromHandle(fg).ok()?;

            if let Ok(pat_unk) = root.GetCurrentPattern(UIA_TextPatternId) {
                if let Ok(tp) = pat_unk.cast::<IUIAutomationTextPattern>() {
                    if let Ok(doc) = tp.DocumentRange() {
                        if let Ok(bstr) = doc.GetText(4000) {
                            let s = bstr.to_string();
                            if !s.trim().is_empty() {
                                return Some(s);
                            }
                        }
                    }
                }
            }

            let cond = uia.CreateTrueCondition().ok()?;
            let arr = root.FindAll(TreeScope_Descendants, &cond).ok()?;
            let len = arr.Length().unwrap_or(0).min(180);
            let mut seen = HashSet::new();
            let mut snippets = Vec::new();

            for i in 0..len {
                let Ok(el) = arr.GetElement(i) else { continue; };
                if let Ok(pat) = el.GetCurrentPattern(UIA_TextPatternId) {
                    if let Ok(tp) = pat.cast::<IUIAutomationTextPattern>() {
                        if let Ok(doc) = tp.DocumentRange() {
                            if let Ok(bstr) = doc.GetText(1500) {
                                let t = bstr.to_string();
                                let trim = t.trim().to_string();
                                if trim.len() >= 8 && seen.insert(trim.clone()) {
                                    snippets.push(trim);
                                }
                            }
                        }
                    }
                }
                if let Ok(pat) = el.GetCurrentPattern(UIA_ValuePatternId) {
                    if let Ok(vp) = pat.cast::<IUIAutomationValuePattern>() {
                        if let Ok(val) = vp.CurrentValue() {
                            let trim = val.to_string().trim().to_string();
                            if trim.len() >= 6 && !trim.starts_with("http") && seen.insert(trim.clone()) {
                                snippets.push(trim);
                            }
                        }
                    }
                }
                if let Ok(name) = el.CurrentName() {
                    let trim = name.to_string().trim().to_string();
                    if trim.len() >= 12 && seen.insert(trim.clone()) {
                        snippets.push(trim);
                    }
                }
                if snippets.iter().map(|s| s.len()).sum::<usize>() > 3500 {
                    break;
                }
            }

            (!snippets.is_empty()).then(|| snippets.join("\n"))
        })();
        CoUninitialize();
        Some((title, extracted.unwrap_or_default()))
    }
}

/// Multi-layer screen read: temporarily excludes F.R.I.D.A.Y. HUD, captures active window or
/// screen via DXGI + preprocessing + math layout reconstruction, merged with Layer 1 UIA text.
pub fn read_screen_multilayer(
    hud_hwnd_raw: isize,
    hud_state: Option<&crate::hud::HudState>,
    active_window_only: bool,
) -> Result<ScreenReadReport> {
    if let Some(st) = hud_state {
        crate::hud::set_capture_hide(hud_hwnd_raw, st, true);
    }

    let (title, uia_text) = extract_foreground_uia_text().unwrap_or_default();

    let rect = unsafe {
        let fg = GetForegroundWindow();
        let mut fg_pid = 0u32;
        if !fg.is_invalid() {
            GetWindowThreadProcessId(fg, Some(&mut fg_pid));
        }
        let mut r = RECT::default();
        if active_window_only
            && !fg.is_invalid()
            && fg_pid != std::process::id()
            && GetWindowRect(fg, &mut r).is_ok()
            && (r.right - r.left) >= 80
            && (r.bottom - r.top) >= 80
        {
            r
        } else {
            RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXSCREEN),
                bottom: GetSystemMetrics(SM_CYSCREEN),
            }
        }
    };

    let capture_res = capture_dxgi_region(rect);

    if let Some(st) = hud_state {
        crate::hud::set_capture_hide(hud_hwnd_raw, st, false);
    }

    let mut dark_inverted = false;
    let ocr_text = match capture_res {
        Ok((bgra, w, h)) => {
            let (prep, pw, ph, was_dark) = preprocess_bgra_for_ocr(&bgra, w, h);
            dark_inverted = was_dark;
            match ocr_words_with_bounds(&prep, pw, ph) {
                Ok(words) if !words.is_empty() => reconstruct_math_and_layout(&words),
                _ => ocr_bgra_buffer(&prep, pw, ph).unwrap_or_default(),
            }
        }
        Err(e) => {
            if uia_text.trim().is_empty() {
                return Err(e);
            }
            String::new()
        }
    };

    let mut seen = HashSet::new();
    let mut combined_lines = Vec::new();
    for line in ocr_text.lines().chain(uia_text.lines()) {
        let trimmed = line.trim();
        if trimmed.len() >= 2 && seen.insert(trimmed.to_string()) {
            combined_lines.push(trimmed.to_string());
        }
    }

    Ok(ScreenReadReport {
        window_title: title,
        uia_text,
        ocr_text,
        combined_text: combined_lines.join("\n"),
        dark_mode_inverted: dark_inverted,
    })
}

pub fn ocr_words_with_bounds(bgra: &[u8], width: u32, height: u32) -> Result<Vec<OcrWordBox>> {
    let ibuf =
        CryptographicBuffer::CreateFromByteArray(bgra).context("Failed to create WinRT IBuffer")?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &ibuf,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
        BitmapAlphaMode::Premultiplied,
    )?;

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .context("Offline Windows OCR language pack not installed")?;
    let result = engine.RecognizeAsync(&bitmap)?.get()?;
    let lines = result.Lines()?;
    let mut words_out = Vec::new();
    for i in 0..lines.Size().unwrap_or(0) {
        if let Ok(line) = lines.GetAt(i) {
            if let Ok(words) = line.Words() {
                for j in 0..words.Size().unwrap_or(0) {
                    if let Ok(w) = words.GetAt(j) {
                        let text = w.Text().map(|t| t.to_string()).unwrap_or_default();
                        if let Ok(r) = w.BoundingRect() {
                            words_out.push(OcrWordBox {
                                text,
                                x: r.X,
                                y: r.Y,
                                width: r.Width,
                                height: r.Height,
                            });
                        }
                    }
                }
            }
        }
    }
    Ok(words_out)
}

pub fn ocr_lines_with_bounds(bgra: &[u8], width: u32, height: u32) -> Result<Vec<OcrLineRect>> {
    let ibuf =
        CryptographicBuffer::CreateFromByteArray(bgra).context("Failed to create WinRT IBuffer")?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &ibuf,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
        BitmapAlphaMode::Premultiplied,
    )?;

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .context("Offline Windows OCR language pack not installed")?;
    let result = engine.RecognizeAsync(&bitmap)?.get()?;
    let lines = result.Lines()?;
    let mut out = Vec::new();

    for i in 0..lines.Size().unwrap_or(0) {
        if let Ok(line) = lines.GetAt(i) {
            let line_text = line.Text().map(|t| t.to_string()).unwrap_or_default();
            if line_text.trim().is_empty() {
                continue;
            }
            let mut min_x = f32::MAX;
            let mut min_y = f32::MAX;
            let mut max_x = f32::MIN;
            let mut max_y = f32::MIN;
            if let Ok(words) = line.Words() {
                for j in 0..words.Size().unwrap_or(0) {
                    if let Ok(w) = words.GetAt(j) {
                        if let Ok(r) = w.BoundingRect() {
                            min_x = min_x.min(r.X);
                            min_y = min_y.min(r.Y);
                            max_x = max_x.max(r.X + r.Width);
                            max_y = max_y.max(r.Y + r.Height);
                        }
                    }
                }
            }
            if min_x < max_x && min_y < max_y {
                out.push(OcrLineRect {
                    text: line_text,
                    x: min_x,
                    y: min_y,
                    width: max_x - min_x,
                    height: max_y - min_y,
                });
            }
        }
    }
    Ok(out)
}

pub fn read_clipboard_text() -> Result<String> {
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            bail!("Could not open clipboard");
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle.is_null() {
            CloseClipboard();
            return Ok(String::new());
        }
        let ptr = GlobalLock(handle) as *const u16;
        let text = if !ptr.is_null() {
            let mut len = 0usize;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
        } else {
            String::new()
        };
        GlobalUnlock(handle);
        CloseClipboard();
        Ok(text)
    }
}

pub fn write_clipboard_text(text: &str) -> Result<()> {
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = utf16.len() * std::mem::size_of::<u16>();

    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            bail!("Could not open clipboard for writing");
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if hmem.is_null() {
            CloseClipboard();
            bail!("GlobalAlloc failed for clipboard text");
        }
        let ptr = GlobalLock(hmem) as *mut u16;
        if !ptr.is_null() {
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
            GlobalUnlock(hmem);
            SetClipboardData(CF_UNICODETEXT, hmem);
        }
        CloseClipboard();
    }
    Ok(())
}

pub fn diagnose_offline_traceback(text: &str) -> Option<&'static str> {
    if text.contains("E0277") && text.contains("cannot be sent between threads safely") {
        Some("Rust E0277: Isolate !Send handle inside a dedicated actor thread communicating over std::sync::mpsc channels.")
    } else if text.contains("E0382") || text.contains("borrow of moved value") {
        Some("Rust E0382: Clone the Arc/Rc handle before moving into the closure, or borrow via &T.")
    } else if text.contains("E0597") || text.contains("does not live long enough") {
        Some("Rust E0597: Own the value (String/Vec/Arc) instead of returning a reference to a local stack variable.")
    } else if text.contains("LNK2019") || text.contains("unresolved external symbol") {
        Some("MSVC LNK2019: Link the required Windows import library (.lib) or enable the corresponding windows-sys feature flag.")
    } else if text.contains("ModuleNotFoundError") {
        Some("Python ModuleNotFoundError: Activate the project virtual environment or run `pip install <package>`.")
    } else if text.contains("0xc0000005") || text.contains("STATUS_ACCESS_VIOLATION") {
        Some("Win32 0xC0000005 Access Violation: Verify HWND/COM pointer is non-null before dereferencing.")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_preprocess_dark_mode_and_math_layout() {
        // Dark-mode 40x20 patch (background luma ~15, bright text pixel ~230) -> must invert
        let mut dark = vec![15u8; 40 * 20 * 4];
        for i in 0..(40 * 20) {
            dark[i * 4 + 3] = 255;
        }
        let text_px = (10 * 40 + 15) * 4;
        dark[text_px] = 235;
        dark[text_px + 1] = 235;
        dark[text_px + 2] = 235;

        let (out, nw, nh, inverted) = preprocess_bgra_for_ocr(&dark, 40, 20);
        assert!(inverted);
        assert_eq!((nw, nh), (80, 40)); // 2x bilinear upscale applied
        assert!(!out.is_empty());

        let words = vec![
            OcrWordBox { text: "E".into(), x: 10.0, y: 20.0, width: 12.0, height: 22.0 },
            OcrWordBox { text: "=".into(), x: 26.0, y: 20.0, width: 10.0, height: 22.0 },
            OcrWordBox { text: "m".into(), x: 40.0, y: 20.0, width: 14.0, height: 22.0 },
            OcrWordBox { text: "c".into(), x: 56.0, y: 20.0, width: 12.0, height: 22.0 },
            OcrWordBox { text: "2".into(), x: 69.0, y: 12.0, width: 8.0, height: 12.0 },
        ];
        let recon = reconstruct_math_and_layout(&words);
        assert!(recon.contains("c^2"), "Got: {}", recon);
    }
}
