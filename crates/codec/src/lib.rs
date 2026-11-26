//! Sample codecs: PCM, DSP-ADPCM and IMA-ADPCM, with decoders and encoders.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod dsp;
pub mod ima;
pub mod pcm;

use core::fmt;

pub use dsp::{DspDecoder, DspEncoder, DspHistory};
pub use ima::{ImaDecoder, ImaEncoder, ImaState};

/// Byte order of 16-bit samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ByteOrder {
    /// Least significant byte first.
    Little,
    /// Most significant byte first.
    Big,
}

/// A decode failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The input ends before the requested samples.
    Truncated {
        /// Bytes needed.
        needed: usize,
        /// Bytes given.
        have: usize,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Truncated { needed, have } => {
                write!(f, "sample data too short: needs {needed} bytes, has {have}")
            }
        }
    }
}

impl core::error::Error for Error {}

/// Result of a decode.
pub type Result<T> = core::result::Result<T, Error>;

fn check_len(data: &[u8], needed: usize) -> Result<()> {
    if data.len() < needed {
        return Err(Error::Truncated {
            needed,
            have: data.len(),
        });
    }
    Ok(())
}
