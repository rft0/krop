//! User settings: `%USERPROFILE%\.krop\config.toml`.
//!
//! The file is created with commented defaults on first run and watched for
//! changes, so edits apply as soon as they are saved. A file with a mistake in
//! it is reported and ignored; the last good settings stay in effect.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::Deserialize;
use windows_sys::Win32::Foundation::{HWND, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
};
use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::sound::Input;
use crate::util::{rgb, wide};

const TEMPLATE: &str = r##"# Krop settings
# Changes apply as soon as you save this file. No restart needed.
# To go back to the defaults, delete this file and start Krop again.

# Key that starts a capture.
# Examples: "PrtSc", "F9", "Ctrl+Shift+S", "Alt+PrtSc"
hotkey = "PrtSc"

# Colour of the tray icon's right-click menu: "system", "dark" or "light".
menu_theme = "system"

# Folder for saved files. Empty means your Pictures folder for screenshots and
# your Videos folder for recordings.
# Keep the single quotes so backslashes work: 'D:\Screenshots' or '~\Desktop'
save_folder = ''

# true  = Save asks where to put a screenshot.
# false = Save writes straight to save_folder, like recordings always do.
ask_where_to_save = true

# Name of saved files, without ".png" or ".mp4". {date} and {time} are filled in.
file_name = "krop_{date}_{time}"

# How much the screen darkens while you select, from 0 (not at all) to 90.
dim = 50

# Colour of the selection border and handles.
accent_color = "#4C8DFF"

# Colour and thickness of the pen, for drawing on a selection.
# The thickness goes from 1 to 50.
pen_color = "#FF3B30"
pen_width = 4

# Frames per second of recordings, from 5 to 60.
video_fps = 30

# Quality of recordings: "low", "medium" or "high". Higher means bigger files.
video_quality = "medium"

# Show the mouse cursor in recordings.
video_cursor = true

# Sound in recordings: "computer" for what your PC plays, "microphone", "both"
# or "off".
video_sound = "computer"

# Show the tip at the top of the screen before you select something.
show_hint = true

# Show a "Krop is running" notification when you start it yourself.
show_startup_message = true
"##;

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MenuTheme {
    System,
    Dark,
    Light,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VideoQuality {
    Low,
    Medium,
    High,
}

impl VideoQuality {
    /// Bits per second for a video of this size.
    pub fn bitrate(self, width: u32, height: u32, fps: u32) -> u32 {
        let bits_per_1000_pixels = match self {
            VideoQuality::Low => 40,
            VideoQuality::Medium => 90,
            VideoQuality::High => 200,
        };
        let pixels = width as u64 * height as u64 * fps as u64;
        (pixels * bits_per_1000_pixels / 1000).clamp(400_000, 100_000_000) as u32
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VideoSound {
    Computer,
    Microphone,
    Both,
    Off,
}

impl VideoSound {
    pub fn inputs(self) -> &'static [Input] {
        match self {
            VideoSound::Computer => &[Input::Computer],
            VideoSound::Microphone => &[Input::Microphone],
            VideoSound::Both => &[Input::Computer, Input::Microphone],
            VideoSound::Off => &[],
        }
    }
}

pub const MOD_BIT_CTRL: u16 = 1;
pub const MOD_BIT_ALT: u16 = 2;
pub const MOD_BIT_SHIFT: u16 = 4;
pub const MOD_BIT_WIN: u16 = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Hotkey {
    /// `MOD_BIT_*` flags that must be held, exactly.
    pub mods: u16,
    pub vk: u16,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Config {
    pub hotkey: Hotkey,
    pub menu_theme: MenuTheme,
    /// `None` = the Pictures folder.
    pub save_folder: Option<PathBuf>,
    pub ask_where_to_save: bool,
    pub file_name: String,
    /// Percent.
    pub dim: u32,
    /// COLORREF.
    pub accent: u32,
    /// COLORREF.
    pub pen_color: u32,
    /// Pixels at 100% display scale.
    pub pen_width: u32,
    pub video_fps: u32,
    pub video_quality: VideoQuality,
    pub video_cursor: bool,
    pub video_sound: VideoSound,
    pub show_hint: bool,
    pub show_startup_message: bool,
}

impl Config {
    const DEFAULT: Config = Config {
        hotkey: Hotkey { mods: 0, vk: VK_SNAPSHOT },
        menu_theme: MenuTheme::System,
        save_folder: None,
        ask_where_to_save: true,
        file_name: String::new(), // filled in by `default()`, a const can't allocate
        dim: 50,
        accent: rgb(0x4C, 0x8D, 0xFF),
        pen_color: rgb(0xFF, 0x3B, 0x30),
        pen_width: 4,
        video_fps: 30,
        video_quality: VideoQuality::Medium,
        video_cursor: true,
        video_sound: VideoSound::Computer,
        show_hint: true,
        show_startup_message: true,
    };
}

impl Default for Config {
    fn default() -> Config {
        Config { file_name: "krop_{date}_{time}".into(), ..Config::DEFAULT }
    }
}

/// The file as written; every key is optional. Unknown keys are errors so
/// that a typo doesn't go unnoticed.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawConfig {
    hotkey: Option<String>,
    menu_theme: Option<String>,
    save_folder: Option<String>,
    ask_where_to_save: Option<bool>,
    file_name: Option<String>,
    dim: Option<i64>,
    accent_color: Option<String>,
    pen_color: Option<String>,
    pen_width: Option<i64>,
    video_fps: Option<i64>,
    video_quality: Option<String>,
    video_cursor: Option<bool>,
    video_sound: Option<String>,
    show_hint: Option<bool>,
    show_startup_message: Option<bool>,
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

fn parse(text: &str) -> Result<Config, String> {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let raw: RawConfig = toml::from_str(text).map_err(|e| {
        let message = e.message().lines().next().unwrap_or("invalid file").to_string();
        match e.span() {
            Some(span) => {
                let before = &text.as_bytes()[..span.start.min(text.len())];
                let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
                format!("Line {line}: {message}")
            }
            None => message,
        }
    })?;

    let mut c = Config::default();
    if let Some(s) = raw.hotkey {
        c.hotkey = Hotkey::parse(&s)?;
    }
    if let Some(s) = raw.menu_theme {
        c.menu_theme = match s.trim().to_ascii_lowercase().as_str() {
            "system" => MenuTheme::System,
            "dark" => MenuTheme::Dark,
            "light" => MenuTheme::Light,
            _ => return Err(format!("menu_theme: \"{s}\" should be \"system\", \"dark\" or \"light\".")),
        };
    }
    if let Some(s) = raw.save_folder {
        c.save_folder = parse_folder(s.trim())?;
    }
    if let Some(s) = raw.file_name {
        let s = s.trim();
        if s.is_empty() || s.chars().any(|ch| ch.is_control() || r#"\/:*?"<>|"#.contains(ch)) {
            return Err("file_name: can't be empty or contain \\ / : * ? \" < > |".into());
        }
        c.file_name = s.to_string();
    }
    if let Some(n) = raw.dim {
        if !(0..=90).contains(&n) {
            return Err(format!("dim: {n} should be between 0 and 90."));
        }
        c.dim = n as u32;
    }
    if let Some(s) = raw.accent_color {
        c.accent = parse_color(s.trim())
            .ok_or_else(|| format!("accent_color: \"{s}\" should look like \"#4C8DFF\"."))?;
    }
    if let Some(s) = raw.pen_color {
        c.pen_color = parse_color(s.trim())
            .ok_or_else(|| format!("pen_color: \"{s}\" should look like \"#FF3B30\"."))?;
    }
    if let Some(n) = raw.pen_width {
        if !(1..=50).contains(&n) {
            return Err(format!("pen_width: {n} should be between 1 and 50."));
        }
        c.pen_width = n as u32;
    }
    if let Some(n) = raw.video_fps {
        if !(5..=60).contains(&n) {
            return Err(format!("video_fps: {n} should be between 5 and 60."));
        }
        c.video_fps = n as u32;
    }
    if let Some(s) = raw.video_quality {
        c.video_quality = match s.trim().to_ascii_lowercase().as_str() {
            "low" => VideoQuality::Low,
            "medium" => VideoQuality::Medium,
            "high" => VideoQuality::High,
            _ => return Err(format!("video_quality: \"{s}\" should be \"low\", \"medium\" or \"high\".")),
        };
    }
    if let Some(s) = raw.video_sound {
        c.video_sound = match s.trim().to_ascii_lowercase().as_str() {
            "computer" => VideoSound::Computer,
            "microphone" => VideoSound::Microphone,
            "both" => VideoSound::Both,
            "off" => VideoSound::Off,
            _ => {
                return Err(format!(
                    "video_sound: \"{s}\" should be \"computer\", \"microphone\", \"both\" or \"off\"."
                ))
            }
        };
    }
    c.video_cursor = raw.video_cursor.unwrap_or(c.video_cursor);
    c.ask_where_to_save = raw.ask_where_to_save.unwrap_or(c.ask_where_to_save);
    c.show_hint = raw.show_hint.unwrap_or(c.show_hint);
    c.show_startup_message = raw.show_startup_message.unwrap_or(c.show_startup_message);
    Ok(c)
}

fn parse_folder(s: &str) -> Result<Option<PathBuf>, String> {
    if s.is_empty() {
        return Ok(None);
    }
    let path = match s.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['\\', '/']) => std::env::home_dir()
            .ok_or("save_folder: couldn't find your user folder for \"~\".")?
            .join(rest.trim_start_matches(['\\', '/'])),
        _ => PathBuf::from(s),
    };
    if !path.is_absolute() {
        return Err(format!("save_folder: \"{s}\" should be a full path like 'D:\\Screenshots'."));
    }
    Ok(Some(path))
}

fn parse_color(s: &str) -> Option<u32> {
    let hex = s.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let n = u32::from_str_radix(hex, 16).ok()?;
    Some(rgb((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

/// Named keys. The first name for a key is the one shown in the UI.
const KEYS: &[(&str, u16)] = &[
    ("PrtSc", VK_SNAPSHOT),
    ("PrintScreen", VK_SNAPSHOT),
    ("PrtScr", VK_SNAPSHOT),
    ("Pause", VK_PAUSE),
    ("ScrollLock", VK_SCROLL),
    ("Insert", VK_INSERT),
    ("Home", VK_HOME),
    ("End", VK_END),
    ("PageUp", VK_PRIOR),
    ("PageDown", VK_NEXT),
];

impl Hotkey {
    fn parse(s: &str) -> Result<Hotkey, String> {
        let bad = |why: &str| Err(format!("hotkey: \"{s}\" {why}"));
        let mut mods = 0;
        let mut vk = None;
        for part in s.split('+').map(str::trim) {
            let bit = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => MOD_BIT_CTRL,
                "alt" => MOD_BIT_ALT,
                "shift" => MOD_BIT_SHIFT,
                "win" | "windows" => MOD_BIT_WIN,
                _ => 0,
            };
            if bit != 0 {
                mods |= bit;
            } else if vk.is_some() {
                return bad("has more than one main key.");
            } else {
                vk = key_code(part);
                if vk.is_none() {
                    return bad("isn't a key Krop knows. Try \"PrtSc\", \"F9\" or \"Ctrl+Shift+S\".");
                }
            }
        }
        let Some(vk) = vk else { return bad("needs a main key, like \"Ctrl+Shift+S\".") };

        // The hotkey is taken away from every other app, so don't let a key
        // people type with be used on its own.
        let fine_alone = matches!(vk, VK_SNAPSHOT | VK_PAUSE | VK_SCROLL | VK_INSERT | VK_F1..=VK_F24);
        if !fine_alone && mods & (MOD_BIT_CTRL | MOD_BIT_ALT | MOD_BIT_WIN) == 0 {
            return bad("needs Ctrl, Alt or Win, or it would block normal typing.");
        }
        Ok(Hotkey { mods, vk })
    }
}

fn key_code(name: &str) -> Option<u16> {
    if let Some((_, vk)) = KEYS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
        return Some(*vk);
    }
    let upper = name.to_ascii_uppercase();
    if let [c @ (b'A'..=b'Z' | b'0'..=b'9')] = upper.as_bytes() {
        return Some(*c as u16); // VK codes match ASCII here
    }
    let n: u16 = upper.strip_prefix('F')?.parse().ok()?;
    (1..=24).contains(&n).then(|| VK_F1 + n - 1)
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for (bit, name) in
            [(MOD_BIT_CTRL, "Ctrl"), (MOD_BIT_ALT, "Alt"), (MOD_BIT_SHIFT, "Shift"), (MOD_BIT_WIN, "Win")]
        {
            if self.mods & bit != 0 {
                write!(f, "{name}+")?;
            }
        }
        match self.vk {
            VK_F1..=VK_F24 => write!(f, "F{}", self.vk - VK_F1 + 1),
            vk => match KEYS.iter().find(|(_, k)| *k == vk) {
                Some((name, _)) => f.write_str(name),
                None => write!(f, "{}", vk as u8 as char),
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Loading and watching
// ---------------------------------------------------------------------------

struct State {
    config: Option<Config>,
    /// Contents at the last load, good or bad, to ignore no-op notifications.
    text: Option<String>,
}

static STATE: Mutex<State> = Mutex::new(State { config: None, text: None });

/// The settings in effect right now.
pub fn get() -> Config {
    STATE.lock().ok().and_then(|s| s.config.clone()).unwrap_or_default()
}

fn dir() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join(".krop"))
}

pub fn path() -> Option<PathBuf> {
    Some(dir()?.join("config.toml"))
}

/// Krop was called Snapr in version 1.0. Bring the settings from back then
/// along, unless there are new ones already.
pub fn adopt_old_settings() {
    let (Some(home), Some(new)) = (std::env::home_dir(), path()) else { return };
    let old_dir = home.join(".snapr");
    let old = old_dir.join("config.toml");
    if new.exists() {
        return;
    }
    let Ok(text) = std::fs::read_to_string(&old) else { return };
    let written = dir().is_some_and(|d| std::fs::create_dir_all(d).is_ok())
        && std::fs::write(&new, with_new_name(&text)).is_ok();
    if written {
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::remove_dir(&old_dir); // only works if nothing else is in it
    }
}

/// Use the new name in comments and in the default file name, and leave
/// everything people set themselves alone.
fn with_new_name(text: &str) -> String {
    text.split_inclusive('\n')
        .map(|line| {
            if line.starts_with('#') {
                line.replace("Snapr", "Krop")
            } else if line.trim_end() == "file_name = \"snapr_{date}_{time}\"" {
                line.replace("snapr", "krop")
            } else {
                line.to_string()
            }
        })
        .collect()
}

/// Write the commented defaults if there is no config file yet.
pub fn ensure_exists() -> Result<PathBuf, String> {
    let path = path().ok_or("Couldn't find your user folder.")?;
    create_default(&path).map_err(|e| format!("Couldn't create {}:\n{e}", path.display()))?;
    Ok(path)
}

fn create_default(path: &Path) -> std::io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, TEMPLATE)
}

/// Re-read the file. `Ok(true)` means new settings are in effect. On an error
/// the previous settings are kept.
pub fn reload() -> Result<bool, String> {
    let Some(path) = path() else { return Ok(false) };
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        // Some editors replace the file by deleting it first. Keep what we have.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("Couldn't read config.toml: {e}")),
    };
    let text = String::from_utf8(bytes).map_err(|_| "config.toml isn't saved as UTF-8 text.")?;

    let Ok(mut state) = STATE.lock() else { return Ok(false) };
    if state.text.as_ref() == Some(&text) {
        return Ok(false);
    }
    let parsed = parse(&text);
    state.text = Some(text);
    state.config = Some(parsed?);
    Ok(true)
}

/// Post `message` to `hwnd` whenever something in the config folder changes.
/// The thread sleeps in the kernel in between, so this costs nothing while idle.
pub fn watch(hwnd: HWND, message: u32) {
    let Some(dir) = dir() else { return };
    let hwnd = hwnd as usize; // raw pointers aren't Send
    std::thread::spawn(move || unsafe {
        let dir = wide(&dir.display().to_string());
        let change =
            FindFirstChangeNotificationW(dir.as_ptr(), 0, FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME);
        if change == INVALID_HANDLE_VALUE {
            return;
        }
        while WaitForSingleObject(change, INFINITE) == WAIT_OBJECT_0 {
            std::thread::sleep(Duration::from_millis(150)); // let the editor finish writing
            // Re-arm before reading, so a write in between isn't missed.
            let armed = FindNextChangeNotification(change);
            PostMessageW(hwnd as HWND, message, 0, 0);
            if armed == 0 {
                break;
            }
        }
        FindCloseChangeNotification(change);
    });
}

/// An empty file that remembers that the hint about admin apps was shown.
fn admin_hint_file() -> Option<PathBuf> {
    Some(dir()?.join("admin-hint-shown"))
}

pub fn admin_hint_shown() -> bool {
    admin_hint_file().is_none_or(|f| f.exists())
}

pub fn remember_admin_hint() {
    if let Some(file) = admin_hint_file() {
        let _ = std::fs::write(file, "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_matches_the_defaults() {
        assert_eq!(parse(TEMPLATE).unwrap(), Config::default());
        assert_eq!(parse("").unwrap(), Config::default());
    }

    #[test]
    fn reads_every_setting() {
        let c = parse(
            "\u{FEFF}hotkey = \"ctrl + shift+s\"\r\nmenu_theme = \"Dark\"\r\nsave_folder = 'D:\\Shots'\r\n\
             ask_where_to_save = false\r\nfile_name = \"a {date}\"\r\ndim = 0\r\naccent_color = \"#ff8000\"\r\n\
             pen_color = \"#00FF00\"\r\npen_width = 9\r\nvideo_fps = 60\r\nvideo_quality = \"High\"\r\nvideo_cursor = false\r\nvideo_sound = \"both\"\r\nshow_hint = false\r\nshow_startup_message = false",
        )
        .unwrap();
        assert_eq!(c.hotkey, Hotkey { mods: MOD_BIT_CTRL | MOD_BIT_SHIFT, vk: b'S' as u16 });
        assert_eq!(c.menu_theme, MenuTheme::Dark);
        assert_eq!(c.save_folder, Some(PathBuf::from(r"D:\Shots")));
        assert_eq!(c.file_name, "a {date}");
        assert_eq!((c.dim, c.accent), (0, rgb(0xFF, 0x80, 0x00)));
        assert_eq!((c.pen_color, c.pen_width), (rgb(0, 0xFF, 0), 9));
        assert_eq!((c.video_fps, c.video_quality, c.video_cursor), (60, VideoQuality::High, false));
        assert_eq!(c.video_sound, VideoSound::Both);
        assert!(!c.ask_where_to_save && !c.show_hint && !c.show_startup_message);
    }

    #[test]
    fn hotkeys_round_trip() {
        for s in ["PrtSc", "F9", "F24", "Ctrl+Shift+S", "Alt+PrtSc", "Ctrl+Alt+Shift+Win+5", "Win+PageUp"] {
            assert_eq!(Hotkey::parse(s).unwrap().to_string(), s);
        }
        assert_eq!(Hotkey::parse("printscreen").unwrap().to_string(), "PrtSc");
        for s in ["", "S", "Shift+S", "Home", "Ctrl", "Ctrl+", "A+B", "F25", "F0", "Ctrl+Foo", "Ctrl+é"] {
            assert!(Hotkey::parse(s).is_err(), "{s:?} should be rejected");
        }
    }

    #[test]
    fn mistakes_are_explained() {
        let err = |s: &str| parse(s).unwrap_err();
        assert!(err("dim = 50\ndimm = 3").starts_with("Line 2:"));
        assert!(err("\n\ndim = \"x\"").starts_with("Line 3:"));
        assert!(err("dim = 95").starts_with("dim:"));
        assert!(err("menu_theme = \"blue\"").starts_with("menu_theme:"));
        assert!(err("accent_color = \"#12345é\"").starts_with("accent_color:"));
        assert!(err("accent_color = \"#+12345\"").starts_with("accent_color:"));
        assert!(err("pen_color = \"red\"").starts_with("pen_color:"));
        assert!(err("pen_width = 0").starts_with("pen_width:"));
        assert!(err("video_fps = 4").starts_with("video_fps:"));
        assert!(err("video_quality = \"best\"").starts_with("video_quality:"));
        assert!(err("video_sound = \"mic\"").starts_with("video_sound:"));
        assert!(err("save_folder = 'Shots'").starts_with("save_folder:"));
        assert!(err("file_name = \"a/b\"").starts_with("file_name:"));
        // Double quotes turn backslashes into escapes: the classic Windows path mistake.
        assert!(err("save_folder = \"C:\\Shots\"").starts_with("Line 1:"));
    }

    #[test]
    fn old_settings_keep_what_people_chose() {
        let old = "# Snapr settings\r\nsave_folder = 'D:\\Snapr'\r\nfile_name = \"snapr_{date}_{time}\"\r\nhotkey = \"F6\"";
        let new = "# Krop settings\r\nsave_folder = 'D:\\Snapr'\r\nfile_name = \"krop_{date}_{time}\"\r\nhotkey = \"F6\"";
        assert_eq!(with_new_name(old), new);
        assert_eq!(with_new_name("file_name = \"my snapr\"\n"), "file_name = \"my snapr\"\n");
    }

    #[test]
    fn tilde_means_the_user_folder() {
        let home = std::env::home_dir().unwrap();
        assert_eq!(parse_folder(r"~\Desktop").unwrap(), Some(home.join("Desktop")));
        assert_eq!(parse_folder("~").unwrap(), Some(home.join("")));
    }
}
