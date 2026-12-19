//! Live screen grabbing for recordings.
//!
//! Frames come from the graphics card (DXGI desktop duplication), one source
//! per monitor the area touches, put together in a single bitmap. Where that
//! isn't available, such as on a rotated monitor or over remote desktop, that
//! part is copied with GDI instead, which is slower but always works.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::time::{Duration, Instant};

use windows::core::{Interface, HRESULT};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED};
use windows::Win32::Graphics::Dxgi::*;
use windows_sys::Win32::Graphics::Gdi::{BitBlt, DeleteObject, GdiFlush, GetDC, ReleaseDC, CAPTUREBLT, SRCCOPY};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetIconInfo, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, HCURSOR, ICONINFO,
};

use crate::capture::Dib;
use crate::ui::R;
use crate::util::load;

type CreateFactory = unsafe extern "system" fn(*const windows::core::GUID, *mut *mut c_void) -> HRESULT;
type CreateDevice = unsafe extern "system" fn(
    *mut c_void, i32, *mut c_void, u32, *const c_void, u32, u32, *mut *mut c_void, *mut i32, *mut *mut c_void,
) -> HRESULT;

/// How often to try the graphics card again after losing it, for example
/// because the resolution changed or Windows showed a permission prompt.
const RETRY_EVERY: Duration = Duration::from_millis(500);
const MAX_RETRIES: u32 = 40;

pub struct Grabber {
    /// Virtual-screen coordinates.
    area: R,
    /// The screen without the cursor, kept up to date with what changed.
    clean: Dib,
    /// The finished frame: `clean` plus the cursor.
    frame: Dib,
    sources: Vec<Source>,
    retry: Option<(Instant, u32)>,
    show_cursor: bool,
    cursor: Cursor,
}

enum Source {
    Card(CardSource),
    Gdi(R),
}

#[derive(Clone, Copy, PartialEq, Default)]
struct Cursor {
    /// Null when hidden or not wanted.
    handle: usize,
    x: i32,
    y: i32,
}

impl Grabber {
    pub fn new(area: R, show_cursor: bool) -> Option<Grabber> {
        let mut g = Grabber {
            area,
            clean: Dib::new(area.w(), area.h())?,
            frame: Dib::new(area.w(), area.h())?,
            sources: Vec::new(),
            retry: None,
            show_cursor,
            cursor: Cursor::default(),
        };
        g.open_sources();
        g.retry = None; // what doesn't work from the start isn't going to
        g.compose();
        Some(g)
    }

    /// Bring the frame up to date. False if nothing changed since the last call.
    pub fn update(&mut self) -> bool {
        if let Some((when, tries)) = self.retry {
            if Instant::now() >= when {
                self.open_sources();
                let all_good = self.sources.iter().all(|s| matches!(s, Source::Card(_)));
                let again = !all_good && tries < MAX_RETRIES;
                self.retry = again.then(|| (Instant::now() + RETRY_EVERY, tries + 1));
            }
        }

        let mut changed = false;
        let mut lost = false;
        for source in &mut self.sources {
            match source {
                Source::Card(card) => match card.update(&mut self.clean, self.area) {
                    Ok(c) => changed |= c,
                    Err(_) => lost = true,
                },
                Source::Gdi(part) => changed |= copy_with_gdi(&self.clean, self.area, *part),
            }
        }
        if lost {
            // Until it's back, the recording shows the last picture.
            self.sources.clear();
            self.retry = Some((Instant::now() + RETRY_EVERY, 0));
        }

        let cursor = if self.show_cursor { Cursor::now() } else { Cursor::default() };
        if changed || cursor != self.cursor {
            self.cursor = cursor;
            self.compose();
            return true;
        }
        false
    }

    /// The current frame, top-down 0x00RRGGBB.
    pub fn pixels(&self) -> &[u32] {
        self.frame.pixels()
    }

    fn compose(&mut self) {
        unsafe {
            BitBlt(self.frame.dc, 0, 0, self.area.w(), self.area.h(), self.clean.dc, 0, 0, SRCCOPY);
            self.cursor.draw(&self.frame, self.area);
            GdiFlush();
        }
    }

    fn open_sources(&mut self) {
        // Windows allows one duplication per monitor, so let go of the old ones first.
        self.sources.clear();
        copy_with_gdi(&self.clean, self.area, self.area);
        self.sources = unsafe { card_sources(self.area) }.unwrap_or_else(|| vec![Source::Gdi(self.area)]);
    }
}

/// Copy `part` of the screen into `to`, which shows `area`.
fn copy_with_gdi(to: &Dib, area: R, part: R) -> bool {
    unsafe {
        let screen = GetDC(null_mut());
        let (x, y) = (part.l - area.l, part.t - area.t);
        let ok = BitBlt(to.dc, x, y, part.w(), part.h(), screen, part.l, part.t, SRCCOPY | CAPTUREBLT);
        GdiFlush();
        ReleaseDC(null_mut(), screen);
        ok != 0
    }
}

impl Cursor {
    fn now() -> Cursor {
        unsafe {
            let mut info: CURSORINFO = zeroed();
            info.cbSize = size_of::<CURSORINFO>() as u32;
            if GetCursorInfo(&mut info) == 0 || info.flags != CURSOR_SHOWING {
                return Cursor::default();
            }
            Cursor { handle: info.hCursor as usize, x: info.ptScreenPos.x, y: info.ptScreenPos.y }
        }
    }

    unsafe fn draw(&self, to: &Dib, area: R) {
        let handle = self.handle as HCURSOR;
        let mut info: ICONINFO = zeroed();
        // Fails for a null handle, and if the app just destroyed its cursor.
        if GetIconInfo(handle, &mut info) == 0 {
            return;
        }
        let x = self.x - area.l - info.xHotspot as i32;
        let y = self.y - area.t - info.yHotspot as i32;
        DrawIconEx(to.dc, x, y, handle, 0, 0, 0, null_mut(), DI_NORMAL);
        DeleteObject(info.hbmMask);
        if !info.hbmColor.is_null() {
            DeleteObject(info.hbmColor);
        }
    }
}

// ---------------------------------------------------------------------------
// Graphics card
// ---------------------------------------------------------------------------

struct CardSource {
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    /// A texture the processor can read, the size of `part`.
    staging: ID3D11Texture2D,
    /// The part of the recorded area on this monitor, in virtual-screen coordinates.
    part: R,
    /// The monitor's top-left corner.
    origin: (i32, i32),
}

/// One source per monitor that `area` touches.
unsafe fn card_sources(area: R) -> Option<Vec<Source>> {
    let create_factory: CreateFactory = load("dxgi.dll", c"CreateDXGIFactory1")?;
    let mut raw = null_mut();
    create_factory(&IDXGIFactory1::IID, &mut raw).ok().ok()?;
    let factory = IDXGIFactory1::from_raw(raw);

    let mut sources = Vec::new();
    let mut a = 0;
    while let Ok(adapter) = factory.EnumAdapters1(a) {
        a += 1;
        let mut o = 0;
        while let Ok(output) = adapter.EnumOutputs(o) {
            o += 1;
            let Ok(desc) = output.GetDesc() else { continue };
            let d = desc.DesktopCoordinates;
            let monitor = R::new(d.left, d.top, d.right, d.bottom);
            let part = area.intersect(&monitor);
            if !desc.AttachedToDesktop.as_bool() || part.is_empty() {
                continue;
            }
            let upright = matches!(desc.Rotation, DXGI_MODE_ROTATION_IDENTITY | DXGI_MODE_ROTATION_UNSPECIFIED);
            let card = if upright { CardSource::open(&adapter, &output, monitor, part) } else { None };
            sources.push(card.map_or(Source::Gdi(part), Source::Card));
        }
    }
    (!sources.is_empty()).then_some(sources)
}

impl CardSource {
    unsafe fn open(adapter: &IDXGIAdapter1, output: &IDXGIOutput, monitor: R, part: R) -> Option<CardSource> {
        let create_device: CreateDevice = load("d3d11.dll", c"D3D11CreateDevice")?;
        let (mut device, mut context) = (null_mut(), null_mut());
        create_device(
            adapter.as_raw(), 0, // D3D_DRIVER_TYPE_UNKNOWN: use the given adapter
            null_mut(), D3D11_CREATE_DEVICE_BGRA_SUPPORT.0, std::ptr::null(), 0,
            D3D11_SDK_VERSION, &mut device, null_mut(), &mut context,
        )
        .ok()
        .ok()?;
        let device = ID3D11Device::from_raw(device);
        let context = ID3D11DeviceContext::from_raw(context);

        let duplication = output.cast::<IDXGIOutput1>().ok()?.DuplicateOutput(&device).ok()?;

        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: part.w() as u32,
            Height: part.h() as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        desc.SampleDesc.Count = 1;
        let mut staging = None;
        device.CreateTexture2D(&desc, None, Some(&mut staging)).ok()?;

        Some(CardSource { context, duplication, staging: staging?, part, origin: (monitor.l, monitor.t) })
    }

    /// Copy a new picture into `to`, if there is one. An error means the
    /// duplication is gone and has to be opened again.
    fn update(&mut self, to: &mut Dib, area: R) -> windows::core::Result<bool> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            match self.duplication.AcquireNextFrame(0, &mut info, &mut resource) {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
                other => other?,
            }
            // A present time of zero means only the cursor moved.
            let copied = match resource {
                Some(r) if info.LastPresentTime != 0 => self.copy(&r, to, area).map(|()| true),
                _ => Ok(false),
            };
            self.duplication.ReleaseFrame()?;
            copied
        }
    }

    unsafe fn copy(&self, resource: &IDXGIResource, to: &mut Dib, area: R) -> windows::core::Result<()> {
        let texture: ID3D11Texture2D = resource.cast()?;
        let region = D3D11_BOX {
            left: (self.part.l - self.origin.0) as u32,
            top: (self.part.t - self.origin.1) as u32,
            right: (self.part.r - self.origin.0) as u32,
            bottom: (self.part.b - self.origin.1) as u32,
            front: 0,
            back: 1,
        };
        self.context.CopySubresourceRegion(&self.staging, 0, 0, 0, 0, &texture, 0, Some(&region));

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        self.context.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let (x, y) = ((self.part.l - area.l) as usize, (self.part.t - area.t) as usize);
        let (w, stride) = (self.part.w() as usize, area.w() as usize);
        let pixels = to.pixels_mut();
        for row in 0..self.part.h() as usize {
            let from = (mapped.pData as *const u8).add(row * mapped.RowPitch as usize) as *const u32;
            let start = (y + row) * stride + x;
            pixels[start..start + w].copy_from_slice(std::slice::from_raw_parts(from, w));
        }
        self.context.Unmap(&self.staging, 0);
        Ok(())
    }
}
