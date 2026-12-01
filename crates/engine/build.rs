//! Generates the engine's fixed tables into `$OUT_DIR/tables.rs` from their formulas.
//!
//! The maths comes from `libm`, as in the engine itself, so the tables are the same on every host.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::{env, fs};

/// Per-frame attack rates, in 256ths, for attack 109 to 126. These fast attacks don't follow `255 − attack`.
const FAST_ATTACK_RATES: [u8; 18] = [
    143, 137, 132, 127, 123, 116, 109, 100, 92, 84, 73, 63, 51, 38, 26, 14, 5, 1,
];

/// Number of entries in the volume-ratio table: −90.4 to +6.0 dB in tenths.
const VOLUME_STEPS: usize = 965;
/// Index of 0 dB in the volume-ratio table.
const VOLUME_ZERO: i32 = 904;

/// Sample rate the 3DS biquad presets are designed for.
const BIQUAD_RATE: f64 = 32000.0;
/// Sample rate of the second biquad set on Switch.
const BIQUAD_RATE_48K: f64 = 48000.0;
/// Pass-band ripple of the biquad presets, in decibels.
const BIQUAD_RIPPLE_DB: f64 = 0.5;
/// Band-pass coefficients `(table, row, column, value)` that sit on a rounding tie and round the other way.
const BIQUAD_TIES: [(&str, usize, usize, i16); 3] = [
    ("BIQUAD_BAND_PASS_512", 79, 3, 24150),
    ("BIQUAD_BAND_PASS_512", 89, 3, 25888),
    ("BIQUAD_BAND_PASS_1024", 40, 4, -572),
];

fn main() {
    let mut out = String::new();

    let sustain: Vec<String> = (0..128).map(|s| sustain_level(s).to_string()).collect();
    writeln!(
        out,
        concat!(
            "/// Sustain levels in tenths of a decibel, indexed by the sustain parameter: `round(400 × log10(s / 127))`, the level\n",
            "/// of `(s / 127)²`, with parameters 0 and 1 at −723 and −722.\n",
            "pub const SUSTAIN_LEVELS: [i16; 128] = [{}];",
        ),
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
        concat!(
            "/// Linear ratio at each tenth of a decibel from −90.4 dB (index 0, exactly 0) to +6.0 dB (index 964), 0 dB at index\n",
            "/// 904: `10^(dB / 20)` written to 9 decimal places, or to 6 significant digits below 1e-4, and read as an `f32`.\n",
            "pub const VOLUME_RATIOS: [f32; {VOLUME_STEPS}] = [{}];",
        ),
        volume.join(", "),
        VOLUME_STEPS = VOLUME_STEPS,
    )
    .unwrap();

    // `{:?}` prints the shortest text that reads back as the same `f32`.
    let attack: Vec<String> = (0..128u8)
        .map(|a| format!("{:?}", attack_coefficient(a)))
        .collect();
    writeln!(
        out,
        concat!(
            "/// Per-millisecond attack multipliers, indexed by the attack parameter: the fifth root of a per-frame rate `m / 256`,\n",
            "/// written to 7 decimal places and read as an `f32`. `m` is `255 − attack` up to attack 108, a fixed list of faster\n",
            "/// rates for 109 to 126, and 0 for the instant attack 127.\n",
            "pub const ATTACK_COEFFICIENTS: [f32; 128] = [{}];",
        ),
        attack.join(", ")
    )
    .unwrap();

    write_biquads(&mut out, "", BIQUAD_RATE, |x| libm::floor(x + 0.5));
    // The 48 kHz set adds 0.5 and drops the fraction, so negative values round toward zero.
    write_biquads(&mut out, "_48K", BIQUAD_RATE_48K, |x| libm::trunc(x + 0.5));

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

/// Per-millisecond attack multiplier for attack `a`: the fifth root of the per-frame rate `m / 256`, written to 7
/// decimal places, then read as an `f32`.
///
/// `m` is `255 − a` up to attack 108, then [`FAST_ATTACK_RATES`], then 0 for the instant attack 127.
fn attack_coefficient(a: u8) -> f32 {
    let m = match a {
        0..=108 => 255 - u32::from(a),
        109..=126 => u32::from(FAST_ATTACK_RATES[usize::from(a - 109)]),
        _ => 0,
    };
    let coef = libm::pow(f64::from(m) / 256.0, 0.2);
    format!("{coef:.7}")
        .parse()
        .expect("formatted float parses")
}

fn exp2(x: f64) -> f64 {
    libm::pow(2.0, x)
}

/// Writes the five biquad tables designed for `rate`, each name ending in `suffix`.
fn write_biquads(out: &mut String, suffix: &str, rate: f64, round: fn(f64) -> f64) {
    let low_pass = (0..112).map(|i| low_pass(rate, 8192.0 * exp2(-f64::from(i - 15) / 16.0)));
    write_biquad(out, &format!("BIQUAD_LOW_PASS{suffix}"), round, low_pass);
    let high_pass = (0..97).map(|i| high_pass(rate, 128.0 * exp2(f64::from(i) / 16.0)));
    write_biquad(out, &format!("BIQUAD_HIGH_PASS{suffix}"), round, high_pass);
    let band_pass_512 =
        (0..122).map(|i| band_pass(rate, 32.0 * exp2(f64::from(i) / 32.0), top_edge(i)));
    write_biquad(
        out,
        &format!("BIQUAD_BAND_PASS_512{suffix}"),
        round,
        band_pass_512,
    );
    let band_pass_1024 =
        (0..93).map(|i| band_pass(rate, 16.0 * exp2(f64::from(i) / 16.0), top_edge(i)));
    write_biquad(
        out,
        &format!("BIQUAD_BAND_PASS_1024{suffix}"),
        round,
        band_pass_1024,
    );
    let band_pass_2048 =
        (0..93).map(|i| band_pass(rate, 32.0 * exp2(f64::from(i) / 16.0), 2.0 * top_edge(i)));
    write_biquad(
        out,
        &format!("BIQUAD_BAND_PASS_2048{suffix}"),
        round,
        band_pass_2048,
    );
}

/// Writes one table of biquad rows in 1/16384 units, rounded by `round`, with its [`BIQUAD_TIES`] applied.
fn write_biquad(
    out: &mut String,
    name: &str,
    round: fn(f64) -> f64,
    rows: impl Iterator<Item = [f64; 5]>,
) {
    let mut rows: Vec<[i16; 5]> = rows.map(|r| r.map(|c| round(c * 16384.0) as i16)).collect();
    for &(table, row, column, value) in &BIQUAD_TIES {
        if table == name {
            rows[row][column] = value;
        }
    }
    let text: Vec<String> = rows.iter().map(|r| format!("{r:?}")).collect();
    writeln!(
        out,
        "pub(crate) const {name}: [[i16; 5]; {}] = [{}];",
        rows.len(),
        text.join(", ")
    )
    .unwrap();
}

/// The ripple factor `ε` of a Chebyshev filter with [`BIQUAD_RIPPLE_DB`] of ripple.
fn ripple() -> f64 {
    libm::sqrt(libm::pow(10.0, BIQUAD_RIPPLE_DB / 10.0) - 1.0)
}

/// Pre-warped `tan(π × f / rate)` for the bilinear transform.
fn warp(rate: f64, f: f64) -> f64 {
    libm::tan(core::f64::consts::PI * f / rate)
}

/// The two-pole Chebyshev low-pass prototype `k / (s² + b × s + c)`, as `(b, c, k)`.
fn chebyshev() -> (f64, f64, f64) {
    let eps = ripple();
    let a = libm::asinh(1.0 / eps) / 2.0;
    let half = core::f64::consts::FRAC_1_SQRT_2;
    let (re, im) = (libm::sinh(a) * half, libm::cosh(a) * half);
    let c = re * re + im * im;
    (2.0 * re, c, c / libm::sqrt(1.0 + eps * eps))
}

/// Two-pole Chebyshev low-pass at `rate` with its cutoff at `fc`, as `[n0, n1, n2, d1, d2]`.
fn low_pass(rate: f64, fc: f64) -> [f64; 5] {
    let (b, c, k) = chebyshev();
    let w = warp(rate, fc);
    let a0 = 1.0 + b * w + c * w * w;
    let g = k * w * w / a0;
    [
        g,
        2.0 * g,
        g,
        (2.0 - 2.0 * c * w * w) / a0,
        -(1.0 - b * w + c * w * w) / a0,
    ]
}

/// Two-pole Chebyshev high-pass at `rate` with its cutoff at `fc`, as `[n0, n1, n2, d1, d2]`.
fn high_pass(rate: f64, fc: f64) -> [f64; 5] {
    let (b, c, k) = chebyshev();
    let w = warp(rate, fc);
    let a0 = c + b * w + w * w;
    let g = k / a0;
    [
        g,
        -2.0 * g,
        g,
        (2.0 * c - 2.0 * w * w) / a0,
        -(c - b * w + w * w) / a0,
    ]
}

/// Top band edge of band-pass row `i`, falling 1/32 octave per row from `8192 × 2^(−2/32)` Hz.
fn top_edge(i: i32) -> f64 {
    8192.0 * exp2(-f64::from(i + 2) / 32.0)
}

/// First-order Chebyshev prototype turned into a band-pass at `rate` with ripple edges `low` and `high`, as `[n0, n1, n2, d1, d2]`.
fn band_pass(rate: f64, low: f64, high: f64) -> [f64; 5] {
    let (w1, w2) = (warp(rate, low), warp(rate, high));
    let w0 = w1 * w2;
    let bw = (w2 - w1) / ripple();
    let a0 = 1.0 + bw + w0;
    [
        bw / a0,
        0.0,
        -bw / a0,
        (2.0 - 2.0 * w0) / a0,
        -(1.0 - bw + w0) / a0,
    ]
}
