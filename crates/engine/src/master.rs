//! The master stage that keeps a finished stereo mix within full scale.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::math;

/// Highest peak the limiter lets through.
pub const LIMIT_THRESHOLD: f32 = 0.985;

/// How the master stage treats peaks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MasterMode {
    /// A look-ahead brickwall limiter that leaves quieter audio untouched.
    #[default]
    Limit,
    /// Clamp each sample to ±1.
    Hard,
    /// Pass each sample through `tanh`.
    Tanh,
}

/// Applies `mode` in place to interleaved stereo `buf` at `sample_rate` Hz.
pub fn apply(buf: &mut [f32], mode: MasterMode, sample_rate: u32) {
    Master::default().apply(buf, mode, sample_rate);
}

/// The master stage with buffers kept between calls, so it stops allocating once they are big enough.
#[derive(Debug, Clone, Default)]
pub struct Master {
    wanted: Vec<f32>,
    window: VecDeque<usize>,
}

impl Master {
    /// Applies `mode` in place to interleaved stereo `buf` at `sample_rate` Hz.
    pub fn apply(&mut self, buf: &mut [f32], mode: MasterMode, sample_rate: u32) {
        match mode {
            MasterMode::Tanh => buf.iter_mut().for_each(|x| *x = math::tanhf(*x)),
            MasterMode::Hard => buf.iter_mut().for_each(|x| *x = x.clamp(-1.0, 1.0)),
            MasterMode::Limit => self.limit(buf, sample_rate),
        }
    }

    /// The limiter: the gain at each frame is the lowest gain any peak needs in the next 5 ms, and it recovers over 100 ms.
    fn limit(&mut self, buf: &mut [f32], sample_rate: u32) {
        let frames = buf.len() / 2;
        if frames == 0 {
            return;
        }
        let look_ahead = (sample_rate as usize / 200).max(1);
        let recovery = 1.0 / (0.10 * sample_rate as f32);
        let wanted = &mut self.wanted;
        wanted.clear();
        wanted.extend(buf.chunks_exact(2).map(|f| {
            let (l, r) = (f[0].abs(), f[1].abs());
            let p = if l > r { l } else { r };
            if p > LIMIT_THRESHOLD {
                LIMIT_THRESHOLD / p
            } else {
                1.0
            }
        }));
        // Indices of a sliding-window minimum, with increasing values from front to back.
        let window = &mut self.window;
        window.clear();
        let mut prev = 1.0f32;
        let mut next = 0;
        for (i, frame) in buf.chunks_exact_mut(2).enumerate() {
            let hi = (i + look_ahead).min(frames - 1);
            while next <= hi {
                while window.back().is_some_and(|&b| wanted[b] >= wanted[next]) {
                    window.pop_back();
                }
                window.push_back(next);
                next += 1;
            }
            while window.front().is_some_and(|&f| f < i) {
                window.pop_front();
            }
            let lowest = wanted[window[0]];
            let g = if lowest >= prev {
                if prev + recovery < lowest {
                    prev + recovery
                } else {
                    lowest
                }
            } else {
                lowest
            };
            prev = g;
            frame[0] *= g;
            frame[1] *= g;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn signal(frames: usize) -> Vec<f32> {
        (0..frames * 2)
            .map(|i| {
                let t = (i / 2) as f32;
                let burst = if (4000..4400).contains(&(i / 2)) {
                    3.0
                } else {
                    0.4
                };
                burst * math::sinf(t * 0.05 + (i % 2) as f32)
            })
            .collect()
    }

    #[test]
    fn limiter_never_overshoots() {
        let mut buf = signal(12000);
        apply(&mut buf, MasterMode::Limit, 48000);
        let peak = buf.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak <= LIMIT_THRESHOLD, "{peak}");
        assert!(peak > 0.9);
    }

    #[test]
    fn limiter_is_exact_below_the_threshold() {
        let quiet: Vec<f32> = (0..9600)
            .map(|i| 0.98 * math::sinf(i as f32 * 0.01))
            .collect();
        let mut buf = quiet.clone();
        apply(&mut buf, MasterMode::Limit, 48000);
        assert_eq!(buf, quiet);
    }

    #[test]
    fn limiter_recovers_after_a_peak() {
        let mut buf = vec![0.5f32; 48000 * 2];
        buf[2000] = 2.0;
        apply(&mut buf, MasterMode::Limit, 48000);
        // The peak is at frame 1000 and the gain drops 5 ms (240 frames) ahead of it.
        assert_eq!(buf[700 * 2], 0.5);
        assert!(buf[900 * 2] < 0.5);
        assert!(buf[2000] <= LIMIT_THRESHOLD);
        assert!(buf[1500 * 2] < 0.5);
        assert_eq!(buf[4000 * 2], 0.5);
    }

    #[test]
    fn hard_and_tanh() {
        let mut buf = vec![-2.0, -0.5, 0.5, 2.0];
        apply(&mut buf, MasterMode::Hard, 48000);
        assert_eq!(buf, [-1.0, -0.5, 0.5, 1.0]);
        let mut buf = vec![0.0, 1.0];
        apply(&mut buf, MasterMode::Tanh, 48000);
        assert_eq!(buf[0], 0.0);
        assert!((buf[1] - 0.761_594_2).abs() < 1e-6);
    }

    #[test]
    fn empty_buffer() {
        let mut buf: Vec<f32> = Vec::new();
        apply(&mut buf, MasterMode::Limit, 48000);
        assert!(buf.is_empty());
    }
}
