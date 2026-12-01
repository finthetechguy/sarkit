//! Fixed tables, generated at build time from their formulas by `build.rs`.
//!
//! - `SUSTAIN_LEVELS[s]`: sustain level in tenths of a decibel, `round(400 × log10(s / 127))`, which is the level of
//!   `(s / 127)²`. Parameters 0 and 1 are −723 and −722, one step at a time below parameter 2.
//! - `LFO_QUARTER_SINE[i]`: step `i` of 32 of the LFO's quarter-wave, `round(127 × sin(π/2 × i / 32))`.
//! - `VOLUME_RATIOS[i]`: the linear ratio at `(i − 904) / 10` dB, from −90.4 (silence, exactly 0) to +6.0.
//!   Each is `10^(dB / 20)` written to 9 decimal places, or to 6 significant digits below 1e-4, and read as an `f32`.
//! - `ATTACK_COEFFICIENTS[a]`: the per-millisecond attack multiplier, `(m / 256)^(1/5)` written to 7 decimal places and
//!   read as an `f32`, where `m` is the per-frame rate: `255 − a` up to 108, a list of 18 faster rates for 109 to 126,
//!   and 0 for 127.
//! - `BIQUAD_*`: the biquad presets in 1/16384 units, designed for 32,000 Hz with the bilinear transform and 0.5 dB of
//!   Chebyshev ripple. Low-pass row `i` has its cutoff at `8192 × 2^(−(i − 15) / 16)` Hz and high-pass row `i` at
//!   `128 × 2^(i / 16)` Hz, both two-pole. Band-pass rows are a first-order prototype between a bottom edge
//!   (`32 × 2^(i / 32)`, `16 × 2^(i / 16)` and `32 × 2^(i / 16)` Hz for the 512, 1024 and 2048 tables) and a top edge
//!   `8192 × 2^(−(i + 2) / 32)` Hz, doubled for 2048. Three band-pass values sit on a rounding tie and are fixed by hand.
//! - `BIQUAD_*_48K`: the same designs at 48,000 Hz, the second set on Switch, with each value plus 0.5 cut to an integer.

include!(concat!(env!("OUT_DIR"), "/tables.rs"));

#[cfg(test)]
mod tests {
    use super::*;
    use std::eprintln;
    use std::string::String;
    use std::vec::Vec;

    #[test]
    fn tables_have_their_fixed_points() {
        assert_eq!(SUSTAIN_LEVELS[127], 0);
        assert_eq!(SUSTAIN_LEVELS[64], -119);
        assert_eq!(LFO_QUARTER_SINE[0], 0);
        assert_eq!(LFO_QUARTER_SINE[32], 127);
        assert_eq!(VOLUME_RATIOS[0], 0.0);
        assert_eq!(VOLUME_RATIOS[904], 1.0);
        assert!(VOLUME_RATIOS.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(ATTACK_COEFFICIENTS[0], 0.999_217_5);
        assert_eq!(ATTACK_COEFFICIENTS[127], 0.0);
        assert!(ATTACK_COEFFICIENTS.windows(2).all(|w| w[0] > w[1]));
        assert_eq!(BIQUAD_LOW_PASS[0], [15027, 30054, 15027, -31816, -15471]);
        assert_eq!(BIQUAD_HIGH_PASS[96], [5755, -11510, 5755, 3521, -4480]);
        assert!(
            BIQUAD_BAND_PASS_2048
                .iter()
                .all(|r| r[1] == 0 && r[2] == -r[0])
        );
    }

    /// Compares each table with the values dumped from the console, which the corpus keeps in
    /// `research/engine-tables.txt`: one line per table, its name and then its values, the volume ratios and attack coefficients as `f32` bits in hex,
    /// the biquad rows flattened.
    #[test]
    fn tables_match_the_corpus_dump() {
        let dir = sarkit_testkit::require_corpus!();
        let path = dir.join("research/engine-tables.txt");
        let Ok(text) = std::fs::read_to_string(&path) else {
            eprintln!("skipped: {} is missing", path.display());
            return;
        };
        let line = |name: &str| -> Vec<String> {
            let found = text
                .lines()
                .find_map(|l| l.strip_prefix(name).and_then(|r| r.strip_prefix(' ')))
                .unwrap_or_else(|| panic!("no {name} line in {}", path.display()));
            found.split_whitespace().map(String::from).collect()
        };

        let sustain: Vec<i16> = line("sustain").iter().map(|v| v.parse().unwrap()).collect();
        assert_eq!(sustain, SUSTAIN_LEVELS);

        let sine: Vec<i8> = line("sine").iter().map(|v| v.parse().unwrap()).collect();
        assert_eq!(sine, LFO_QUARTER_SINE);

        let volume: Vec<u32> = line("volume")
            .iter()
            .map(|v| u32::from_str_radix(v, 16).unwrap())
            .collect();
        let ours: Vec<u32> = VOLUME_RATIOS.iter().map(|v| v.to_bits()).collect();
        assert_eq!(volume.len(), ours.len());
        for (i, (want, got)) in volume.iter().zip(&ours).enumerate() {
            assert_eq!(got, want, "volume ratio {i}");
        }

        let attack: Vec<u32> = line("attack")
            .iter()
            .map(|v| u32::from_str_radix(v, 16).unwrap())
            .collect();
        let ours: Vec<u32> = ATTACK_COEFFICIENTS.iter().map(|v| v.to_bits()).collect();
        assert_eq!(attack.len(), ours.len());
        for (i, (want, got)) in attack.iter().zip(&ours).enumerate() {
            assert_eq!(got, want, "attack coefficient {i}");
        }

        let biquads: [(&str, &[[i16; 5]]); 5] = [
            ("biquad_low_pass", &BIQUAD_LOW_PASS),
            ("biquad_high_pass", &BIQUAD_HIGH_PASS),
            ("biquad_band_pass_512", &BIQUAD_BAND_PASS_512),
            ("biquad_band_pass_1024", &BIQUAD_BAND_PASS_1024),
            ("biquad_band_pass_2048", &BIQUAD_BAND_PASS_2048),
        ];
        for (name, table) in biquads {
            let want: Vec<i16> = line(name).iter().map(|v| v.parse().unwrap()).collect();
            let ours: Vec<i16> = table.iter().flatten().copied().collect();
            assert_eq!(want.len(), ours.len(), "{name} length");
            for (i, (want, got)) in want.iter().zip(&ours).enumerate() {
                assert_eq!(got, want, "{name} row {} column {}", i / 5, i % 5);
            }
        }
    }
}
