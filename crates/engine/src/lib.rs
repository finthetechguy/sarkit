//! Sound archive playback engine.
//!
//! The engine plays sequence, stream and wave sounds from a [`SoundArchive`](sarkit_format::SoundArchive). It does
//! no I/O and starts no threads: the host calls [`Engine::render`] for each buffer, and that call never allocates.
//! The same input, settings and seed give the same output on every platform.
//!
//! # Example
//!
//! ```no_run
//! use sarkit_engine::{Engine, EngineConfig};
//! use sarkit_format::SoundArchive;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let archive = SoundArchive::from_bytes(&std::fs::read("sound.bcsar")?)?;
//! let (index, _) = archive.sound_by_name("BGM_TITLE").ok_or("no such sound")?;
//!
//! let mut config = EngineConfig::default();
//! config.sample_rate = 44_100;
//! let mut engine = Engine::new(archive, config);
//! let handle = engine.play(index)?;
//!
//! // Interleaved stereo, left then right.
//! let mut buffer = vec![0.0f32; 2 * 1024];
//! engine.render(&mut buffer);
//! engine.stop(handle, 500);
//! # Ok(())
//! # }
//! ```

#![deny(missing_docs)]
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

pub mod bank;
pub mod biquad;
pub mod engine;
pub mod envelope;
pub mod lowpass;
pub mod master;
mod math;
pub mod mixer;
pub mod platform;
pub mod quality;
pub mod render;
pub mod resample;
pub mod seq;
pub mod source;
pub mod stream;
mod tables;
pub mod voice;
pub mod wave;

pub use bank::{BankSelection, DecodedWave, Program, Region, ResolvedBank};
pub use engine::{Engine, EngineConfig, Handle, PlayOptions, SoundState};
pub use master::MasterMode;
pub use mixer::{Allocation, Mixer};
pub use platform::PlatformProfile;
pub use quality::Quality;
pub use render::{
    Live, RenderError, RenderOptions, Rendered, live_sound, render_sound, render_test_note,
};
pub use resample::Interpolation;
pub use seq::{Sequencer, TrackMute};
pub use source::{FileError, FileSource, LoadError, MemorySource};
pub use stream::{FileStream, MemoryStream, StreamError, StreamReader, StreamSource};
pub use voice::{Controls, EnvelopeOverrides, Lfo, LfoTarget, Note, Portamento};
