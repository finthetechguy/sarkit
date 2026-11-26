//! The DSP's interpolation against captures of its output; needs the corpus.
//!
//! The captures are of a test tone played through one DSP voice, recorded from the final mix.
//! Each holds 16-bit stereo frames after a short header.

use sarkit_engine::bank::DecodedWave;
use sarkit_engine::resample::{DSP_PHASES, DSP_TAPS, Interpolation, Resampler};

/// The DSP's output rate in Hz.
const DSP_RATE: f32 = 32728.498;

struct Capture {
    /// Read speed, as the DSP was given it.
    ratio: f64,
    /// Left channel.
    left: Vec<i32>,
}

fn capture(dir: &std::path::Path, name: &str) -> Capture {
    let b = std::fs::read(dir.join(name)).unwrap();
    assert_eq!(&b[..4], b"DCAP");
    let word = |i: usize| i32::from_le_bytes(b[4 + 4 * i..8 + 4 * i].try_into().unwrap());
    let frames = word(3) as usize;
    let rate = f32::from_le_bytes(b[24..28].try_into().unwrap());
    let left = b[28..28 + frames * 4]
        .chunks_exact(4)
        .map(|f| i32::from(i16::from_le_bytes([f[0], f[1]])))
        .collect();
    Capture {
        ratio: f64::from(rate / DSP_RATE),
        left,
    }
}

/// The test tone: 1 kHz at 32 kHz, after 64 samples of silence.
fn square() -> Vec<i16> {
    (0..32000)
        .map(|i| match i {
            64..31936 if ((i - 64) / 16) % 2 == 0 => 8000,
            64..31936 => -8000,
            _ => 0,
        })
        .collect()
}

/// The tone read at `ratio` with `mode`, as 16-bit values after the DSP's output gain.
fn play(mode: Interpolation, ratio: f64) -> Vec<f64> {
    // The DSP's output lags its read position by two samples.
    let mut samples = vec![0i16; 2];
    samples.extend(square());
    let wave = DecodedWave {
        sample_rate: 32000,
        looped: false,
        loop_start: 0,
        loop_end: samples.len() as u32,
        samples,
    };
    let r = Resampler::new();
    let mut out = Vec::new();
    let mut pos = 0.0f64;
    while (pos as usize) < wave.samples.len() {
        let idx = pos as usize;
        let v = r.read(mode, &wave, idx, (pos - idx as f64) as f32, ratio, false);
        out.push(f64::from(v) * 32767.0);
        pos += ratio;
    }
    out
}

/// The largest difference from the capture, at the best alignment.
fn max_error(cap: &Capture, ours: &[f64]) -> f64 {
    (300..340)
        .map(|start| {
            ours.iter()
                .zip(&cap.left[start..])
                .map(|(a, &b)| (a - f64::from(b)).abs())
                .fold(0.0, f64::max)
        })
        .fold(f64::INFINITY, f64::min)
}

#[test]
fn test_tone_matches_the_dsp_capture() {
    let dir = sarkit_testkit::require_corpus!().join("dsp-capture/captures/sarkit-dsp4");
    // One tone per filter: below, just above and well above unity speed.
    for name in ["cap07.bin", "cap08.bin", "cap09.bin"] {
        let cap = capture(&dir, name);
        let hw = max_error(&cap, &play(Interpolation::Hardware, cap.ratio));
        let lin = max_error(&cap, &play(Interpolation::Linear, cap.ratio));
        eprintln!(
            "{name}: speed {:.4}, hardware off by {hw:.2}, linear off by {lin:.2} (of 8000)",
            cap.ratio
        );
        // Within 12 of 32768 (-69 dBFS), where linear is thousands off.
        assert!(hw <= 12.0, "{name}: {hw}");
        assert!(lin > 100.0 * hw.max(1.0), "{name}: linear {lin}");
    }
}

/// The measured filters, as Q14 integers: three tables of 4 taps by 128 phases.
fn measured(path: &std::path::Path) -> Vec<Vec<[i32; DSP_TAPS]>> {
    let text = std::fs::read_to_string(path).unwrap();
    let numbers: Vec<i32> = text
        .split(|c: char| !(c.is_ascii_digit() || c == '-'))
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().unwrap())
        .collect();
    assert_eq!(numbers.len(), 3 * DSP_TAPS * DSP_PHASES);
    numbers
        .chunks(DSP_TAPS * DSP_PHASES)
        .map(|t| {
            (0..DSP_PHASES)
                .map(|p| core::array::from_fn(|k| t[k * DSP_PHASES + p]))
                .collect()
        })
        .collect()
}

#[test]
fn generated_filters_are_close_to_the_measured_ones() {
    let dir = sarkit_testkit::require_corpus!();
    let tables = measured(&dir.join("dsp-capture/polyphase_tables_q14.json"));
    let r = Resampler::new();
    for (band, (want, adv)) in tables.iter().zip([1.0, 1.2, 3.0]).enumerate() {
        let got = r.dsp_table(adv);
        let worst = (0..DSP_PHASES)
            .flat_map(|p| (0..DSP_TAPS).map(move |k| (p, k)))
            .map(|(p, k)| (got[p][k] * 16384.0 - want[p][k] as f32).abs())
            .fold(0.0, f32::max);
        eprintln!("filter {band}: off by at most {worst} in Q14");
        assert!(worst <= 5.0, "filter {band}: {worst}");
    }
}
