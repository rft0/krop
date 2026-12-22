//! Krop — a tiny Lightshot-style screen snipping tool.
//!
//! Runs in the system tray. Pressing PrtSc freezes the screen, lets you drag a
//! region, then copy it (Ctrl+C / Enter / double-click), save it (Ctrl+S) or
//! record it as a video (R).

#![windows_subsystem = "windows"]

mod admin;
mod autostart;
mod capture;
mod config;
mod encode;
mod grab;
mod icon;
mod icon_art;
mod ink;
mod output;
mod overlay;
mod record;
mod sound;
mod theme;
mod ui;
mod util;

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use config::{Hotkey, MOD_BIT_ALT, MOD_BIT_CTRL, MOD_BIT_SHIFT, MOD_BIT_WIN};
use util::{copy_wstr, wide};

const WM_APP_CAPTURE: u32 = WM_APP + 1;
const WM_APP_TRAY: u32 = WM_APP + 2;
const WM_APP_CONFIG: u32 = WM_APP + 3;
const WM_APP_ADMIN_READY: u32 = WM_APP + 4;
const TRAY_ID: u32 = 1;
const TIMER_DELAYED_CAPTURE: usize = 1;
const TIMER_ADMIN_HINT: usize = 2;
const HOTKEY_ID: i32 = 1;
const VK_UNASSIGNED: u8 = 0xE8;

const CMD_CAPTURE: usize = 100;
const CMD_AUTOSTART: usize = 101;
const CMD_EXIT: usize = 102;
const CMD_SETTINGS: usize = 103;
const CMD_RESTART: usize = 104;
const CMD_ADMIN: usize = 105;

/// Passed to the new copy on restart: wait for the old one to finish closing.
const RESTART_FLAG: &str = "--restart";

static MAIN_HWND: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static TRAY_ICON: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
/// The capture key for the keyboard hook: modifier bits << 16 | virtual key.
static HOTKEY: AtomicU32 = AtomicU32::new(0);
/// Key whose press we swallowed, so its release can be swallowed too.
static SWALLOWED_VK: AtomicU32 = AtomicU32::new(0);
/// When that press happened, or last repeated because the key is held.
static SWALLOWED_AT: AtomicU32 = AtomicU32::new(0);
static HOOK: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
/// The latest notification is the hint about admin apps, so a click means yes.
static ADMIN_HINT_OPEN: AtomicBool = AtomicBool::new(false);

pub fn main_hwnd() -> HWND {
    MAIN_HWND.load(Ordering::Relaxed)
}

fn main() {
    unsafe {
        // The manifest already asks for this; calling it again is harmless.
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as _);

        let has_flag = |flag: &str| std::env::args().any(|a| a == flag);
        if has_flag(admin::SETUP_FLAG) {
            if let Err(e) = admin::install() {
                util::error_box(null_mut(), &e);
                std::process::exit(1);
            }
            return;
        }

        let from_task = has_flag(admin::TASK_FLAG);
        let takes_over = from_task || has_flag(RESTART_FLAG);
        if !claim_single_instance(if takes_over { Duration::from_secs(10) } else { Duration::ZERO }) {
            util::info_box(null_mut(), "Krop is already running.\nLook for its icon in the system tray.");
            return;
        }

        let autostarted = has_flag(autostart::AUTOSTART_FLAG);
        if !from_task && !admin::is_elevated() && admin::is_enabled() {
            // Make way for a copy with administrator rights. It waits for us.
            if admin::launch(if autostarted { autostart::AUTOSTART_FLAG } else { "--start" }).is_ok() {
                return;
            }
        }

        let hinst = GetModuleHandleW(null());
        let class = wide("Krop.Main");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(main_wndproc),
            hInstance: hinst,
            lpszClassName: class.as_ptr(),
            ..zeroed()
        };
        RegisterClassExW(&wc);
        overlay::register_class(hinst);
        record::register_classes(hinst);

        let title = wide("Krop");
        let hwnd = CreateWindowExW(
            0, class.as_ptr(), title.as_ptr(), WS_OVERLAPPED,
            0, 0, 0, 0, null_mut(), null_mut(), hinst, null(),
        );
        if hwnd.is_null() {
            util::error_box(null_mut(), "Krop could not start (failed to create its window).");
            return;
        }
        MAIN_HWND.store(hwnd, Ordering::Relaxed);
        TASKBAR_CREATED.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), Ordering::Relaxed);
        // The taskbar has fewer rights than Krop as administrator, and Windows
        // would block its messages.
        for msg in [WM_APP_TRAY, TASKBAR_CREATED.load(Ordering::Relaxed)] {
            ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, null_mut());
        }

        config::adopt_old_settings();
        autostart::adopt_old_entry();
        if from_task && autostart::is_enabled() {
            autostart::set_enabled(true); // the entry may name the copy we were set up from
        }

        // A problem with the config is reported below, once there is a tray icon.
        let config_error = config::ensure_exists().and_then(|_| config::reload()).err();

        TRAY_ICON.store(icon::create(GetSystemMetrics(SM_CXSMICON)), Ordering::Relaxed);
        tray_add(hwnd);

        // A low-level keyboard hook sees the key before Windows does, so we can
        // swallow it. If that fails, `apply_hotkey` registers a plain hotkey.
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), hinst, 0);
        HOOK.store(hook, Ordering::Relaxed);
        let cfg = config::get();
        let hotkey_ok = apply_hotkey(hwnd, cfg.hotkey);
        config::watch(hwnd, WM_APP_CONFIG);

        if let Some(e) = config_error {
            notify("Krop is using its default settings", &e);
        } else if !hotkey_ok {
            notify_hotkey_taken(cfg.hotkey);
        } else if !autostarted && cfg.show_startup_message {
            notify("Krop is running", &format!("Press {} to capture a part of the screen.", cfg.hotkey));
        }

        if !admin::is_elevated() && admin::can_elevate() && !config::admin_hint_shown() {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, null_mut(),
                Some(foreground_changed), 0, 0, WINEVENT_OUTOFCONTEXT,
            );
            // One may be in front already. Leave the startup message some time.
            SetTimer(hwnd, TIMER_ADMIN_HINT, 5000, None);
        }

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if !hook.is_null() {
            UnhookWindowsHookEx(hook);
        }
    }
}

/// True if this is the only running copy. Keeps checking for up to `patience`.
unsafe fn claim_single_instance(patience: Duration) -> bool {
    let name = wide("Local\\Krop.SingleInstance");
    let start = Instant::now();
    loop {
        let mutex = CreateMutexW(null(), 0, name.as_ptr());
        // Access is denied if the other copy runs as administrator and we don't.
        if !matches!(GetLastError(), ERROR_ALREADY_EXISTS | ERROR_ACCESS_DENIED) {
            return true; // left open on purpose, until the process ends
        }
        if !mutex.is_null() {
            CloseHandle(mutex);
        }
        if start.elapsed() >= patience {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Make `key` the capture key. False if another app already owns it.
unsafe fn apply_hotkey(hwnd: HWND, key: Hotkey) -> bool {
    HOTKEY.store((key.mods as u32) << 16 | key.vk as u32, Ordering::Relaxed);
    if !HOOK.load(Ordering::Relaxed).is_null() {
        return true;
    }
    let mut mods = MOD_NOREPEAT;
    for (bit, flag) in
        [(MOD_BIT_CTRL, MOD_CONTROL), (MOD_BIT_ALT, MOD_ALT), (MOD_BIT_SHIFT, MOD_SHIFT), (MOD_BIT_WIN, MOD_WIN)]
    {
        if key.mods & bit != 0 {
            mods |= flag;
        }
    }
    UnregisterHotKey(hwnd, HOTKEY_ID);
    RegisterHotKey(hwnd, HOTKEY_ID, mods, key.vk as u32) != 0
}

fn notify_hotkey_taken(key: Hotkey) {
    notify(
        &format!("Krop couldn't grab {key}"),
        "Another app is using it. Click the tray icon to capture, or pick another key in the settings.",
    );
}

/// Modifiers held right now, as `MOD_BIT_*` flags.
unsafe fn modifiers_down() -> u16 {
    let bit = |vk: u16, bit: u16| if GetAsyncKeyState(vk as i32) < 0 { bit } else { 0 };
    bit(VK_CONTROL, MOD_BIT_CTRL)
        | bit(VK_MENU, MOD_BIT_ALT)
        | bit(VK_SHIFT, MOD_BIT_SHIFT)
        | bit(VK_LWIN, MOD_BIT_WIN)
        | bit(VK_RWIN, MOD_BIT_WIN)
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
        let hotkey = HOTKEY.load(Ordering::Relaxed);
        let (mods, vk) = ((hotkey >> 16) as u16, hotkey & 0xFFFF);
        if matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
            // Only the exact combination is ours: with the default PrtSc,
            // Alt+PrtSc and Win+PrtSc keep their Windows behaviour.
            if kb.vkCode == vk && modifiers_down() == mods {
                // Holding the key down repeats it. That mustn't stop a recording
                // and start the next capture right away. The time limit is for
                // a release we never saw, such as on the lock screen.
                let held = SWALLOWED_VK.swap(vk, Ordering::Relaxed) == vk
                    && kb.time.wrapping_sub(SWALLOWED_AT.load(Ordering::Relaxed)) < 1100;
                SWALLOWED_AT.store(kb.time, Ordering::Relaxed);
                if !held {
                    PostMessageW(main_hwnd(), WM_APP_CAPTURE, 0, 0);
                }
                return 1;
            }
        } else if SWALLOWED_VK
            .compare_exchange(kb.vkCode, 0, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return 1; // the release of a press we took
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

/// Another window came to the front. Wait a moment before looking at it, so
/// that an installer that flashes by doesn't count.
unsafe extern "system" fn foreground_changed(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    SetTimer(main_hwnd(), TIMER_ADMIN_HINT, 1000, None);
}

/// The capture key does nothing while an app with administrator rights is in
/// front. Say so the first time that happens, and offer to fix it.
unsafe fn admin_hint() {
    if config::admin_hint_shown()
        || record::is_active()
        || overlay::is_active()
        || !admin::owns_admin_rights(GetForegroundWindow())
    {
        return;
    }
    notify(
        &format!("{} doesn't work over this app", config::get().hotkey),
        "The app runs as administrator. Click here to make Krop work there too.",
    );
    ADMIN_HINT_OPEN.store(true, Ordering::Relaxed);
    config::remember_admin_hint();
}

unsafe extern "system" fn main_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_APP_CAPTURE | WM_HOTKEY => {
            // Windows saw Alt or Win go down but not the key we swallowed, so
            // letting go would open a menu. An unassigned key press prevents it.
            if config::get().hotkey.mods & (MOD_BIT_ALT | MOD_BIT_WIN) != 0 {
                keybd_event(VK_UNASSIGNED, 0, 0, 0);
                keybd_event(VK_UNASSIGNED, 0, KEYEVENTF_KEYUP, 0);
            }
            if record::is_active() {
                record::stop();
            } else {
                overlay::start();
            }
            0
        }
        WM_APP_CONFIG => {
            match config::reload() {
                Ok(true) => {
                    let cfg = config::get();
                    output::forget_last_dir();
                    tray_update_tip(hwnd);
                    if !apply_hotkey(hwnd, cfg.hotkey) {
                        notify_hotkey_taken(cfg.hotkey);
                    }
                }
                Ok(false) => {}
                Err(e) => notify("Krop settings not applied", &e),
            }
            0
        }
        WM_TIMER if wparam == TIMER_ADMIN_HINT => {
            KillTimer(hwnd, TIMER_ADMIN_HINT);
            admin_hint();
            0
        }
        WM_APP_ADMIN_READY => {
            config::remember_admin_hint(); // they know the option by now
            match admin::launch(RESTART_FLAG) {
                Ok(()) => {
                    DestroyWindow(hwnd);
                }
                Err(e) => util::error_box(null_mut(), &e),
            }
            0
        }
        WM_TIMER if wparam == TIMER_DELAYED_CAPTURE => {
            KillTimer(hwnd, TIMER_DELAYED_CAPTURE);
            overlay::start();
            0
        }
        WM_APP_TRAY => {
            match lparam as u32 {
                NIN_BALLOONUSERCLICK if ADMIN_HINT_OPEN.swap(false, Ordering::Relaxed) => {
                    admin::turn_on(hwnd, WM_APP_ADMIN_READY);
                }
                WM_LBUTTONUP if record::is_active() => record::stop(),
                // Small delay so the tray flyout/menu has faded before we freeze the screen.
                WM_LBUTTONUP => {
                    SetTimer(hwnd, TIMER_DELAYED_CAPTURE, 200, None);
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => match tray_menu(hwnd) {
                    CMD_CAPTURE if record::is_active() => record::stop(),
                    CMD_CAPTURE => {
                        SetTimer(hwnd, TIMER_DELAYED_CAPTURE, 250, None);
                    }
                    CMD_AUTOSTART => {
                        let want = !autostart::is_enabled();
                        if !autostart::set_enabled(want) {
                            util::error_box(null_mut(), "Couldn't change the \"Start with Windows\" setting.");
                        }
                    }
                    CMD_ADMIN if admin::is_elevated() && admin::is_enabled() => leave_admin(hwnd),
                    CMD_ADMIN => admin::turn_on(hwnd, WM_APP_ADMIN_READY),
                    CMD_SETTINGS => open_settings(),
                    CMD_RESTART => restart(hwnd),
                    CMD_EXIT => {
                        DestroyWindow(hwnd);
                    }
                    _ => {}
                },
                _ => {}
            }
            0
        }
        WM_ENDSESSION if wparam != 0 => {
            // Windows is shutting down and won't wait long.
            let _ = record::finish_now();
            0
        }
        WM_DESTROY => {
            overlay::close();
            if let Err(e) = record::finish_now() {
                util::error_box(null_mut(), &e);
            }
            tray_remove(hwnd);
            PostQuitMessage(0);
            0
        }
        _ if msg != 0 && msg == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            // Explorer restarted: put the icon back.
            tray_add(hwnd);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Start a fresh copy, then close this one. If that fails, keep running.
unsafe fn restart(hwnd: HWND) {
    let started = std::env::current_exe()
        .and_then(|exe| std::process::Command::new(exe).arg(RESTART_FLAG).spawn());
    match started {
        Ok(_) => {
            DestroyWindow(hwnd);
        }
        Err(e) => util::error_box(null_mut(), &format!("Couldn't restart Krop: {e}")),
    }
}

/// Stop running as administrator, now and on later starts.
unsafe fn leave_admin(hwnd: HWND) {
    if let Err(e) = admin::turn_off() {
        util::error_box(null_mut(), &e);
        return;
    }
    let started = std::env::current_exe().and_then(|exe| admin::spawn_normal(&exe, RESTART_FLAG));
    match started {
        Ok(()) => {
            DestroyWindow(hwnd);
        }
        Err(e) => util::error_box(
            null_mut(),
            &format!("Krop will start without administrator rights from now on, but it couldn't restart itself: {e}"),
        ),
    }
}

/// Open the config file in Notepad, creating it first if it was deleted.
fn open_settings() {
    let result = config::ensure_exists().and_then(|path| {
        let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let notepad = std::path::Path::new(&windows).join(r"System32\notepad.exe");
        let started = if admin::is_elevated() {
            admin::spawn_normal(&notepad, &path.display().to_string()) // Notepad doesn't need our rights
        } else {
            std::process::Command::new(notepad).arg(&path).spawn().map(drop)
        };
        started.map_err(|e| format!("Couldn't open Notepad: {e}\nThe settings are in {}", path.display()))
    });
    if let Err(e) = result {
        util::error_box(null_mut(), &e);
    }
}

// ---------------------------------------------------------------------------
// Tray icon
// ---------------------------------------------------------------------------

unsafe fn tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid
}

unsafe fn tray_add(hwnd: HWND) {
    let mut nid = tray_data(hwnd);
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_APP_TRAY;
    nid.hIcon = TRAY_ICON.load(Ordering::Relaxed);
    copy_wstr(&mut nid.szTip, &tray_tip());
    Shell_NotifyIconW(NIM_ADD, &nid);
}

fn tray_tip() -> String {
    format!("Krop — press {} to capture", config::get().hotkey)
}

unsafe fn tray_update_tip(hwnd: HWND) {
    let mut nid = tray_data(hwnd);
    nid.uFlags = NIF_TIP;
    copy_wstr(&mut nid.szTip, &tray_tip());
    Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn tray_remove(hwnd: HWND) {
    let nid = tray_data(hwnd);
    Shell_NotifyIconW(NIM_DELETE, &nid);
}

/// Show a Windows notification from the tray icon.
pub fn notify(title: &str, text: &str) {
    ADMIN_HINT_OPEN.store(false, Ordering::Relaxed);
    unsafe {
        let mut nid = tray_data(main_hwnd());
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
        nid.hBalloonIcon = TRAY_ICON.load(Ordering::Relaxed);
        copy_wstr(&mut nid.szInfoTitle, title);
        copy_wstr(&mut nid.szInfo, text);
        Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

unsafe fn tray_menu(hwnd: HWND) -> usize {
    let cfg = config::get();
    theme::apply_to_menus(cfg.menu_theme);
    let menu = CreatePopupMenu();
    let check = if autostart::is_enabled() { MF_CHECKED } else { MF_UNCHECKED };
    let capture = if record::is_active() { "Stop recording" } else { "Capture area" };
    AppendMenuW(menu, MF_STRING, CMD_CAPTURE, wide(&format!("{capture}\t{}", cfg.hotkey)).as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    AppendMenuW(menu, MF_STRING | check, CMD_AUTOSTART, wide("Start with Windows").as_ptr());
    let as_admin = if admin::is_elevated() && admin::is_enabled() { MF_CHECKED } else { MF_UNCHECKED };
    AppendMenuW(menu, MF_STRING | as_admin, CMD_ADMIN, wide("Run as administrator").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_SETTINGS, wide("Settings").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    AppendMenuW(menu, MF_STRING, CMD_RESTART, wide("Restart").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_EXIT, wide("Exit").as_ptr());
    SetMenuDefaultItem(menu, CMD_CAPTURE as u32, 0);

    let mut pt: POINT = zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd); // required, or the menu won't close when clicking elsewhere
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, null());
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
    cmd as usize
}
