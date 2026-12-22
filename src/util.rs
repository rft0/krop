use std::ffi::CStr;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDOK, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_OKCANCEL, MB_SETFOREGROUND, MB_TOPMOST,
};

/// UTF-16, NUL-terminated copy of `s` for Win32 APIs.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Copy `s` into a fixed-size UTF-16 buffer, truncating and NUL-terminating.
pub fn copy_wstr(dst: &mut [u16], s: &str) {
    let mut n = 0;
    for (d, c) in dst.iter_mut().zip(s.encode_utf16()) {
        *d = c;
        n += 1;
    }
    let end = n.min(dst.len().saturating_sub(1));
    dst[end] = 0;
}

/// Read a NUL-terminated UTF-16 string.
pub unsafe fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0;
    while *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

/// Win32 COLORREF (0x00BBGGRR).
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

pub fn error_box(owner: HWND, text: &str) {
    message_box(owner, text, MB_ICONERROR);
}

pub fn info_box(owner: HWND, text: &str) {
    message_box(owner, text, MB_ICONINFORMATION);
}

/// Ask before doing something. True if the user clicked OK.
pub fn confirm_box(owner: HWND, text: &str) -> bool {
    message_box(owner, text, MB_OKCANCEL | MB_ICONINFORMATION) == IDOK
}

fn message_box(owner: HWND, text: &str, style: u32) -> i32 {
    let text = wide(text);
    let title = wide("Krop");
    unsafe {
        MessageBoxW(
            if owner.is_null() { null_mut() } else { owner },
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | style | MB_TOPMOST | MB_SETFOREGROUND,
        )
    }
}

/// Find a function in a Windows DLL that may not exist or shouldn't be loaded
/// until it's needed. The DLL stays loaded.
///
/// # Safety
/// `F` must be a function pointer with the function's real signature.
pub unsafe fn load<F: Copy>(dll: &str, function: &CStr) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    let library = LoadLibraryExW(wide(dll).as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
    if library.is_null() {
        return None;
    }
    GetProcAddress(library, function.as_ptr() as *const u8).map(|f| std::mem::transmute_copy(&f))
}
