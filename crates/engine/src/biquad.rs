//! The per-voice biquad filter, with preset coefficient rows picked by a filter kind and a 0–1 value.

use crate::platform::PlatformProfile;
use crate::tables::{
    BIQUAD_BAND_PASS_512 as BAND_PASS_512, BIQUAD_BAND_PASS_512_48K,
    BIQUAD_BAND_PASS_1024 as BAND_PASS_1024, BIQUAD_BAND_PASS_1024_48K,
    BIQUAD_BAND_PASS_2048 as BAND_PASS_2048, BIQUAD_BAND_PASS_2048_48K,
    BIQUAD_HIGH_PASS as HIGH_PASS, BIQUAD_HIGH_PASS_48K, BIQUAD_LOW_PASS as LOW_PASS,
    BIQUAD_LOW_PASS_48K,
};

/// No filter.
pub const NONE: u8 = 0;
/// Low-pass.
pub const LOW_PASS_KIND: u8 = 1;
/// High-pass.
pub const HIGH_PASS_KIND: u8 = 2;
/// Band-pass (512).
pub const BAND_PASS_512_KIND: u8 = 3;
/// Band-pass (1024).
pub const BAND_PASS_1024_KIND: u8 = 4;
/// Band-pass (2048).
pub const BAND_PASS_2048_KIND: u8 = 5;
/// Kinds 6 to 10 on Switch are kinds 1 to 5 designed for 48,000 Hz.
pub const KINDS_48K: u8 = 5;

/// Coefficients `[n0, n1, n2, d1, d2]` for `kind` at `value`: `None` when off, the identity for an unknown kind.
pub fn coefficients(kind: u8, value: f32) -> Option<[f32; 5]> {
    coefficients_on(PlatformProfile::Ctr, kind, value)
}

/// Like [`coefficients`], with the filter kinds of `platform`.
pub fn coefficients_on(platform: PlatformProfile, kind: u8, value: f32) -> Option<[f32; 5]> {
    if kind == NONE || value <= 0.0 {
        return None;
    }
    let high = platform == PlatformProfile::Nx && kind > KINDS_48K;
    let base = if high { kind - KINDS_48K } else { kind };
    let (table, index): (&[[i16; 5]], f32) = match (base, high) {
        (LOW_PASS_KIND, false) => (&LOW_PASS, value * 111.0),
        (HIGH_PASS_KIND, false) => (&HIGH_PASS, value * 96.0),
        (BAND_PASS_512_KIND, false) => (&BAND_PASS_512, (2.0 - value) * value * 121.0),
        (BAND_PASS_1024_KIND, false) => (&BAND_PASS_1024, (2.0 - value) * value * 92.0),
        (BAND_PASS_2048_KIND, false) => (&BAND_PASS_2048, (2.0 - value) * value * 92.0),
        (LOW_PASS_KIND, true) => (&BIQUAD_LOW_PASS_48K, value * 111.0),
        (HIGH_PASS_KIND, true) => (&BIQUAD_HIGH_PASS_48K, value * 96.0),
        (BAND_PASS_512_KIND, true) => (&BIQUAD_BAND_PASS_512_48K, (2.0 - value) * value * 121.0),
        (BAND_PASS_1024_KIND, true) => (&BIQUAD_BAND_PASS_1024_48K, (2.0 - value) * value * 92.0),
        (BAND_PASS_2048_KIND, true) => (&BIQUAD_BAND_PASS_2048_48K, (2.0 - value) * value * 92.0),
        _ => return Some([1.0, 0.0, 0.0, 0.0, 0.0]),
    };
    let row = table[(index as usize).min(table.len() - 1)];
    Some(row.map(|c| f32::from(c) * (1.0 / 16384.0)))
}

/// Filter state of one voice.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Biquad {
    platform: PlatformProfile,
    kind: u8,
    value: f32,
    coefs: Option<[f32; 5]>,
    x: [f32; 2],
    y: [f32; 2],
}

impl Biquad {
    /// A filter with empty history.
    pub fn new(kind: u8, value: f32) -> Self {
        Self::on(PlatformProfile::Ctr, kind, value)
    }

    /// Like [`Biquad::new`], with the filter kinds of `platform`.
    pub fn on(platform: PlatformProfile, kind: u8, value: f32) -> Self {
        Self {
            platform,
            kind,
            value,
            coefs: coefficients_on(platform, kind, value),
            ..Self::default()
        }
    }

    /// Changes the setting and keeps the history, so the output stays continuous.
    pub fn set(&mut self, kind: u8, value: f32) {
        if self.kind != kind || self.value != value {
            self.kind = kind;
            self.value = value;
            self.coefs = coefficients_on(self.platform, kind, value);
        }
    }

    /// Filters one sample.
    pub fn process(&mut self, x0: f32) -> f32 {
        let Some([n0, n1, n2, d1, d2]) = self.coefs else {
            return x0;
        };
        let y0 = n0 * x0 + n1 * self.x[0] + n2 * self.x[1] + d1 * self.y[0] + d2 * self.y[1];
        self.x = [x0, self.x[0]];
        self.y = [y0, self.y[0]];
        y0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_selection() {
        assert_eq!(coefficients(NONE, 1.0), None);
        assert_eq!(coefficients(LOW_PASS_KIND, 0.0), None);
        assert_eq!(coefficients(9, 0.5), Some([1.0, 0.0, 0.0, 0.0, 0.0]));
        let first = LOW_PASS[0].map(|c| f32::from(c) / 16384.0);
        assert_eq!(coefficients(LOW_PASS_KIND, 0.001), Some(first));
        let last = LOW_PASS[111].map(|c| f32::from(c) / 16384.0);
        assert_eq!(coefficients(LOW_PASS_KIND, 1.0), Some(last));
        // The band-pass index peaks at a value of 1.
        let top = BAND_PASS_512[121].map(|c| f32::from(c) / 16384.0);
        assert_eq!(coefficients(BAND_PASS_512_KIND, 1.0), Some(top));
    }

    #[test]
    fn switch_kinds_above_five_use_the_48k_set() {
        let nx = PlatformProfile::Nx;
        assert_eq!(coefficients_on(nx, 2, 0.5), coefficients(2, 0.5));
        let row = BIQUAD_HIGH_PASS_48K[48].map(|c| f32::from(c) / 16384.0);
        assert_eq!(coefficients_on(nx, 7, 0.5), Some(row));
        assert_eq!(coefficients(7, 0.5), Some([1.0, 0.0, 0.0, 0.0, 0.0]));
        assert_eq!(
            coefficients_on(nx, 11, 0.5),
            Some([1.0, 0.0, 0.0, 0.0, 0.0])
        );
        // The same cutoff sits lower in the table at the higher rate.
        assert!(BIQUAD_LOW_PASS_48K[60][0] < LOW_PASS[60][0]);
    }

    #[test]
    fn low_pass_passes_dc() {
        let mut f = Biquad::new(LOW_PASS_KIND, 0.5);
        let mut y = 0.0;
        for _ in 0..2000 {
            y = f.process(0.5);
        }
        assert!((y - 0.5).abs() < 0.05, "{y}");
        let mut off = Biquad::new(NONE, 0.0);
        assert_eq!(off.process(0.25), 0.25);
    }
}
