//! Read and write sound archive files.
//!
//! Every file type is a lossless model: writing a parsed file gives back the same bytes, so an edit changes only
//! what it means to change. Parsers never panic on bad input; they return an [`Error`] with the offset and the path
//! of the structure that failed.
//!
//! # Example
//!
//! ```no_run
//! use sarkit_format::SoundArchive;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let bytes = std::fs::read("sound.bcsar")?;
//! let archive = SoundArchive::from_bytes(&bytes)?;
//! let (index, sound) = archive.sound_by_name("BGM_TITLE").ok_or("no such sound")?;
//! println!("sound {index} is a {:?} sound", sound.kind());
//! assert_eq!(archive.to_bytes()?, bytes);
//! # Ok(())
//! # }
//! ```

#![deny(missing_docs)]
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod bnk;
pub mod common;
pub mod error;
pub mod grp;
pub mod reader;
pub mod sar;
pub mod seq;
pub mod stm;
pub mod war;
pub mod wav;
pub mod writer;
pub mod wsd;

pub use bnk::Bank;
pub use common::{FileHeader, FileKind, Flavor, ItemId, Reference, ReferenceTable, SizedReference};
pub use error::{Context, Error, ErrorKind, PathSeg, Result};
pub use grp::Group;
pub use reader::{Endian, Reader};
pub use sar::{Info, SoundArchive, SoundKind, Strg};
pub use seq::Sequence;
pub use stm::{Stream, StreamPrefetch};
pub use war::WaveArchive;
pub use wav::Wave;
pub use writer::{Slot, Writer};
pub use wsd::WaveSoundSet;
