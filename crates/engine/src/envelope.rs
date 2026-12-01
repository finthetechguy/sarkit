//! The ADSR envelope, kept in tenths of a decibel from the floor of −904 up to 0 and stepped once per sound frame.

/// Envelope floor and starting value, in tenths of a decibel.
pub const FLOOR: f32 = -904.0;

/// Level in decibels at or below which the gain is exactly 0.
pub const SILENCE_DB: f32 = -90.4;

/// Length of one 3DS envelope frame in milliseconds.
pub const FRAME_MS: i64 = 5;

pub use crate::tables::{ATTACK_COEFFICIENTS, SUSTAIN_LEVELS, VOLUME_RATIOS};

/// Index of 0 dB in [`VOLUME_RATIOS`].
const VOLUME_ZERO: i32 = 904;

/// Decay or release rate in tenths of a decibel per millisecond.
pub fn rate(param: u8) -> f32 {
    match param {
        127.. => 65535.0,
        126 => 24.0,
        50.. => 12.0 / f32::from(126 - param),
        _ => f32::from(2 * param + 1) * 0.001_562_5,
    }
}

/// Converts a level in tenths of a decibel to a linear gain through [`volume_ratio`].
pub fn db_to_linear(tenths: f32) -> f32 {
    volume_ratio(tenths * 0.1)
}

/// The linear gain for `db` decibels, as the console looks it up in [`VOLUME_RATIOS`].
///
/// The level is clamped to −90.4…+6 dB, multiplied by 10 and truncated towards zero to a step, so the gain is
/// at most 0.1 dB away from `10 ^ (dB / 20)`. −90.4 dB and below is exactly 0.
pub fn volume_ratio(db: f32) -> f32 {
    // A NaN stays NaN through the clamp and truncates to the 0 dB step.
    let db = db.clamp(SILENCE_DB, 6.0);
    VOLUME_RATIOS[((db * 10.0) as i32 + VOLUME_ZERO) as usize]
}

/// ADSR parameters turned into per-frame quantities.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnvelopeParams {
    /// Attack multiplier per frame; 0 means instant.
    pub attack_mul: f32,
    /// Tenths of a decibel removed per frame during decay.
    pub decay_per_frame: f32,
    /// Tenths of a decibel removed per frame during release.
    pub release_per_frame: f32,
    /// Sustain level in tenths of a decibel.
    pub sustain: f32,
    /// Hold time in milliseconds.
    pub hold_ms: i64,
}

impl EnvelopeParams {
    /// Converts raw 0–127 parameters for 5 ms frames; values above 127 are clamped.
    pub fn new(attack: u8, decay: u8, sustain: u8, release: u8, hold: u8) -> Self {
        Self::with_frame(attack, decay, sustain, release, hold, FRAME_MS)
    }

    /// Like [`EnvelopeParams::new`], for frames of `frame_ms` milliseconds.
    pub fn with_frame(
        attack: u8,
        decay: u8,
        sustain: u8,
        release: u8,
        hold: u8,
        frame_ms: i64,
    ) -> Self {
        let [a, d, s, r, h] = [attack, decay, sustain, release, hold].map(|p| p.min(127));
        let coef = ATTACK_COEFFICIENTS[usize::from(a)];
        let hold = i64::from(h) + 1;
        // The attack multiplies by its coefficient once per millisecond.
        let attack_mul = (0..frame_ms).fold(1.0, |m, _| m * coef);
        Self {
            attack_mul,
            decay_per_frame: rate(d) * frame_ms as f32,
            release_per_frame: rate(r) * frame_ms as f32,
            sustain: f32::from(SUSTAIN_LEVELS[usize::from(s)]),
            hold_ms: hold * hold / 4,
        }
    }
}

/// Envelope stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    /// Rising towards full level.
    Attack,
    /// Staying at full level.
    Hold,
    /// Falling towards the sustain level.
    Decay,
    /// Staying at the sustain level.
    Sustain,
    /// Falling towards the floor after note-off.
    Release,
}

/// The running envelope of one voice.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Envelope {
    params: EnvelopeParams,
    phase: Phase,
    value: f32,
    hold_left: i64,
    frame_ms: i64,
}

impl Envelope {
    /// An envelope at the floor, about to start its attack, stepped in 5 ms frames.
    pub fn new(params: EnvelopeParams) -> Self {
        Self::with_frame(params, FRAME_MS)
    }

    /// Like [`Envelope::new`], stepped in frames of `frame_ms` milliseconds, which `params` must be made for.
    pub fn with_frame(params: EnvelopeParams, frame_ms: i64) -> Self {
        Self {
            params,
            phase: Phase::Attack,
            value: FLOOR,
            hold_left: params.hold_ms,
            frame_ms,
        }
    }

    /// The current stage.
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The current level in tenths of a decibel.
    pub fn value(&self) -> f32 {
        self.value
    }

    /// The current level as a linear gain.
    pub fn gain(&self) -> f32 {
        db_to_linear(self.value)
    }

    /// Starts the release from the current level.
    pub fn release(&mut self) {
        self.phase = Phase::Release;
    }

    /// Starts the release from the current level at release rate `release` instead of the note's own.
    pub fn release_at(&mut self, release: u8) {
        let params = EnvelopeParams::with_frame(0, 0, 0, release, 0, self.frame_ms);
        self.params.release_per_frame = params.release_per_frame;
        self.release();
    }

    /// Advances one frame; returns false, without advancing, once the release is below the floor.
    ///
    /// The check comes before the step, so the frame that takes the release below the floor still plays, fading to
    /// silence, and the voice ends on the frame after.
    pub fn step(&mut self) -> bool {
        if self.phase == Phase::Release && self.value < FLOOR {
            return false;
        }
        let p = &self.params;
        match self.phase {
            Phase::Attack => {
                self.value *= p.attack_mul;
                // Within 1/32 dB of full level counts as full.
                if self.value > -0.031_25 {
                    self.value = 0.0;
                    self.phase = if self.hold_left > 0 {
                        Phase::Hold
                    } else {
                        Phase::Decay
                    };
                }
            }
            Phase::Hold => {
                self.hold_left -= self.frame_ms;
                if self.hold_left <= 0 {
                    self.phase = Phase::Decay;
                }
            }
            Phase::Decay => {
                self.value -= p.decay_per_frame;
                if self.value <= p.sustain {
                    self.value = p.sustain;
                    self.phase = Phase::Sustain;
                }
            }
            Phase::Sustain => {}
            Phase::Release => self.value -= p.release_per_frame,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames from note-on until the attack reaches full level.
    fn attack_frames(attack: u8) -> u32 {
        let mut env = Envelope::new(EnvelopeParams::new(attack, 127, 127, 127, 0));
        let mut frames = 0;
        while env.phase() == Phase::Attack {
            env.step();
            frames += 1;
        }
        frames
    }

    /// Frames from note-off at full level until the voice is freed.
    fn release_frames(release: u8) -> u32 {
        let mut env = Envelope::new(EnvelopeParams::new(127, 127, 127, release, 0));
        env.step();
        env.release();
        let mut frames = 0;
        while env.step() {
            frames += 1;
        }
        frames + 1
    }

    #[test]
    fn rates() {
        assert_eq!(rate(127), 65535.0);
        assert_eq!(rate(126), 24.0);
        assert_eq!(rate(124), 6.0);
        assert_eq!(rate(0), 0.001_562_5);
    }

    #[test]
    fn instant_attack_and_release() {
        assert_eq!(attack_frames(127), 1);
        // One frame fading to silence, then the voice ends.
        assert_eq!(release_frames(127), 2);
    }

    #[test]
    fn known_timings() {
        // Attack 120 rises from the floor in 40 ms.
        assert_eq!(attack_frames(120), 8);
        // Release 124 falls 30 per frame, so it is below -904 after 31 frames (155 ms) and ends on the next.
        assert_eq!(release_frames(124), 32);
    }

    #[test]
    fn hold_then_decay_to_sustain() {
        let mut env = Envelope::new(EnvelopeParams::new(127, 100, 64, 127, 9));
        assert_eq!(env.params.hold_ms, 25);
        env.step();
        assert_eq!(env.phase(), Phase::Hold);
        for _ in 0..5 {
            env.step();
        }
        assert_eq!(env.phase(), Phase::Decay);
        while env.phase() == Phase::Decay {
            env.step();
        }
        assert_eq!(env.value(), -119.0);
        assert_eq!(env.phase(), Phase::Sustain);
    }

    #[test]
    fn linear_gain() {
        assert_eq!(db_to_linear(0.0), 1.0);
        assert_eq!(db_to_linear(FLOOR), 0.0);
        assert_eq!(db_to_linear(200.0), db_to_linear(60.0));
        assert!((db_to_linear(-200.0) - 0.1).abs() < 1e-6);
    }

    #[test]
    fn volume_ratio_steps_by_tenths() {
        // Every whole tenth lands on its own step, and anything between truncates towards 0 dB.
        for tenths in -904..=60 {
            assert_eq!(
                db_to_linear(tenths as f32),
                VOLUME_RATIOS[(tenths + 904) as usize]
            );
        }
        assert_eq!(volume_ratio(-0.09), 1.0);
        assert_eq!(volume_ratio(0.09), 1.0);
        assert_eq!(volume_ratio(-3.05), VOLUME_RATIOS[904 - 30]);
        assert_eq!(volume_ratio(-1000.0), 0.0);
        assert_eq!(volume_ratio(f32::NAN), 1.0);
    }

    #[test]
    fn wii_u_frames_count_3_ms() {
        let params = |a, r, h| EnvelopeParams::with_frame(a, 127, 127, r, h, 3);
        let coef = ATTACK_COEFFICIENTS[100];
        assert_eq!(params(100, 127, 0).attack_mul, coef * coef * coef);
        // Release 124 falls 18 per frame, so it is below -904 after 51 frames and ends on the next.
        let mut env = Envelope::with_frame(params(127, 124, 0), 3);
        env.step();
        env.release();
        let mut frames = 1;
        while env.step() {
            frames += 1;
        }
        assert_eq!(frames, 52);
        // Hold 9 lasts 25 ms, which is 9 frames of 3 ms.
        let mut env = Envelope::with_frame(params(127, 127, 9), 3);
        env.step();
        let mut held = 0;
        while env.phase() == Phase::Hold {
            env.step();
            held += 1;
        }
        assert_eq!(held, 9);
    }

    #[test]
    fn parameters_are_clamped() {
        assert_eq!(EnvelopeParams::new(200, 200, 200, 200, 200), {
            EnvelopeParams::new(127, 127, 127, 127, 127)
        });
    }
}
