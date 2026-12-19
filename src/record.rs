//! Recording an area of the screen to an MP4 file.
//!
//! A worker thread grabs and encodes. This side shows a border around the area
//! and a small bar with the time, Stop and Discard. Both windows are hidden
//! from screen capture, so they never end up in the recording.

use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::capture::Dib;
use crate::config::{self, Config};
use crate::encode::{Format, Mp4Writer, MIN_SIDE};
use crate::grab::Grabber;
use crate::output;
use crate::sound::{Input, Sound, RATE};
use crate::ui::*;
use crate::util::{error_box, wide};

const BAR_CLASS: &str = "Snapr.RecordBar";
const BORDER_CLASS: &str = "Snapr.RecordBorder";

/// The worker is done; its result is waiting to be collected.
const WM_APP_DONE: u32 = WM_APP + 10;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_TICK: usize = 1;

/// Discarding takes two clicks: the second one within this time, but not so
/// fast that it's an accidental double click.
const CONFIRM_FROM: Duration = Duration::from_millis(350);
const CONFIRM_UNTIL: Duration = Duration::from_secs(3);

// What the worker should do.
const KEEP_GOING: u8 = 0;
const SAVE: u8 = 1;
const DISCARD: u8 = 2;

struct Shared {
    command: AtomicU8,
    /// Length of the recording so far.
    millis: AtomicU64,
    /// Inputs that should be recorded but aren't working, as `input_bit`s.
    silent: AtomicU8,
}

fn input_bit(input: Input) -> u8 {
    match input {
        Input::Computer => 1,
        Input::Microphone => 2,
    }
}

struct Saved {
    path: PathBuf,
    /// Something the user should know, like a missing microphone.
    note: Option<String>,
}

/// The finished file, or `None` if it was discarded.
type Outcome = Result<Option<Saved>, String>;

struct Recorder {
    bar: HWND,
    border: HWND,
    look: Bar,
    shared: Arc<Shared>,
    worker: JoinHandle<Outcome>,
}

thread_local! {
    static STATE: RefCell<Option<Recorder>> = const { RefCell::new(None) };
}

fn with<T>(f: impl FnOnce(&mut Recorder) -> T) -> Option<T> {
    STATE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

pub fn register_classes(hinst: HINSTANCE) {
    for (name, proc) in [(BAR_CLASS, bar_wndproc as _), (BORDER_CLASS, border_wndproc as _)] {
        let class = wide(name);
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(proc),
                hInstance: hinst,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                lpszClassName: class.as_ptr(),
                ..zeroed()
            };
            RegisterClassExW(&wc);
        }
    }
}

pub fn is_active() -> bool {
    STATE.with(|s| s.try_borrow().map(|b| b.is_some()).unwrap_or(true))
}

/// Start recording `selection`, given in virtual-screen coordinates.
pub fn start(selection: R) {
    if is_active() {
        return;
    }
    let cfg = config::get();
    let path = match output::reserve_video(&cfg) {
        Ok(p) => p,
        Err(e) => return error_box(null_mut(), &e),
    };
    unsafe {
        let screen = R::new(0, 0, GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN))
            .offset(GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        let area = fit_area(selection, screen);

        let bar = create_window(BAR_CLASS, 0, area);
        if bar.is_null() {
            let _ = std::fs::remove_file(&path);
            return error_box(null_mut(), "Couldn't open the recording bar.");
        }
        let dpi = GetDpiForWindow(bar);
        let look = Bar::new(if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }, cfg.video_sound.inputs());
        let border = open_border(area, look.px(2.0));
        place_bar(bar, &look, area);

        let shared = Arc::new(Shared {
            command: AtomicU8::new(KEEP_GOING),
            millis: AtomicU64::new(0),
            silent: AtomicU8::new(0),
        });
        let worker = {
            let (shared, bar) = (shared.clone(), bar as usize); // raw pointers aren't Send
            std::thread::spawn(move || {
                let outcome = work(&path, area, &cfg, &shared);
                PostMessageW(bar as HWND, WM_APP_DONE, 0, 0);
                outcome
            })
        };
        STATE.with(|s| *s.borrow_mut() = Some(Recorder { bar, border, look, shared, worker }));

        SetTimer(bar, TIMER_TICK, 100, None);
        ShowWindow(border, SW_SHOWNOACTIVATE);
        ShowWindow(bar, SW_SHOWNOACTIVATE);
    }
}

/// Stop and save. The file is announced once it's complete.
pub fn stop() {
    tell_worker(SAVE);
}

/// Stop, save and wait for the file to be complete. For when Snapr is closing.
pub fn finish_now() -> Result<(), String> {
    stop();
    match take() {
        Some(worker) => worker.join().unwrap_or_else(|_| Err("The recording failed.".into())).map(|_| ()),
        None => Ok(()),
    }
}

fn tell_worker(command: u8) {
    with(|r| {
        // The first command counts: the file may already be on its way.
        let first =
            r.shared.command.compare_exchange(KEEP_GOING, command, Ordering::Relaxed, Ordering::Relaxed).is_ok();
        if first {
            r.look.closing = Some(if command == SAVE { "Saving…" } else { "Discarding…" });
            r.look.hover = None;
            r.repaint();
        }
    });
}

/// Close the windows and hand over the worker.
fn take() -> Option<JoinHandle<Outcome>> {
    let recorder = STATE.with(|s| s.try_borrow_mut().ok().and_then(|mut b| b.take()))?;
    unsafe {
        DestroyWindow(recorder.border);
        DestroyWindow(recorder.bar);
    }
    Some(recorder.worker)
}

/// The worker is done: show how it went.
fn announce() {
    let Some(worker) = take() else { return };
    match worker.join().unwrap_or_else(|_| Err("The recording failed.".into())) {
        Ok(Some(Saved { path, note })) => {
            let copied = output::copy_file_to_clipboard(crate::main_hwnd(), &path).is_ok();
            let title = if copied { "Recording saved and copied" } else { "Recording saved" };
            let path = path.display();
            crate::notify(title, &note.map_or(path.to_string(), |note| format!("{note}\n{path}")));
        }
        Ok(None) => {}
        Err(e) => error_box(null_mut(), &e),
    }
}

// ---------------------------------------------------------------------------
// Worker thread
// ---------------------------------------------------------------------------

fn work(path: &Path, area: R, cfg: &Config, shared: &Shared) -> Outcome {
    unsafe {
        CoInitializeEx(null(), COINIT_MULTITHREADED as _);
        // Nobody may touch the mouse for a while; don't let the screen turn off.
        SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
    }
    let result = encode(path, area, cfg, shared);
    unsafe {
        CoUninitialize();
    }
    match result {
        Ok(_) if shared.command.load(Ordering::Relaxed) == DISCARD => {
            std::fs::remove_file(path).map_err(|e| format!("Couldn't delete {}:\n{e}", path.display()))?;
            Ok(None)
        }
        Ok(note) => Ok(Some(Saved { path: path.to_path_buf(), note })),
        Err(Failure::Useless(e)) => {
            let _ = std::fs::remove_file(path);
            Err(e)
        }
        Err(Failure::CutShort(e)) => {
            Err(format!("The recording stopped early. {e}\nEverything until then is saved in {}", path.display()))
        }
    }
}

enum Failure {
    /// There's no playable file.
    Useless(String),
    /// Something went wrong along the way, but the file is fine up to there.
    CutShort(String),
}

/// Returns what the user should know about a recording that went fine otherwise.
fn encode(path: &Path, area: R, cfg: &Config, shared: &Shared) -> Result<Option<String>, Failure> {
    let (width, height, fps) = (area.w() as u32, area.h() as u32, cfg.video_fps);
    let inputs = cfg.video_sound.inputs();
    let bitrate = cfg.video_quality.bitrate(width, height, fps);
    let format = Format { width, height, fps, bitrate, sound: !inputs.is_empty() };
    let mp4 = Mp4Writer::create(path, format).map_err(Failure::Useless)?;

    // Give the selection screen time to disappear, or it's in the first frame.
    std::thread::sleep(Duration::from_millis(100));
    let mut grabber = Grabber::new(area, cfg.video_cursor)
        .ok_or_else(|| Failure::Useless("Not enough memory to record this area.".into()))?;

    let mut sound = (!inputs.is_empty()).then(|| Sound::open(inputs));

    let recorded = record_frames(&mp4, &mut grabber, sound.as_mut(), fps, shared);
    mp4.finish().map_err(Failure::Useless)?;
    recorded.map_err(Failure::CutShort)?;
    Ok(sound.and_then(|s| s.problem()))
}

fn record_frames(
    mp4: &Mp4Writer,
    grabber: &mut Grabber,
    mut sound: Option<&mut Sound>,
    fps: u32,
    shared: &Shared,
) -> Result<(), String> {
    let clock = Instant::now();
    if let Some(s) = &mut sound {
        s.start();
    }
    let mut frame = mp4.frame(grabber.pixels())?;
    let mut next: i64 = 0;
    while shared.command.load(Ordering::Relaxed) == KEEP_GOING {
        let due = Duration::from_nanos(next as u64 * 1_000_000_000 / fps as u64);
        std::thread::sleep(due.saturating_sub(clock.elapsed()));

        // After a hiccup this skips ahead, so the video stays in step with the clock.
        let index = next.max((clock.elapsed().as_nanos() * fps as u128 / 1_000_000_000) as i64);
        if grabber.update() {
            frame = mp4.frame(grabber.pixels())?;
        }
        mp4.write(&frame, index)?;
        next = index + 1;
        if let Some(s) = &mut sound {
            let (position, samples) = s.update();
            mp4.write_sound(position, &samples)?;
            let silent = [Input::Computer, Input::Microphone].into_iter().filter(|i| !s.is_working(*i));
            shared.silent.store(silent.map(input_bit).sum(), Ordering::Relaxed);
        }
        shared.millis.store(clock.elapsed().as_millis() as u64, Ordering::Relaxed);
    }
    if let Some(s) = &mut sound {
        let (position, samples) = s.finish(next * RATE as i64 / fps as i64);
        mp4.write_sound(position, &samples)?;
    }
    Ok(())
}

/// Video needs even sides of at least `MIN_SIDE`.
fn fit_area(selection: R, screen: R) -> R {
    let side = |from: i32, to: i32, min: i32, max: i32| {
        let len = ((to - from) & !1).max(MIN_SIDE);
        let start = if to - from < MIN_SIDE { (from + to - len) / 2 } else { from };
        let start = start.min(max - len).max(min);
        (start, start + len)
    };
    let (l, r) = side(selection.l, selection.r, screen.l, screen.r);
    let (t, b) = side(selection.t, selection.b, screen.t, screen.b);
    R::new(l, t, r, b)
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

/// A hidden window that never takes the focus and doesn't show up in captures.
unsafe fn create_window(class: &str, extra_style: u32, at: R) -> HWND {
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | extra_style,
        wide(class).as_ptr(),
        wide("Snapr recording").as_ptr(),
        WS_POPUP,
        at.l,
        at.t,
        at.w(),
        at.h(),
        null_mut(),
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if !hwnd.is_null() {
        // Needs Windows 10 version 2004. Before that, the bar is only in the
        // picture if it has to sit on top of the recorded area.
        SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
    }
    hwnd
}

/// A frame just outside the recorded area that clicks go through.
unsafe fn open_border(area: R, width: i32) -> HWND {
    let outer = area.inflate(width);
    let hwnd = create_window(BORDER_CLASS, WS_EX_LAYERED | WS_EX_TRANSPARENT, outer);
    if !hwnd.is_null() {
        SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
        let frame = CreateRectRgn(0, 0, outer.w(), outer.h());
        let hole = CreateRectRgn(width, width, outer.w() - width, outer.h() - width);
        CombineRgn(frame, frame, hole, RGN_DIFF);
        DeleteObject(hole);
        SetWindowRgn(hwnd, frame, 0); // the window owns the region now
    }
    hwnd
}

unsafe fn place_bar(hwnd: HWND, look: &Bar, area: R) {
    let monitor = MonitorFromRect(&area.win(), MONITOR_DEFAULTTONEAREST);
    let mut info: MONITORINFO = zeroed();
    info.cbSize = size_of::<MONITORINFO>() as u32;
    let work = if GetMonitorInfoW(monitor, &mut info) != 0 { R::from_win(&info.rcWork) } else { area };

    let (w, h) = look.size();
    let (x, y) = bar_position(area, work, w, h, look.px(10.0));
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
    // Rounded corners on Windows 11; earlier versions ignore this.
    let round = DWMWCP_ROUND;
    DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as _, &round as *const _ as _, size_of_val(&round) as u32);
}

/// Below the area, else above it, else inside at the bottom.
fn bar_position(area: R, work: R, w: i32, h: i32, margin: i32) -> (i32, i32) {
    let mut y = area.b + margin;
    if y + h > work.b {
        y = area.t - margin - h;
        if y < work.t {
            y = area.b.min(work.b) - margin - h;
        }
    }
    let x = (area.l + area.r - w) / 2;
    (x.min(work.r - w).max(work.l), y.min(work.b - h).max(work.t))
}

// ---------------------------------------------------------------------------
// The bar
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Button {
    Stop,
    Discard,
}

/// What the bar looks like right now.
struct Bar {
    scale: f32,
    font: HFONT,
    icon_font: HFONT,
    seconds: u64,
    /// One icon for each, in this order.
    inputs: &'static [Input],
    /// Those that aren't working, as `input_bit`s.
    silent: u8,
    hover: Option<Button>,
    /// When Discard was clicked the first time.
    asked: Option<Instant>,
    /// Shown instead of everything else while the worker wraps up.
    closing: Option<&'static str>,
}

impl Drop for Bar {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.font);
            DeleteObject(self.icon_font);
        }
    }
}

impl Bar {
    fn new(scale: f32, inputs: &'static [Input]) -> Bar {
        let px = |v: f32| (v * scale).round() as i32;
        unsafe {
            Bar {
                scale,
                font: make_font("Segoe UI", px(13.0), FW_SEMIBOLD as i32),
                icon_font: make_font("Segoe MDL2 Assets", px(14.0), FW_NORMAL as i32),
                seconds: 0,
                inputs,
                silent: 0,
                hover: None,
                asked: None,
                closing: None,
            }
        }
    }

    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    fn size(&self) -> (i32, i32) {
        (self.px(212.0 + self.icons_width()), self.px(42.0))
    }

    /// Room for the sound icons, between the time and the buttons.
    fn icons_width(&self) -> f32 {
        self.inputs.len() as f32 * 24.0
    }

    fn button(&self, b: Button) -> R {
        let (l, r) = match b {
            Button::Stop => (94.0, 172.0),
            Button::Discard => (174.0, 208.0),
        };
        let dx = self.icons_width();
        R::new(self.px(l + dx), self.px(4.0), self.px(r + dx), self.px(38.0))
    }

    fn button_at(&self, p: POINT) -> Option<Button> {
        if self.closing.is_some() {
            return None;
        }
        [Button::Stop, Button::Discard].into_iter().find(|b| self.button(*b).contains(p))
    }

    unsafe fn paint(&self, hdc: HDC) {
        let (w, h) = self.size();
        fill_rect(hdc, R::new(0, 0, w, h), PANEL_BORDER);
        fill_rect(hdc, R::new(1, 1, w - 1, h - 1), PANEL);
        if let Some(text) = self.closing {
            draw_text(hdc, self.font, text, R::new(0, 0, w, h), TEXT);
            return;
        }

        if self.asked.is_some() {
            draw_text(hdc, self.font, "Discard?", R::new(self.px(4.0), 0, self.button(Button::Stop).l, h), TEXT);
        } else {
            draw_text(hdc, self.font, "●", R::new(self.px(10.0), 0, self.px(28.0), h), DANGER);
            draw_text(hdc, self.font, &time_text(self.seconds), R::new(self.px(28.0), 0, self.px(84.0), h), TEXT);
            for (i, input) in self.inputs.iter().enumerate() {
                let works = self.silent & input_bit(*input) == 0;
                let glyph = match input {
                    Input::Computer if works => "\u{E767}",
                    Input::Computer => "\u{E74F}",
                    Input::Microphone => "\u{E720}",
                };
                let l = 84.0 + i as f32 * 24.0;
                let r = R::new(self.px(l), 0, self.px(l + 24.0), h);
                draw_text(hdc, self.icon_font, glyph, r, if works { TEXT } else { DANGER });
                if !works && *input == Input::Microphone {
                    draw_text(hdc, self.icon_font, "\u{E711}", r, DANGER); // crossed out
                }
            }
        }

        let stop = self.button(Button::Stop);
        let color = if self.hover == Some(Button::Stop) { DANGER_HOVER } else { DANGER };
        fill_round(hdc, stop, self.px(6.0), color, color);
        let (side, l) = (self.px(10.0), stop.l + self.px(14.0));
        let t = (stop.t + stop.b - side) / 2;
        fill_rect(hdc, R::new(l, t, l + side, t + side), WHITE);
        draw_text(hdc, self.font, "Stop", R { l: l + side, r: stop.r - self.px(4.0), ..stop }, WHITE);

        let discard = self.button(Button::Discard);
        if self.asked.is_some() || self.hover == Some(Button::Discard) {
            let color = if self.asked.is_some() { DANGER } else { PANEL_HOVER };
            fill_round(hdc, discard, self.px(6.0), color, color);
        }
        draw_text(hdc, self.icon_font, "\u{E74D}", discard, TEXT);
    }
}

fn time_text(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

impl Recorder {
    fn repaint(&self) {
        unsafe {
            InvalidateRect(self.bar, null(), 0);
        }
    }

    fn set_hover(&mut self, hover: Option<Button>) {
        if self.look.hover != hover {
            self.look.hover = hover;
            self.repaint();
        }
    }

    fn tick(&mut self) {
        let seconds = self.shared.millis.load(Ordering::Relaxed) / 1000;
        let silent = self.shared.silent.load(Ordering::Relaxed);
        let expired = self.look.asked.is_some_and(|t| t.elapsed() > CONFIRM_UNTIL);
        if expired {
            self.look.asked = None;
        }
        if expired || seconds != self.look.seconds || silent != self.look.silent {
            self.look.seconds = seconds;
            self.look.silent = silent;
            self.repaint();
        }
    }

    /// The command to give the worker, if the click asks for one.
    fn on_click(&mut self, p: POINT) -> Option<u8> {
        match self.look.button_at(p)? {
            Button::Stop => Some(SAVE),
            Button::Discard => match self.look.asked {
                Some(t) if t.elapsed() >= CONFIRM_FROM => Some(DISCARD),
                Some(_) => None,
                None => {
                    self.look.asked = Some(Instant::now());
                    self.repaint();
                    None
                }
            },
        }
    }

    unsafe fn paint(&self) {
        let mut ps: PAINTSTRUCT = zeroed();
        let hdc = BeginPaint(self.bar, &mut ps);
        let (w, h) = self.look.size();
        if let Some(back) = Dib::new(w, h) {
            self.look.paint(back.dc);
            BitBlt(hdc, 0, 0, w, h, back.dc, 0, 0, SRCCOPY);
        }
        EndPaint(self.bar, &ps);
    }
}

fn lparam_point(lp: LPARAM) -> POINT {
    POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 }
}

unsafe extern "system" fn bar_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT if with(|r| r.paint()).is_some() => 0,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_NCHITTEST => {
            // Everything but the buttons drags the bar out of the way.
            let mut p = lparam_point(lp);
            ScreenToClient(hwnd, &mut p);
            let on_button = with(|r| r.look.button_at(p).is_some()).unwrap_or(false);
            (if on_button { HTCLIENT } else { HTCAPTION }) as LRESULT
        }
        WM_MOUSEMOVE => {
            with(|r| r.set_hover(r.look.button_at(lparam_point(lp))));
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut track);
            0
        }
        WM_MOUSELEAVE => {
            with(|r| r.set_hover(None));
            0
        }
        WM_LBUTTONDOWN => {
            if let Some(command) = with(|r| r.on_click(lparam_point(lp))).flatten() {
                tell_worker(command);
            }
            0
        }
        WM_TIMER => {
            with(|r| r.tick());
            0
        }
        WM_APP_DONE => {
            announce();
            0
        }
        WM_CLOSE => {
            stop();
            0
        }
        WM_DPICHANGED => 0, // keep the size when dragged to another monitor
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn border_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => {
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            fill_rect(wp as HDC, R::from_win(&rc), DANGER);
            1
        }
        WM_DPICHANGED => 0,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_become_valid_video_sizes() {
        let screen = R::new(-1920, 0, 1920, 1080);
        // Already fine, odd sides, and the whole screen.
        assert_eq!(fit_area(R::new(10, 20, 110, 220), screen), R::new(10, 20, 110, 220));
        assert_eq!(fit_area(R::new(10, 20, 111, 221), screen), R::new(10, 20, 110, 220));
        assert_eq!(fit_area(screen, screen), screen);
        // Too small: grows around its centre, but stays on the screen.
        assert_eq!(fit_area(R::new(100, 100, 110, 110), screen), R::new(73, 73, 137, 137));
        assert_eq!(fit_area(R::new(-1920, 0, -1917, 3), screen), R::new(-1920, 0, -1856, 64));
        assert_eq!(fit_area(R::new(1917, 1077, 1920, 1080), screen), R::new(1856, 1016, 1920, 1080));
    }

    #[test]
    fn the_bar_stays_reachable() {
        let work = R::new(0, 0, 1920, 1040);
        let at = |area: R| bar_position(area, work, 200, 40, 10);
        assert_eq!(at(R::new(400, 300, 800, 600)), (500, 610)); // below
        assert_eq!(at(R::new(400, 300, 800, 1030)), (500, 250)); // above
        assert_eq!(at(R::new(0, 0, 1920, 1080)), (860, 990)); // inside
        assert_eq!(at(R::new(0, 300, 64, 600)), (0, 610)); // not off the left side
    }

    #[test]
    fn time_is_readable() {
        assert_eq!(time_text(0), "0:00");
        assert_eq!(time_text(65), "1:05");
        assert_eq!(time_text(3723), "1:02:03");
    }

    /// The bar is hidden from screenshots, so this draws it to a file. Run with
    /// `cargo test draw_bar -- --ignored` and look in the temp folder.
    #[test]
    #[ignore]
    fn draw_bar() {
        for scale in [1.0, 1.5] {
            for (i, state) in ["recording", "hover", "asked", "saving"].iter().enumerate() {
                let inputs = [&[Input::Computer][..], &[Input::Computer, Input::Microphone], &[], &[Input::Computer]][i];
                let mut bar = Bar::new(scale, inputs);
                bar.silent = if i == 1 { 3 } else { 0 };
                bar.seconds = 83;
                bar.hover = (i == 1).then_some(Button::Discard);
                bar.asked = (i == 2).then(Instant::now);
                bar.closing = (i == 3).then_some("Saving…");
                let (w, h) = bar.size();
                let dib = Dib::new(w, h).unwrap();
                unsafe {
                    bar.paint(dib.dc);
                    GdiFlush();
                }
                let bgra = dib.pixels().iter().flat_map(|p| p.to_le_bytes()).collect();
                let img = crate::capture::Image { width: w as u32, height: h as u32, bgra };
                let file = std::env::temp_dir().join(format!("snapr-bar-{state}-{scale}.png"));
                std::fs::write(file, output::encode_png(&img, true).unwrap()).unwrap();
            }
        }
    }
}
