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
pub fn pole_on(platform: PlatformProfile, cutoff: u32, sample_rate: u32) -> f32 {
    let hz = match platform {
        PlatformProfile::Ctr => f64::from(cutoff) * platform.mixer_rate() / DESIGN_RATE,
        PlatformProfile::Cafe | PlatformProfile::Nx => f64::from(cutoff),
    };
    let c = math::cos(core::f64::consts::TAU * hz / f64::from(sample_rate));
    let k = 2.0 - c;
    (k - math::sqrt(k * k - 1.0)) as f32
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
    fn the_wii_u_and_switch_cutoff_is_not_moved() {
        for (platform, rate) in [(PlatformProfile::Cafe, 32000), (PlatformProfile::Nx, 48000)] {
            let b = f64::from(pole_on(platform, 1000, rate));
            let w = core::f64::consts::TAU * 1000.0 / f64::from(rate);
            let gain = (1.0 - b) * (1.0 - b) / (1.0 - 2.0 * b * math::cos(w) + b * b);
            assert!((gain - 0.5).abs() < 1e-6, "{platform:?} {gain}");
        }
    }

    #[test]
    fn an_open_filter_passes_samples_through() {
        let mut f = Lowpass::default();
        f.set(1.0);
        f.prepare(48000);
        assert_eq!(f.process(0.25), 0.25);
    }
}
