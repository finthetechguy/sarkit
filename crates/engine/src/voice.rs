//! One sounding note: a wave read at a pitch, shaped by an envelope and split into stereo.

use crate::bank::{DecodedWave, Region};
use crate::envelope::{Envelope, EnvelopeParams, Phase, db_to_linear};
use crate::math;
use crate::resample::{Interpolation, Resampler};

/// Pan angle at full right, one `f32` step below `FRAC_PI_2`.
const PAN_ANGLE: f32 = f32::from_bits(0x3fc9_0fda);

/// Live track controls applied to every voice of the track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Controls {
    /// Linear gain from volume and expression.
    pub gain: f32,
    /// Pan from 0 (left) to 127 (right), 64 being centre.
    pub pan: i32,
    /// Pitch bend in semitones.
    pub bend: f32,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            gain: 1.0,
            pan: 64,
            bend: 0.0,
        }
    }
}

/// Envelope parameters that replace the region's own when set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct EnvelopeOverrides {
    /// Attack.
    pub attack: Option<u8>,
    /// Decay.
    pub decay: Option<u8>,
    /// Sustain level.
    pub sustain: Option<u8>,
    /// Release.
    pub release: Option<u8>,
}

/// Everything a note-on needs besides the region.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Note {
    /// Track that plays the note.
    pub track: usize,
    /// Key before transposition.
    pub key: i32,
    /// Velocity from 0 to 127.
    pub velocity: u8,
    /// Semitones added to the key.
    pub transpose: i32,
    /// Ticks until note-off, or 0 or less to hold the note.
    pub gate: i64,
    /// Live track controls at note-on.
    pub controls: Controls,
    /// Track envelope overrides.
    pub envelope: EnvelopeOverrides,
}

/// A sounding voice.
#[derive(Debug, Clone, PartialEq)]
pub struct Voice {
    pub(crate) wave: usize,
    pub(crate) track: usize,
    pub(crate) key: i32,
    pub(crate) released: bool,
    pub(crate) gate_left: i64,
    pub(crate) env: Envelope,
    pos: f64,
    looped: bool,
    step: f64,
    base_step: f64,
    base_amp: f32,
    region_pan: i32,
    amp_l: f32,
    amp_r: f32,
    cur_gain: f32,
    gain_step: f32,
    frame_left: i32,
}

impl Voice {
    /// Starts a note on `wave`, which the region points at, for an output rate of `sample_rate`.
    pub(crate) fn new(
        note: &Note,
        region: &Region,
        wave_index: usize,
        wave: &DecodedWave,
        sample_rate: u32,
    ) -> Self {
        let semis = f64::from(note.key + note.transpose - i32::from(region.base_note));
        let base_step =
            math::pow(2.0, semis / 12.0) * f64::from(wave.sample_rate) / f64::from(sample_rate);
        // Velocity is squared, while region volume stays linear.
        let vel = f32::from(note.velocity) / 127.0;
        let e = region.envelope;
        let o = note.envelope;
        let params = EnvelopeParams::new(
            o.attack.unwrap_or(e.attack),
            o.decay.unwrap_or(e.decay),
            o.sustain.unwrap_or(e.sustain),
            o.release.unwrap_or(e.release),
            e.hold,
        );
        let mut voice = Self {
            wave: wave_index,
            track: note.track,
            key: note.key,
            released: false,
            gate_left: if note.gate > 0 { note.gate } else { -1 },
            env: Envelope::new(params),
            pos: 0.0,
            looped: false,
            step: 0.0,
            base_step,
            base_amp: vel * vel * (f32::from(region.volume) / 127.0),
            region_pan: i32::from(region.pan),
            amp_l: 0.0,
            amp_r: 0.0,
            cur_gain: 0.0,
            gain_step: 0.0,
            frame_left: 0,
        };
        voice.apply(note.controls);
        voice
    }

    /// Applies live track controls to the pitch and the stereo gains.
    pub(crate) fn apply(&mut self, c: Controls) {
        self.step = self.base_step * math::pow(2.0, f64::from(c.bend) / 12.0);
        let amp = self.base_amp * c.gain;
        let pan = (self.region_pan + (c.pan - 64)).clamp(0, 127);
        let pf = pan as f32 / 127.0;
        self.amp_l = amp * math::cosf(pf * PAN_ANGLE);
        self.amp_r = amp * math::sinf(pf * PAN_ANGLE);
    }

    /// Starts the release.
    pub(crate) fn release(&mut self) {
        self.released = true;
        self.env.release();
    }

    /// How readily the voice is stolen, lowest first: released, then decaying or sustaining, then the rest.
    pub(crate) fn steal_rank(&self) -> u8 {
        if self.released {
            0
        } else if matches!(self.env.phase(), Phase::Decay | Phase::Sustain) {
            1
        } else {
            2
        }
    }

    /// Adds the voice into interleaved stereo `out`; returns false once the voice has ended.
    pub(crate) fn render(
        &mut self,
        wave: &DecodedWave,
        resampler: &Resampler,
        mode: Interpolation,
        frame_len: i32,
        out: &mut [f32],
    ) -> bool {
        let loop_end = if wave.looped {
            f64::from(wave.loop_end)
        } else {
            wave.samples.len() as f64
        };
        let loop_start = f64::from(wave.loop_start);
        for frame in out.chunks_exact_mut(2) {
            if self.frame_left <= 0 {
                if !self.env.step() {
                    return false;
                }
                // The gain ramps linearly to the new envelope level over one frame.
                let target = db_to_linear(self.env.value());
                self.gain_step = (target - self.cur_gain) / frame_len as f32;
                self.frame_left = frame_len;
            }
            let idx = self.pos as usize;
            let frac = (self.pos - idx as f64) as f32;
            let sample = resampler.read(mode, wave, idx, frac, self.step, self.looped);
            let g = self.cur_gain * sample;
            frame[0] += g * self.amp_l;
            frame[1] += g * self.amp_r;
            self.cur_gain += self.gain_step;
            self.frame_left -= 1;
            self.pos += self.step;
            if self.pos >= loop_end {
                if wave.looped && loop_end > loop_start {
                    self.pos -= loop_end - loop_start;
                    self.looped = true;
                } else {
                    return false;
                }
            }
        }
        true
    }
}
