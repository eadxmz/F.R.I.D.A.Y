use anyhow::{bail, Context, Result};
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
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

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
