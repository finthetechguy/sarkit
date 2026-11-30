//! Desktop audio output for the playback engine.
//!
//! [`Output`] plays a [`Source`] on the default device. The source runs on the audio thread, and [`Output::send`]
//! controls it through a queue that never blocks.
//!
//! # Example
//!
//! ```no_run
//! use std::time::Duration;
//!
//! use sarkit_engine::{RenderOptions, live_sound};
//! use sarkit_format::SoundArchive;
//! use sarkit_output::Output;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let archive = SoundArchive::from_bytes(&std::fs::read("sound.bcsar")?)?;
//! let (index, _) = archive.sound_by_name("BGM_TITLE").ok_or("no such sound")?;
//!
//! let mut options = RenderOptions::default();
//! options.sample_rate = sarkit_output::device_rate()?;
//! let live = live_sound(&archive, index, &options)?;
//! let output = Output::start(move |_| live)?;
//! while !output.ended() {
//!     std::thread::sleep(Duration::from_millis(100));
//! }
//! output.finish();
//! # Ok(())
//! # }
//! ```

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, FromSample, SampleFormat, SizedSample, StreamConfig, SupportedBufferSize};

/// Frames per callback requested from the device, large enough to avoid dropouts on slow machines.
pub const BUFFER_FRAMES: u32 = 2048;

/// Interleaved stereo audio made on the audio thread.
pub trait Source: Send + 'static {
    /// Fills `out` and returns the samples written; fewer than `out.len()` means the source has ended.
    fn fill(&mut self, out: &mut [f32]) -> usize;
}

impl Source for sarkit_engine::Live {
    fn fill(&mut self, out: &mut [f32]) -> usize {
        sarkit_engine::Live::fill(self, out)
    }
}

/// A message to the audio thread.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Command {
    /// Stop making sound and output silence.
    Pause,
    /// Carry on after a pause.
    Resume,
    /// Scale the output by this gain.
    Gain(f32),
}

/// Why output could not start.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The system has no output device.
    NoDevice,
    /// The device rejected the stream.
    Device(DeviceError),
    /// The device uses a sample format this crate cannot write.
    Format(UnsupportedFormat),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NoDevice => write!(f, "no audio output device"),
            Error::Device(e) => write!(f, "audio device: {e}"),
            Error::Format(s) => write!(f, "audio device uses unsupported sample format {s}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Device(e) => Some(e),
            _ => None,
        }
    }
}

fn device_error(e: impl Into<cpal::Error>) -> Error {
    Error::Device(DeviceError(e.into()))
}

/// An error from the audio backend.
#[derive(Debug)]
pub struct DeviceError(cpal::Error);

impl fmt::Display for DeviceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for DeviceError {}

/// A device sample format this crate cannot write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnsupportedFormat(SampleFormat);
impl fmt::Display for UnsupportedFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// State shared with the audio thread through atomics, so neither side waits on the other.
#[derive(Debug, Default)]
struct Shared {
    ended: AtomicBool,
    last_frames: AtomicUsize,
}

/// A running output stream; dropping it stops the sound at once, while [`Output::finish`] lets the tail play.
pub struct Output {
    stream: cpal::Stream,
    commands: rtrb::Producer<Command>,
    shared: Arc<Shared>,
    sample_rate: u32,
}

impl fmt::Debug for Output {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Output")
            .field("sample_rate", &self.sample_rate)
            .finish_non_exhaustive()
    }
}

/// Sample rate of the default output device.
pub fn device_rate() -> Result<u32, Error> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or(Error::NoDevice)?;
    Ok(device
        .default_output_config()
        .map_err(device_error)?
        .sample_rate())
}

/// The audio-thread side: the source, the command queue and a stereo scratch buffer.
struct Callback<S> {
    source: S,
    commands: rtrb::Consumer<Command>,
    shared: Arc<Shared>,
    scratch: Vec<f32>,
    paused: bool,
    gain: f32,
}

impl<S: Source> Callback<S> {
    fn run<T: SizedSample + FromSample<f32>>(&mut self, out: &mut [T], channels: usize) {
        while let Ok(c) = self.commands.pop() {
            match c {
                Command::Pause => self.paused = true,
                Command::Resume => self.paused = false,
                Command::Gain(g) => self.gain = g,
            }
        }
        let frames = out.len() / channels;
        // Growing only happens if the device asks for more than it said it would.
        if self.scratch.len() < frames * 2 {
            self.scratch.resize(frames * 2, 0.0);
        }
        let stereo = &mut self.scratch[..frames * 2];
        stereo.fill(0.0);
        if !self.paused && !self.shared.ended.load(Ordering::Relaxed) {
            let n = self.source.fill(stereo);
            if n < stereo.len() {
                self.shared.ended.store(true, Ordering::Release);
            }
        }
        for (frame, lr) in out.chunks_exact_mut(channels).zip(stereo.chunks_exact(2)) {
            let (l, r) = (lr[0] * self.gain, lr[1] * self.gain);
            if channels == 1 {
                frame[0] = T::from_sample((l + r) * 0.5);
                continue;
            }
            frame[0] = T::from_sample(l);
            frame[1] = T::from_sample(r);
            for s in &mut frame[2..] {
                *s = T::from_sample(0.0f32);
            }
        }
        self.shared.last_frames.store(frames, Ordering::Relaxed);
    }
}

impl Output {
    /// Opens the default device and plays the source that `make` builds for the device's sample rate.
    pub fn start<S: Source>(make: impl FnOnce(u32) -> S) -> Result<Self, Error> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or(Error::NoDevice)?;
        let supported = device.default_output_config().map_err(device_error)?;
        let format = supported.sample_format();
        let mut config: StreamConfig = supported.config();
        if let SupportedBufferSize::Range { min, max } = *supported.buffer_size() {
            config.buffer_size = BufferSize::Fixed(BUFFER_FRAMES.clamp(min, max));
        }
        let sample_rate = config.sample_rate;
        let channels = usize::from(config.channels);
        let (commands, consumer) = rtrb::RingBuffer::new(64);
        let shared = Arc::new(Shared::default());
        let callback = Callback {
            source: make(sample_rate),
            commands: consumer,
            shared: Arc::clone(&shared),
            scratch: vec![0.0; BUFFER_FRAMES as usize * 4],
            paused: false,
            gain: 1.0,
        };
        let stream = match format {
            SampleFormat::F32 => build::<f32, S>(&device, &config, callback, channels)?,
            SampleFormat::I16 => build::<i16, S>(&device, &config, callback, channels)?,
            SampleFormat::U16 => build::<u16, S>(&device, &config, callback, channels)?,
            SampleFormat::I32 => build::<i32, S>(&device, &config, callback, channels)?,
            other => return Err(Error::Format(UnsupportedFormat(other))),
        };
        stream.play().map_err(device_error)?;
        Ok(Self {
            stream,
            commands,
            shared,
            sample_rate,
        })
    }

    /// Output sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Sends `command` to the audio thread; returns false if the queue is full.
    pub fn send(&mut self, command: Command) -> bool {
        self.commands.push(command).is_ok()
    }

    /// True once the source has ended.
    pub fn ended(&self) -> bool {
        self.shared.ended.load(Ordering::Acquire)
    }

    /// Waits for the samples still in the device buffer to play out, then closes the stream.
    pub fn finish(self) {
        let frames = self
            .shared
            .last_frames
            .load(Ordering::Relaxed)
            .max(BUFFER_FRAMES as usize);
        // Two device buffers cover the one playing and the one queued behind it.
        let secs = 2.0 * frames as f64 / f64::from(self.sample_rate.max(1));
        std::thread::sleep(Duration::from_secs_f64(secs) + Duration::from_millis(50));
        let _ = self.stream.pause();
    }
}

fn build<T: SizedSample + FromSample<f32>, S: Source>(
    device: &cpal::Device,
    config: &StreamConfig,
    mut callback: Callback<S>,
    channels: usize,
) -> Result<cpal::Stream, Error> {
    let stream = device
        .build_output_stream::<T, _, _>(
            *config,
            move |out: &mut [T], _| callback.run(out, channels),
            |e| eprintln!("audio stream error: {e}"),
            None,
        )
        .map_err(device_error)?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Ramp(usize);

    impl Source for Ramp {
        fn fill(&mut self, out: &mut [f32]) -> usize {
            let n = out.len().min(self.0 * 2);
            for (i, s) in out[..n].iter_mut().enumerate() {
                *s = if i % 2 == 0 { 0.5 } else { -0.5 };
            }
            self.0 -= n / 2;
            n
        }
    }

    fn callback(frames: usize) -> (Callback<Ramp>, rtrb::Producer<Command>) {
        let (tx, rx) = rtrb::RingBuffer::new(8);
        let cb = Callback {
            source: Ramp(frames),
            commands: rx,
            shared: Arc::new(Shared::default()),
            scratch: Vec::new(),
            paused: false,
            gain: 1.0,
        };
        (cb, tx)
    }

    #[test]
    fn maps_stereo_to_device_channels_and_ends() {
        let (mut cb, _) = callback(3);
        let mut out = [9.0f32; 8];
        cb.run(&mut out, 4);
        assert_eq!(out, [0.5, -0.5, 0.0, 0.0, 0.5, -0.5, 0.0, 0.0]);
        assert!(!cb.shared.ended.load(Ordering::Relaxed));
        let mut mono = [9.0f32; 4];
        cb.run(&mut mono, 1);
        assert_eq!(mono, [0.0, 0.0, 0.0, 0.0]);
        assert!(cb.shared.ended.load(Ordering::Relaxed));
    }

    #[test]
    fn commands_pause_and_scale() {
        let (mut cb, mut tx) = callback(100);
        tx.push(Command::Pause).unwrap();
        let mut out = [1.0f32; 4];
        cb.run(&mut out, 2);
        assert_eq!(out, [0.0; 4]);
        tx.push(Command::Resume).unwrap();
        tx.push(Command::Gain(0.5)).unwrap();
        let mut out = [0i16; 2];
        cb.run(&mut out, 2);
        assert_eq!(out, [8192, -8192]);
    }
}

/// Files read from a folder, such as the one holding the archive; paths that leave the folder count as missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirSource {
    root: std::path::PathBuf,
}

impl DirSource {
    /// Files under `root`.
    pub fn new(root: impl Into<std::path::PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Files next to the archive at `archive`.
    pub fn beside(archive: &std::path::Path) -> Self {
        Self::new(archive.parent().unwrap_or(std::path::Path::new(".")))
    }

    fn path(&self, path: &str) -> Result<std::path::PathBuf, sarkit_engine::FileError> {
        use std::path::Component;
        let rel = std::path::Path::new(path);
        if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(sarkit_engine::FileError::Missing);
        }
        Ok(self.root.join(rel))
    }
}

fn file_error(e: &std::io::Error) -> sarkit_engine::FileError {
    match e.kind() {
        std::io::ErrorKind::NotFound => sarkit_engine::FileError::Missing,
        _ => sarkit_engine::FileError::Failed,
    }
}

impl sarkit_engine::FileSource for DirSource {
    fn size(&mut self, path: &str) -> Result<u64, sarkit_engine::FileError> {
        let meta = std::fs::metadata(self.path(path)?).map_err(|e| file_error(&e))?;
        Ok(meta.len())
    }

    fn read_at(
        &mut self,
        path: &str,
        offset: u64,
        out: &mut [u8],
    ) -> Result<usize, sarkit_engine::FileError> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(self.path(path)?).map_err(|e| file_error(&e))?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| file_error(&e))?;
        let mut n = 0;
        while n < out.len() {
            match file.read(&mut out[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(file_error(&e)),
            }
        }
        Ok(n)
    }

    fn open(&mut self, _path: &str) -> Option<Box<dyn sarkit_engine::FileSource>> {
        // Each read opens the file anew, so a copy reads it just as well.
        Some(Box::new(self.clone()))
    }
}
