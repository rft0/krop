//! Writing MP4 files (H.264 and AAC) with Media Foundation, the encoder in Windows.
//!
//! The Media Foundation libraries are loaded when a recording starts rather
//! than linked: "N" editions of Windows don't have them, and Snapr should
//! still start there. It also keeps them out of memory while idle.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;

use windows::core::{Interface, GUID, HRESULT, PCWSTR};
use windows::Win32::Media::MediaFoundation::*;

use crate::sound::{CHANNELS, RATE};
use crate::util::{load, wide};

/// Encoders don't accept pictures smaller than this.
pub const MIN_SIDE: i32 = 64;

const TICKS_PER_SECOND: i64 = 10_000_000; // 100 ns units

#[derive(Clone, Copy)]
pub struct Format {
    /// Both must be even.
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Bits per second.
    pub bitrate: u32,
    /// Whether the file gets a sound track.
    pub sound: bool,
}

/// One of the bitrates the AAC encoder in Windows supports: 160 kbit/s.
const SOUND_BYTES_PER_SECOND: u32 = 20_000;

/// The few functions we need; everything else goes through COM interfaces.
struct Library {
    startup: unsafe extern "system" fn(u32, u32) -> HRESULT,
    shutdown: unsafe extern "system" fn() -> HRESULT,
    create_attributes: unsafe extern "system" fn(*mut *mut c_void, u32) -> HRESULT,
    create_media_type: unsafe extern "system" fn(*mut *mut c_void) -> HRESULT,
    create_sample: unsafe extern "system" fn(*mut *mut c_void) -> HRESULT,
    create_buffer: unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT,
    create_writer: unsafe extern "system" fn(PCWSTR, *mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT,
}

impl Library {
    unsafe fn load() -> Option<Library> {
        Some(Library {
            startup: load("mfplat.dll", c"MFStartup")?,
            shutdown: load("mfplat.dll", c"MFShutdown")?,
            create_attributes: load("mfplat.dll", c"MFCreateAttributes")?,
            create_media_type: load("mfplat.dll", c"MFCreateMediaType")?,
            create_sample: load("mfplat.dll", c"MFCreateSample")?,
            create_buffer: load("mfplat.dll", c"MFCreateMemoryBuffer")?,
            create_writer: load("mfreadwrite.dll", c"MFCreateSinkWriterFromURL")?,
        })
    }
}

/// Call a function that returns a COM object through its last argument.
unsafe fn create<T: Interface>(f: impl FnOnce(*mut *mut c_void) -> HRESULT) -> windows::core::Result<T> {
    let mut raw = null_mut();
    f(&mut raw).ok()?;
    Ok(T::from_raw(raw))
}

/// A converted picture, ready to be written any number of times.
pub struct Frame(IMFMediaBuffer);

pub struct Mp4Writer {
    writer: Option<IMFSinkWriter>,
    stream: u32,
    sound_stream: u32,
    format: Format,
    library: Library,
}

impl Mp4Writer {
    /// Opens `path` for writing, replacing what's there. The calling thread
    /// must have COM initialised.
    pub fn create(path: &Path, format: Format) -> Result<Mp4Writer, String> {
        unsafe {
            let library = Library::load().ok_or(
                "This edition of Windows has no video encoder. Install the free \"Media Feature Pack\" from Microsoft and try again.",
            )?;
            (library.startup)(MF_VERSION, MFSTARTUP_FULL)
                .ok()
                .map_err(|e| format!("Windows couldn't start its video encoder ({:#010X}).", e.code().0))?;
            let mut mp4 = Mp4Writer { writer: None, stream: 0, sound_stream: 0, format, library };

            // The graphics card's encoder is faster, but pickier about sizes.
            let opened = mp4.open(path, true).or_else(|_| mp4.open(path, false));
            match opened {
                Ok(()) => Ok(mp4),
                Err(_) if format.width > 4096 || format.height > 2304 => {
                    Err("This area is too large to record. Try one up to 4096 × 2304 pixels.".into())
                }
                Err(e) => Err(format!("Windows couldn't start its video encoder ({:#010X}).", e.code().0)),
            }
        }
    }

    #[cfg(test)]
    fn create_software(path: &Path, format: Format) -> Mp4Writer {
        unsafe {
            let library = Library::load().unwrap();
            (library.startup)(MF_VERSION, MFSTARTUP_FULL).unwrap();
            let mut mp4 = Mp4Writer { writer: None, stream: 0, sound_stream: 0, format, library };
            mp4.open(path, false).unwrap();
            mp4
        }
    }

    unsafe fn open(&mut self, path: &Path, hardware: bool) -> windows::core::Result<()> {
        let f = self.format;
        let lib = &self.library;
        let attributes: IMFAttributes = create(|p| (lib.create_attributes)(p, 1))?;
        attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, hardware as u32)?;

        let url = wide(&path.display().to_string());
        let writer: IMFSinkWriter =
            create(|p| (lib.create_writer)(PCWSTR(url.as_ptr()), null_mut(), attributes.as_raw(), p))?;

        let output = self.video_type(&MFVideoFormat_H264)?;
        output.SetUINT32(&MF_MT_AVG_BITRATE, f.bitrate)?;
        output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
        output.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, f.fps * 2)?; // so seeking is quick
        let stream = writer.AddStream(&output)?;

        let input = self.video_type(&MFVideoFormat_NV12)?;
        input.SetUINT32(&MF_MT_DEFAULT_STRIDE, f.width)?;
        writer.SetInputMediaType(stream, &input, None)?;

        if f.sound {
            let output = self.sound_type(&MFAudioFormat_AAC, SOUND_BYTES_PER_SECOND)?;
            self.sound_stream = writer.AddStream(&output)?;
            let input = self.sound_type(&MFAudioFormat_PCM, RATE * CHANNELS * 2)?;
            input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, CHANNELS * 2)?;
            writer.SetInputMediaType(self.sound_stream, &input, None)?;
        }
        writer.BeginWriting()?;

        self.writer = Some(writer);
        self.stream = stream;
        Ok(())
    }

    /// What the input and output have in common.
    unsafe fn video_type(&self, subtype: &GUID) -> windows::core::Result<IMFMediaType> {
        let f = self.format;
        let t: IMFMediaType = create(|p| (self.library.create_media_type)(p))?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, (f.width as u64) << 32 | f.height as u64)?;
        t.SetUINT64(&MF_MT_FRAME_RATE, (f.fps as u64) << 32 | 1)?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        // Say how the colours were converted, so players reverse it correctly.
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(t)
    }

    unsafe fn sound_type(&self, subtype: &GUID, bytes_per_second: u32) -> windows::core::Result<IMFMediaType> {
        let t: IMFMediaType = create(|p| (self.library.create_media_type)(p))?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_second)?;
        Ok(t)
    }

    /// Convert a top-down 0x00RRGGBB picture.
    pub fn frame(&self, pixels: &[u32]) -> Result<Frame, String> {
        let (w, h) = (self.format.width as usize, self.format.height as usize);
        self.buffer(w * h * 3 / 2, |out| to_nv12(pixels, w, h, out)).map(Frame).map_err(write_error)
    }

    fn buffer(&self, size: usize, fill: impl FnOnce(&mut [u8])) -> windows::core::Result<IMFMediaBuffer> {
        unsafe {
            let buffer: IMFMediaBuffer = create(|p| (self.library.create_buffer)(size as u32, p))?;
            let mut data = null_mut();
            buffer.Lock(&mut data, None, None)?;
            fill(std::slice::from_raw_parts_mut(data, size));
            buffer.Unlock()?;
            buffer.SetCurrentLength(size as u32)?;
            Ok(buffer)
        }
    }

    /// Show `frame` at position `index`, counted in frames from the start.
    /// Indexes must go up, but may skip.
    pub fn write(&self, frame: &Frame, index: i64) -> Result<(), String> {
        let at = |i: i64| i * TICKS_PER_SECOND / self.format.fps as i64;
        self.write_sample(self.stream, &frame.0, at(index), at(index + 1)).map_err(write_error)
    }

    /// Add interleaved 16-bit samples. `position` counts frames, one sample
    /// per channel, from the start, and must continue where the last call ended.
    pub fn write_sound(&self, position: i64, samples: &[i16]) -> Result<(), String> {
        if samples.is_empty() || !self.format.sound {
            return Ok(());
        }
        let at = |i: i64| i * TICKS_PER_SECOND / RATE as i64;
        let end = position + samples.len() as i64 / CHANNELS as i64;
        self.buffer(samples.len() * 2, |out| {
            for (bytes, s) in out.chunks_exact_mut(2).zip(samples) {
                bytes.copy_from_slice(&s.to_le_bytes());
            }
        })
        .and_then(|buffer| self.write_sample(self.sound_stream, &buffer, at(position), at(end)))
        .map_err(write_error)
    }

    fn write_sample(&self, stream: u32, buffer: &IMFMediaBuffer, from: i64, to: i64) -> windows::core::Result<()> {
        let Some(writer) = &self.writer else { return Ok(()) };
        unsafe {
            let sample: IMFSample = create(|p| (self.library.create_sample)(p))?;
            sample.AddBuffer(buffer)?;
            sample.SetSampleTime(from)?;
            sample.SetSampleDuration(to - from)?;
            writer.WriteSample(stream, &sample)
        }
    }

    /// Complete the file. Without this, it can't be played.
    pub fn finish(mut self) -> Result<(), String> {
        match self.writer.take() {
            Some(writer) => unsafe { writer.Finalize() }.map_err(write_error),
            None => Ok(()),
        }
    }
}

impl Drop for Mp4Writer {
    fn drop(&mut self) {
        self.writer = None; // before the library it belongs to shuts down
        unsafe {
            let _ = (self.library.shutdown)();
        }
    }
}

fn write_error(e: windows::core::Error) -> String {
    const DISK_FULL: i32 = 0x8007_0070_u32 as i32;
    if e.code().0 == DISK_FULL {
        return "The disk is full.".into();
    }
    format!("Writing the video failed ({:#010X}).", e.code().0)
}

/// RGB to the format video encoders work with: full-size brightness, then
/// colour at half size in each direction. BT.709, limited range.
fn to_nv12(pixels: &[u32], w: usize, h: usize, out: &mut [u8]) {
    let (luma, chroma) = out.split_at_mut(w * h);
    let rgb = |p: u32| (((p >> 16) & 0xFF) as i32, ((p >> 8) & 0xFF) as i32, (p & 0xFF) as i32);

    for (y, &p) in luma.iter_mut().zip(pixels) {
        let (r, g, b) = rgb(p);
        *y = (16 + ((47 * r + 157 * g + 16 * b + 128) >> 8)) as u8;
    }
    for (uv_row, rows) in chroma.chunks_exact_mut(w).zip(pixels.chunks_exact(w * 2)) {
        let (top, bottom) = rows.split_at(w);
        for ((uv, t), b) in uv_row.chunks_exact_mut(2).zip(top.chunks_exact(2)).zip(bottom.chunks_exact(2)) {
            let (mut r, mut g, mut bl) = (0, 0, 0);
            for p in [t[0], t[1], b[0], b[1]] {
                let c = rgb(p);
                r += c.0;
                g += c.1;
                bl += c.2;
            }
            // The sums are four pixels, hence 10 bits instead of 8.
            uv[0] = (128 + ((-26 * r - 86 * g + 112 * bl + 512) >> 10)) as u8;
            uv[1] = (128 + ((112 * r - 102 * g - 10 * bl + 512) >> 10)) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    fn one_color(p: u32) -> (u8, u8, u8) {
        let mut out = [0; 6];
        to_nv12(&[p; 4], 2, 2, &mut out);
        assert!(out[..4].iter().all(|&y| y == out[0]));
        (out[0], out[4], out[5])
    }

    #[test]
    fn colors_convert_to_the_standard_values() {
        assert_eq!(one_color(0x000000), (16, 128, 128));
        assert_eq!(one_color(0xFFFFFF), (235, 128, 128));
        assert_eq!(one_color(0x808080), (126, 128, 128));
        // BT.709 reference: red 63/102/240, green 173/42/26, blue 32/240/118.
        let near = |a: (u8, u8, u8), b: (u8, u8, u8)| {
            a.0.abs_diff(b.0) <= 1 && a.1.abs_diff(b.1) <= 1 && a.2.abs_diff(b.2) <= 1
        };
        assert!(near(one_color(0xFF0000), (63, 102, 240)), "{:?}", one_color(0xFF0000));
        assert!(near(one_color(0x00FF00), (173, 42, 26)), "{:?}", one_color(0x00FF00));
        assert!(near(one_color(0x0000FF), (32, 240, 118)), "{:?}", one_color(0x0000FF));
    }

    /// Half a second of nothing, then a white picture and a tone at the same
    /// moment. Check with ffmpeg that they still start together in the file.
    #[test]
    fn writes_sound_in_step() {
        unsafe {
            CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as _);
        }
        let dir = std::env::temp_dir().join("snapr-encode-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sync.mp4");
        let format = Format { width: 320, height: 240, fps: 60, bitrate: 2_000_000, sound: true };
        let mp4 = Mp4Writer::create(&path, format).unwrap();
        let (black, white) = (mp4.frame(&[0; 320 * 240]).unwrap(), mp4.frame(&[0xFFFFFF; 320 * 240]).unwrap());
        for i in 0..60i64 {
            mp4.write(if i < 30 { &black } else { &white }, i).unwrap();
            let samples: Vec<i16> = (i * 800..(i + 1) * 800)
                .flat_map(|n| {
                    let s = if n < 24_000 { 0.0 } else { (n as f32 * 0.13).sin() * 12_000.0 };
                    [s as i16; 2]
                })
                .collect();
            mp4.write_sound(i * 800, &samples).unwrap();
        }
        mp4.finish().unwrap();
        assert!(std::fs::read(&path).unwrap().windows(4).any(|b| b == b"mp4a"));
    }

    /// Writes short clips at awkward sizes, with and without the graphics card.
    #[test]
    fn writes_complete_files() {
        unsafe {
            CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as _);
        }
        let dir = std::env::temp_dir().join("snapr-encode-test");
        std::fs::create_dir_all(&dir).unwrap();
        for (w, h) in [(64, 64), (130, 70), (602, 402), (1920, 1080)] {
            for software in [false, true] {
                let path = dir.join(format!("{w}x{h}-{}.mp4", if software { "cpu" } else { "auto" }));
                let format = Format { width: w, height: h, fps: 30, bitrate: 2_000_000, sound: false };
                let mp4 = if software {
                    Mp4Writer::create_software(&path, format)
                } else {
                    Mp4Writer::create(&path, format).unwrap()
                };
                for i in 0..30 {
                    // Four coloured quarters and a white bar moving right.
                    let px: Vec<u32> = (0..w * h)
                        .map(|n| match (n % w, n / w) {
                            (x, _) if x / 4 == i * (w / 4) / 30 => 0xFFFFFF,
                            (x, y) => [0xFF0000, 0x00FF00, 0x0000FF, 0x808080][((y * 2 / h) * 2 + x * 2 / w) as usize],
                        })
                        .collect();
                    mp4.write(&mp4.frame(&px).unwrap(), i as i64).unwrap();
                }
                mp4.finish().unwrap();
                let file = std::fs::read(&path).unwrap();
                assert_eq!(&file[4..8], b"ftyp");
                assert!(file.windows(4).any(|b| b == b"moov"), "{} is incomplete", path.display());
            }
        }
    }
}
