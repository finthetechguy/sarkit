//! Convert sequences, banks and waves to and from common formats.
//!
//! This covers MIDI and text MML for sequences, SoundFont 2 and bank TOML for banks, and WAV for audio.
//!
//! # Example
//!
//! ```no_run
//! use sarkit_convert::mml;
//! use sarkit_convert::wav::{self, WavFormat};
//! use sarkit_engine::{RenderOptions, render_sound};
//! use sarkit_format::{Sequence, SoundArchive};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let archive = SoundArchive::from_bytes(&std::fs::read("sound.bcsar")?)?;
//! let (index, sound) = archive.sound_by_name("BGM_TITLE").ok_or("no such sound")?;
//!
//! let sequence = Sequence::from_bytes(archive.file_data(sound.file_id)?)?;
//! print!("{}", mml::listing(&sequence));
//!
//! let options = RenderOptions::default();
//! let rendered = render_sound(&archive, index, &options)?;
//! let bytes = wav::to_bytes(&rendered.samples, options.sample_rate, 2, WavFormat::Pcm16);
//! std::fs::write("title.wav", bytes)?;
//! # Ok(())
//! # }
//! ```

#![deny(missing_docs)]
#![forbid(unsafe_code)]

pub mod asm;
pub mod audio;
pub mod bank_toml;
pub mod bank_xml;
pub mod compile;
pub mod midi;
pub mod mml;
pub mod plan;
pub mod sf2;
pub mod sf2_import;
pub mod smf;
pub mod wav;
pub mod xml;
