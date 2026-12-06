//! The per-voice one-pole low-pass filter set by the sequence's `lpf_cutoff` (`0xD8`).

use crate::math;
use crate::platform::PlatformProfile;

/// Cutoffs in Hz, in 1/3-octave steps from 80 Hz.
const CUTOFFS: [u32; 24] = [
    80, 100, 128, 160, 200, 256, 320, 400, 500, 640, 800, 1000, 1280, 1600, 2000, 2560, 3200, 4000,
    5120, 6400, 8000, 10240, 12800, 16000,
];

/// The lowest value that moves the cutoff above 80 Hz.
const FIRST_STEP: f32 = 0.135_614_38;

/// The rate the mixer's coefficients are worked out for.
const DESIGN_RATE: f64 = 32_000.0;

/// The rate of the Switch mixer, where each cutoff has a fixed coefficient.
const SWITCH_RATE: f64 = 48_000.0;

/// How far each Switch feedback coefficient, in 16384ths, is from the truncated ideal pole, by cutoff.
const SWITCH_FIX: [i8; 24] = [
    -73, -59, -35, -4, 12, -15, -9, 1, -7, -7, -3, -3, 0, -3, -1, -1, 1, 0, 0, 0, 0, 0, 0, 0,
];

/// Cutoff in Hz for a filter value from 0 to 1, where 1 is fully open; `None` when the filter is off.
///
/// A track's `lpf_cutoff` value `v` gives `(v − 64) / 64 + 1`, so 64 and above leave the filter off.
pub fn cutoff(value: f32) -> Option<u32> {
    let v = value.min(1.0);
    if v.is_nan() || v < FIRST_STEP {
        return Some(CUTOFFS[0]);
    }
    if v >= 0.9 {
        return None;
    }
    let index = ((v - FIRST_STEP) * 30.0) as usize;
    Some(CUTOFFS[index.min(CUTOFFS.len() - 1)])
}

/// The pole of the one-pole low-pass for `cutoff` Hz at `sample_rate`.
///
/// The console works the pole out for 32000 Hz and runs it at the DSP's 32728.5 Hz, which moves the cutoff up by 2.3 %. The pole here keeps that real cutoff at any output rate.
pub fn pole(cutoff: u32, sample_rate: u32) -> f32 {
    pole_on(PlatformProfile::Ctr, cutoff, sample_rate)
}

/// Like [`pole`], for the mixer of `platform`; only the 3DS moves the cutoff.
///
/// The Wii U uses the ideal pole at 32000 Hz, cut to 1/32768 steps, so the pole here is within one step of it.
/// The Switch uses a fixed coefficient for each cutoff at 48000 Hz; at other rates the pole keeps that filter's cutoff.
pub fn pole_on(platform: PlatformProfile, cutoff: u32, sample_rate: u32) -> f32 {
    let rate = f64::from(sample_rate);
    let pole = match platform {
        PlatformProfile::Ctr => ideal_pole(
            f64::from(cutoff) * platform.mixer_rate() / DESIGN_RATE,
            rate,
        ),
        PlatformProfile::Cafe => ideal_pole(f64::from(cutoff), rate),
        PlatformProfile::Nx => {
            let p = switch_pole(cutoff);
            if rate == SWITCH_RATE {
                p
            } else {
                ideal_pole(pole_cutoff(p, SWITCH_RATE), rate)
            }
        }
    };
    pole as f32
}

/// The pole that halves the power at `hz`.
fn ideal_pole(hz: f64, rate: f64) -> f64 {
    let c = math::cos(core::f64::consts::TAU * hz / rate);
    let k = 2.0 - c;
    k - math::sqrt(k * k - 1.0)
}

/// The cutoff in Hz where the pole `p` halves the power.
fn pole_cutoff(p: f64, rate: f64) -> f64 {
    let c = 2.0 - (p + 1.0 / p) / 2.0;
    math::acos(c.clamp(-1.0, 1.0)) * rate / core::f64::consts::TAU
}

/// The Switch pole for `cutoff` at 48000 Hz, in steps of 1/16384.
fn switch_pole(cutoff: u32) -> f64 {
    let ideal = ideal_pole(f64::from(cutoff), SWITCH_RATE);
    let Some(i) = CUTOFFS.iter().position(|&c| c == cutoff) else {
        return ideal;
    };
    let q = (ideal * 16384.0) as i32 + i32::from(SWITCH_FIX[i]);
    f64::from(q) / 16384.0
}

/// Filter state of one voice.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Lowpass {
    cutoff: Option<u32>,
    rate: u32,
    pole: f32,
    y: f32,
    platform: PlatformProfile,
}

impl Lowpass {
    /// An open filter for the mixer of `platform`.
    pub fn on(platform: PlatformProfile) -> Self {
        Self {
            platform,
            ..Self::default()
        }
    }

    /// Sets the filter value, keeping the history so the output stays continuous.
    pub fn set(&mut self, value: f32) {
        let cutoff = cutoff(value);
        if cutoff != self.cutoff {
            self.cutoff = cutoff;
            self.rate = 0;
        }
    }

    /// Works out the pole for `sample_rate` if the cutoff or the rate changed.
    pub fn prepare(&mut self, sample_rate: u32) {
        if self.rate != sample_rate {
            self.rate = sample_rate;
            self.pole = self
                .cutoff
                .map_or(0.0, |f| pole_on(self.platform, f, sample_rate));
        }
    }

    /// Filters one sample.
    pub fn process(&mut self, x: f32) -> f32 {
        if self.cutoff.is_none() {
            return x;
        }
        self.y = (1.0 - self.pole) * x + self.pole * self.y;
        self.y
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::eprintln;
    use std::vec::Vec;

    fn value(v: u8) -> f32 {
        (f32::from(v) - 64.0) / 64.0 + 1.0
    }

    #[test]
    fn cutoff_follows_the_track_value() {
        assert_eq!(cutoff(value(64)), None);
        assert_eq!(cutoff(value(127)), None);
        // 0.9 is the first value that turns the filter off.
        assert_eq!(cutoff(value(58)), None);
        assert_eq!(cutoff(value(57)), Some(12800));
        assert_eq!(cutoff(value(9)), Some(80));
        assert_eq!(cutoff(value(0)), Some(80));
        assert_eq!(cutoff(value(32)), Some(800));
    }

    #[test]
    fn the_pole_halves_power_at_the_cutoff() {
        let rate = 48000;
        let b = f64::from(pole(1000, rate));
        let hz = 1000.0 * PlatformProfile::Ctr.mixer_rate() / DESIGN_RATE;
        let w = core::f64::consts::TAU * hz / f64::from(rate);
        // |H|² of y = (1 − b)x + b·y₁ at the cutoff.
        let gain = (1.0 - b) * (1.0 - b) / (1.0 - 2.0 * b * math::cos(w) + b * b);
        assert!((gain - 0.5).abs() < 1e-6, "{gain}");
    }

    #[test]
    fn the_wii_u_cutoff_is_not_moved() {
        let b = f64::from(pole_on(PlatformProfile::Cafe, 1000, 32000));
        let w = core::f64::consts::TAU * 1000.0 / 32000.0;
        let gain = (1.0 - b) * (1.0 - b) / (1.0 - 2.0 * b * math::cos(w) + b * b);
        assert!((gain - 0.5).abs() < 1e-6, "{gain}");
    }

    #[test]
    fn the_wii_u_pole_is_within_one_step_of_the_console() {
        const WII_U: [i32; 24] = [
            32257, 32130, 31954, 31754, 31506, 31161, 30773, 30294, 29706, 28903, 28013, 26943,
            25519, 23995, 22235, 20026, 17829, 15512, 12933, 10727, 8780, 7068, 6030, 5622,
        ];
        for (&hz, &want) in CUTOFFS.iter().zip(&WII_U) {
            let p = f64::from(pole_on(PlatformProfile::Cafe, hz, 32000)) * 32768.0;
            assert!((p - f64::from(want)).abs() < 1.0, "{hz}: {p} {want}");
            assert_eq!(
                (ideal_pole(f64::from(hz), DESIGN_RATE) * 32768.0) as i32,
                want,
                "{hz}"
            );
        }
    }

    #[test]
    fn the_switch_pole_is_a_whole_step_at_48000_hz() {
        for (i, &hz) in CUTOFFS.iter().enumerate() {
            let p = f64::from(pole_on(PlatformProfile::Nx, hz, 48000)) * 16384.0;
            assert_eq!(p, p.round(), "{hz}");
            let ideal = (ideal_pole(f64::from(hz), SWITCH_RATE) * 16384.0) as i32;
            assert_eq!(p as i32 - ideal, i32::from(SWITCH_FIX[i]), "{hz}");
        }
        // 80 Hz sits further up than the ideal pole puts it.
        assert_eq!(pole_on(PlatformProfile::Nx, 80, 48000), 16140.0 / 16384.0);
    }

    #[test]
    fn the_switch_cutoff_is_kept_at_other_rates() {
        for hz in [80, 1000, 8000] {
            let at_48k = f64::from(pole_on(PlatformProfile::Nx, hz, 48000));
            let at_96k = f64::from(pole_on(PlatformProfile::Nx, hz, 96000));
            let a = pole_cutoff(at_48k, 48000.0);
            let b = pole_cutoff(at_96k, 96000.0);
            assert!((a - b).abs() < 1e-3, "{hz}: {a} {b}");
        }
    }

    /// `research/engine-tables.txt` line `lowpass_48k`: the Switch feedback coefficients in 16384ths, by cutoff.
    #[test]
    fn switch_poles_match_the_corpus_dump() {
        let dir = sarkit_testkit::require_corpus!();
        let path = dir.join("research/engine-tables.txt");
        let Ok(text) = std::fs::read_to_string(&path) else {
            eprintln!("skipped: {} is missing", path.display());
            return;
        };
        let want: Vec<i32> = text
            .lines()
            .find_map(|l| l.strip_prefix("lowpass_48k "))
            .unwrap_or_else(|| panic!("no lowpass_48k line in {}", path.display()))
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        let ours: Vec<i32> = CUTOFFS
            .iter()
            .map(|&hz| (switch_pole(hz) * 16384.0) as i32)
            .collect();
        assert_eq!(ours, want);
    }

    #[test]
    fn an_open_filter_passes_samples_through() {
        let mut f = Lowpass::default();
        f.set(1.0);
        f.prepare(48000);
        assert_eq!(f.process(0.25), 0.25);
    }
}
