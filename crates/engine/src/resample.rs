//! Reading a wave between its samples, with linear interpolation or a Blackman-windowed sinc.

use alloc::vec::Vec;

use crate::bank::DecodedWave;
use crate::math;

/// Taps of the fixed sinc filter, from 3 before the read index to 4 after it.
pub const SINC_TAPS: usize = 8;

/// Tabulated sub-sample phases of the fixed sinc filter.
pub const SINC_PHASES: usize = 512;

/// Most taps on each side of the widened kernel.
pub const MAX_HALF_WIDTH: i64 = 32;

/// Kernel table entries per unit of distance.
const KERNEL_RESOLUTION: usize = 1024;

/// Kernel table length: four units, plus one guard entry so interpolation can read one past the end.
const KERNEL_LEN: usize = SINC_TAPS / 2 * KERNEL_RESOLUTION + 2;

const HALF_WINDOW: f64 = SINC_TAPS as f64 / 2.0;

/// Interpolation used to read a wave between its samples.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Interpolation {
    /// The windowed sinc.
    #[default]
    Sinc,
    /// Two-point linear interpolation.
    Linear,
}

fn sinc_pi(x: f64) -> f64 {
    if x == 0.0 {
        return 1.0;
    }
    let px = core::f64::consts::PI * x;
    math::sin(px) / px
}

fn blackman(x: f64, half: f64) -> f64 {
    if x < -half || x > half {
        return 0.0;
    }
    let t = (x + half) / (2.0 * half);
    0.42 - 0.5 * math::cos(core::f64::consts::TAU * t)
        + 0.08 * math::cos(2.0 * core::f64::consts::TAU * t)
}

/// Taps per side of the widened kernel for a read speed of `adv` samples per output sample.
pub fn widened_half(adv: f32) -> i64 {
    let cutoff = 1.0 / adv;
    let half = math::ceil(HALF_WINDOW / f64::from(cutoff)) as i64;
    half.clamp(SINC_TAPS as i64 / 2, MAX_HALF_WIDTH)
}

/// The sinc tables, built once and shared by every voice.
#[derive(Debug, Clone, PartialEq)]
pub struct Resampler {
    phases: Vec<[f32; SINC_TAPS]>,
    kernel: Vec<f32>,
}

impl Default for Resampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Resampler {
    /// Builds the phase table and the continuous kernel table.
    pub fn new() -> Self {
        let center = (SINC_TAPS / 2 - 1) as f64;
        let phases = (0..SINC_PHASES)
            .map(|p| {
                let frac = p as f64 / SINC_PHASES as f64;
                let mut taps = [0.0f64; SINC_TAPS];
                let mut sum = 0.0;
                for (j, tap) in taps.iter_mut().enumerate() {
                    let x = (j as f64 - center) - frac;
                    *tap = sinc_pi(x) * blackman(x, HALF_WINDOW);
                    sum += *tap;
                }
                let norm = if sum != 0.0 { 1.0 / sum } else { 1.0 };
                taps.map(|c| (c * norm) as f32)
            })
            .collect();
        let kernel = (0..KERNEL_LEN)
            .map(|i| {
                let x = i as f64 / KERNEL_RESOLUTION as f64;
                (sinc_pi(x) * blackman(x, HALF_WINDOW)) as f32
            })
            .collect();
        Self { phases, kernel }
    }

    /// The fixed-filter coefficients of every phase.
    pub fn phases(&self) -> &[[f32; SINC_TAPS]] {
        &self.phases
    }

    /// The kernel table, sampled 1024 times per unit of distance.
    pub fn kernel_table(&self) -> &[f32] {
        &self.kernel
    }

    /// Fixed-filter coefficients for the tabulated phase nearest to `frac`, which is in `[0, 1)`.
    pub fn phase(&self, frac: f32) -> &[f32; SINC_TAPS] {
        let p = (frac * SINC_PHASES as f32 + 0.5) as i64;
        &self.phases[p.clamp(0, SINC_PHASES as i64 - 1) as usize]
    }

    /// The windowed sinc at distance `x`, interpolated from the kernel table.
    pub fn kernel(&self, x: f32) -> f32 {
        let ax = x.abs();
        if ax >= HALF_WINDOW as f32 {
            return 0.0;
        }
        let t = ax * KERNEL_RESOLUTION as f32;
        let i = t as usize;
        let f = t - i as f32;
        self.kernel[i] + f * (self.kernel[i + 1] - self.kernel[i])
    }

    /// The fixed 8-tap filter at `idx + frac`, reading samples through `fetch`.
    pub fn sinc(&self, fetch: impl Fn(i64) -> f32, idx: i64, frac: f32) -> f32 {
        let base = idx - (SINC_TAPS as i64 / 2 - 1);
        let mut acc = 0.0f32;
        for (k, h) in (0i64..).zip(self.phase(frac)) {
            acc += h * fetch(base + k);
        }
        acc
    }

    /// The filter widened for a read speed `adv` above 1, so content above the new Nyquist frequency is removed.
    pub fn sinc_widened(&self, fetch: impl Fn(i64) -> f32, idx: i64, frac: f32, adv: f32) -> f32 {
        let cutoff = 1.0 / adv;
        let half = widened_half(adv);
        let (mut acc, mut norm) = (0.0f32, 0.0f32);
        for o in -(half - 1)..=half {
            let coef = self.kernel(cutoff * (o as f32 - frac));
            acc += coef * fetch(idx + o);
            norm += coef;
        }
        if norm != 0.0 { acc / norm } else { acc }
    }

    /// Reads `wave` at `idx + frac` for a voice moving `adv` samples per output sample that has `looped` or not yet.
    pub fn read(
        &self,
        mode: Interpolation,
        wave: &DecodedWave,
        idx: usize,
        frac: f32,
        adv: f64,
        looped: bool,
    ) -> f32 {
        let s = &wave.samples;
        let at = |i: usize| s.get(i).map_or(0.0, |&v| f32::from(v) / 32768.0);
        match mode {
            Interpolation::Linear => {
                if idx >= s.len() {
                    return 0.0;
                }
                let mut next = idx + 1;
                if wave.looped {
                    if next >= wave.loop_end as usize {
                        next = wave.loop_start as usize;
                    }
                } else if next >= s.len() {
                    next = idx;
                }
                at(idx) * (1.0 - frac) + at(next) * frac
            }
            Interpolation::Sinc => {
                let n = s.len() as i64;
                let (ls, le) = if wave.looped {
                    (i64::from(wave.loop_start), i64::from(wave.loop_end))
                } else {
                    (0, n)
                };
                let len = le - ls;
                let can_loop = wave.looped && len > 0;
                // Taps before the loop start only wrap to the loop tail once the voice has looped.
                let wrap_back = can_loop && looped;
                let fetch = |mut t: i64| {
                    if can_loop && (t >= le || (wrap_back && t < ls)) {
                        t = ls + (t - ls).rem_euclid(len);
                    }
                    if t < 0 || t >= n { 0.0 } else { at(t as usize) }
                };
                if adv > 1.0 {
                    self.sinc_widened(fetch, idx as i64, frac, adv as f32)
                } else {
                    self.sinc(fetch, idx as i64, frac)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn wave(samples: Vec<i16>, looped: Option<(u32, u32)>) -> DecodedWave {
        let (loop_start, loop_end) = looped.unwrap_or((0, samples.len() as u32));
        DecodedWave {
            sample_rate: 32000,
            looped: looped.is_some(),
            loop_start,
            loop_end,
            samples,
        }
    }

    #[test]
    fn unity_gain_at_every_phase() {
        let r = Resampler::new();
        for p in 0..SINC_PHASES {
            let sum: f32 = r.phase(p as f32 / SINC_PHASES as f32).iter().sum();
            assert!((sum - 1.0).abs() < 1e-5, "phase {p}: {sum}");
        }
        let flat = wave(vec![16384; 200], None);
        for adv in [1.5, 3.0, 9.0] {
            let v = r.read(Interpolation::Sinc, &flat, 100, 0.37, adv, false);
            assert_eq!(v, 0.5, "adv {adv}");
        }
    }

    #[test]
    fn phase_zero_passes_samples_through() {
        let r = Resampler::new();
        let taps = r.phase(0.0);
        assert_eq!(taps[3], 1.0);
        assert!(
            taps.iter()
                .enumerate()
                .all(|(i, t)| i == 3 || t.abs() < 1e-16)
        );
        let samples: Vec<i16> = (0..40).map(|i| (i * 977 % 2000 - 1000) as i16).collect();
        let w = wave(samples, None);
        for i in 0..40 {
            assert_eq!(
                r.read(Interpolation::Sinc, &w, i, 0.0, 1.0, false),
                w.sample(i)
            );
        }
    }

    #[test]
    fn widened_half_width() {
        assert_eq!(widened_half(1.01), 5);
        assert_eq!(widened_half(2.0), 8);
        assert_eq!(widened_half(100.0), MAX_HALF_WIDTH);
    }

    #[test]
    fn linear_wraps_at_the_loop_end() {
        let r = Resampler::new();
        let w = wave(vec![0, 8192, 16384, 24576], Some((1, 4)));
        assert_eq!(r.read(Interpolation::Linear, &w, 3, 0.5, 1.0, true), 0.5);
        let once = wave(vec![0, 8192], None);
        assert_eq!(
            r.read(Interpolation::Linear, &once, 1, 0.5, 1.0, false),
            0.25
        );
        assert_eq!(
            r.read(Interpolation::Linear, &once, 2, 0.0, 1.0, false),
            0.0
        );
    }

    #[test]
    fn backward_taps_wrap_only_after_looping() {
        let r = Resampler::new();
        let mut samples = vec![0i16; 20];
        samples[19] = 32767;
        let w = wave(samples, Some((10, 20)));
        // Index 11 reads back to 8, which is before the loop start.
        let first = r.read(Interpolation::Sinc, &w, 11, 0.5, 1.0, false);
        let again = r.read(Interpolation::Sinc, &w, 11, 0.5, 1.0, true);
        assert_eq!(first, 0.0);
        assert_ne!(again, 0.0);
    }
}
