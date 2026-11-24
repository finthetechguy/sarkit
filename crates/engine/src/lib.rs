//! Sound archive playback engine.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod bank;

pub use bank::{BankSelection, DecodedWave, Program, Region, ResolvedBank};
