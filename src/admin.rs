//! "Run as administrator".
//!
//! While a window with administrator rights has the focus, Windows hides key
//! presses from every app without those rights, so the capture key does nothing
//! there. The only way around it is to have the same rights.
//!
//! Asking for permission on every start would be annoying, so this keeps a
//! scheduled task that starts Krop with full rights. Creating it takes one
//! permission prompt. The task never starts by itself: a normal Krop runs it
//! and then makes way.
//!
//! Whatever the task points to gets administrator rights without a prompt, so
//! it must be a file that other programs can't replace. That's why Krop copies
//! itself to Program Files first.

use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows::core::BSTR;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TaskScheduler, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN,
};
use windows::Win32::System::Variant::VARIANT;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED, HANDLE, HWND};
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_ProgramFiles, ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetShellWindow, GetWindowThreadProcessId, PostMessageW, SW_SHOWNORMAL,
};

use crate::output::known_folder;
use crate::util::{self, wide};

/// Given to the copy with administrator rights that creates the task.
pub const SETUP_FLAG: &str = "--admin-setup";
/// Given to a copy that the task started.
pub const TASK_FLAG: &str = "--from-task";

/// One fact about the rights of a process.
unsafe fn token_info<T: Copy>(process: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Option<T> {
    let mut token: HANDLE = null_mut();
    if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
        return None;
    }
    let mut value: T = zeroed();
    let mut size = 0;
    let ok = GetTokenInformation(token, class, &mut value as *mut T as _, size_of::<T>() as u32, &mut size) != 0;
    CloseHandle(token);
    ok.then_some(value)
}

/// True if Krop has administrator rights right now.
pub fn is_elevated() -> bool {
    unsafe { has_admin_rights(GetCurrentProcess()) }
}

unsafe fn has_admin_rights(process: HANDLE) -> bool {
    token_info::<TOKEN_ELEVATION>(process, TokenElevation).is_some_and(|e| e.TokenIsElevated != 0)
}

/// True if the window belongs to an app with administrator rights.
pub fn owns_admin_rights(window: HWND) -> bool {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(window, &mut pid);
        process_has_admin_rights(pid)
    }
}

unsafe fn process_has_admin_rights(pid: u32) -> bool {
    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if process.is_null() {
        return false;
    }
    let admin = has_admin_rights(process);
    CloseHandle(process);
    admin
}

/// True if this user is an administrator whose apps start without those rights.
pub fn can_elevate() -> bool {
    let kind = unsafe { token_info::<TOKEN_ELEVATION_TYPE>(GetCurrentProcess(), TokenElevationType) };
    kind == Some(TokenElevationTypeLimited)
}

// ---------------------------------------------------------------------------
// The scheduled task
// ---------------------------------------------------------------------------

/// Each user gets their own task.
fn task_name() -> BSTR {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let user: String = user.chars().filter(|c| !r#"\/:*?"<>|"#.contains(*c)).collect();
    BSTR::from(format!("Krop ({user})"))
}

unsafe fn task_folder() -> windows::core::Result<ITaskFolder> {
    let none = VARIANT::default();
    let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
    service.Connect(&none, &none, &none, &none)?;
    service.GetFolder(&BSTR::from("\\"))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The program path the way it is written in the task.
fn command_xml(exe: &Path) -> String {
    format!("<Command>{}</Command>", escape(&exe.display().to_string()))
}

/// The defaults would stop Krop after three days or on battery power, and give
/// it a low priority, which recordings would suffer from.
fn task_xml(exe: &Path) -> String {
    format!(
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
<RegistrationInfo><Description>Starts Krop with administrator rights, so its key also works over apps that have them. Turn it off in Krop's tray menu.</Description></RegistrationInfo>
<Principals><Principal id="User"><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
<Settings>
<MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
<Priority>5</Priority>
</Settings>
<Actions Context="User"><Exec>{}<Arguments>{TASK_FLAG} $(Arg0)</Arguments></Exec></Actions>
</Task>"#,
        command_xml(exe)
    )
}

unsafe fn register(exe: &Path, flags: i32) -> windows::core::Result<()> {
    let none = VARIANT::default();
    task_folder()?.RegisterTask(
        &task_name(),
        &BSTR::from(task_xml(exe)),
        flags,
        &none,
        &none,
        TASK_LOGON_INTERACTIVE_TOKEN,
        &none,
    )?;
    Ok(())
}

/// True if the task exists and starts this very file. A newer download of Krop
/// shouldn't hand over to the older copy in Program Files.
pub fn is_enabled() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let xml = unsafe { task_folder().and_then(|f| f.GetTask(&task_name())).and_then(|t| t.Xml()) };
    xml.is_ok_and(|xml| xml.to_string().to_lowercase().contains(&command_xml(&exe).to_lowercase()))
}

/// Start Krop through the task, passing one argument along.
pub fn launch(arg: &str) -> Result<(), String> {
    unsafe { task_folder().and_then(|f| f.GetTask(&task_name())).and_then(|t| t.Run(&VARIANT::from(arg))) }
        .map(drop)
        .map_err(|e| format!("Couldn't start Krop as administrator: {}", e.message()))
}

// ---------------------------------------------------------------------------
// Turning it on and off
// ---------------------------------------------------------------------------

/// Where the task may start Krop from: this file if it is already in Program
/// Files, otherwise a copy there.
fn protected_copy() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Couldn't find krop.exe: {e}"))?;
    let programs = known_folder(&FOLDERID_ProgramFiles).ok_or("Couldn't find the Program Files folder.")?;
    // Compare the real paths, so that links can't point out of the folder.
    if let (Ok(real), Ok(root)) = (exe.canonicalize(), programs.canonicalize()) {
        if real.starts_with(root) {
            return Ok(exe);
        }
    }
    let copy = programs.join("Krop").join("krop.exe");
    std::fs::create_dir_all(programs.join("Krop"))
        .and_then(|_| std::fs::copy(&exe, &copy))
        .map_err(|e| format!("Couldn't copy Krop to {}:\n{e}", copy.display()))?;
    Ok(copy)
}

/// Create the task. Needs administrator rights.
pub fn install() -> Result<(), String> {
    let exe = protected_copy()?;
    unsafe { register(&exe, TASK_CREATE_OR_UPDATE.0) }
        .map_err(|e| format!("Couldn't create the scheduled task: {}", e.message()))
}

/// Ask the user, then create the task in the background, as the permission
/// prompt can stay open for a while. Posts `done` to `hwnd` if it worked.
pub fn turn_on(hwnd: HWND, done: u32) {
    let elevated = is_elevated();
    if !elevated && !can_elevate() {
        util::error_box(null_mut(), "This needs a Windows account that is an administrator.");
        return;
    }
    let question = "Windows hides your capture key from Krop while an app with administrator rights is in front.\n\n\
        Krop can run as administrator too, so the key works everywhere. For safety, it then copies itself to \
        the Program Files folder and runs from there. Windows may ask for permission once.\n\nContinue?";
    if !util::confirm_box(null_mut(), question) {
        return;
    }
    let hwnd = hwnd as usize;
    std::thread::spawn(move || unsafe {
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as _);
        let result = if elevated { install().map(|_| true) } else { install_elevated(hwnd as HWND) };
        match result {
            Ok(true) => {
                PostMessageW(hwnd as HWND, done, 0, 0);
            }
            Ok(false) => {}
            Err(e) => util::error_box(null_mut(), &e),
        }
    });
}

/// Run `install` in a copy with administrator rights. False if the user said
/// no, or if that copy already showed what went wrong.
unsafe fn install_elevated(hwnd: HWND) -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Couldn't find krop.exe: {e}"))?;
    let (verb, file, args) = (wide("runas"), wide(&exe.display().to_string()), wide(SETUP_FLAG));
    let mut info: SHELLEXECUTEINFOW = zeroed();
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.hwnd = hwnd;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = args.as_ptr();
    info.nShow = SW_SHOWNORMAL;
    if ShellExecuteExW(&mut info) == 0 {
        return match GetLastError() {
            ERROR_CANCELLED => Ok(false),
            e => Err(format!("Couldn't get administrator rights: {}", std::io::Error::from_raw_os_error(e as i32))),
        };
    }
    let mut code = 1;
    WaitForSingleObject(info.hProcess, INFINITE);
    GetExitCodeProcess(info.hProcess, &mut code);
    CloseHandle(info.hProcess);
    Ok(code == 0)
}

/// Remove the task. Needs administrator rights, which Krop has while it's on.
pub fn turn_off() -> Result<(), String> {
    unsafe { task_folder().and_then(|f| f.DeleteTask(&task_name(), 0)) }
        .map_err(|e| format!("Couldn't remove the scheduled task: {}", e.message()))
}

/// Start a program with the rights of the desktop, so without ours.
pub fn spawn_normal(exe: &Path, arg: &str) -> std::io::Result<()> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetShellWindow(), &mut pid);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let (mut shell, mut token): (HANDLE, HANDLE) = (null_mut(), null_mut());
        let rights = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID;
        let mut cmd = wide(&format!("\"{}\" \"{arg}\"", exe.display()));
        let mut startup: STARTUPINFOW = zeroed();
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        let mut started: PROCESS_INFORMATION = zeroed();
        let ok = OpenProcessToken(process, TOKEN_DUPLICATE, &mut shell) != 0
            && DuplicateTokenEx(shell, rights, null(), SecurityImpersonation, TokenPrimary, &mut token) != 0
            && CreateProcessWithTokenW(token, 0, null(), cmd.as_mut_ptr(), 0, null(), null(), &startup, &mut started) != 0;
        let error = std::io::Error::last_os_error();
        for handle in [process, shell, token, started.hProcess, started.hThread] {
            if !handle.is_null() {
                CloseHandle(handle);
            }
        }
        if ok { Ok(()) } else { Err(error) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::TaskScheduler::TASK_VALIDATE_ONLY;

    /// `KROP_ADMIN_PID=1234 cargo test sees_admin_apps -- --ignored`, with the
    /// process id of an app that runs as administrator.
    #[test]
    #[ignore]
    fn sees_admin_apps() {
        let pid = std::env::var("KROP_ADMIN_PID").unwrap().parse().unwrap();
        unsafe {
            assert!(process_has_admin_rights(pid));
            assert_eq!(process_has_admin_rights(std::process::id()), is_elevated());
            assert!(!process_has_admin_rights(0));
        }
    }

    /// Lets Windows check the task without creating it.
    #[test]
    fn windows_accepts_the_task() {
        unsafe {
            CoInitializeEx(null(), COINIT_APARTMENTTHREADED as _);
            // Without a task to return, success looks like an error with code 0.
            let accepts = |exe: &str| register(Path::new(exe), TASK_VALIDATE_ONLY.0).map_or_else(|e| e.code().is_ok(), |_| true);
            assert!(accepts(r"C:\Program Files\Tom & Jerry\krop.exe"));
            assert!(!accepts(""), "a task without a program should be rejected");
            assert!(!is_enabled());
        }
    }
}
