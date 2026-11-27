//! Generates the engine's fixed tables into `$OUT_DIR/tables.rs` from their formulas.
//!
//! The maths comes from `libm`, as in the engine itself, so the tables are the same on every host.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::{env, fs};

/// Number of entries in the volume-ratio table: −90.4 to +6.0 dB in tenths.
const VOLUME_STEPS: usize = 965;
/// Index of 0 dB in the volume-ratio table.
const VOLUME_ZERO: i32 = 904;

fn main() {
    let mut out = String::new();

    let sustain: Vec<String> = (0..128).map(|s| sustain_level(s).to_string()).collect();
    writeln!(
        out,
        "pub const SUSTAIN_LEVELS: [i16; 128] = [{}];",
        sustain.join(", ")
    )
    .unwrap();

    let sine: Vec<String> = (0..=32).map(|i| quarter_sine(i).to_string()).collect();
    writeln!(
        out,
        "pub(crate) const LFO_QUARTER_SINE: [i8; 33] = [{}];",
        sine.join(", ")
    )
    .unwrap();

    // `{:?}` prints the shortest text that reads back as the same `f32`.
    let volume: Vec<String> = (0..VOLUME_STEPS as i32)
        .map(|i| format!("{:?}", volume_ratio(i)))
        .collect();
    writeln!(
        out,
        "pub const VOLUME_RATIOS: [f32; {VOLUME_STEPS}] = [{}];",
        volume.join(", ")
    )
    .unwrap();

    let dir = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    fs::write(dir.join("tables.rs"), out).expect("write tables.rs");
    println!("cargo::rerun-if-changed=build.rs");
}

/// Sustain level in tenths of a decibel: `round(400 × log10(s / 127))`, the dB of `(s / 127)²`, with 0 and 1 at −723 and −722.
fn sustain_level(s: i32) -> i16 {
    match s {
        0 | 1 => (-723 + s) as i16,
        _ => libm::round(400.0 * libm::log10(f64::from(s) / 127.0)) as i16,
    }
}

/// Step `i` of 32 of the LFO's quarter-wave: `round(127 × sin(π/2 × i / 32))`.
fn quarter_sine(i: i32) -> i8 {
    libm::round(127.0 * libm::sin(core::f64::consts::FRAC_PI_2 * f64::from(i) / 32.0)) as i8
}

/// Linear ratio at step `i`, `(i − 904) / 10` dB, with step 0 (−90.4 dB) as silence.
///
/// The value is `10^(dB / 20)` written to 9 decimal places, or to 6 significant digits below 1e-4, then read as an `f32`.
fn volume_ratio(i: i32) -> f32 {
    if i == 0 {
        return 0.0;
    }
    let ratio = libm::pow(10.0, f64::from(i - VOLUME_ZERO) / 200.0);
    let text = if ratio < 1e-4 {
        format!("{ratio:.5e}")
    } else {
        format!("{ratio:.9}")
    };
    text.parse().expect("formatted float parses")
}
