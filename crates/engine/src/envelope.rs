//! The ADSR envelope, kept in tenths of a decibel from the floor of −904 up to 0 and stepped once per 5 ms frame.

/// Envelope floor and starting value, in tenths of a decibel.
pub const FLOOR: f32 = -904.0;

/// Level in decibels at or below which the gain is exactly 0.
pub const SILENCE_DB: f32 = -90.4;

/// Length of one envelope frame in milliseconds.
pub const FRAME_MS: i64 = 5;

/// Per-millisecond attack multipliers, indexed by the attack parameter.
pub const ATTACK_COEFFICIENTS: [f32; 128] = [
    0.9992175, 0.9984326, 0.9976452, 0.9968553, 0.9960629, 0.9952679, 0.9944704, 0.9936704,
    0.9928677, 0.9920625, 0.9912546, 0.9904441, 0.9896309, 0.9888151, 0.9879965, 0.9871752,
    0.9863512, 0.9855244, 0.9846949, 0.9838625, 0.9830273, 0.9821893, 0.9813483, 0.9805045,
    0.9796578, 0.9788081, 0.9779555, 0.9770999, 0.9762413, 0.9753797, 0.974515, 0.9736472,
    0.9727763, 0.9719023, 0.9710251, 0.9701448, 0.9692612, 0.9683744, 0.9674844, 0.966591,
    0.9656944, 0.9647944, 0.963891, 0.9629842, 0.962074, 0.9611604, 0.9602433, 0.9593226,
    0.9583984, 0.9574706, 0.9565392, 0.9556042, 0.9546655, 0.9537231, 0.9527769, 0.951827,
    0.9508732, 0.9499157, 0.9489542, 0.9479888, 0.9470195, 0.9460462, 0.9450689, 0.9440875,
    0.943102, 0.9421124, 0.9411186, 0.9401206, 0.9391184, 0.9381118, 0.9371009, 0.9360856,
    0.9350659, 0.9340417, 0.9330131, 0.9319798, 0.930942, 0.9298995, 0.9288523, 0.9278004,
    0.9267436, 0.9256821, 0.9246156, 0.9235442, 0.9224678, 0.9213864, 0.9202998, 0.9192081,
    0.9181112, 0.9170091, 0.9159016, 0.9147887, 0.9136703, 0.9125465, 0.9114171, 0.9102821,
    0.9091414, 0.9079949, 0.9068427, 0.9056845, 0.9045204, 0.9033502, 0.902174, 0.9009916,
    0.8998029, 0.898608, 0.8974066, 0.8961988, 0.8949844, 0.8900599, 0.8824622, 0.8759247,
    0.8691861, 0.8636406, 0.8535788, 0.8430189, 0.8286135, 0.8149099, 0.8002172, 0.7780663,
    0.755475, 0.7242125, 0.6828239, 0.6329169, 0.5592135, 0.4551411, 0.329877, 0.0,
];

/// Sustain levels in tenths of a decibel, indexed by the sustain parameter: `round(400 × log10(s / 127))`, the level
/// of `(s / 127)²`, with parameters 0 and 1 at −723 and −722.
pub use crate::tables::SUSTAIN_LEVELS;

/// Linear ratio at each tenth of a decibel from −90.4 dB (index 0, exactly 0) to +6.0 dB (index 964), 0 dB at index
/// 904: `10^(dB / 20)` written to 9 decimal places, or to 6 significant digits below 1e-4, and read as an `f32`.
pub use crate::tables::VOLUME_RATIOS;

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
    /// Converts raw 0–127 parameters; values above 127 are clamped.
    pub fn new(attack: u8, decay: u8, sustain: u8, release: u8, hold: u8) -> Self {
        let [a, d, s, r, h] = [attack, decay, sustain, release, hold].map(|p| p.min(127));
        let coef = ATTACK_COEFFICIENTS[usize::from(a)];
        let hold = i64::from(h) + 1;
        Self {
            attack_mul: coef * coef * coef * coef * coef,
            decay_per_frame: rate(d) * 5.0,
            release_per_frame: rate(r) * 5.0,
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
}

impl Envelope {
    /// An envelope at the floor, about to start its attack.
    pub fn new(params: EnvelopeParams) -> Self {
        Self {
            params,
            phase: Phase::Attack,
            value: FLOOR,
            hold_left: params.hold_ms,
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
        self.params.release_per_frame = EnvelopeParams::new(0, 0, 0, release, 0).release_per_frame;
        self.release();
    }

    /// Advances one 5 ms frame; returns false, without advancing, once the release is below the floor.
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
                self.hold_left -= FRAME_MS;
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
    fn parameters_are_clamped() {
        assert_eq!(EnvelopeParams::new(200, 200, 200, 200, 200), {
            EnvelopeParams::new(127, 127, 127, 127, 127)
        });
    }
}
