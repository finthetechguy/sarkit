//! Sound archive playback engine.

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
pub use quality::Quality;
pub use render::{
    Live, RenderError, RenderOptions, Rendered, live_sound, render_sound, render_test_note,
};
pub use resample::Interpolation;
pub use seq::{Sequencer, TrackMute};
pub use source::{FileError, FileSource, LoadError, MemorySource};
pub use stream::{FileStream, MemoryStream, StreamError, StreamReader, StreamSource};
pub use voice::{Controls, EnvelopeOverrides, Lfo, LfoTarget, Note, Portamento};
