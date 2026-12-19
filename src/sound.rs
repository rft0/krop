//! Sound for recordings: what the PC plays, the microphone, or both (WASAPI).
//!
//! Two things make this less simple than copying samples. Windows sends
//! nothing at all while nothing is playing, and sound devices run on their own
//! clock, slightly faster or slower than the one the video uses. So every
//! packet is placed on a common timeline by its timestamp, and what stays
//! empty is silence.

use std::time::{Duration, Instant};

use windows::core::HRESULT;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

pub const RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;

const TICKS_PER_SECOND: i64 = 10_000_000; // 100 ns units

/// Packets arrive a little after the fact. Sound older than this is complete.
const SETTLED: i64 = RATE as i64 / 10;

/// Bigger differences between timestamp and position are a gap, not drift.
const GAP: i64 = RATE as i64 / 20;
/// Smaller ones aren't worth correcting.
const DRIFT: i64 = RATE as i64 / 200;

/// How often to look for a new default device, such as headphones that were
/// just plugged in, or to try again after an error.
const CHECK_EVERY: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Input {
    /// Whatever comes out of the speakers.
    Computer,
    Microphone,
}

pub struct Sound {
    sources: Vec<Source>,
    mixer: Mixer,
    enumerator: Option<IMMDeviceEnumerator>,
    /// When the recording started, on the clock the timestamps use.
    start: i64,
}

struct Source {
    input: Input,
    stream: Option<Stream>,
    track: Track,
    next_check: Instant,
    /// Why it isn't working, if it never has.
    problem: Option<String>,
    has_worked: bool,
}

struct Stream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    device: String,
}

impl Sound {
    /// Start listening. The calling thread must have COM initialised.
    pub fn open(inputs: &[Input]) -> Sound {
        let enumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok();
        let sources = inputs.iter().map(|&input| Source {
            input,
            stream: None,
            track: Track::default(),
            next_check: Instant::now(),
            problem: None,
            has_worked: false,
        });
        let mut sound = Sound { sources: sources.collect(), mixer: Mixer::default(), enumerator, start: now() };
        sound.check_devices();
        sound
    }

    /// Position zero is now. What was heard before is dropped.
    pub fn start(&mut self) {
        self.start = now();
    }

    pub fn is_working(&self, input: Input) -> bool {
        self.sources.iter().any(|s| s.input == input && s.stream.is_some())
    }

    /// What to tell the user about inputs that never worked.
    pub fn problem(&self) -> Option<String> {
        let problems: Vec<&str> =
            self.sources.iter().filter(|s| !s.has_worked).filter_map(|s| s.problem.as_deref()).collect();
        (!problems.is_empty()).then(|| problems.join(" "))
    }

    /// Collect new sound. Returns the samples that are complete and their
    /// position, counted in frames (one sample per channel) from the start.
    pub fn update(&mut self) -> (i64, Vec<i16>) {
        self.check_devices();
        self.read();
        let settled = (now() - self.start) * RATE as i64 / TICKS_PER_SECOND - SETTLED;
        self.mixer.take(settled)
    }

    /// Everything that's left, so that the sound ends at `length` frames.
    pub fn finish(&mut self, length: i64) -> (i64, Vec<i16>) {
        std::thread::sleep(Duration::from_millis(40)); // the last packets are still on their way
        self.read();
        self.mixer.take(length)
    }

    fn check_devices(&mut self) {
        let Some(enumerator) = &self.enumerator else { return };
        for s in &mut self.sources {
            if Instant::now() < s.next_check {
                continue;
            }
            s.next_check = Instant::now() + CHECK_EVERY;
            let result = unsafe { default_device(enumerator, s.input) }.and_then(|(device, id)| {
                if s.stream.as_ref().is_none_or(|old| old.device != id) {
                    s.stream = None;
                    s.stream = Some(unsafe { Stream::open(&device, id, s.input) }?);
                }
                Ok(())
            });
            match result {
                Ok(()) => s.has_worked = true,
                Err(e) => s.problem = Some(explain(s.input, e.code())),
            }
        }
    }

    fn read(&mut self) {
        for s in &mut self.sources {
            let Some(stream) = &s.stream else { continue };
            if unsafe { stream.read(&mut s.track, &mut self.mixer, self.start) }.is_err() {
                // Unplugged, most likely. `check_devices` finds the next one.
                s.stream = None;
            }
        }
    }
}

unsafe fn default_device(all: &IMMDeviceEnumerator, input: Input) -> windows::core::Result<(IMMDevice, String)> {
    let flow = match input {
        Input::Computer => eRender,
        Input::Microphone => eCapture,
    };
    let device = all.GetDefaultAudioEndpoint(flow, eConsole)?;
    let id = device.GetId()?;
    let text = id.to_string().unwrap_or_default();
    CoTaskMemFree(Some(id.0 as _));
    Ok((device, text))
}

fn explain(input: Input, code: HRESULT) -> String {
    const ACCESS_DENIED: i32 = 0x8007_0005_u32 as i32;
    const NOT_FOUND: i32 = 0x8007_0490_u32 as i32;
    match (input, code.0) {
        (Input::Computer, NOT_FOUND) => "There's no PC sound in it: no speakers or headphones are connected.".into(),
        (Input::Microphone, NOT_FOUND) => "Your voice isn't in it: no microphone is connected.".into(),
        (Input::Microphone, ACCESS_DENIED) => {
            "Your voice isn't in it: Windows blocks the microphone. Look in Settings, Privacy & security, Microphone."
                .into()
        }
        (Input::Computer, c) => format!("There's no PC sound in it: Windows reported an error ({c:#010X})."),
        (Input::Microphone, c) => format!("Your voice isn't in it: Windows reported an error ({c:#010X})."),
    }
}

impl Stream {
    unsafe fn open(device: &IMMDevice, id: String, input: Input) -> windows::core::Result<Stream> {
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let block = CHANNELS * 2;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: CHANNELS as u16,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * block,
            nBlockAlign: block as u16,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        // Let Windows convert from whatever the device uses.
        let mut flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if input == Input::Computer {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        // A roomy buffer, so nothing is lost if encoding a frame takes long.
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, TICKS_PER_SECOND, 0, &format, None)?;
        let capture = client.GetService()?;
        client.Start()?;
        Ok(Stream { client, capture, device: id })
    }

    unsafe fn read(&self, track: &mut Track, mixer: &mut Mixer, start: i64) -> windows::core::Result<()> {
        while self.capture.GetNextPacketSize()? > 0 {
            let (mut data, mut frames, mut flags, mut time) = (std::ptr::null_mut(), 0, 0, 0);
            self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut time))?;
            let has_flag = |f: _AUDCLNT_BUFFERFLAGS| flags & f.0 as u32 != 0;

            let expected = (!has_flag(AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR))
                .then(|| (time as i64 - start) * RATE as i64 / TICKS_PER_SECOND);
            let place = track.place(expected, frames as i64);
            if !has_flag(AUDCLNT_BUFFERFLAGS_SILENT) && frames > 0 {
                let samples = std::slice::from_raw_parts(data as *const i16, (frames * CHANNELS) as usize);
                mixer.add(place.at, &samples[(place.skip * CHANNELS as i64) as usize..]);
            }
            self.capture.ReleaseBuffer(frames)?;
        }
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

/// The clock of the timestamps, in 100 ns units.
fn now() -> i64 {
    let (mut count, mut per_second) = (0, 0);
    unsafe {
        QueryPerformanceCounter(&mut count);
        QueryPerformanceFrequency(&mut per_second);
    }
    (count as i128 * TICKS_PER_SECOND as i128 / per_second.max(1) as i128) as i64
}

// ---------------------------------------------------------------------------
// Timeline
// ---------------------------------------------------------------------------

/// Where the next packet of one source belongs.
#[derive(Default)]
struct Track {
    next: Option<i64>,
}

#[derive(PartialEq, Debug)]
struct Place {
    at: i64,
    /// Frames to leave out at the start of the packet.
    skip: i64,
}

impl Track {
    /// Packets normally follow each other without a gap. If the timestamps say
    /// the device's clock is drifting away, nudge by a single frame, which
    /// can't be heard. If they say there was a pause, leave a gap.
    fn place(&mut self, expected: Option<i64>, frames: i64) -> Place {
        let next = self.next.or(expected).unwrap_or(0);
        let off = expected.map_or(0, |e| e - next);
        let place = match off {
            _ if off > GAP => Place { at: next + off, skip: 0 },
            _ if off < -GAP => Place { at: next, skip: frames.min(-off) },
            _ if off > DRIFT => Place { at: next + 1, skip: 0 },
            _ if off < -DRIFT => Place { at: next, skip: frames.min(1) },
            _ => Place { at: next, skip: 0 },
        };
        self.next = Some(place.at + frames - place.skip);
        place
    }
}

/// Adds sources together. Interleaved samples, starting at frame `start`.
#[derive(Default)]
struct Mixer {
    start: i64,
    samples: Vec<i16>,
}

impl Mixer {
    fn add(&mut self, at: i64, samples: &[i16]) {
        let channels = CHANNELS as i64;
        let late = ((self.start - at).max(0) * channels).min(samples.len() as i64);
        let samples = &samples[late as usize..];
        if samples.is_empty() {
            return;
        }
        let from = ((at - self.start).max(0) * channels) as usize;
        if self.samples.len() < from + samples.len() {
            self.samples.resize(from + samples.len(), 0);
        }
        for (mixed, s) in self.samples[from..].iter_mut().zip(samples) {
            *mixed = mixed.saturating_add(*s);
        }
    }

    /// Remove and return everything before frame `until`, silence included.
    fn take(&mut self, until: i64) -> (i64, Vec<i16>) {
        let start = self.start;
        let frames = (until - start).max(0);
        let len = (frames * CHANNELS as i64) as usize;
        if self.samples.len() < len {
            self.samples.resize(len, 0);
        }
        let rest = self.samples.split_off(len);
        self.start += frames;
        (start, std::mem::replace(&mut self.samples, rest))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_line_up_despite_jitter() {
        let mut t = Track::default();
        assert_eq!(t.place(Some(1000), 480), Place { at: 1000, skip: 0 });
        assert_eq!(t.place(Some(1490), 480), Place { at: 1480, skip: 0 });
        assert_eq!(t.place(Some(1950), 480), Place { at: 1960, skip: 0 });
        assert_eq!(t.place(None, 480), Place { at: 2440, skip: 0 });
    }

    #[test]
    fn pauses_leave_a_gap() {
        let mut t = Track::default();
        t.place(Some(0), 480);
        assert_eq!(t.place(Some(96_000), 480), Place { at: 96_000, skip: 0 });
        assert_eq!(t.place(Some(96_480), 480), Place { at: 96_480, skip: 0 });
        // Back in time: what was already there isn't added twice.
        assert_eq!(t.place(Some(90_000), 480), Place { at: 96_960, skip: 480 });
    }

    #[test]
    fn a_drifting_clock_stays_in_step() {
        // An hour on devices that run 0.01 % fast and slow.
        for per_packet in [480.048, 479.952] {
            let mut t = Track::default();
            for i in 0..360_000 {
                let expected = (i as f64 * per_packet) as i64;
                let place = t.place(Some(expected), 480);
                assert!((place.at - expected).abs() <= DRIFT + 2, "{i}: {place:?}, expected {expected}");
            }
        }
    }

    #[test]
    fn mixing_adds_up_and_fills_with_silence() {
        let mut m = Mixer::default();
        m.add(2, &[10, 20, 30, 40]);
        m.add(3, &[1, 2, 3, 4]);
        m.add(-1, &[9, 9, 5, 6]); // half of it is before the start
        assert_eq!(m.take(3), (0, vec![5, 6, 0, 0, 10, 20]));
        m.add(2, &[7, 7]); // too late, already taken
        assert_eq!(m.take(6), (3, vec![31, 42, 3, 4, 0, 0]));
        assert_eq!(m.take(5), (6, vec![]));
        m.add(6, &[i16::MAX, i16::MIN]);
        m.add(6, &[100, -100]);
        assert_eq!(m.take(7), (6, vec![i16::MAX, i16::MIN]));
    }
}
