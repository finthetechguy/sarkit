//! One sounding note: a wave read at a pitch, shaped by an envelope and split into stereo.

use crate::bank::{DecodedWave, Region};
use crate::biquad::Biquad;
use crate::envelope::{Envelope, EnvelopeParams, Phase, db_to_linear, volume_ratio};
use crate::lowpass::Lowpass;
use crate::math;
use crate::mixer::SoundMix;
use crate::platform::PlatformProfile;
use crate::resample::{Interpolation, Resampler};
use crate::tables::LFO_QUARTER_SINE;

/// Pan angle at full right, one `f32` step below `FRAC_PI_2`.
const PAN_ANGLE: f32 = f32::from_bits(0x3fc9_0fda);

/// LFO target.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LfoTarget {
    /// Pitch, in semitones.
    #[default]
    Pitch,
    /// Volume, at 6 dB per unit.
    Volume,
    /// Pan, in pan steps.
    Pan,
    /// A target with no effect.
    Other(i32),
}

impl From<i32> for LfoTarget {
    fn from(kind: i32) -> Self {
        match kind {
            0 => Self::Pitch,
            1 => Self::Volume,
            2 => Self::Pan,
            other => Self::Other(other),
        }
    }
}

/// LFO settings, whose output is `depth × curve(phase) × range`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Lfo {
    /// Depth, as the raw value divided by 128.
    pub depth: f32,
    /// Speed in Hz.
    pub speed: f32,
    /// What the LFO moves.
    pub target: LfoTarget,
    /// Range multiplier.
    pub range: i32,
    /// Time from the note's start before the LFO moves, in milliseconds.
    pub delay_ms: i32,
    /// Wave shape on Switch: 0 sine, 1 triangle, 2 saw, 3 square, 4 random; other values give no output.
    pub curve: u8,
    /// Phase the LFO starts at on Switch, in 127ths of a cycle.
    pub phase: u8,
}

/// Live track controls applied to every voice of the track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Controls {
    /// Linear gain from volume and expression.
    pub gain: f32,
    /// Pan from 0 (left) to 127 (right), 64 being centre.
    pub pan: i32,
    /// Pitch bend in semitones.
    pub bend: f32,
    /// LFO settings.
    pub lfo: Lfo,
    /// LFOs 2 to 4, which only Switch has.
    pub extra_lfos: [Lfo; 3],
    /// Biquad filter kind.
    pub filter_kind: u8,
    /// Biquad filter value from 0 to 1, where 0 turns the filter off.
    pub filter_value: f32,
    /// Low-pass value from 0 to 1, where 0.9 and above leave the filter open (see [`crate::lowpass::cutoff`]).
    pub lowpass: f32,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            gain: 1.0,
            pan: 64,
            bend: 0.0,
            lfo: Lfo::default(),
            extra_lfos: [Lfo::default(); 3],
            filter_kind: 0,
            filter_value: 0.0,
            lowpass: 1.0,
        }
    }
}

/// A pitch glide that starts `start` semitones away and reaches the note after `frames` steps.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Portamento {
    /// Starting offset in semitones.
    pub start: f32,
    /// Length in steps, where 0 means no glide.
    pub frames: i32,
    /// The steps are sequence ticks, counted by [`crate::Mixer::tick_gates`], instead of 5 ms steps.
    pub by_tick: bool,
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
    /// Hold.
    pub hold: Option<u8>,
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
    /// Reuse the track's sounding voice without a new attack.
    pub tie: bool,
    /// Take over the track's sounding voice like a tie, but with the note's own length.
    pub monophonic: bool,
    /// Offset added to the region's pan, from -64 to 63.
    pub init_pan: i32,
    /// Keep the note sounding when its length runs out, until the damper is lifted.
    pub damper: bool,
    /// Voice priority from 0 to 255; higher notes are kept when voices run out.
    pub priority: u8,
    /// Keep the priority once the note is released, instead of dropping it to 1.
    pub release_priority_fix: bool,
    /// Pitch glide into the note.
    pub portamento: Portamento,
}

impl Default for Note {
    fn default() -> Self {
        Self {
            track: 0,
            key: 0,
            velocity: 0,
            transpose: 0,
            gate: 0,
            controls: Controls::default(),
            envelope: EnvelopeOverrides::default(),
            tie: false,
            monophonic: false,
            init_pan: 0,
            damper: false,
            priority: DEFAULT_PRIORITY,
            release_priority_fix: false,
            portamento: Portamento::default(),
        }
    }
}

/// Priority of a note with the default channel and track priorities, 64 each.
pub const DEFAULT_PRIORITY: u8 = 128;

/// Priority a released voice drops to.
const RELEASED_PRIORITY: u8 = 1;

/// A sounding voice.
#[derive(Debug, Clone, PartialEq)]
pub struct Voice {
    pub(crate) wave: usize,
    pub(crate) owner: usize,
    pub(crate) track: usize,
    pub(crate) key: i32,
    pub(crate) released: bool,
    /// Ticks left before note-off: 0 once the length has run out, below 0 for no length.
    pub(crate) gate_left: i64,
    /// Holds the note at the end of its length.
    pub(crate) damper: bool,
    /// Order in which voices started, for finding a track's latest.
    pub(crate) serial: u64,
    /// Priority when voices run out.
    pub(crate) priority: u8,
    /// Keeps `priority` through the release.
    pub(crate) release_priority_fix: bool,
    /// When the voice took its current priority, for ordering voices of equal priority.
    pub(crate) priority_order: u64,
    /// Key group of the voice's region, 0 for none.
    pub(crate) key_group: u8,
    /// The sound's pan curve.
    pan_curve: u8,
    /// The region ignores note-off, so only an explicit release ends the note before its sample does.
    pub(crate) ignore_note_off: bool,
    pub(crate) env: Envelope,
    wave_rate: u32,
    base_note: i32,
    /// Frequency ratio of the note's region.
    region_pitch: f32,
    pos: f64,
    looped: bool,
    step: f64,
    base_step: f64,
    base_amp: f32,
    region_pan: i32,
    live_amp: f32,
    live_pan: i32,
    amp_l: f32,
    amp_r: f32,
    /// The left and right gains the DSP is ramping through, and their steps per sample.
    cur_gain: [f32; 2],
    gain_step: [f32; 2],
    frame_left: i32,
    lfos: [Lfo; 4],
    lfo_state: [LfoState; 4],
    lfo_step_mul: f32,
    lfo_gain_mul: f32,
    filter: Biquad,
    lowpass: Lowpass,
    porta: Portamento,
    porta_elapsed: i32,
    /// How far a timed glide moves each frame.
    porta_inc: i32,
    /// The region asks the DSP for linear interpolation instead of its filter.
    linear: bool,
    platform: PlatformProfile,
    /// Mixer speed that picks the DSP filter: fixed at the voice's start on Wii U, and set each frame on Switch.
    dsp_speed: Option<f64>,
    pub(crate) controls: Controls,
}

/// Where one LFO of a voice is.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LfoState {
    phase: f32,
    /// Seconds since the note started, counted up to the LFO delay.
    waited: f32,
    /// The LFO has started moving, which on Switch sets its start phase.
    moving: bool,
    /// The random curve's value, which changes each time the phase wraps.
    random: f32,
    rng: u32,
}

impl Default for LfoState {
    fn default() -> Self {
        Self {
            phase: 0.0,
            waited: 0.0,
            moving: false,
            random: 1.0,
            rng: 0,
        }
    }
}

/// Resampling step for `key` on a wave rooted at `base_note`, scaled by the region's frequency ratio `ratio`.
fn base_step(key: i32, base_note: i32, ratio: f32, wave_rate: u32, sample_rate: u32) -> f64 {
    let semis = f64::from(key - base_note);
    math::pow(2.0, semis / 12.0) * f64::from(ratio) * f64::from(wave_rate) / f64::from(sample_rate)
}

/// Velocity is squared, while region volume stays linear.
fn base_amp(velocity: u8, region: &Region) -> f32 {
    let vel = f32::from(velocity) / 127.0;
    vel * vel * (f32::from(region.volume) / 127.0)
}

/// The LFO's sine at `phase`, from 0 to 1, in 128 steps a cycle: a quarter-wave of `round(127 × sin)` over 32 steps, divided by 127.
pub(crate) fn lfo_sine(phase: f32) -> f32 {
    let quarter = |i: i32| f32::from(LFO_QUARTER_SINE[i as usize]);
    let i = (phase * 128.0) as i32;
    let v = match i {
        ..32 => quarter(i),
        32..64 => quarter(64 - i),
        64..96 => -quarter(i - 64),
        _ => -quarter(128 - i),
    };
    v / 127.0
}

/// The Switch LFO's value at `phase` on `curve`, with `random` for the random curve.
pub(crate) fn lfo_curve(curve: u8, phase: f32, random: f32) -> f32 {
    match curve {
        0 => smooth_sine(phase),
        1 => match phase {
            p if p < 0.25 => 4.0 * p,
            p if p < 0.75 => 2.0 - 4.0 * p,
            p => 4.0 * p - 4.0,
        },
        2 => phase,
        3 => {
            if phase < 0.5 {
                0.0
            } else {
                1.0
            }
        }
        4 => random,
        _ => 0.0,
    }
}

/// `sin(2π × phase)` read from 256 points a cycle, with straight lines between them.
fn smooth_sine(phase: f32) -> f32 {
    let fixed = (f64::from(phase) * 4_294_967_296.0) as u64 as u32;
    let point = |i: u32| math::sin(core::f64::consts::TAU * f64::from(i & 0xff) / 256.0) as f32;
    let i = fixed >> 24;
    let frac = (fixed & 0x00ff_ffff) as f32 / 16_777_216.0;
    let a = point(i);
    a + (point(i + 1) - a) * frac
}

/// Left and right gains for `amp` at `pan` from 0 to 127, where 64 is the centre, on pan curve `curve`.
pub(crate) fn pan_gains(amp: f32, pan: f32, curve: u8) -> (f32, f32) {
    let p = (pan - 64.0) / 63.0;
    (amp * pan_ratio(p, curve), amp * pan_ratio(-p, curve))
}

/// The left gain at `pan` from -1 (left) to 1 (right) on pan curve `curve`, 0 to 8; the right gain is the left gain at `-pan`.
///
/// The pan is rounded to 1/128 first. Curves 0-2 are square root, 3-5 sine-cosine and 6-8 linear; within each, the second divides by the centre value so the centre is at 0 dB, and the third also clamps to 1. Any other value is curve 0.
pub fn pan_ratio(pan: f32, curve: u8) -> f32 {
    let curve = if curve > 8 { 0 } else { curve };
    let n = math::truncf((pan.clamp(-1.0, 1.0) + 1.0) * 0.5 * 256.0 + 0.5);
    let x = n / 256.0;
    let (value, centre) = match curve / 3 {
        0 => (math::sqrtf(1.0 - x), core::f32::consts::FRAC_1_SQRT_2),
        1 => (math::cosf(PAN_ANGLE * x), core::f32::consts::FRAC_1_SQRT_2),
        _ => (1.0 - x, 0.5),
    };
    match curve % 3 {
        0 => value.min(2.0),
        1 => (value / centre).min(2.0),
        _ => (value / centre).min(1.0),
    }
}

impl Voice {
    /// Starts a note on `wave`, which the region points at, for an output rate of `sample_rate`.
    pub(crate) fn new(
        note: &Note,
        region: &Region,
        wave_index: usize,
        wave: &DecodedWave,
        sample_rate: u32,
        mix: &SoundMix,
        platform: PlatformProfile,
    ) -> Self {
        let base_note = i32::from(region.base_note);
        let e = region.envelope;
        let o = note.envelope;
        let frame_ms = platform.frame_ms();
        let params = EnvelopeParams::with_frame(
            o.attack.unwrap_or(e.attack),
            o.decay.unwrap_or(e.decay),
            o.sustain.unwrap_or(e.sustain),
            o.release.unwrap_or(e.release),
            o.hold.unwrap_or(e.hold),
            frame_ms,
        );
        let mut voice = Self {
            wave: wave_index,
            owner: 0,
            track: note.track,
            key: note.key,
            released: false,
            gate_left: if note.gate > 0 && !note.tie {
                note.gate
            } else {
                -1
            },
            damper: note.damper,
            serial: 0,
            priority: note.priority,
            release_priority_fix: note.release_priority_fix,
            priority_order: 0,
            key_group: region.key_group,
            pan_curve: mix.pan_curve,
            ignore_note_off: region.ignore_note_off,
            env: Envelope::with_frame(params, frame_ms),
            wave_rate: wave.sample_rate,
            base_note,
            pos: 0.0,
            looped: false,
            step: 0.0,
            region_pitch: region.pitch,
            base_step: base_step(
                note.key + note.transpose,
                base_note,
                region.pitch,
                wave.sample_rate,
                sample_rate,
            ),
            base_amp: base_amp(note.velocity, region),
            region_pan: i32::from(region.pan) + note.init_pan,
            live_amp: 0.0,
            live_pan: 64,
            amp_l: 0.0,
            amp_r: 0.0,
            cur_gain: [0.0; 2],
            gain_step: [0.0; 2],
            frame_left: 0,
            lfos: [Lfo::default(); 4],
            lfo_state: [LfoState::default(); 4],
            lfo_step_mul: 1.0,
            lfo_gain_mul: 1.0,
            filter: Biquad::on(
                platform,
                note.controls.filter_kind,
                note.controls.filter_value,
            ),
            lowpass: Lowpass::on(platform),
            porta: Portamento::default(),
            porta_elapsed: 0,
            porta_inc: 1,
            // The Wii U library always picks one of the mixer's filters.
            linear: platform == PlatformProfile::Ctr && region.interpolation == 1,
            platform,
            dsp_speed: None,
            controls: note.controls,
        };
        voice.set_portamento(note.portamento);
        voice.apply(note.controls, mix);
        voice
    }

    /// Moves a sounding voice to the tied `note`, keeping its wave, position and envelope.
    pub(crate) fn tie(&mut self, note: &Note, region: &Region, sample_rate: u32, mix: &SoundMix) {
        self.key = note.key;
        // A tied note keeps the region, and so the frequency ratio, of the note it takes over.
        self.base_step = base_step(
            note.key + note.transpose,
            self.base_note,
            self.region_pitch,
            self.wave_rate,
            sample_rate,
        );
        self.base_amp = base_amp(note.velocity, region);
        // A tied note has no length; a monophonic one keeps its own.
        self.gate_left = if note.monophonic && !note.tie && note.gate > 0 {
            note.gate
        } else {
            -1
        };
        self.damper = note.damper;
        self.set_portamento(note.portamento);
        self.apply(note.controls, mix);
    }

    fn set_portamento(&mut self, p: Portamento) {
        self.porta = if p.frames > 0 && p.start != 0.0 {
            p
        } else {
            Portamento::default()
        };
        self.porta_elapsed = 0;
        self.porta_inc = 1;
        if self.platform == PlatformProfile::Cafe && !self.porta.by_tick {
            // Each step is 5 ms, counted in milliseconds a frame at a time.
            self.porta.frames = self.porta.frames.saturating_mul(5);
            self.porta_inc = self.platform.frame_ms() as i32;
        }
    }

    /// Applies live track controls and the sound's mix.
    pub(crate) fn apply(&mut self, c: Controls, mix: &SoundMix) {
        self.controls = c;
        self.step = self.base_step * math::pow(2.0, f64::from(c.bend) / 12.0) * mix.pitch;
        self.live_amp = self.base_amp * c.gain * mix.gain;
        self.live_pan = (self.region_pan + (c.pan - 64) + mix.pan).clamp(0, 127);
        self.pan_curve = mix.pan_curve;
        (self.amp_l, self.amp_r) = pan_gains(self.live_amp, self.live_pan as f32, self.pan_curve);
        self.lfos = [c.lfo, c.extra_lfos[0], c.extra_lfos[1], c.extra_lfos[2]];
        self.filter.set(c.filter_kind, c.filter_value);
        self.lowpass.set(c.lowpass);
    }

    /// Seeds the random curve of each LFO; the first LFO takes `seed` as it is.
    pub(crate) fn seed_lfos(&mut self, seed: u32) {
        for (k, state) in self.lfo_state.iter_mut().enumerate() {
            state.rng = seed.wrapping_add((k as u32).wrapping_mul(0x9e37_79b9));
        }
    }

    /// Advances the LFOs and the glide by one frame, which counts as the platform's frame length whatever its real length.
    fn modulate(&mut self) {
        self.lfo_step_mul = 1.0;
        self.lfo_gain_mul = 1.0;
        let count = if self.platform == PlatformProfile::Nx {
            4
        } else {
            1
        };
        let mut pitch: Option<f32> = None;
        let mut pan: Option<f32> = None;
        for k in 0..count {
            let Some(value) = self.lfo_value(k) else {
                continue;
            };
            match self.lfos[k].target {
                LfoTarget::Pitch => pitch = Some(pitch.map_or(value, |p| p + value)),
                LfoTarget::Volume => self.lfo_gain_mul *= volume_ratio(value * 6.0),
                LfoTarget::Pan => pan = Some(pan.map_or(value, |p| p + value)),
                LfoTarget::Other(_) => {}
            }
        }
        if let Some(value) = pitch {
            self.lfo_step_mul = math::powf(2.0, value / 12.0);
        }
        if let Some(value) = pan {
            // The value is on the -1 to 1 pan scale, where the track's pan is divided by 63.
            let pan = (self.live_pan as f32 + value * 63.0).clamp(0.0, 127.0);
            (self.amp_l, self.amp_r) = pan_gains(self.live_amp, pan, self.pan_curve);
        }
        self.glide();
    }

    /// Advances LFO `k` by one frame and returns its output, or `None` while it waits or has no depth.
    fn lfo_value(&mut self, k: usize) -> Option<f32> {
        let lfo = self.lfos[k];
        let s = &mut self.lfo_state[k];
        let mut dt = self.platform.frame_ms() as f32 / 1000.0;
        let delay = lfo.delay_ms as f32 / 1000.0;
        if s.waited < delay {
            // The delay counts from the note's start; what is left of the frame after it moves the LFO.
            let wait = (delay - s.waited).min(dt);
            s.waited += wait;
            dt -= wait;
            if s.waited < delay {
                return None;
            }
        }
        let nx = self.platform == PlatformProfile::Nx;
        if nx {
            if !s.moving {
                s.moving = true;
                s.phase = f32::from(lfo.phase) / 127.0;
            }
            s.phase += lfo.speed * dt;
            if !(0.0..1.0).contains(&s.phase) {
                s.phase -= math::floorf(s.phase);
                s.rng = s.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                s.random = ((s.rng >> 16) & 0xffff) as f32 / 65535.0;
            }
        }
        if lfo.depth == 0.0 || lfo.range == 0 {
            return None;
        }
        let shape = if nx {
            lfo_curve(lfo.curve, s.phase, s.random)
        } else {
            s.phase += lfo.speed * dt;
            s.phase -= math::floorf(s.phase);
            lfo_sine(s.phase)
        };
        Some(lfo.depth * shape * lfo.range as f32)
    }

    /// Applies the glide for this frame, and advances a glide counted in frames.
    fn glide(&mut self) {
        if self.porta.frames > 0 {
            if self.porta_elapsed < self.porta.frames {
                let left = (self.porta.frames - self.porta_elapsed) as f32;
                let offset = self.porta.start * left / self.porta.frames as f32;
                self.lfo_step_mul *= math::powf(2.0, offset / 12.0);
                if !self.porta.by_tick {
                    self.porta_elapsed = self.porta_elapsed.saturating_add(self.porta_inc);
                }
            } else {
                self.porta.frames = 0;
            }
        }
    }

    /// Advances a glide counted in sequence ticks.
    pub(crate) fn tick_glide(&mut self) {
        if self.porta.by_tick && self.porta_elapsed < self.porta.frames {
            self.porta_elapsed += 1;
        }
    }

    /// Starts the release; `order` is the mixer's clock, which places the voice after earlier releases.
    pub(crate) fn release(&mut self, order: u64) {
        self.released = true;
        self.env.release();
        if !self.release_priority_fix {
            self.priority = RELEASED_PRIORITY;
            self.priority_order = order;
        }
    }

    /// Like [`Voice::release`], at release rate `release` instead of the note's own.
    pub(crate) fn release_at(&mut self, release: u8, order: u64) {
        self.release(order);
        self.env.release_at(release);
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
        frame_left: i32,
        sample_rate: u32,
        out: &mut [f32],
    ) -> bool {
        let loop_end = if wave.looped {
            f64::from(wave.loop_end)
        } else {
            wave.samples.len() as f64
        };
        let loop_start = f64::from(wave.loop_start);
        let mode = if mode == Interpolation::Hardware && self.linear {
            Interpolation::Linear
        } else {
            mode
        };
        self.lowpass.prepare(sample_rate);
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            if self.frame_left <= 0 {
                if !self.env.step() {
                    return false;
                }
                self.modulate();
                // The console hands the DSP one gain per side, the envelope times the volume and pan, and each
                // ramps linearly to its new level until the next frame starts.
                let left = (frame_left - i as i32).max(1);
                let env = db_to_linear(self.env.value()) * self.lfo_gain_mul;
                for (k, amp) in [self.amp_l, self.amp_r].into_iter().enumerate() {
                    self.gain_step[k] = (env * amp - self.cur_gain[k]) / left as f32;
                }
                self.frame_left = left;
                let pick = match self.platform {
                    PlatformProfile::Cafe => self.dsp_speed.is_none(),
                    PlatformProfile::Nx => true,
                    PlatformProfile::Ctr => false,
                };
                if pick {
                    let step = self.step * f64::from(self.lfo_step_mul);
                    let speed = step * f64::from(sample_rate) / self.platform.mixer_rate();
                    self.dsp_speed = Some(if self.platform == PlatformProfile::Nx {
                        // The Switch mixer reads the speed in whole 32768ths.
                        f64::from((speed * 32768.0) as i32) / 32768.0
                    } else {
                        speed
                    });
                }
            }
            let idx = self.pos as usize;
            let frac = (self.pos - idx as f64) as f32;
            let step = self.step * f64::from(self.lfo_step_mul);
            let speed = match (mode, self.dsp_speed) {
                (Interpolation::Hardware, Some(fixed)) => fixed,
                _ => step,
            };
            let sample = resampler.read(mode, wave, idx, frac, speed, self.looped);
            let v = self.lowpass.process(self.filter.process(sample));
            frame[0] += v * self.cur_gain[0];
            frame[1] += v * self.cur_gain[1];
            self.cur_gain[0] += self.gain_step[0];
            self.cur_gain[1] += self.gain_step[1];
            self.frame_left -= 1;
            self.pos += step;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lfo_sine_steps_through_the_quarter_wave() {
        let quarter = [
            0, 6, 12, 19, 25, 31, 37, 43, 49, 54, 60, 65, 71, 76, 81, 85, 90, 94, 98, 102, 106,
            109, 112, 115, 117, 120, 122, 123, 125, 126, 126, 127, 127,
        ];
        for (i, &q) in quarter.iter().enumerate() {
            assert_eq!(lfo_sine(i as f32 / 128.0), q as f32 / 127.0, "{i}");
        }
        // Each value holds for 1/128 of a cycle, and the second half mirrors the first.
        assert_eq!(lfo_sine(0.1), lfo_sine(12.0 / 128.0));
        assert_eq!(lfo_sine(40.0 / 128.0), lfo_sine(24.0 / 128.0));
        assert_eq!(lfo_sine(80.0 / 128.0), -lfo_sine(16.0 / 128.0));
        assert_eq!(lfo_sine(127.0 / 128.0), -lfo_sine(1.0 / 128.0));
    }

    #[test]
    fn switch_lfo_curves() {
        for i in 0..=64 {
            let p = i as f32 / 64.0;
            let want = math::sinf(core::f32::consts::TAU * p);
            assert!((lfo_curve(0, p, 0.0) - want).abs() < 1e-4, "{p}");
        }
        assert_eq!(lfo_curve(1, 0.125, 0.0), 0.5);
        assert_eq!(lfo_curve(1, 0.5, 0.0), 0.0);
        assert_eq!(lfo_curve(1, 0.875, 0.0), -0.5);
        assert_eq!(lfo_curve(2, 0.3, 0.0), 0.3);
        assert_eq!(lfo_curve(3, 0.49, 0.0), 0.0);
        assert_eq!(lfo_curve(3, 0.5, 0.0), 1.0);
        assert_eq!(lfo_curve(4, 0.7, 0.25), 0.25);
        assert_eq!(lfo_curve(5, 0.7, 0.25), 0.0);
    }
}
