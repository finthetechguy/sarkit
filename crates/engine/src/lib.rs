//! Sound archive playback engine.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

pub mod bank;
pub mod envelope;
mod math;
pub mod resample;

pub use bank::{BankSelection, DecodedWave, Program, Region, ResolvedBank};
