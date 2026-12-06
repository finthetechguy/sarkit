//! A fixed pool of voices mixed into interleaved stereo.

use alloc::vec;
use alloc::vec::Vec;

use crate::bank::{Region, ResolvedBank};
use crate::platform::PlatformProfile;
use crate::resample::{Interpolation, Resampler};
use crate::voice::{Controls, Note, Voice};

/// Release rate of the notes a key group cuts off.
const KEY_GROUP_RELEASE: u8 = 126;

/// Default number of voices.
pub const DEFAULT_VOICES: usize = 64;

/// Default gain applied to the whole mix.
pub const DEFAULT_MASTER_GAIN: f32 = 1.1;

/// Volume, pitch and pan applied to every voice of one sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SoundMix {
    /// Linear gain.
    pub gain: f32,
    /// Pitch ratio.
    pub pitch: f64,
    /// Pan offset in pan steps.
    pub pan: i32,
    /// True while the sound is paused.
    pub paused: bool,
    /// Pan curve, 0 to 8.
    pub pan_curve: u8,
    /// Pan mode of stereo waves: 0 dual, 1 balance.
    pub pan_mode: u8,
}

impl Default for SoundMix {
    fn default() -> Self {
        Self {
            gain: 1.0,
            pitch: 1.0,
            pan: 0,
            paused: false,
            pan_curve: 0,
            pan_mode: 0,
        }
    }
}

/// How a note finds a voice when every voice is in use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Allocation {
    /// As the console does: the lowest-priority voice, oldest first, gives way if its priority is not above the new note's; otherwise the note doesn't play.
    #[default]
    Priority,
    /// sarkit's earlier rule: the voice nearest silence gives way, released voices first, then decaying ones; a note always plays.
    Legacy,
}

/// The voice pool and its output settings.
#[derive(Debug, Clone)]
pub struct Mixer {
    sample_rate: u32,
    /// Output frames mixed so far.
    pos: u64,
    /// Index of the sound frame `pos` is in.
    frame: u64,
    master_gain: f32,
    interpolation: Interpolation,
    resampler: Resampler,
    voices: Vec<Option<Voice>>,
    owner: usize,
    mixes: Vec<SoundMix>,
    /// Clock that orders voice starts and releases.
    serial: u64,
    allocation: Allocation,
    platform: PlatformProfile,
    /// Seeds each voice's random state for the Switch LFO's random curve.
    lfo_rng: u32,
}

impl Mixer {
    /// A mixer at `sample_rate` Hz with `voices` voices.
    pub fn new(sample_rate: u32, voices: usize) -> Self {
        Self {
            sample_rate,
            pos: 0,
            frame: 0,
            master_gain: DEFAULT_MASTER_GAIN,
            interpolation: Interpolation::default(),
            resampler: Resampler::new(),
            voices: vec![None; voices],
            owner: 0,
            mixes: vec![SoundMix::default()],
            serial: 0,
            allocation: Allocation::default(),
            platform: PlatformProfile::default(),
            lfo_rng: crate::seq::DEFAULT_SEED,
        }
    }

    /// Sets the console whose frame timing, envelopes and filters the voices follow; voices already sounding keep theirs.
    pub fn set_platform(&mut self, platform: PlatformProfile) {
        self.platform = platform;
    }

    /// The console the voices follow.
    pub fn platform(&self) -> PlatformProfile {
        self.platform
    }

    /// Sets how notes take voices when every voice is in use.
    pub fn set_allocation(&mut self, allocation: Allocation) {
        self.allocation = allocation;
    }

    /// The next value of the clock that orders starts and releases.
    fn tick_order(&mut self) -> u64 {
        let order = self.serial;
        self.serial += 1;
        order
    }

    /// Makes room for `count` sounds, each with its own mix.
    pub(crate) fn set_sounds(&mut self, count: usize) {
        self.mixes = vec![SoundMix::default(); count.max(1)];
    }

    /// Sets the sound that later note and track calls act on.
    pub(crate) fn set_owner(&mut self, owner: usize) {
        self.owner = owner;
    }

    /// Output position where sound frame `k` starts; a sound frame is one frame of the console's mixer.
    fn frame_start(&self, k: u64) -> u64 {
        self.platform.frame_start(k, self.sample_rate)
    }

    /// Output frames left until the next sound frame starts.
    pub(crate) fn frame_left(&self) -> usize {
        (self.frame_start(self.frame + 1) - self.pos) as usize
    }

    /// The index of the sound frame being mixed, if mixing is at its very start.
    pub(crate) fn frame_starting(&self) -> Option<u64> {
        (self.pos == self.frame_start(self.frame)).then_some(self.frame)
    }

    fn move_on(&mut self, n: usize) {
        self.pos += n as u64;
        while self.pos >= self.frame_start(self.frame + 1) {
            self.frame += 1;
        }
    }

    /// Sets the mix of sound `owner` and applies it to the sound's voices.
    pub(crate) fn set_mix(&mut self, owner: usize, mix: SoundMix) {
        if self.mixes[owner] == mix {
            return;
        }
        self.mixes[owner] = mix;
        for v in self.voices.iter_mut().flatten() {
            if v.owner == owner {
                v.apply(v.controls, &mix);
            }
        }
    }

    /// Ends every voice of sound `owner` at once.
    pub(crate) fn kill(&mut self, owner: usize) {
        for slot in &mut self.voices {
            if slot.as_ref().is_some_and(|v| v.owner == owner) {
                *slot = None;
            }
        }
    }

    /// Number of sounding voices of sound `owner`.
    pub(crate) fn owner_voices(&self, owner: usize) -> usize {
        self.voices
            .iter()
            .flatten()
            .filter(|v| v.owner == owner)
            .count()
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

    /// The filter tables shared by every voice.
    pub(crate) fn resampler(&self) -> &Resampler {
        &self.resampler
    }

    /// Starts `note` on `region`; does nothing if the region has no usable wave, or if no voice will give way to it.
    pub fn note_on(&mut self, bank: &ResolvedBank, region: &Region, note: &Note) {
        let Some(index) = region.wave else {
            return;
        };
        let Some(wave) = bank.wave(index).filter(|w| !w.samples.is_empty()) else {
            return;
        };
        let mix = self.mixes[self.owner];
        if note.monophonic && !note.tie {
            let rate = self.sample_rate;
            let owner = self.owner;
            // The track's latest voice takes the note, unless it is already letting go.
            let latest = self
                .voices
                .iter_mut()
                .filter(|v| {
                    v.as_ref()
                        .is_some_and(|v| v.owner == owner && v.track == note.track)
                })
                .max_by_key(|v| v.as_ref().map_or(0, |v| v.serial));
            if let Some(slot) = latest {
                match slot {
                    Some(v) if !v.released => {
                        v.tie(note, region, rate, &mix);
                        return;
                    }
                    _ => *slot = None,
                }
            }
        }
        if note.tie {
            let rate = self.sample_rate;
            let held = self
                .sounding()
                .find(|v| !v.released && v.track == note.track);
            if let Some(v) = held {
                v.tie(note, region, rate, &mix);
                return;
            }
        }
        let Some(slot) = self.alloc(note.priority) else {
            return;
        };
        let mut voice = Voice::new(
            note,
            region,
            index,
            wave,
            self.sample_rate,
            &mix,
            self.platform,
        );
        voice.owner = self.owner;
        voice.serial = self.tick_order();
        voice.priority_order = voice.serial;
        self.lfo_rng = self
            .lfo_rng
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        voice.seed_lfos(self.lfo_rng);
        self.voices[slot] = Some(voice);
        if region.key_group != 0 {
            // A note in a key group cuts off the track's other notes in the same group.
            let order = self.tick_order();
            let (owner, group) = (self.owner, region.key_group);
            for (i, v) in self.voices.iter_mut().enumerate() {
                let Some(v) = v else { continue };
                if i != slot && v.owner == owner && v.track == note.track && v.key_group == group {
                    v.release_at(KEY_GROUP_RELEASE, order);
                }
            }
        }
    }

    /// A slot for a note of `priority`: a free one, or one whose voice gives way, or `None` if none will.
    fn alloc(&mut self, priority: u8) -> Option<usize> {
        if let Some(free) = self.voices.iter().position(Option::is_none) {
            return Some(free);
        }
        match self.allocation {
            Allocation::Priority => {
                let (slot, lowest) = self
                    .voices
                    .iter()
                    .enumerate()
                    .filter_map(|(i, v)| Some((i, v.as_ref()?)))
                    .min_by_key(|(_, v)| (v.priority, v.priority_order))?;
                (lowest.priority <= priority).then_some(slot)
            }
            Allocation::Legacy => self.alloc_legacy(),
        }
    }

    /// The most expendable voice, which is the one nearest silence among the lowest steal rank.
    fn alloc_legacy(&self) -> Option<usize> {
        if self.voices.is_empty() {
            return None;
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
        Some(best)
    }

    /// Sounding voices of the current owner.
    fn sounding(&mut self) -> impl Iterator<Item = &mut Voice> {
        let owner = self.owner;
        self.voices
            .iter_mut()
            .flatten()
            .filter(move |v| v.owner == owner)
    }

    /// Releases the held notes of `key` on `track`, except those whose region ignores note-off.
    pub fn note_off(&mut self, track: usize, key: i32) {
        let order = self.tick_order();
        for v in self.sounding() {
            if !v.released && !v.ignore_note_off && v.track == track && v.key == key {
                v.release(order);
            }
        }
    }

    /// Ends every voice of `track` at once.
    pub fn kill_track(&mut self, track: usize) {
        let owner = self.owner;
        for slot in &mut self.voices {
            if slot
                .as_ref()
                .is_some_and(|v| v.owner == owner && v.track == track)
            {
                *slot = None;
            }
        }
    }

    /// Releases every note of `track`.
    pub fn release_track(&mut self, track: usize) {
        let order = self.tick_order();
        for v in self.sounding() {
            if !v.released && v.track == track {
                v.release(order);
            }
        }
    }

    /// Applies live controls to every voice of `track`.
    pub fn update_track(&mut self, track: usize, controls: Controls) {
        let mix = self.mixes[self.owner];
        for v in self.sounding() {
            if v.track == track {
                v.apply(controls, &mix);
            }
        }
    }

    /// Counts down note gates by one tick and releases the notes that reach 0, unless the damper holds them.
    pub fn tick_gates(&mut self) {
        let order = self.tick_order();
        for v in self.sounding() {
            v.tick_glide();
            if v.released || v.gate_left < 0 {
                continue;
            }
            if v.gate_left > 0 {
                v.gate_left -= 1;
            }
            if v.gate_left == 0 && !v.damper && !v.ignore_note_off {
                v.release(order);
            }
        }
    }

    /// Presses or lifts the damper of `track`, for its sounding notes as well as new ones.
    pub fn set_track_damper(&mut self, track: usize, on: bool) {
        for v in self.sounding() {
            if v.track == track {
                v.damper = on;
            }
        }
    }

    /// Adds every voice into interleaved stereo `out`, then scales all of `out` by the master gain.
    pub fn render(&mut self, bank: &ResolvedBank, out: &mut [f32]) {
        self.render_with(|_| Some(bank), out);
    }

    /// Like [`Mixer::render`], with the bank of each sound given by `banks`; paused sounds are skipped.
    pub(crate) fn render_with<'a>(
        &mut self,
        banks: impl Fn(usize) -> Option<&'a ResolvedBank>,
        out: &mut [f32],
    ) {
        let mut start = 0;
        while start < out.len() {
            // Each piece stays inside one sound frame, so voices step on the shared frame boundaries.
            let left = self.frame_left();
            let n = left.min((out.len() - start) / 2);
            let piece = &mut out[start..start + n * 2];
            for slot in &mut self.voices {
                let Some(v) = slot else { continue };
                if self.mixes[v.owner].paused {
                    continue;
                }
                let alive = banks(v.owner)
                    .and_then(|b| b.wave(v.wave))
                    .is_some_and(|wave| {
                        v.render(
                            wave,
                            &self.resampler,
                            self.interpolation,
                            left as i32,
                            self.sample_rate,
                            piece,
                        )
                    });
                if !alive {
                    *slot = None;
                }
            }
            self.move_on(n);
            start += n * 2;
        }
        for s in out {
            *s *= self.master_gain;
        }
    }

    /// Number of sounding voices.
    pub fn active_voices(&self) -> usize {
        self.voices.iter().flatten().count()
    }

    /// True if `track` of the current owner has a sounding voice.
    pub fn track_has_voice(&self, track: usize) -> bool {
        self.voices
            .iter()
            .flatten()
            .any(|v| v.owner == self.owner && v.track == track)
    }
}
