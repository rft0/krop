//! Dark tray menu.
//!
//! Classic Win32 popup menus stay light even when Windows is in dark mode,
//! unless the process opts in. The opt-in lives in uxtheme.dll and is only
//! exported by ordinal, but it has been stable since Windows 10 1903 and is
//! what most tray apps use. On older versions the menu simply stays light.

use std::mem::{size_of, transmute, zeroed};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;

use crate::config::MenuTheme;
use crate::util::wide;

/// Windows 10 1903, the first build with `SetPreferredAppMode`.
const MIN_BUILD: u32 = 18362;

const ORD_REFRESH_COLOR_POLICY: usize = 104; // void RefreshImmersiveColorPolicyState()
const ORD_SET_PREFERRED_APP_MODE: usize = 135; // int SetPreferredAppMode(int)
const ORD_FLUSH_MENU_THEMES: usize = 136; // void FlushMenuThemes()

/// Apply the theme to menus opened from now on. Cheap enough to call before
/// each menu, which also picks up a light/dark switch made in Windows.
pub fn apply_to_menus(theme: MenuTheme) {
    let mode: i32 = match theme {
        MenuTheme::System => 1, // AllowDark: follow the Windows app theme
        MenuTheme::Dark => 2,   // ForceDark
        MenuTheme::Light => 3,  // ForceLight
    };
    unsafe {
        if windows_build() < MIN_BUILD {
            return;
        }
        let uxtheme = LoadLibraryExW(wide("uxtheme.dll").as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if uxtheme.is_null() {
            return;
        }
        let by_ordinal = |lib: HMODULE, ordinal: usize| GetProcAddress(lib, ordinal as *const u8);

        if let Some(f) = by_ordinal(uxtheme, ORD_REFRESH_COLOR_POLICY) {
            transmute::<_, unsafe extern "system" fn()>(f)();
        }
        if let Some(f) = by_ordinal(uxtheme, ORD_SET_PREFERRED_APP_MODE) {
            transmute::<_, unsafe extern "system" fn(i32) -> i32>(f)(mode);
        }
        if let Some(f) = by_ordinal(uxtheme, ORD_FLUSH_MENU_THEMES) {
            transmute::<_, unsafe extern "system" fn()>(f)();
        }
        // uxtheme stays loaded for the life of the process.
    }
}

/// The real build number (GetVersionEx can lie, RtlGetVersion doesn't).
unsafe fn windows_build() -> u32 {
    let ntdll = GetModuleHandleW(wide("ntdll.dll").as_ptr());
    let Some(f) = GetProcAddress(ntdll, c"RtlGetVersion".as_ptr() as *const u8) else { return 0 };
    let rtl_get_version: unsafe extern "system" fn(*mut OSVERSIONINFOW) -> i32 = transmute(f);
    let mut info: OSVERSIONINFOW = zeroed();
    info.dwOSVersionInfoSize = size_of::<OSVERSIONINFOW>() as u32;
    if rtl_get_version(&mut info) == 0 { info.dwBuildNumber } else { 0 }
}
