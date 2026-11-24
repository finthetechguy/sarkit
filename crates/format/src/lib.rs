//! Read and write sound archive files.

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
pub use stm::Stream;
pub use war::WaveArchive;
pub use wav::Wave;
pub use writer::{Slot, Writer};
pub use wsd::WaveSoundSet;
