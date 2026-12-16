use anyhow::{bail, Context, Result};
use windows::core::Interface;
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
    IWICBitmapFrameEncode, IWICBitmapSource, IWICImagingFactory, WICBitmapEncoderNoCache,
    WICBitmapInterpolationModeFant, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IStream, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET,
};

use crate::private_search;

#[derive(Debug, Clone)]
pub struct FetchedMediaImage {
    pub title: String,
    pub caption: String,
    pub source_name: String,
    pub source_url: String,
    pub png_bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Inspects raw image header bytes so SVGs, HTML error pages, and empty payloads are rejected immediately.
pub fn is_supported_raster_magic(bytes: &[u8]) -> bool {
    if bytes.len() < 16 {
        return false;
    }
    let is_png = bytes.starts_with(b"\x89PNG\r\n\x1a\n");
    let is_jpg = bytes.starts_with(&[0xFF, 0xD8, 0xFF]);
    let is_webp = bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP";
    let is_gif = bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a");
    let is_bmp = bytes.starts_with(b"BM");
    is_png || is_jpg || is_webp || is_gif || is_bmp
}

/// Decodes arbitrary PNG/JPEG/WEBP/BMP/GIF bytes in RAM via Windows WIC, enforces min width & sane aspect ratio,
/// downscales smoothly to `<= max_width` px, and re-encodes as clean normalized PNG bytes.
pub fn normalize_raster_to_png(
    raw_bytes: &[u8],
    min_width: u32,
    max_width: u32,
) -> Result<(Vec<u8>, u32, u32)> {
    if !is_supported_raster_magic(raw_bytes) {
        bail!("Unsupported or non-raster payload (rejected SVG/HTML)");
    }

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> Result<(Vec<u8>, u32, u32)> {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let wic_in = factory.CreateStream()?;
            // IWICStream::InitializeFromMemory takes mutable slice cleanly
            let mut copy = raw_bytes.to_vec();
            wic_in.InitializeFromMemory(&mut copy)?;
            let in_stream: IStream = wic_in.cast()?;

            let decoder = factory.CreateDecoderFromStream(
                &in_stream,
                std::ptr::null(),
                WICDecodeMetadataCacheOnDemand,
            )?;
            let frame = decoder.GetFrame(0)?;
            let mut w = 0u32;
            let mut h = 0u32;
            frame.GetSize(&mut w, &mut h)?;
            if w < min_width || h < 80 {
                bail!("Image too small ({}x{})", w, h);
            }
            let aspect = w as f32 / h as f32;
            if !(0.35..=3.2).contains(&aspect) {
                bail!("Rejected extreme banner aspect ratio {:.2}", aspect);
            }

            let (out_w, out_h, source): (u32, u32, IWICBitmapSource) = if w > max_width {
                let nh = ((h as f64) * (max_width as f64 / w as f64)).round().max(1.0) as u32;
                let scaler = factory.CreateBitmapScaler()?;
                scaler.Initialize(&frame, max_width, nh, WICBitmapInterpolationModeFant)?;
                (max_width, nh, scaler.cast()?)
            } else {
                (w, h, frame.cast()?)
            };

            let png = encode_wic_source_to_png(&factory, &source, out_w, out_h)?;
            Ok((png, out_w, out_h))
        })();
        CoUninitialize();
        res
    }
}

/// Encodes raw 32-bit BGRA pixels into crisp PNG bytes via Windows WIC in volatile RAM.
pub fn encode_bgra_to_png(bgra: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    if width == 0 || height == 0 || bgra.len() < (width as usize) * (height as usize) * 4 {
        bail!("Invalid BGRA pixel buffer");
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> Result<Vec<u8>> {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let bmp = factory.CreateBitmapFromMemory(
                width,
                height,
                &GUID_WICPixelFormat32bppBGRA,
                width * 4,
                bgra,
            )?;
            let src: IWICBitmapSource = bmp.cast()?;
            encode_wic_source_to_png(&factory, &src, width, height)
        })();
        CoUninitialize();
        res
    }
}

unsafe fn encode_wic_source_to_png(
    factory: &IWICImagingFactory,
    source: &IWICBitmapSource,
    width: u32,
    height: u32,
) -> Result<Vec<u8>> {
    let out_stream: IStream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
    let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
    encoder.Initialize(&out_stream, WICBitmapEncoderNoCache)?;

    let mut frame_opt: Option<IWICBitmapFrameEncode> = None;
    encoder.CreateNewFrame(&mut frame_opt, std::ptr::null_mut())?;
    let frame = frame_opt.context("WIC CreateNewFrame returned None")?;
    frame.Initialize(None)?;
    frame.SetSize(width, height)?;
    let mut pf = GUID_WICPixelFormat32bppBGRA;
    frame.SetPixelFormat(&mut pf)?;
    frame.WriteSource(source, std::ptr::null())?;
    frame.Commit()?;
    encoder.Commit()?;

    let mut st = STATSTG::default();
    out_stream.Stat(&mut st, STATFLAG_NONAME)?;
    let total = st.cbSize.min(12 * 1024 * 1024) as usize;
    out_stream.Seek(0, STREAM_SEEK_SET, None)?;
    let mut bytes = vec![0u8; total];
    let mut read = 0u32;
    let _ = out_stream.Read(bytes.as_mut_ptr() as *mut core::ffi::c_void, total as u32, Some(&mut read));
    bytes.truncate(read as usize);
    Ok(bytes)
}

/// Fetches high-resolution web images strictly in volatile RAM from Wikimedia Commons and Openverse APIs.
pub fn fetch_topic_images(query: &str, max_count: usize) -> Vec<FetchedMediaImage> {
    let clean_q = clean_image_query(query);
    if clean_q.is_empty() || max_count == 0 {
        return Vec::new();
    }

    let mut candidates: Vec<(String, String, &'static str)> = Vec::new();

    // 1. Wikimedia Commons API (clean scientific, mathematical, historical, anatomical diagrams)
    let wm_url = format!(
        "https://commons.wikimedia.org/w/api.php?action=query&generator=search&gsrnamespace=6&gsrsearch={}&gsrlimit=8&prop=imageinfo&iiprop=url|mime|size&iiurlwidth=1200&format=json",
        private_search::url_encode_pub(&clean_q)
    );
    if let Ok(raw) = private_search::fetch_url_bytes_ephemeral(&wm_url, 512 * 1024) {
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&raw) {
            if let Some(pages) = v.get("query").and_then(|q| q.get("pages")).and_then(|p| p.as_object()) {
                for (_, page) in pages {
                    let raw_title = page.get("title").and_then(|t| t.as_str()).unwrap_or("Diagram");
                    let clean_title = raw_title
                        .trim_start_matches("File:")
                        .split('.')
                        .next()
                        .unwrap_or("Diagram")
                        .replace('_', " ");
                    if let Some(ii) = page.get("imageinfo").and_then(|a| a.get(0)) {
                        let mime = ii.get("mime").and_then(|m| m.as_str()).unwrap_or("");
                        let orig_w = ii.get("width").and_then(|x| x.as_u64()).unwrap_or(0);
                        let img_url = ii
                            .get("thumburl")
                            .or_else(|| ii.get("url"))
                            .and_then(|u| u.as_str())
                            .unwrap_or("");
                        if !img_url.is_empty()
                            && orig_w >= 500
                            && (mime == "image/png" || mime == "image/jpeg" || mime == "image/webp")
                            && !img_url.to_lowercase().ends_with(".svg")
                        {
                            candidates.push((clean_title, img_url.to_string(), "Wikimedia Commons"));
                        }
                    }
                }
            }
        }
    }

    // 2. Openverse API fallback if more visuals are needed
    if candidates.len() < max_count + 2 {
        let ov_url = format!(
            "https://api.openverse.org/v1/images/?q={}&page_size=6",
            private_search::url_encode_pub(&clean_q)
        );
        if let Ok(raw) = private_search::fetch_url_bytes_ephemeral(&ov_url, 512 * 1024) {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&raw) {
                if let Some(results) = v.get("results").and_then(|r| r.as_array()) {
                    for r in results {
                        let w = r.get("width").and_then(|x| x.as_u64()).unwrap_or(0);
                        let url = r.get("url").and_then(|x| x.as_str()).unwrap_or("");
                        let title = r.get("title").and_then(|x| x.as_str()).unwrap_or(&clean_q);
                        let low = url.to_lowercase();
                        if w >= 500 && !url.is_empty() && !low.ends_with(".svg") {
                            candidates.push((title.to_string(), url.to_string(), "Openverse"));
                        }
                    }
                }
            }
        }
    }

    let mut out = Vec::new();
    for (title, url, src_name) in candidates {
        if out.len() >= max_count {
            break;
        }
        let Ok(raw_img) = private_search::fetch_url_bytes_ephemeral(&url, 4 * 1024 * 1024) else {
            continue;
        };
        if let Ok((png_bytes, width, height)) = normalize_raster_to_png(&raw_img, 500, 1200) {
            let clean_cap = format!("{} — Source: {}", title.chars().take(72).collect::<String>(), src_name);
            out.push(FetchedMediaImage {
                title,
                caption: clean_cap,
                source_name: src_name.into(),
                source_url: url,
                png_bytes,
                width,
                height,
            });
        }
    }

    out
}

fn clean_image_query(raw: &str) -> String {
    raw.to_lowercase()
        .replace("the values of log", "logarithm curve graph mathematics")
        .replace("values of log", "logarithm curve graph mathematics")
        .replace("--academic", "")
        .replace("--formal", "")
        .replace("--casual", "")
        .trim()
        .to_string()
}

// ---------------- Pure-Rust Programmatic Quantitative Chart Plotter ----------------

/// Generates a crisp 880x500 mathematical plot comparing y = log10(x) and y = ln(x)
/// with marked key coordinate points (x = 1, 2, 3, 5, 10) for quantitative docs/decks.
pub fn generate_logarithm_chart_png() -> Result<FetchedMediaImage> {
    let mut series_log10 = Vec::new();
    let mut series_ln = Vec::new();
    for step in 2..=100 {
        let x = step as f64 * 0.1;
        series_log10.push((x, x.log10()));
        series_ln.push((x, x.ln()));
    }
    let png = render_dual_curve_png(
        "LOGARITHMIC FUNCTIONS: Y = LN(X) AND Y = LOG10(X)",
        "X (0.2 TO 10.0)",
        "Y (-1.6 TO 2.3)",
        &series_log10,
        "LOG10(X)",
        &series_ln,
        "LN(X)",
        &[(1.0, 0.0), (2.0, 2.0f64.log10()), (3.0, 3.0f64.log10()), (5.0, 5.0f64.log10()), (10.0, 1.0)],
    )?;
    Ok(FetchedMediaImage {
        title: "Logarithm Curves Plot".into(),
        caption: "Figure 1: Plot of y = log10(x) [Blue] and y = ln(x) [Teal] across x = 0.2 to 10.0 — Generated locally by F.R.I.D.A.Y.".into(),
        source_name: "F.R.I.D.A.Y. Algorithmic Plotter".into(),
        source_url: String::new(),
        png_bytes: png,
        width: 880,
        height: 500,
    })
}

/// Generates a crisp horizontal bar chart PNG for tabular numeric comparisons.
#[allow(dead_code)]
pub fn generate_bar_chart_png(title: &str, items: &[(String, f64)]) -> Result<FetchedMediaImage> {
    let w = 880u32;
    let h = 480u32;
    let mut c = Canvas::new(w, h, [252, 250, 248, 255]); // clean off-white BGRA
    c.draw_rect_outline(8, 8, w as i32 - 8, h as i32 - 8, [226, 232, 240, 255]);
    c.draw_text(28, 22, &title.to_ascii_uppercase(), 2, [15, 41, 66, 255]);

    let max_val = items
        .iter()
        .map(|(_, v)| v.abs())
        .fold(0.0f64, f64::max)
        .max(1e-6);

    let count = items.len().clamp(1, 10);
    let top_y = 74i32;
    let bar_space = ((h as i32 - 110) / count as i32).max(26);
    let bar_h = (bar_space - 10).clamp(12, 30);

    for (idx, (label, val)) in items.iter().take(10).enumerate() {
        let y = top_y + (idx as i32) * bar_space;
        let short_lbl: String = label.to_ascii_uppercase().chars().take(18).collect();
        c.draw_text(28, y + (bar_h - 14).max(0) / 2, &short_lbl, 2, [30, 41, 59, 255]);

        let bar_x0 = 260i32;
        let bar_max_w = 510i32;
        let frac = (val.abs() / max_val).clamp(0.03, 1.0);
        let bw = (bar_max_w as f64 * frac).round() as i32;
        c.fill_rect(bar_x0, y, bar_x0 + bw, y + bar_h, [146, 76, 15, 255]); // navy/blue BGRA
        c.draw_text(
            bar_x0 + bw + 10,
            y + (bar_h - 14).max(0) / 2,
            &format!("{:.3}", val),
            2,
            [15, 41, 66, 255],
        );
    }

    let png = encode_bgra_to_png(&c.buf, w, h)?;
    Ok(FetchedMediaImage {
        title: title.to_string(),
        caption: format!("Figure: {} — Computed locally by F.R.I.D.A.Y.", title),
        source_name: "F.R.I.D.A.Y. Algorithmic Plotter".into(),
        source_url: String::new(),
        png_bytes: png,
        width: w,
        height: h,
    })
}

#[allow(clippy::too_many_arguments)]
fn render_dual_curve_png(
    title: &str,
    x_label: &str,
    y_label: &str,
    s1: &[(f64, f64)],
    s1_name: &str,
    s2: &[(f64, f64)],
    s2_name: &str,
    markers: &[(f64, f64)],
) -> Result<Vec<u8>> {
    let w = 880u32;
    let h = 500u32;
    let mut c = Canvas::new(w, h, [252, 251, 250, 255]);
    c.draw_rect_outline(6, 6, w as i32 - 6, h as i32 - 6, [226, 232, 240, 255]);
    c.draw_text(30, 18, title, 2, [15, 41, 66, 255]);

    let px0 = 86.0f64;
    let py0 = 64.0f64;
    let px1 = 832.0f64;
    let py1 = 428.0f64;

    let min_x = 0.0f64;
    let max_x = 10.2f64;
    let min_y = -1.8f64;
    let max_y = 2.5f64;

    let map_x = |x: f64| -> i32 { (px0 + ((x - min_x) / (max_x - min_x)) * (px1 - px0)).round() as i32 };
    let map_y = |y: f64| -> i32 { (py1 - ((y - min_y) / (max_y - min_y)) * (py1 - py0)).round() as i32 };

    // Light grid
    for gx in 1..=10 {
        let sx = map_x(gx as f64);
        c.draw_line(sx, py0 as i32, sx, py1 as i32, 1, [238, 242, 246, 255]);
        c.draw_text(sx - 6, py1 as i32 + 10, &gx.to_string(), 2, [100, 116, 139, 255]);
    }
    for gy in [-1, 0, 1, 2] {
        let sy = map_y(gy as f64);
        c.draw_line(px0 as i32, sy, px1 as i32, sy, 1, [238, 242, 246, 255]);
        c.draw_text(44, sy - 6, &gy.to_string(), 2, [100, 116, 139, 255]);
    }

    // Zero axes
    let y0_px = map_y(0.0);
    c.draw_line(px0 as i32, y0_px, px1 as i32, y0_px, 2, [71, 85, 105, 255]);
    c.draw_line(px0 as i32, py0 as i32, px0 as i32, py1 as i32, 2, [71, 85, 105, 255]);

    // Series 2 (ln x) in Teal BGRA [144, 148, 13]
    for win in s2.windows(2) {
        c.draw_line(map_x(win[0].0), map_y(win[0].1), map_x(win[1].0), map_y(win[1].1), 3, [144, 148, 13, 255]);
    }
    // Series 1 (log10 x) in Deep Blue BGRA [180, 90, 15]
    for win in s1.windows(2) {
        c.draw_line(map_x(win[0].0), map_y(win[0].1), map_x(win[1].0), map_y(win[1].1), 3, [180, 90, 15, 255]);
    }
    // Key points
    for &(mx, my) in markers {
        let sx = map_x(mx);
        let sy = map_y(my);
        c.fill_circle(sx, sy, 5, [38, 38, 220, 255]);
    }

    // Legend & axis labels
    c.fill_rect(610, 76, 636, 86, [180, 90, 15, 255]);
    c.draw_text(644, 74, s1_name, 2, [15, 41, 66, 255]);
    c.fill_rect(610, 102, 636, 112, [144, 148, 13, 255]);
    c.draw_text(644, 100, s2_name, 2, [13, 94, 94, 255]);

    c.draw_text(350, 464, x_label, 2, [51, 65, 85, 255]);
    c.draw_text(22, 42, y_label, 2, [51, 65, 85, 255]);

    encode_bgra_to_png(&c.buf, w, h)
}

struct Canvas {
    w: u32,
    h: u32,
    buf: Vec<u8>,
}

impl Canvas {
    fn new(w: u32, h: u32, bg_bgra: [u8; 4]) -> Self {
        let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
        for px in buf.chunks_exact_mut(4) {
            px.copy_from_slice(&bg_bgra);
        }
        Self { w, h, buf }
    }

    fn set_px(&mut self, x: i32, y: i32, c: [u8; 4]) {
        if x >= 0 && y >= 0 && (x as u32) < self.w && (y as u32) < self.h {
            let idx = ((y as u32 * self.w + x as u32) * 4) as usize;
            self.buf[idx..idx + 4].copy_from_slice(&c);
        }
    }

    fn fill_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: [u8; 4]) {
        for y in y0.min(y1)..=y0.max(y1) {
            for x in x0.min(x1)..=x0.max(x1) {
                self.set_px(x, y, c);
            }
        }
    }

    fn draw_rect_outline(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: [u8; 4]) {
        for x in x0..=x1 {
            self.set_px(x, y0, c);
            self.set_px(x, y1, c);
        }
        for y in y0..=y1 {
            self.set_px(x0, y, c);
            self.set_px(x1, y, c);
        }
    }

    fn fill_circle(&mut self, cx: i32, cy: i32, r: i32, c: [u8; 4]) {
        for dy in -r..=r {
            for dx in -r..=r {
                if dx * dx + dy * dy <= r * r {
                    self.set_px(cx + dx, cy + dy, c);
                }
            }
        }
    }

    fn draw_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, thickness: i32, c: [u8; 4]) {
        let steps = ((x1 - x0).abs()).max((y1 - y0).abs()).max(1);
        let r = (thickness - 1) / 2;
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let x = (x0 as f32 + (x1 - x0) as f32 * t).round() as i32;
            let y = (y0 as f32 + (y1 - y0) as f32 * t).round() as i32;
            if r <= 0 {
                self.set_px(x, y, c);
            } else {
                self.fill_circle(x, y, r, c);
            }
        }
    }

    fn draw_text(&mut self, mut x: i32, y: i32, text: &str, scale: i32, c: [u8; 4]) {
        for ch in text.chars() {
            let rows = glyph_5x7(ch.to_ascii_uppercase());
            for (ry, row) in rows.iter().enumerate() {
                for rx in 0..5 {
                    if (row >> (4 - rx)) & 1 == 1 {
                        self.fill_rect(
                            x + rx * scale,
                            y + ry as i32 * scale,
                            x + rx * scale + scale - 1,
                            y + ry as i32 * scale + scale - 1,
                            c,
                        );
                    }
                }
            }
            x += 6 * scale;
        }
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        ':' => [0b00000, 0b01100, 0b01100, 0b00000, 0b01100, 0b01100, 0b00000],
        '=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        ',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00110, 0b00100, 0b01000],
        '/' => [0b00001, 0b00010, 0b00100, 0b00100, 0b01000, 0b10000, 0b00000],
        _ => [0, 0, 0, 0, 0, 0, 0],
    }
}

pub fn encode_png_from_bgra(bgra: &[u8], w: u32, h: u32) -> Result<Vec<u8>> {
    encode_bgra_to_png(bgra, w, h)
}

fn hex_to_bgra(hex: &str, fallback: [u8; 4]) -> [u8; 4] {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&clean[0..2], 16),
            u8::from_str_radix(&clean[2..4], 16),
            u8::from_str_radix(&clean[4..6], 16),
        ) {
            return [b, g, r, 255];
        }
    }
    fallback
}

/// Pure-Rust crisp geometric radial backdrop PNG (used when web hero image is unavailable/offline
/// so `svg-mask-morph` silhouettes always reveal rich contrast layers cleanly).
pub fn generate_hero_backdrop_png(
    title: &str,
    hero_hex: &str,
    accent_hex: &str,
    alt_accent_hex: &str,
) -> Result<FetchedMediaImage> {
    let w = 1280u32;
    let h = 720u32;
    let bg = hex_to_bgra(hero_hex, [15, 23, 42, 255]);
    let acc1 = hex_to_bgra(accent_hex, [238, 211, 34, 255]);
    let acc2 = hex_to_bgra(alt_accent_hex, [11, 158, 245, 255]);

    let mut data = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        let ny = y as f64 / h as f64;
        for x in 0..w {
            let nx = x as f64 / w as f64;
            let dx = nx - 0.5;
            let dy = ny - 0.48;
            let dist = (dx * dx + dy * dy).sqrt();
            let glow = (1.0 - (dist * 1.45).min(1.0)).powf(1.8);
            let wave = (((nx * 14.0).sin() * (ny * 9.0).cos()) * 0.5 + 0.5).powf(2.0) * 0.35;
            let sweep = ((nx * 0.65 + (1.0 - ny) * 0.35) * glow).clamp(0.0, 1.0);

            let idx = ((y * w + x) * 4) as usize;
            for ch in 0..3 {
                let base = bg[ch] as f64;
                let tint = acc1[ch] as f64 * sweep + acc2[ch] as f64 * (wave * glow);
                data[idx + ch] = (base * (1.0 - 0.45 * sweep) + tint * 0.88).clamp(0.0, 255.0) as u8;
            }
            data[idx + 3] = 255;
        }
    }

    let png = encode_bgra_to_png(&data, w, h)?;
    Ok(FetchedMediaImage {
        title: format!("{} Visual Backdrop", title),
        caption: format!("Algorithmic Theme Backdrop — {}", title),
        source_name: "F.R.I.D.A.Y. Generative Theme Engine".into(),
        source_url: String::new(),
        png_bytes: png,
        width: w,
        height: h,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_magic_bytes_and_local_log_chart_png() {
        assert!(is_supported_raster_magic(b"\x89PNG\r\n\x1a\n12345678"));
        assert!(!is_supported_raster_magic(b"<svg xmlns='http://www.w3.org/2000/svg'></svg>"));
        assert!(!is_supported_raster_magic(b"<html><body>404</body></html>"));

        let chart = generate_logarithm_chart_png().unwrap();
        assert_eq!(chart.width, 880);
        assert_eq!(chart.height, 500);
        assert!(is_supported_raster_magic(&chart.png_bytes));
        assert!(chart.png_bytes.len() > 2500);
    }
}
