//! A fixed pool of voices mixed into interleaved stereo.

use alloc::vec;
use alloc::vec::Vec;

use crate::bank::{Region, ResolvedBank};
use crate::resample::{Interpolation, Resampler};
use crate::voice::{Controls, Note, Voice};

/// Default number of voices.
pub const DEFAULT_VOICES: usize = 64;

/// Default gain applied to the whole mix.
pub const DEFAULT_MASTER_GAIN: f32 = 1.1;

/// The voice pool and its output settings.
#[derive(Debug, Clone)]
pub struct Mixer {
    sample_rate: u32,
    frame_len: i32,
    master_gain: f32,
    interpolation: Interpolation,
    resampler: Resampler,
    voices: Vec<Option<Voice>>,
}

impl Mixer {
    /// A mixer at `sample_rate` Hz with `voices` voices.
    pub fn new(sample_rate: u32, voices: usize) -> Self {
        Self {
            sample_rate,
            frame_len: (sample_rate / 200) as i32,
            master_gain: DEFAULT_MASTER_GAIN,
            interpolation: Interpolation::default(),
            resampler: Resampler::new(),
            voices: vec![None; voices],
        }
    }

    /// Output sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Sets the gain applied to the whole mix.
    pub fn set_master_gain(&mut self, gain: f32) {
        self.master_gain = gain;
    }

    /// Sets how waves are read between samples.
    pub fn set_interpolation(&mut self, mode: Interpolation) {
        self.interpolation = mode;
    }

    /// Starts `note` on `region`; does nothing if the region has no usable wave.
    pub fn note_on(&mut self, bank: &ResolvedBank, region: &Region, note: &Note) {
        let Some(index) = region.wave else {
            return;
        };
        let Some(wave) = bank.wave(index).filter(|w| !w.samples.is_empty()) else {
            return;
        };
        if note.tie {
            let rate = self.sample_rate;
            let held = self
                .sounding()
                .find(|v| !v.released && v.track == note.track);
            if let Some(v) = held {
                v.tie(note, region, rate);
                return;
            }
        }
        let voice = Voice::new(note, region, index, wave, self.sample_rate);
        let slot = self.alloc();
        self.voices[slot] = Some(voice);
    }

    /// A free slot, or else the most expendable voice, which is the one nearest silence among the lowest steal rank.
    fn alloc(&mut self) -> usize {
        if let Some(free) = self.voices.iter().position(Option::is_none) {
            return free;
        }
        let mut best = 0;
        let mut best_key = None;
        for (i, v) in self.voices.iter().enumerate() {
            let Some(v) = v else { continue };
            let key = (v.steal_rank(), v.env.value());
            if best_key.is_none_or(|(r, db)| key.0 < r || (key.0 == r && key.1 < db)) {
                best = i;
                best_key = Some(key);
            }
        }
        best
    }

    fn sounding(&mut self) -> impl Iterator<Item = &mut Voice> {
        self.voices.iter_mut().flatten()
    }

    /// Releases the held notes of `key` on `track`.
    pub fn note_off(&mut self, track: usize, key: i32) {
        for v in self.sounding() {
            if !v.released && v.track == track && v.key == key {
                v.release();
            }
        }
    }

    /// Releases every note of `track`.
    pub fn release_track(&mut self, track: usize) {
        for v in self.sounding() {
            if !v.released && v.track == track {
                v.release();
            }
        }
    }

    /// Applies live controls to every voice of `track`.
    pub fn update_track(&mut self, track: usize, controls: Controls) {
        for v in self.sounding() {
            if v.track == track {
                v.apply(controls);
            }
        }
    }

    /// Counts down note gates by one tick and releases the notes that reach 0.
    pub fn tick_gates(&mut self) {
        for v in self.sounding() {
            if v.released || v.gate_left < 0 {
                continue;
            }
            v.gate_left -= 1;
            if v.gate_left <= 0 {
                v.release();
            }
        }
    }

    /// Adds every voice into interleaved stereo `out`, then scales all of `out` by the master gain.
    pub fn render(&mut self, bank: &ResolvedBank, out: &mut [f32]) {
        for slot in &mut self.voices {
            let Some(v) = slot else { continue };
            let alive = bank.wave(v.wave).is_some_and(|wave| {
                v.render(
                    wave,
                    &self.resampler,
                    self.interpolation,
                    self.frame_len,
                    self.sample_rate,
                    out,
                )
            });
            if !alive {
                *slot = None;
            }
        }
        for s in out {
            *s *= self.master_gain;
        }
    }

    /// Number of sounding voices.
    pub fn active_voices(&self) -> usize {
        self.voices.iter().flatten().count()
    }

    /// True if `track` has a sounding voice.
    pub fn track_has_voice(&self, track: usize) -> bool {
        self.voices.iter().flatten().any(|v| v.track == track)
    }
}
