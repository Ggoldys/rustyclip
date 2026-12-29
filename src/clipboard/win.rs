use std::sync::Mutex;
use std::thread::sleep;
use std::time::Duration;

use image::codecs::png::PngEncoder;
use image::{ImageEncoder, Rgba, RgbaImage};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

use crate::config::Config;
use crate::history::{ClipItem, ClipKind, Captured};
use crate::i18n::Lang;

const OPEN_RETRIES: u32 = 15;
// Serializes clipboard open/close sections within this process. Windows
// clipboard state is shared process-wide, so a capture read and a paste write
// must not overlap on two threads of the same process.
static CLIPBOARD_IO_LOCK: Mutex<()> = Mutex::new(());
const THUMB_MAX_W: u32 = 320;
const THUMB_MAX_H: u32 = 240;
const MAX_IMAGE_PIXELS: u64 = 40_000_000;
pub const MAX_IMAGE_FILE_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_RAW_CAPTURE_BYTES: usize = 128 * 1024 * 1024;

/// Reads PNG dimensions from the IHDR chunk without decoding pixels.
fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if bytes.len() < 24 || bytes[..8] != SIGNATURE {
        return None;
    }
    if bytes[8..16] != [0, 0, 0, 13, b'I', b'H', b'D', b'R'] {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((width, height))
}

#[cfg(test)]
fn open_clipboard_retry(hwnd: Option<HWND>) -> bool {
    for _ in 0..OPEN_RETRIES {
        if unsafe { OpenClipboard(hwnd) }.is_ok() {
            return true;
        }
        sleep(Duration::from_millis(8));
    }
    false
}

fn open_clipboard_with_lock(
    hwnd: Option<HWND>,
) -> Option<std::sync::MutexGuard<'static, ()>> {
    for attempt in 0..OPEN_RETRIES {
        let guard = CLIPBOARD_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if unsafe { OpenClipboard(hwnd) }.is_ok() {
            return Some(guard);
        }
        drop(guard);
        if attempt + 1 < OPEN_RETRIES {
            sleep(Duration::from_millis(8));
        }
    }
    None
}

pub fn clipboard_sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

fn is_format_available(fmt: u32) -> bool {
    unsafe { IsClipboardFormatAvailable(fmt).is_ok() }
}

fn register_format(name: PCWSTR) -> u32 {
    unsafe { RegisterClipboardFormatW(name) }
}

#[derive(Debug)]
pub enum RawCapture {
    Text(String),
    Files(Vec<String>),
    Image(Vec<Vec<u8>>),
}

pub fn raw_capture_bytes(raw: &RawCapture) -> usize {
    match raw {
        RawCapture::Text(text) => text.len(),
        RawCapture::Files(files) => files
            .iter()
            .fold(0usize, |total, path| total.saturating_add(path.len())),
        RawCapture::Image(candidates) => candidates
            .iter()
            .fold(0usize, |total, bytes| total.saturating_add(bytes.len())),
    }
}

#[derive(Debug)]
pub enum ClipboardRead {
    Captured { raw: RawCapture, seq: u32 },
    Nothing { seq: u32 },
    Unchanged,
    Changed,
    Busy,
}

/// One non-blocking attempt to snapshot the clipboard. The sequence number is
/// read immediately after opening the clipboard and checked again after the
/// read so a snapshot is never bound to the wrong clipboard generation.
pub fn try_read_clipboard_raw(cfg: &Config, skip_seq: Option<u32>) -> ClipboardRead {
    let _io_guard = CLIPBOARD_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        if OpenClipboard(None).is_err() {
            return ClipboardRead::Busy;
        }
        let seq_before = GetClipboardSequenceNumber();
        if skip_seq == Some(seq_before) {
            let _ = CloseClipboard();
            return ClipboardRead::Unchanged;
        }
        let result = read_clipboard_raw_locked(cfg);
        let seq_after = GetClipboardSequenceNumber();
        let _ = CloseClipboard();
        if seq_before != seq_after {
            return ClipboardRead::Changed;
        }
        match result {
            Some(raw) => ClipboardRead::Captured {
                raw,
                seq: seq_after,
            },
            None => ClipboardRead::Nothing { seq: seq_after },
        }
    }
}

#[cfg(test)]
pub fn read_clipboard(cfg: &Config) -> Option<Captured> {
    let raw = read_clipboard_raw(cfg)?;
    finish_capture(raw, cfg)
}

#[cfg(test)]
pub fn read_clipboard_raw(cfg: &Config) -> Option<RawCapture> {
    if !open_clipboard_retry(None) {
        return None;
    }
    let result = unsafe { read_clipboard_raw_locked(cfg) };
    let _ = unsafe { CloseClipboard() };
    result
}

pub fn finish_capture(raw: RawCapture, cfg: &Config) -> Option<Captured> {
    let max_image_bytes = cfg.max_image_mb.saturating_mul(1024 * 1024).max(1024 * 1024);
    match raw {
        RawCapture::Text(text) => {
            if text.is_empty() {
                None
            } else {
                Some(Captured {
                    kind: ClipKind::Text,
                    text: Some(text),
                    png: None,
                    thumb_png: None,
                    files: Vec::new(),
                })
            }
        }
        RawCapture::Files(files) => {
            if files.is_empty() {
                None
            } else {
                Some(Captured {
                    kind: ClipKind::Files,
                    text: None,
                    png: None,
                    thumb_png: None,
                    files,
                })
            }
        }
        RawCapture::Image(candidates) => {
            for bytes in candidates {
                if let Some(rgba) = decode_dib(&bytes) {
                    if let Some((png, thumb)) = encode_pngs(&rgba, max_image_bytes) {
                        return Some(Captured {
                            kind: ClipKind::Image,
                            text: None,
                            png: Some(png),
                            thumb_png: Some(thumb),
                            files: Vec::new(),
                        });
                    }
                }
            }
            None
        }
    }
}

unsafe fn read_clipboard_raw_locked(cfg: &Config) -> Option<RawCapture> {
    let exclude_fmt = register_format(windows::core::w!("ExcludeClipboardContentFromMonitorProcessing"));
    if exclude_fmt != 0 && is_format_available(exclude_fmt) {
        return None;
    }
    let history_fmt = register_format(windows::core::w!("CanIncludeInClipboardHistory"));
    if history_fmt != 0 && is_format_available(history_fmt) {
        if let Ok(handle) = GetClipboardData(history_fmt) {
            let hglobal = HGLOBAL(handle.0);
            let ptr = GlobalLock(hglobal) as *const u32;
            if !ptr.is_null() {
                let value = std::ptr::read_unaligned(ptr);
                let _ = GlobalUnlock(hglobal);
                if value == 0 {
                    return None;
                }
            }
        }
    }

    let max_image_bytes = cfg
        .max_image_mb
        .saturating_mul(1024 * 1024)
        .clamp(1024 * 1024, MAX_RAW_CAPTURE_BYTES);

    if is_format_available(CF_HDROP.0 as u32) {
        if let Ok(handle) = GetClipboardData(CF_HDROP.0 as u32) {
            let hdrop = HDROP(handle.0);
            let count = DragQueryFileW(hdrop, u32::MAX, None);
            if count > 0 {
                let mut files = Vec::new();
                let mut total_bytes = 0usize;
                for i in 0..count.min(cfg.max_files as u32) {
                    let len = DragQueryFileW(hdrop, i, None) as usize;
                    if len == 0 {
                        continue;
                    }
                    let mut buf = vec![0u16; len + 1];
                    let n = DragQueryFileW(hdrop, i, Some(&mut buf));
                    if n > 0 {
                        let path = String::from_utf16_lossy(&buf[..n as usize]);
                        total_bytes = total_bytes.saturating_add(path.len());
                        if total_bytes > MAX_RAW_CAPTURE_BYTES {
                            return None;
                        }
                        files.push(path);
                    }
                }
                if !files.is_empty() {
                    return Some(RawCapture::Files(files));
                }
            }
        }
    }

    // Copy a single structurally valid DIB. The V5 format is preferred, with
    // CF_DIB as fallback only when V5 is missing or corrupt.
    for image_format in [CF_DIBV5.0 as u32, CF_DIB.0 as u32] {
        if !is_format_available(image_format) {
            continue;
        }
        let Ok(handle) = GetClipboardData(image_format) else {
            continue;
        };
        let hglobal = HGLOBAL(handle.0);
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            continue;
        }
        let size = GlobalSize(hglobal);
        let selected = if size > 0 && size <= max_image_bytes {
            let bytes = std::slice::from_raw_parts(ptr as *const u8, size);
            if dib_layout(bytes).is_some() {
                Some(bytes.to_vec())
            } else {
                None
            }
        } else {
            None
        };
        let _ = GlobalUnlock(hglobal);
        if let Some(bytes) = selected {
            return Some(RawCapture::Image(vec![bytes]));
        }
    }

    if is_format_available(CF_UNICODETEXT.0 as u32) {
        if let Ok(handle) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
            let hglobal = HGLOBAL(handle.0);
            let ptr = GlobalLock(hglobal) as *const u16;
            if !ptr.is_null() {
                let total_units = (GlobalSize(hglobal) / 2) as usize;
                let max_text_bytes = cfg
                    .max_text_kb
                    .saturating_mul(1024)
                    .min(MAX_RAW_CAPTURE_BYTES);
                // Limit the scan: a huge clipboard text must not be converted at all.
                let hard_cap = max_text_bytes.saturating_add(1);
                let scan_limit = total_units.min(hard_cap);
                let mut len = 0usize;
                while len < scan_limit {
                    if std::ptr::read_unaligned(ptr.add(len)) == 0 {
                        break;
                    }
                    len += 1;
                }
                let text = if len > 0 && len < scan_limit {
                    Some(String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len)))
                } else {
                    None
                };
                let _ = GlobalUnlock(hglobal);
                if let Some(text) = text {
                    if text.len() <= max_text_bytes {
                        return Some(RawCapture::Text(text));
                    }
                }
            }
        }
    }

    None
}

fn encode_pngs(rgba: &RgbaImage, max_png_bytes: usize) -> Option<(Vec<u8>, Vec<u8>)> {
    let png = encode_png(rgba)?;
    if png.len() > max_png_bytes {
        return None;
    }
    let thumb_img = if rgba.width() <= THUMB_MAX_W && rgba.height() <= THUMB_MAX_H {
        rgba.clone()
    } else {
        image::imageops::thumbnail(rgba, THUMB_MAX_W, THUMB_MAX_H)
    };
    let thumb = encode_png(&thumb_img)?;
    Some((png, thumb))
}

fn encode_png(img: &RgbaImage) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    let encoder = PngEncoder::new(&mut buf);
    encoder
        .write_image(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(buf)
}

fn read_u16(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_i32(b: &[u8], off: usize) -> Option<i32> {
    read_u32(b, off).map(|v| v as i32)
}

fn extract_channel(px: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = (mask >> shift).count_ones();
    let max = if bits >= 32 { u32::MAX } else { (1u32 << bits) - 1 };
    let value = (px & mask) >> shift;
    if bits == 8 {
        value as u8
    } else {
        ((value as u64 * 255 + (max as u64) / 2) / max as u64) as u8
    }
}

struct DibLayout {
    width: usize,
    height: usize,
    top_down: bool,
    bpp: u16,
    compression: u32,
    rmask: u32,
    gmask: u32,
    bmask: u32,
    amask: u32,
    data_offset: usize,
    stride: usize,
}

fn dib_layout(bytes: &[u8]) -> Option<DibLayout> {
    const BI_RGB: u32 = 0;
    const BI_BITFIELDS: u32 = 3;

    let header_size = read_u32(bytes, 0)? as usize;
    if header_size < 40 || bytes.len() < header_size {
        return None;
    }
    let width = read_i32(bytes, 4)?;
    let height_raw = read_i32(bytes, 8)?;
    if width <= 0 || height_raw == 0 || width > 20_000 || height_raw.unsigned_abs() > 20_000 {
        return None;
    }
    let top_down = height_raw < 0;
    let height = height_raw.unsigned_abs();
    if (width as u64).saturating_mul(height as u64) > MAX_IMAGE_PIXELS {
        return None;
    }
    let bpp = read_u16(bytes, 14)?;
    let compression = read_u32(bytes, 16)?;
    match (bpp, compression) {
        (32, c) if c == BI_RGB || c == BI_BITFIELDS => {}
        (24, BI_RGB) => {}
        (16, BI_BITFIELDS) => {}
        _ => return None,
    }

    let mut rmask = 0u32;
    let mut gmask = 0u32;
    let mut bmask = 0u32;
    let mut amask = 0u32;
    let mut data_offset = header_size;

    if header_size >= 52 {
        rmask = read_u32(bytes, 40)?;
        gmask = read_u32(bytes, 44)?;
        bmask = read_u32(bytes, 48)?;
        // BITMAPV2HEADER (52 bytes) has RGB masks only; the alpha mask
        // (BITMAPV3HEADER, 56+ bytes) must not be read past a 52-byte header.
        if header_size >= 56 {
            amask = read_u32(bytes, 52).unwrap_or(0);
        }
    } else if header_size == 40 && compression == BI_BITFIELDS {
        rmask = read_u32(bytes, 40)?;
        gmask = read_u32(bytes, 44)?;
        bmask = read_u32(bytes, 48)?;
        data_offset = 52;
    }

    let width = width as usize;
    let height = height as usize;
    let stride = (width * bpp as usize).div_ceil(32) * 4;
    let data = bytes.get(data_offset..)?;
    if data.len() < stride.checked_mul(height)? {
        return None;
    }
    Some(DibLayout {
        width,
        height,
        top_down,
        bpp,
        compression,
        rmask,
        gmask,
        bmask,
        amask,
        data_offset,
        stride,
    })
}

pub fn decode_dib(bytes: &[u8]) -> Option<RgbaImage> {
    const BI_RGB: u32 = 0;
    const BI_BITFIELDS: u32 = 3;
    let layout = dib_layout(bytes)?;
    let data = &bytes[layout.data_offset..];
    let mut img = RgbaImage::new(layout.width as u32, layout.height as u32);
    for y in 0..layout.height {
        let src_row = if layout.top_down {
            y
        } else {
            layout.height - 1 - y
        };
        let row = &data[src_row * layout.stride..src_row * layout.stride + layout.stride];
        for x in 0..layout.width {
            let (r, g, b, a) = match (layout.bpp, layout.compression) {
                (32, c) if c == BI_RGB || c == BI_BITFIELDS => {
                    let px = read_u32(row, x * 4)?;
                    let use_masks = c == BI_BITFIELDS
                        || (layout.rmask | layout.gmask | layout.bmask) != 0;
                    let (r, g, b) = if use_masks {
                        (
                            extract_channel(px, layout.rmask),
                            extract_channel(px, layout.gmask),
                            extract_channel(px, layout.bmask),
                        )
                    } else {
                        (((px >> 16) & 0xFF) as u8, ((px >> 8) & 0xFF) as u8, (px & 0xFF) as u8)
                    };
                    let a = if layout.amask != 0 {
                        extract_channel(px, layout.amask)
                    } else {
                        255
                    };
                    (r, g, b, a)
                }
                (24, c) if c == BI_RGB => {
                    let off = x * 3;
                    (row[off + 2], row[off + 1], row[off], 255)
                }
                (16, c) if c == BI_BITFIELDS => {
                    let px = read_u16(row, x * 2)? as u32;
                    let a = if layout.amask != 0 {
                        extract_channel(px, layout.amask)
                    } else {
                        255
                    };
                    (
                        extract_channel(px, layout.rmask),
                        extract_channel(px, layout.gmask),
                        extract_channel(px, layout.bmask),
                        a,
                    )
                }
                _ => return None,
            };
            img.put_pixel(x as u32, y as u32, Rgba([r, g, b, a]));
        }
    }
    Some(img)
}

unsafe fn alloc_global_bytes(bytes: &[u8]) -> Result<HGLOBAL, String> {
    let hglobal = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| format!("GlobalAlloc: {e}"))?;
    let ptr = GlobalLock(hglobal);
    if ptr.is_null() {
        let _ = GlobalFree(Some(hglobal));
        return Err("GlobalLock failed".to_string());
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
    let _ = GlobalUnlock(hglobal);
    Ok(hglobal)
}

fn free_prepared(prepared: &mut Vec<(u32, HGLOBAL)>) {
    for (_, hglobal) in prepared.drain(..) {
        unsafe {
            let _ = GlobalFree(Some(hglobal));
        }
    }
}

fn prepare_unicode_text(text: &str) -> Result<Vec<(u32, HGLOBAL)>, String> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };
    let hglobal = unsafe { alloc_global_bytes(bytes) }?;
    Ok(vec![(CF_UNICODETEXT.0 as u32, hglobal)])
}

fn prepare_hdrop(files: &[String]) -> Result<Vec<(u32, HGLOBAL)>, String> {
    #[repr(C)]
    struct DropFiles {
        p_files: u32,
        pt_x: i32,
        pt_y: i32,
        f_nc: i32,
        f_wide: i32,
    }
    let mut wide: Vec<u16> = Vec::new();
    for file in files {
        wide.extend(file.encode_utf16());
        wide.push(0);
    }
    wide.push(0);
    let df = DropFiles {
        p_files: 20,
        pt_x: 0,
        pt_y: 0,
        f_nc: 0,
        f_wide: 1,
    };
    let mut bytes = Vec::with_capacity(20 + wide.len() * 2);
    let header = unsafe { std::slice::from_raw_parts(&df as *const DropFiles as *const u8, 20) };
    bytes.extend_from_slice(header);
    for unit in wide {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let hglobal = unsafe { alloc_global_bytes(&bytes) }?;
    Ok(vec![(CF_HDROP.0 as u32, hglobal)])
}

fn build_dib_formats(img: &RgbaImage) -> (Vec<u8>, Vec<u8>) {
    let (w, h) = (img.width(), img.height());
    let size_image = w.saturating_mul(h).saturating_mul(4);

    let mut pixels = Vec::with_capacity(size_image as usize);
    for y in (0..h).rev() {
        for x in 0..w {
            let p = img.get_pixel(x, y);
            pixels.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
    }

    let mut v5 = Vec::with_capacity(124 + pixels.len());
    v5.extend_from_slice(&124u32.to_le_bytes());
    v5.extend_from_slice(&(w as i32).to_le_bytes());
    v5.extend_from_slice(&(h as i32).to_le_bytes());
    v5.extend_from_slice(&1u16.to_le_bytes());
    v5.extend_from_slice(&32u16.to_le_bytes());
    v5.extend_from_slice(&3u32.to_le_bytes());
    v5.extend_from_slice(&size_image.to_le_bytes());
    v5.extend_from_slice(&[0u8; 16]);
    v5.extend_from_slice(&0x00FF0000u32.to_le_bytes());
    v5.extend_from_slice(&0x0000FF00u32.to_le_bytes());
    v5.extend_from_slice(&0x000000FFu32.to_le_bytes());
    v5.extend_from_slice(&0xFF000000u32.to_le_bytes());
    v5.extend_from_slice(&0x73524742u32.to_le_bytes());
    v5.resize(124, 0);
    v5.extend_from_slice(&pixels);

    let mut dib = Vec::with_capacity(40 + pixels.len());
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(w as i32).to_le_bytes());
    dib.extend_from_slice(&(h as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&size_image.to_le_bytes());
    dib.extend_from_slice(&[0u8; 16]);
    dib.extend_from_slice(&pixels);
    (v5, dib)
}

fn prepare_image(png: &[u8], lang: Lang) -> Result<Vec<(u32, HGLOBAL)>, String> {
    let t = lang.strings();
    if png.len() > MAX_IMAGE_FILE_BYTES {
        return Err(t.err_image_too_large.to_string());
    }
    let (width, height) = png_dimensions(png).ok_or_else(|| {
        format!("{}: invalid PNG header", t.err_clipboard_prefix)
    })?;
    if width == 0
        || height == 0
        || (width as u64).saturating_mul(height as u64) > MAX_IMAGE_PIXELS
    {
        return Err(t.err_image_too_large.to_string());
    }
    let img = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .map_err(|e| format!("{}: {e}", t.err_clipboard_prefix))?
        .to_rgba8();
    let (v5, dib) = build_dib_formats(&img);
    let png_fmt = register_format(windows::core::w!("PNG"));

    let mut prepared = Vec::new();
    let mut last_err = String::new();
    let mut add = |fmt: u32, data: &[u8]| {
        if fmt == 0 {
            return;
        }
        match unsafe { alloc_global_bytes(data) } {
            Ok(hglobal) => prepared.push((fmt, hglobal)),
            Err(e) => last_err = e,
        }
    };
    add(CF_DIBV5.0 as u32, &v5);
    add(CF_DIB.0 as u32, &dib);
    add(png_fmt, png);
    if prepared.is_empty() {
        Err(if last_err.is_empty() {
            t.err_image_write.to_string()
        } else {
            last_err
        })
    } else {
        Ok(prepared)
    }
}

pub fn set_clipboard(
    owner: HWND,
    item: &ClipItem,
    image_png: Option<&[u8]>,
    lang: Lang,
) -> Result<(), String> {
    let t = lang.strings();

    // Prepare and allocate everything before opening/emptying the clipboard so
    // conversion or memory failures leave the old clipboard contents intact.
    let mut prepared = match item.kind {
        ClipKind::Text => {
            let text = item.text.as_deref().unwrap_or("");
            if text.is_empty() {
                return Err(t.err_empty_text.to_string());
            }
            prepare_unicode_text(text)?
        }
        ClipKind::Files => {
            if item.files.is_empty() {
                return Err(t.err_empty_files.to_string());
            }
            prepare_hdrop(&item.files)?
        }
        ClipKind::Image => {
            let png = image_png.ok_or_else(|| t.err_image_unavailable.to_string())?;
            prepare_image(png, lang)?
        }
    };

    // Retry failures release the process-wide lock before sleeping, so the
    // capture thread can still try to read a new clipboard update.
    let Some(_io_guard) = open_clipboard_with_lock(Some(owner)) else {
        free_prepared(&mut prepared);
        return Err(t.err_clipboard_busy.to_string());
    };
    let result = (|| -> Result<(), String> {
        unsafe { EmptyClipboard() }
            .map_err(|e| format!("{}: {e}", t.err_clipboard_prefix))?;
        let mut ok_any = false;
        let mut last_err = String::new();
        for (fmt, hglobal) in prepared.drain(..) {
            match unsafe { SetClipboardData(fmt, Some(HANDLE(hglobal.0))) } {
                Ok(_) => ok_any = true,
                Err(e) => {
                    unsafe {
                        let _ = GlobalFree(Some(hglobal));
                    }
                    last_err = format!("SetClipboardData({fmt}): {e}");
                }
            }
        }
        if ok_any {
            Ok(())
        } else if last_err.is_empty() {
            Err(t.err_clipboard_write.to_string())
        } else {
            Err(last_err)
        }
    })();
    let _ = unsafe { CloseClipboard() };
    free_prepared(&mut prepared);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex, MutexGuard};

    static CLIPBOARD_LOCK: Mutex<()> = Mutex::new(());

    fn lock_clipboard() -> MutexGuard<'static, ()> {
        CLIPBOARD_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut png = vec![0u8; 24];
        png[..8].copy_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
        png[8..16].copy_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R']);
        png[16..20].copy_from_slice(&width.to_be_bytes());
        png[20..24].copy_from_slice(&height.to_be_bytes());
        png
    }

    #[test]
    fn png_dimensions_require_signature_and_ihdr() {
        assert_eq!(png_dimensions(&png_header(640, 480)), Some((640, 480)));
        let mut bad_sig = png_header(1, 1);
        bad_sig[0] = 0;
        assert_eq!(png_dimensions(&bad_sig), None);
        let mut bad_chunk = png_header(1, 1);
        bad_chunk[12] = b'X';
        assert_eq!(png_dimensions(&bad_chunk), None);
        assert_eq!(png_dimensions(&[0u8; 23]), None);
    }

    #[test]
    fn dib_layout_rejects_corrupt_and_accepts_generated_headers() {
        let img = RgbaImage::from_pixel(2, 1, Rgba([1, 2, 3, 4]));
        let (v5, dib) = build_dib_formats(&img);
        assert!(dib_layout(&v5).is_some());
        assert!(dib_layout(&dib).is_some());
        assert!(dib_layout(&[1, 2, 3, 4, 5, 6, 7, 8]).is_none());
        let mut bad_bpp = v5;
        bad_bpp[14] = 7;
        assert!(dib_layout(&bad_bpp).is_none());
    }

    #[test]
    fn prepare_image_rejects_oversized_or_zero_dimensions_before_decode() {
        let err = prepare_image(&png_header(100_000, 100_000), Lang::En).unwrap_err();
        assert_eq!(err, "Image is too large");
        let err = prepare_image(&png_header(0, 10), Lang::Ru).unwrap_err();
        assert_eq!(err, Lang::Ru.strings().err_image_too_large);
        let err = prepare_image(&png_header(10, 0), Lang::En).unwrap_err();
        assert_eq!(err, "Image is too large");
        let err = prepare_image(b"not a png", Lang::En).unwrap_err();
        assert!(err.starts_with("Clipboard error:"), "{err}");
    }

    fn v5_header(w: i32, h: i32, bpp: u16, compression: u32) -> Vec<u8> {
        let mut bytes = vec![0u8; 124];
        bytes[0..4].copy_from_slice(&124u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&w.to_le_bytes());
        bytes[8..12].copy_from_slice(&h.to_le_bytes());
        bytes[12..14].copy_from_slice(&1u16.to_le_bytes());
        bytes[14..16].copy_from_slice(&bpp.to_le_bytes());
        bytes[16..20].copy_from_slice(&compression.to_le_bytes());
        bytes[40..44].copy_from_slice(&0x00FF0000u32.to_le_bytes());
        bytes[44..48].copy_from_slice(&0x0000FF00u32.to_le_bytes());
        bytes[48..52].copy_from_slice(&0x000000FFu32.to_le_bytes());
        bytes[52..56].copy_from_slice(&0xFF000000u32.to_le_bytes());
        bytes
    }

    #[test]
    fn decodes_32bit_top_down_with_alpha() {
        let mut bytes = v5_header(2, -1, 32, 3);
        let px0: u32 = (255u32 << 24) | (30u32 << 16) | (20u32 << 8) | 10u32;
        let px1: u32 = (200u32 << 24) | (40u32 << 16) | (50u32 << 8) | 60u32;
        bytes.extend_from_slice(&px0.to_le_bytes());
        bytes.extend_from_slice(&px1.to_le_bytes());
        let img = decode_dib(&bytes).expect("decode");
        assert_eq!(img.dimensions(), (2, 1));
        assert_eq!(*img.get_pixel(0, 0), Rgba([30, 20, 10, 255]));
        assert_eq!(*img.get_pixel(1, 0), Rgba([40, 50, 60, 200]));
    }

    #[test]
    fn decodes_24bit_bottom_up() {
        let mut header = vec![0u8; 40];
        header[0..4].copy_from_slice(&40u32.to_le_bytes());
        header[4..8].copy_from_slice(&1i32.to_le_bytes());
        header[8..12].copy_from_slice(&2i32.to_le_bytes());
        header[12..14].copy_from_slice(&1u16.to_le_bytes());
        header[14..16].copy_from_slice(&24u16.to_le_bytes());
        header[16..20].copy_from_slice(&0u32.to_le_bytes());
        let mut bytes = header;
        bytes.extend_from_slice(&[1, 2, 3, 0]);
        bytes.extend_from_slice(&[4, 5, 6, 0]);
        let img = decode_dib(&bytes).expect("decode");
        assert_eq!(img.dimensions(), (1, 2));
        assert_eq!(*img.get_pixel(0, 0), Rgba([6, 5, 4, 255]));
        assert_eq!(*img.get_pixel(0, 1), Rgba([3, 2, 1, 255]));
    }

    #[test]
    fn rejects_truncated_dib() {
        let bytes = v5_header(4, 4, 32, 3);
        assert!(decode_dib(&bytes).is_none());
    }

    #[test]
    fn decodes_52_byte_header_without_reading_pixels_as_alpha_mask() {
        let mut bytes = vec![0u8; 52];
        bytes[0..4].copy_from_slice(&52u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&1i32.to_le_bytes());
        bytes[8..12].copy_from_slice(&(-1i32).to_le_bytes());
        bytes[12..14].copy_from_slice(&1u16.to_le_bytes());
        bytes[14..16].copy_from_slice(&32u16.to_le_bytes());
        bytes[16..20].copy_from_slice(&3u32.to_le_bytes());
        bytes[40..44].copy_from_slice(&0x00FF0000u32.to_le_bytes());
        bytes[44..48].copy_from_slice(&0x0000FF00u32.to_le_bytes());
        bytes[48..52].copy_from_slice(&0x000000FFu32.to_le_bytes());
        let px: u32 = (200u32 << 24) | (30u32 << 16) | (20u32 << 8) | 10u32;
        bytes.extend_from_slice(&px.to_le_bytes());

        let img = decode_dib(&bytes).expect("decode 52-byte header");
        assert_eq!(img.dimensions(), (1, 1));
        // 52-byte headers have no alpha mask: alpha must be opaque even though
        // the first pixel bytes would look like a mask value.
        assert_eq!(*img.get_pixel(0, 0), Rgba([30, 20, 10, 255]));
    }

    #[test]
    fn rejects_too_many_pixels() {
        // 8000 x 6000 = 48 MP, above the 40 MP decode limit.
        let bytes = v5_header(8000, 6000, 32, 3);
        assert!(decode_dib(&bytes).is_none());
    }

    #[test]
    fn extracts_scaled_channels() {
        assert_eq!(extract_channel(0xFF0000, 0x00FF0000), 255);
        assert_eq!(extract_channel(0x00FF00, 0x00FF0000), 0);
        assert_eq!(extract_channel(0b11111 << 10, 0b11111 << 10), 255);
        assert_eq!(extract_channel(0b10000 << 10, 0b11111 << 10), 132);
    }

    #[test]
    fn dib_formats_roundtrip() {
        let mut img = RgbaImage::new(3, 2);
        img.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        img.put_pixel(1, 0, Rgba([0, 255, 0, 128]));
        img.put_pixel(2, 0, Rgba([0, 0, 255, 255]));
        img.put_pixel(0, 1, Rgba([10, 20, 30, 40]));
        img.put_pixel(1, 1, Rgba([200, 150, 100, 255]));
        img.put_pixel(2, 1, Rgba([255, 255, 255, 0]));

        let (v5, dib) = build_dib_formats(&img);
        let decoded_v5 = decode_dib(&v5).expect("v5 decode");
        assert_eq!(decoded_v5.dimensions(), img.dimensions());
        assert_eq!(decoded_v5.as_raw(), img.as_raw());

        let decoded_dib = decode_dib(&dib).expect("dib decode");
        assert_eq!(decoded_dib.dimensions(), img.dimensions());
        for (x, y) in [(0, 0), (1, 0), (2, 0), (0, 1), (1, 1), (2, 1)] {
            let a = img.get_pixel(x, y);
            let b = decoded_dib.get_pixel(x, y);
            assert_eq!([a[0], a[1], a[2]], [b[0], b[1], b[2]]);
        }
    }

    fn sample_item(kind: ClipKind, text: Option<&str>, files: Vec<String>) -> ClipItem {
        ClipItem {
            id: 1,
            kind,
            hash: String::new(),
            created_at: 0,
            last_used_at: 0,
            pinned: false,
            source_app: None,
            text: text.map(Arc::from),
            image_file: None,
            thumb_file: None,
            files,
        }
    }

    #[test]
    #[ignore = "modifies the real Windows clipboard"]
    fn clipboard_roundtrip_text_image_files() {
        let _guard = lock_clipboard();
        let cfg = Config::default();
        let owner = HWND::default();

        let text_item = sample_item(ClipKind::Text, Some("roundtrip: привет, clipboard! ✓"), Vec::new());
        set_clipboard(owner, &text_item, None, Lang::Ru).expect("set text");
        let cap = read_clipboard(&cfg).expect("captured text");
        assert_eq!(cap.kind, ClipKind::Text);
        assert_eq!(cap.text.as_deref(), Some("roundtrip: привет, clipboard! ✓"));

        let big_text = "a".repeat(4096);
        let big_item = sample_item(ClipKind::Text, Some(&big_text), Vec::new());
        set_clipboard(owner, &big_item, None, Lang::Ru).expect("set big text");
        let small_cfg = Config {
            max_text_kb: 1,
            ..Config::default()
        };
        assert!(
            read_clipboard(&small_cfg).is_none(),
            "oversized text must be skipped"
        );

        let img = RgbaImage::from_fn(5, 3, |x, y| {
            Rgba([
                (x * 50) as u8,
                (y * 90) as u8,
                180,
                if (x + y) % 2 == 0 { 255 } else { 128 },
            ])
        });
        let png = encode_png(&img).expect("encode png");
        let img_item = sample_item(ClipKind::Image, None, Vec::new());
        set_clipboard(owner, &img_item, Some(&png), Lang::Ru).expect("set image");
        let cap = read_clipboard(&cfg).expect("captured image");
        assert_eq!(cap.kind, ClipKind::Image);
        let decoded = image::load_from_memory(&cap.png.expect("png bytes"))
            .expect("load png")
            .to_rgba8();
        assert_eq!(decoded.dimensions(), img.dimensions());
        assert_eq!(decoded.as_raw(), img.as_raw());
        assert!(cap.thumb_png.is_some());

        let files = vec![
            "C:\\temp\\a b.txt".to_string(),
            "D:\\папка\\файл.bin".to_string(),
        ];
        let files_item = sample_item(ClipKind::Files, None, files.clone());
        set_clipboard(owner, &files_item, None, Lang::Ru).expect("set files");
        let cap = read_clipboard(&cfg).expect("captured files");
        assert_eq!(cap.kind, ClipKind::Files);
        assert_eq!(cap.files, files);
    }

    #[test]
    #[ignore = "modifies the real Windows clipboard"]
    fn falls_back_to_cf_dib_when_cf_dibv5_is_corrupt() {
        let _guard = lock_clipboard();
        let img = RgbaImage::from_fn(4, 2, |x, y| {
            Rgba([(x * 40) as u8, (y * 80) as u8, 100, 255])
        });
        let (_, dib) = build_dib_formats(&img);

        unsafe {
            assert!(open_clipboard_retry(None));
            EmptyClipboard().unwrap();
            let corrupt = alloc_global_bytes(&[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
            SetClipboardData(CF_DIBV5.0 as u32, Some(HANDLE(corrupt.0))).unwrap();
            let valid = alloc_global_bytes(&dib).unwrap();
            SetClipboardData(CF_DIB.0 as u32, Some(HANDLE(valid.0))).unwrap();
            CloseClipboard().unwrap();
        }

        let cap = read_clipboard(&Config::default()).expect("fallback to CF_DIB");
        assert_eq!(cap.kind, ClipKind::Image);
        let decoded = image::load_from_memory(&cap.png.expect("png")).expect("png").to_rgba8();
        assert_eq!(decoded.dimensions(), img.dimensions());
        assert_eq!(decoded.as_raw(), img.as_raw());
    }

    #[test]
    #[ignore = "writes 10/50/100 MB images to the real Windows clipboard"]
    fn large_image_capture_probe() {
        use std::time::Instant;

        let _guard = lock_clipboard();
        let cfg = Config {
            max_image_mb: 128,
            ..Config::default()
        };
        for (label, width, height) in [
            ("10MB", 2000u32, 1250u32),
            ("50MB", 5000u32, 2500u32),
            ("100MB", 5000u32, 5000u32),
        ] {
            let size = width as usize * height as usize * 4;
            let mut dib = vec![0u8; 40 + size];
            dib[0..4].copy_from_slice(&40u32.to_le_bytes());
            dib[4..8].copy_from_slice(&(width as i32).to_le_bytes());
            dib[8..12].copy_from_slice(&(height as i32).to_le_bytes());
            dib[12..14].copy_from_slice(&1u16.to_le_bytes());
            dib[14..16].copy_from_slice(&32u16.to_le_bytes());
            dib[20..24].copy_from_slice(&(size as u32).to_le_bytes());
            unsafe {
                assert!(open_clipboard_retry(None));
                EmptyClipboard().unwrap();
                let hglobal = alloc_global_bytes(&dib).unwrap();
                SetClipboardData(CF_DIB.0 as u32, Some(HANDLE(hglobal.0))).unwrap();
                CloseClipboard().unwrap();
            }
            drop(dib);

            let capture_started = Instant::now();
            let read = try_read_clipboard_raw(&cfg, None);
            let capture_time = capture_started.elapsed();
            let raw = match read {
                ClipboardRead::Captured { raw, .. } => raw,
                other => panic!("{label}: capture failed: {other:?}"),
            };
            let raw_bytes = raw_capture_bytes(&raw);
            let process_started = Instant::now();
            let cap = finish_capture(raw, &cfg).expect("finish large image");
            let process_time = process_started.elapsed();
            eprintln!(
                "large image {label}: clipboard_open_copy={capture_time:?} raw={raw_bytes}B decode_png_thumb={process_time:?} png={}B",
                cap.png.as_ref().map(Vec::len).unwrap_or(0)
            );
            drop(cap);
        }
    }

    #[test]
    #[ignore = "modifies the real Windows clipboard"]
    fn failed_image_prepare_keeps_previous_clipboard() {
        let _guard = lock_clipboard();
        let cfg = Config::default();
        let owner = HWND::default();
        let text_item = sample_item(ClipKind::Text, Some("keep me"), Vec::new());
        set_clipboard(owner, &text_item, None, Lang::Ru).expect("set text");

        let img_item = sample_item(ClipKind::Image, None, Vec::new());
        let err = set_clipboard(owner, &img_item, Some(b"not a png"), Lang::Ru);
        assert!(err.is_err());

        let cap = read_clipboard(&cfg).expect("previous clipboard content must survive");
        assert_eq!(cap.kind, ClipKind::Text);
        assert_eq!(cap.text.as_deref(), Some("keep me"));
    }
}
