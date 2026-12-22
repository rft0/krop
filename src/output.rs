//! Getting a snip out of Krop: clipboard and files.

use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::Mutex;
use std::time::Duration;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::Ole::{CF_DIB, CF_HDROP};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::core::GUID;
use windows_sys::Win32::UI::Shell::{FOLDERID_Pictures, FOLDERID_Videos, SHGetKnownFolderPath};

use crate::capture::Image;
use crate::config::Config;
use crate::util::{from_wide_ptr, wide};

/// Folder of the last successful save, so the next dialog opens there.
static LAST_DIR: Mutex<Option<String>> = Mutex::new(None);

/// Go back to the configured folder, after the settings changed.
pub fn forget_last_dir() {
    if let Ok(mut g) = LAST_DIR.lock() {
        *g = None;
    }
}

pub fn encode_png(img: &Image, fast: bool) -> Result<Vec<u8>, String> {
    let mut rgb = Vec::with_capacity(img.width as usize * img.height as usize * 3);
    for px in img.bgra.chunks_exact(4) {
        rgb.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, img.width, img.height);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    if fast {
        enc.set_compression(png::Compression::Fast);
    }
    let mut writer = enc.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&rgb).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

/// Bottom-up 32bpp CF_DIB payload (BITMAPINFOHEADER + pixels).
fn to_dib(img: &Image) -> Vec<u8> {
    let (w, h) = (img.width as usize, img.height as usize);
    let size = (w * h * 4) as u32;
    let mut v = Vec::with_capacity(40 + size as usize);
    v.extend_from_slice(&40u32.to_le_bytes()); // biSize
    v.extend_from_slice(&(w as i32).to_le_bytes());
    v.extend_from_slice(&(h as i32).to_le_bytes()); // positive = bottom-up
    v.extend_from_slice(&1u16.to_le_bytes()); // planes
    v.extend_from_slice(&32u16.to_le_bytes()); // bit count
    v.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    v.extend_from_slice(&size.to_le_bytes());
    v.extend_from_slice(&[0u8; 16]); // ppm x/y, clr used/important
    for row in (0..h).rev() {
        v.extend_from_slice(&img.bgra[row * w * 4..(row + 1) * w * 4]);
    }
    v
}

unsafe fn set_clipboard(format: u32, data: &[u8]) -> bool {
    let mem = GlobalAlloc(GMEM_MOVEABLE, data.len());
    if mem.is_null() {
        return false;
    }
    let dst = GlobalLock(mem) as *mut u8;
    if dst.is_null() {
        GlobalFree(mem);
        return false;
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
    GlobalUnlock(mem);
    if SetClipboardData(format, mem).is_null() {
        GlobalFree(mem);
        return false;
    }
    true // the clipboard owns `mem` now
}

/// Opens and empties the clipboard, waiting a moment if another app has it.
unsafe fn open_clipboard(owner: HWND) -> Result<(), String> {
    for _ in 0..20 {
        if OpenClipboard(owner) != 0 {
            EmptyClipboard();
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Err("The clipboard is in use by another program. Please try again.".into())
}

/// Puts a file on the clipboard, as if it was copied in Explorer.
pub fn copy_file_to_clipboard(owner: HWND, path: &Path) -> Result<(), String> {
    // DROPFILES: offset of the list, a point, two flags. The last flag says
    // UTF-16. The list of paths ends with an empty one.
    let mut files = Vec::new();
    for field in [20u32, 0, 0, 0, 1] {
        files.extend_from_slice(&field.to_le_bytes());
    }
    for unit in path.as_os_str().encode_wide().chain([0, 0]) {
        files.extend_from_slice(&unit.to_le_bytes());
    }
    const DROPEFFECT_COPY: u32 = 1;
    unsafe {
        open_clipboard(owner)?;
        let ok = set_clipboard(CF_HDROP as u32, &files);
        let fmt = RegisterClipboardFormatW(wide("Preferred DropEffect").as_ptr());
        if fmt != 0 {
            set_clipboard(fmt, &DROPEFFECT_COPY.to_le_bytes());
        }
        CloseClipboard();
        if ok {
            Ok(())
        } else {
            Err("Couldn't put the recording on the clipboard.".into())
        }
    }
}

/// Puts the image on the clipboard as a bitmap (for everything) and PNG (for apps that prefer it).
pub fn copy_to_clipboard(owner: HWND, img: &Image) -> Result<(), String> {
    let dib = to_dib(img);
    let png = encode_png(img, true).ok();
    unsafe {
        open_clipboard(owner)?;
        let ok = set_clipboard(CF_DIB as u32, &dib);
        if let Some(png) = png {
            let fmt = RegisterClipboardFormatW(wide("PNG").as_ptr());
            if fmt != 0 {
                set_clipboard(fmt, &png);
            }
        }
        CloseClipboard();
        if ok {
            Ok(())
        } else {
            Err("Couldn't put the screenshot on the clipboard.".into())
        }
    }
}

pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let mut p = null_mut();
        if SHGetKnownFolderPath(id, 0, null_mut(), &mut p) < 0 {
            return None;
        }
        let s = from_wide_ptr(p);
        CoTaskMemFree(p as _);
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
}

/// Fill in `{date}` and `{time}`. The result has no extension.
fn file_stem(pattern: &str) -> String {
    let t = unsafe {
        let mut t: SYSTEMTIME = zeroed();
        GetLocalTime(&mut t);
        t
    };
    pattern
        .replace("{date}", &format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay))
        .replace("{time}", &format!("{:02}-{:02}-{:02}", t.wHour, t.wMinute, t.wSecond))
}

fn save_folder(cfg: &Config) -> Option<PathBuf> {
    cfg.save_folder.clone().or_else(|| known_folder(&FOLDERID_Pictures))
}

/// Saves into the configured folder without asking. Never overwrites a file.
pub fn save_directly(img: &Image, cfg: &Config) -> Result<PathBuf, String> {
    let dir = save_folder(cfg).ok_or("Couldn't find your Pictures folder. Set save_folder in the settings.")?;
    let bytes = encode_png(img, false)?;
    std::fs::create_dir_all(&dir)
        .and_then(|()| create_new(&dir, &file_stem(&cfg.file_name), "png"))
        .and_then(|(mut file, path)| file.write_all(&bytes).map(|()| path))
        .map_err(|e| format!("Couldn't save to {}:\n{e}", dir.display()))
}

/// Creates an empty file for a recording, so nothing else takes the name.
pub fn reserve_video(cfg: &Config) -> Result<PathBuf, String> {
    let dir = cfg
        .save_folder
        .clone()
        .or_else(|| known_folder(&FOLDERID_Videos))
        .ok_or("Couldn't find your Videos folder. Set save_folder in the settings.")?;
    std::fs::create_dir_all(&dir)
        .and_then(|()| create_new(&dir, &file_stem(&cfg.file_name), "mp4"))
        .map(|(_, path)| path)
        .map_err(|e| format!("Couldn't save to {}:\n{e}", dir.display()))
}

/// Creates `stem.png`, or `stem (2).png` and so on if that name is taken.
fn create_new(dir: &Path, stem: &str, extension: &str) -> std::io::Result<(std::fs::File, PathBuf)> {
    let mut n = 1;
    loop {
        let name = if n == 1 { format!("{stem}.{extension}") } else { format!("{stem} ({n}).{extension}") };
        let path = dir.join(name);
        match std::fs::File::create_new(&path) {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}

/// Shows a Save As dialog. `Ok(false)` means the user cancelled.
pub fn save_with_dialog(owner: HWND, img: &Image, cfg: &Config) -> Result<bool, String> {
    let mut file = [0u16; 1024];
    crate::util::copy_wstr(&mut file, &format!("{}.png", file_stem(&cfg.file_name)));

    let mut filter: Vec<u16> = "PNG image (*.png)\0*.png\0".encode_utf16().collect();
    filter.push(0);
    let last = LAST_DIR.lock().ok().and_then(|g| g.clone());
    let init_dir = wide(&last.or_else(|| save_folder(cfg).map(|p| p.display().to_string())).unwrap_or_default());
    let title = wide("Save screenshot");
    let def_ext = wide("png");

    let path = unsafe {
        let mut ofn: OPENFILENAMEW = zeroed();
        ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.nFilterIndex = 1;
        ofn.lpstrFile = file.as_mut_ptr();
        ofn.nMaxFile = file.len() as u32;
        ofn.lpstrInitialDir = init_dir.as_ptr();
        ofn.lpstrTitle = title.as_ptr();
        ofn.lpstrDefExt = def_ext.as_ptr();
        ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER;
        if GetSaveFileNameW(&mut ofn) == 0 {
            return Ok(false);
        }
        from_wide_ptr(file.as_ptr())
    };

    let bytes = encode_png(img, false)?;
    std::fs::write(&path, bytes).map_err(|e| format!("Couldn't save {path}:\n{e}"))?;

    if let Some(dir) = std::path::Path::new(&path).parent() {
        if let Ok(mut g) = LAST_DIR.lock() {
            *g = Some(dir.display().to_string());
        }
    }
    Ok(true)
}
