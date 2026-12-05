//! The sequence player: up to 16 tracks run sequence commands one tick at a time and drive a mixer.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use core::borrow::Borrow;

use sarkit_format::Endian;
use sarkit_format::seq::event::{self, Arg, Command};

use crate::bank::ResolvedBank;
use crate::math;
use crate::mixer::Mixer;
use crate::platform::PlatformProfile;
use crate::voice::{Controls, EnvelopeOverrides, Lfo, LfoTarget, Note, Portamento};

/// An LFO with no depth and the default speed and range.
const IDLE_LFO: Lfo = Lfo {
    depth: 0.0,
    speed: 6.25,
    target: LfoTarget::Pitch,
    range: 1,
    delay_ms: 0,
    curve: 0,
    phase: 0,
};

/// Sets one field of LFO 2, 3 or 4 from a Switch `0xF0` sub-command and its value.
fn set_extra_lfo(lfos: &mut [Lfo; 3], sub: u8, value: i64) {
    // Each LFO has six byte settings from `0xA0` and two 16-bit ones from `0xE1`.
    let (k, field) = match sub {
        0xa0..=0xb1 => ((sub - 0xa0) / 6, (sub - 0xa0) % 6),
        0xe1..=0xe6 => ((sub - 0xe1) / 2, 6 + (sub - 0xe1) % 2),
        _ => return,
    };
    let lfo = &mut lfos[usize::from(k)];
    let byte = value as u8;
    match field {
        0 => lfo.curve = byte,
        1 => lfo.phase = byte,
        2 => lfo.depth = f32::from(byte) / 128.0,
        3 => lfo.speed = f32::from(byte) * 0.390_625,
        4 => lfo.target = LfoTarget::from(i32::from(byte)),
        5 => lfo.range = i32::from(byte),
        // 5 ms per unit.
        6 => lfo.delay_ms = i32::from(value as i16).wrapping_mul(5),
        _ => {
            // The period is in units of 10 ms, and 0 holds the LFO still.
            let period = value as i16;
            lfo.speed = if period == 0 {
                0.0
            } else {
                100.0 / f32::from(period)
            };
        }
    }
}

/// Number of tracks.
pub const TRACKS: usize = 16;

/// Seed of random values unless one is set.
pub const DEFAULT_SEED: u32 = 0x1234_5678;

/// Commands one track may run in one tick before it is stopped as a runaway loop.
const COMMAND_LIMIT: u32 = 100_000;

/// Kind of a decoded command, after its arguments are resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// Note.
    Note,
    /// Wait (`0x80`).
    Wait,
    /// Program change (`0x81`).
    Program,
    /// Open track (`0x88`).
    OpenTrack,
    /// Jump (`0x89`).
    Jump,
    /// Call (`0x8A`).
    Call,
    /// Return (`0xFD`).
    Ret,
    /// Loop start (`0xD4`).
    LoopStart,
    /// Loop end (`0xFC`).
    LoopEnd,
    /// End of track (`0xFF`).
    Fin,
    /// Track allocation (`0xFE`).
    AllocTrack,
    /// Envelope reset (`0xFB`).
    EnvReset,
    /// Tempo (`0xE1`).
    Tempo,
    /// Ticks per quarter note (`0xB0`).
    Timebase,
    /// Pan (`0xC0`).
    Pan,
    /// Volume (`0xC1`).
    Volume,
    /// Transpose (`0xC3`).
    Transpose,
    /// Attack override (`0xD0`).
    Attack,
    /// Decay override (`0xD1`).
    Decay,
    /// Sustain override (`0xD2`).
    Sustain,
    /// Release override (`0xD3`).
    Release,
    /// Note wait switch (`0xC7`).
    NoteWait,
    /// Tie switch (`0xC8`).
    Tie,
    /// Pitch bend (`0xC4`).
    PitchBend,
    /// Bend range (`0xC5`).
    BendRange,
    /// Expression (`0xD5`).
    Expression,
    /// LFO depth (`0xCA`).
    ModDepth,
    /// LFO speed (`0xCB`).
    ModSpeed,
    /// LFO target (`0xCC`).
    ModType,
    /// LFO range (`0xCD`).
    ModRange,
    /// Portamento source key (`0xC9`).
    Porta,
    /// Portamento switch (`0xCE`).
    PortaSwitch,
    /// Portamento time (`0xCF`).
    PortaTime,
    /// Variable math (`0xF0 0x80`–`0x8F`).
    VarMath,
    /// Variable compare (`0xF0 0x90`–`0x9F`).
    VarCompare,
    /// Biquad filter kind (`0xB4`).
    BiquadType,
    /// Biquad filter value (`0xB5`).
    BiquadValue,
    /// Main volume of the whole sequence (`0xC2`).
    MainVolume,
    /// LFO delay (`0xE0`).
    ModDelay,
    /// LFO start phase on Switch (`0xBD`).
    ModPhase,
    /// LFO wave shape on Switch (`0xBE`).
    ModCurve,
    /// LFO period on Switch (`0xE4`).
    ModPeriod,
    /// A setting of LFO 2, 3 or 4 on Switch (`0xF0 0xA0`–`0xB1`, `0xF0 0xE1`–`0xE6`).
    ExtraLfo,
    /// Low-pass cutoff (`0xD8`).
    LowpassCutoff,
    /// Sweep pitch (`0xE3`).
    SweepPitch,
    /// Envelope hold override (`0xB1`).
    EnvHold,
    /// Monophonic switch (`0xB2`).
    Monophonic,
    /// Velocity scale (`0xB3`).
    VelocityRange,
    /// Which of the sound's banks new notes use (`0xB6`).
    BankSelect,
    /// Dry output level (`0xDB`).
    MainSend,
    /// Pan offset of new notes (`0xDC`).
    InitPan,
    /// Track mute (`0xDD`).
    Mute,
    /// Sustain pedal (`0xDF`).
    Damper,
    /// Track priority (`0xC6`).
    Priority,
    /// Any other command.
    Other,
}

/// A source for an argument that is only known when the command runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// The stored value.
    Literal,
    /// A random value from the stored value up to this maximum.
    Random(i64),
    /// The variable whose index is the stored value.
    Variable,
}

/// A decoded command with its arguments, as the player runs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SeqEvent {
    /// Command kind.
    pub kind: Kind,
    /// Command byte.
    pub op: u8,
    /// Sub-command byte of `0xF0` commands.
    pub sub: u8,
    /// Runs only when the track's compare flag is set.
    pub conditional: bool,
    /// Note key.
    pub key: u8,
    /// Note velocity.
    pub velocity: u8,
    /// Note length in ticks.
    pub gate: i64,
    /// Main argument, or an offset for flow commands.
    pub value: i64,
    /// Time argument, or the operand of variable commands.
    pub value2: i64,
    /// Track opened by `OpenTrack`.
    pub track: u8,
    /// Source of the main argument (the gate for notes).
    pub source: Source,
    /// Source of `value2`.
    pub source2: Source,
    /// Offset of the next command.
    pub next_pc: usize,
}

/// The stored value and source of an argument.
fn split(arg: Arg) -> (i64, Source) {
    match arg {
        Arg::U8(v) => (i64::from(v), Source::Literal),
        Arg::S16(v) => (i64::from(v), Source::Literal),
        Arg::VarLen { value, .. } => (i64::from(value), Source::Literal),
        Arg::Random { min, max } => (i64::from(min), Source::Random(i64::from(max))),
        Arg::Variable(i) => (i64::from(i), Source::Variable),
    }
}

fn control_kind(op: u8) -> Kind {
    match op {
        0xb0 => Kind::Timebase,
        0xb1 => Kind::EnvHold,
        0xb2 => Kind::Monophonic,
        0xb3 => Kind::VelocityRange,
        0xb6 => Kind::BankSelect,
        0xbd => Kind::ModPhase,
        0xbe => Kind::ModCurve,
        0xb4 => Kind::BiquadType,
        0xb5 => Kind::BiquadValue,
        0xc0 => Kind::Pan,
        0xc1 => Kind::Volume,
        0xc2 => Kind::MainVolume,
        0xc6 => Kind::Priority,
        0xc3 => Kind::Transpose,
        0xc4 => Kind::PitchBend,
        0xc5 => Kind::BendRange,
        0xc7 => Kind::NoteWait,
        0xc8 => Kind::Tie,
        0xc9 => Kind::Porta,
        0xca => Kind::ModDepth,
        0xcb => Kind::ModSpeed,
        0xcc => Kind::ModType,
        0xcd => Kind::ModRange,
        0xce => Kind::PortaSwitch,
        0xcf => Kind::PortaTime,
        0xd0 => Kind::Attack,
        0xd1 => Kind::Decay,
        0xd2 => Kind::Sustain,
        0xd3 => Kind::Release,
        0xd4 => Kind::LoopStart,
        0xd5 => Kind::Expression,
        0xd8 => Kind::LowpassCutoff,
        0xdb => Kind::MainSend,
        0xdc => Kind::InitPan,
        0xdd => Kind::Mute,
        0xdf => Kind::Damper,
        _ => Kind::Other,
    }
}

impl SeqEvent {
    /// Decodes the command at `pc`, or returns `None` if it runs past the end of `data`.
    pub fn decode(data: &[u8], pc: usize, endian: Endian) -> Option<Self> {
        let (e, next_pc) = event::decode(data, pc, endian).ok()?;
        let mut ev = SeqEvent {
            kind: Kind::Other,
            op: 0,
            sub: 0,
            conditional: e.conditional,
            key: 0,
            velocity: 0,
            gate: 0,
            value: 0,
            value2: 0,
            track: 0,
            source: Source::Literal,
            source2: Source::Literal,
            next_pc,
        };
        match e.command {
            Command::Note {
                key,
                velocity,
                gate,
            } => {
                ev.kind = Kind::Note;
                ev.op = key;
                ev.key = key;
                ev.velocity = velocity;
                (ev.gate, ev.source) = split(gate);
            }
            Command::Wait(a) | Command::Program(a) => {
                let wait = matches!(e.command, Command::Wait(_));
                ev.kind = if wait { Kind::Wait } else { Kind::Program };
                ev.op = if wait { 0x80 } else { 0x81 };
                (ev.value, ev.source) = split(a);
            }
            Command::OpenTrack { track, offset } => {
                ev.kind = Kind::OpenTrack;
                ev.op = 0x88;
                ev.track = track;
                ev.value = i64::from(offset);
            }
            Command::Jump(offset) => {
                ev.kind = Kind::Jump;
                ev.op = 0x89;
                ev.value = i64::from(offset);
            }
            Command::Call(offset) => {
                ev.kind = Kind::Call;
                ev.op = 0x8a;
                ev.value = i64::from(offset);
            }
            Command::Control { op, value, time } => {
                ev.kind = control_kind(op);
                ev.op = op;
                (ev.value, ev.source) = split(value);
                if let Some(t) = time {
                    (ev.value2, ev.source2) = split(t);
                }
                // Pitch bend is a signed byte, and the cast applies before any random or variable source.
                if op == 0xc4 {
                    ev.value = i64::from(ev.value as i8);
                }
            }
            Command::Control16 { op, value } => {
                ev.kind = match op {
                    0xe0 => Kind::ModDelay,
                    0xe1 => Kind::Tempo,
                    0xe3 => Kind::SweepPitch,
                    0xe4 => Kind::ModPeriod,
                    _ => Kind::Other,
                };
                ev.op = op;
                (ev.value, ev.source) = split(value);
            }
            Command::Variable { sub, var, operand } => {
                ev.kind = if sub & 0xf0 == 0x80 {
                    Kind::VarMath
                } else {
                    Kind::VarCompare
                };
                ev.op = 0xf0;
                ev.sub = sub;
                ev.value = i64::from(var);
                (ev.value2, ev.source2) = split(operand);
            }
            Command::UserCall { sub, .. } | Command::Extended(sub) => {
                ev.op = 0xf0;
                ev.sub = sub;
            }
            Command::ExtendedArg { sub, value } => {
                ev.kind = Kind::ExtraLfo;
                ev.op = 0xf0;
                ev.sub = sub;
                (ev.value, ev.source) = split(value);
            }
            Command::AllocTrack(mask) => {
                ev.kind = Kind::AllocTrack;
                ev.op = 0xfe;
                ev.value = i64::from(mask);
            }
            Command::LoopEnd => {
                ev.kind = Kind::LoopEnd;
                ev.op = 0xfc;
            }
            Command::Ret => {
                ev.kind = Kind::Ret;
                ev.op = 0xfd;
            }
            Command::Fin => {
                ev.kind = Kind::Fin;
                ev.op = 0xff;
            }
            Command::Other(op) => {
                if op == 0xfb {
                    ev.kind = Kind::EnvReset;
                }
                ev.op = op;
            }
        }
        Some(ev)
    }
}

/// Controller ramped by a time argument: volume, expression, pan or pitch bend.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Sweep {
    start: f32,
    target: f32,
    time: i32,
    elapsed: i32,
}

impl Sweep {
    fn new(value: f32) -> Self {
        Self {
            start: value,
            target: value,
            time: 0,
            elapsed: 0,
        }
    }

    /// Moves to `value` over `ticks` ticks, or at once when `ticks` is 0 or less.
    pub fn set(&mut self, value: f32, ticks: i32) {
        self.start = if ticks > 0 { self.value() } else { value };
        self.target = value;
        self.time = ticks.max(0);
        self.elapsed = 0;
    }

    /// The current value.
    pub fn value(&self) -> f32 {
        if self.time <= 0 || self.elapsed >= self.time {
            return self.target;
        }
        // The console keeps whole values and divides in integers, which rounds toward zero.
        let moved = (self.target - self.start) as i32 * self.elapsed / self.time;
        self.start + moved as f32
    }

    fn advance(&mut self) {
        if self.time > 0 && self.elapsed < self.time {
            self.elapsed += 1;
        }
    }

    /// True while the value is still moving.
    pub fn sweeping(&self) -> bool {
        self.time > 0 && self.elapsed < self.time
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LoopFrame {
    pc: usize,
    count: i64,
}

/// State of one track.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    active: bool,
    done: bool,
    pc: usize,
    wait: i64,
    wait_note_end: bool,
    id: usize,
    program: i64,
    transpose: i32,
    note_wait: bool,
    envelope: [i64; 4],
    tie: bool,
    porta_on: bool,
    porta_source: i32,
    porta_time: i32,
    sweep_pitch: f32,
    lowpass: f32,
    cond: bool,
    vars: [i16; 16],
    volume: Sweep,
    expression: Sweep,
    pan: Sweep,
    pitch_bend: Sweep,
    bend_range: i32,
    mod_depth: f32,
    mod_speed: f32,
    mod_type: i32,
    mod_range: i32,
    /// LFO delay in milliseconds.
    mod_delay: i32,
    mod_curve: u8,
    mod_phase: u8,
    /// LFOs 2 to 4, set only on Switch.
    extra_lfos: [Lfo; 3],
    /// Envelope hold override; values above 127 leave the region's hold.
    hold: i64,
    monophonic: bool,
    velocity_range: u8,
    /// Index into the sound's bank list.
    bank: u8,
    main_send: u8,
    /// Pan offset of new notes, from -64 to 63.
    init_pan: i32,
    damper: bool,
    /// Added to the sound's channel priority for each note.
    priority: u8,
    filter_kind: u8,
    filter_value: f32,
    user_volume: f32,
    calls: Vec<usize>,
    loops: Vec<LoopFrame>,
}

impl Track {
    fn new(id: usize) -> Self {
        Self {
            active: false,
            done: false,
            pc: 0,
            wait: 0,
            wait_note_end: false,
            id,
            program: 0,
            transpose: 0,
            note_wait: true,
            envelope: [-1; 4],
            tie: false,
            porta_on: false,
            porta_source: 60,
            porta_time: 0,
            sweep_pitch: 0.0,
            lowpass: 0.0,
            cond: false,
            vars: [-1; 16],
            volume: Sweep::new(127.0),
            expression: Sweep::new(127.0),
            pan: Sweep::new(64.0),
            pitch_bend: Sweep::new(0.0),
            bend_range: 2,
            mod_depth: 0.0,
            mod_speed: 6.25,
            mod_type: 0,
            mod_range: 1,
            mod_delay: 0,
            mod_curve: 0,
            mod_phase: 0,
            extra_lfos: [IDLE_LFO; 3],
            hold: 255,
            monophonic: false,
            velocity_range: 127,
            bank: 0,
            main_send: 127,
            init_pan: 0,
            damper: false,
            priority: 64,
            filter_kind: 0,
            filter_value: 0.0,
            user_volume: 1.0,
            calls: Vec::new(),
            loops: Vec::new(),
        }
    }

    /// Volume, expression and the sequence's main volume `main`, each squared, as one linear gain.
    fn gain(&self, main: u8) -> f32 {
        let v = self.volume.value() / 127.0;
        let x = self.expression.value() / 127.0;
        let m = f32::from(main) / 127.0;
        // The main send scales the dry output; with no aux effects that is all of it.
        let send = (f32::from(self.main_send) / 127.0).min(1.0);
        (v * v) * (x * x) * (m * m) * self.user_volume * send
    }

    /// `velocity` scaled by the track's velocity range.
    fn scaled_velocity(&self, velocity: u8) -> u8 {
        (u32::from(velocity) * u32::from(self.velocity_range) / 127) as u8
    }

    fn pan_value(&self) -> i32 {
        ((self.pan.value() + 0.5) as i32).clamp(0, 127)
    }

    fn bend_semitones(&self) -> f32 {
        (self.pitch_bend.value() / 128.0) * self.bend_range as f32
    }

    fn lfo(&self) -> Lfo {
        Lfo {
            depth: self.mod_depth,
            speed: self.mod_speed,
            target: LfoTarget::from(self.mod_type),
            range: self.mod_range,
            delay_ms: self.mod_delay,
            curve: self.mod_curve,
            phase: self.mod_phase,
        }
    }

    /// The pitch glide of a note on `key` lasting `gate` ticks: the sweep pitch plus, with portamento on, the distance from the last key.
    fn glide(&self, key: i32, gate: i64) -> Portamento {
        let mut start = self.sweep_pitch;
        if self.porta_on {
            start += (self.porta_source - key.clamp(0, 127)) as f32;
        }
        if self.porta_time > 0 {
            let time = self.porta_time as f32;
            Portamento {
                start,
                frames: ((if start < 0.0 { -start } else { start }) * time * time) as i32 >> 5,
                by_tick: false,
            }
        } else {
            // Without a time, the glide lasts as long as the note.
            Portamento {
                start,
                frames: gate.clamp(0, i64::from(i32::MAX)) as i32,
                by_tick: true,
            }
        }
    }

    fn controls(&self, main: u8) -> Controls {
        Controls {
            gain: self.gain(main),
            pan: self.pan_value(),
            bend: self.bend_semitones(),
            lfo: self.lfo(),
            extra_lfos: self.extra_lfos,
            filter_kind: self.filter_kind,
            filter_value: self.filter_value,
            lowpass: self.lowpass + 1.0,
        }
    }

    fn envelope_overrides(&self) -> EnvelopeOverrides {
        let o = |v: i64| (v >= 0).then(|| v.min(127) as u8);
        EnvelopeOverrides {
            attack: o(self.envelope[0]),
            decay: o(self.envelope[1]),
            sustain: o(self.envelope[2]),
            release: o(self.envelope[3]),
            hold: (0..=127).contains(&self.hold).then_some(self.hold as u8),
        }
    }

    fn stop(&mut self) {
        self.done = true;
        self.active = false;
    }
}

/// Track state captured with each note, for exporters.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct NoteContext {
    /// Program.
    pub program: i64,
    /// Envelope overrides: attack, decay, sustain and release, or −1 for the bank's own.
    pub envelope: [i64; 4],
    /// LFO speed in Hz.
    pub mod_speed: f32,
    /// LFO target.
    pub mod_type: i32,
    /// LFO range.
    pub mod_range: i32,
}

/// Controller reported while it sweeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Controller {
    /// Volume, 0–127.
    Volume,
    /// Expression, 0–127.
    Expression,
    /// Pan, 0–127.
    Pan,
    /// Pitch bend as a 14-bit wheel value.
    PitchBend,
}

/// Receives what the player does, tick by tick.
pub trait Observer {
    /// A note starts; `key` includes the transposition and is clamped to 0–127.
    fn note_on(
        &mut self,
        track: usize,
        key: u8,
        velocity: u8,
        gate: i64,
        ctx: &NoteContext,
        tick: i64,
    ) {
        let _ = (track, key, velocity, gate, ctx, tick);
    }

    /// A command other than a note runs, after its arguments are resolved.
    fn command(&mut self, track: usize, ev: &SeqEvent, tick: i64) {
        let _ = (track, ev, tick);
    }

    /// A sweeping controller has a new value.
    fn controller(&mut self, track: usize, controller: Controller, value: i32, tick: i64) {
        let _ = (track, controller, value, tick);
    }

    /// Every running track has looped; the song loops from `start` back at `end`.
    fn loop_point(&mut self, start: i64, end: i64) {
        let _ = (start, end);
    }
}

/// An observer that ignores everything.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoObserver;

impl Observer for NoObserver {}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Capture {
    reported: bool,
    seen: Vec<BTreeMap<usize, i64>>,
    looped: Vec<Option<(i64, i64)>>,
}

/// Statistics of a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stats {
    /// Notes on unmuted tracks.
    pub attempts: u64,
    /// Notes that found no region.
    pub misses: u64,
    /// Bit `p` set when program `p` (below 32) had a note with no region.
    pub missing_programs: u32,
    /// Notes started on each track.
    pub track_notes: [u64; TRACKS],
}

/// How [`Sequencer::set_track_mute`] treats a track.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum TrackMute {
    /// The track plays notes again.
    #[default]
    Off,
    /// New notes are skipped, while sounding notes carry on.
    NoStop,
    /// New notes are skipped and sounding notes are released.
    Release,
    /// New notes are skipped and sounding notes stop at once.
    Stop,
}

/// Converts a 16-bit track mask, where bit `15 - n` is track `n` and 0 is every track, into a note mask where bit `n` is track `n`.
pub fn note_mask_from_track_mask(mask: u16) -> u32 {
    if mask == 0 {
        return u32::MAX;
    }
    u32::from(mask.reverse_bits())
}

/// Plays one sequence, holding its data `D` and bank `B` either borrowed or owned.
#[derive(Debug, Clone)]
pub struct Sequencer<D, B> {
    data: D,
    endian: Endian,
    bank: B,
    tracks: Vec<Track>,
    tempo: i32,
    timebase: i32,
    ticks: i64,
    note_mask: u32,
    mute_mask: u32,
    stats: Stats,
    globals: [i16; 32],
    seed: u32,
    rng: u32,
    /// Main volume (`0xC2`), shared by every track.
    main_volume: u8,
    /// The sound's channel priority, added to each track's.
    channel_priority: u8,
    /// Released notes keep their priority.
    release_priority_fix: bool,
    capture: Capture,
}

impl<D: AsRef<[u8]>, B: Borrow<ResolvedBank>> Sequencer<D, B> {
    /// A player for sequence `data` that takes instruments from `bank`.
    pub fn new(data: D, endian: Endian, bank: B) -> Self {
        Self {
            data,
            endian,
            bank,
            tracks: (0..TRACKS).map(Track::new).collect(),
            tempo: 120,
            timebase: 48,
            ticks: 0,
            note_mask: u32::MAX,
            mute_mask: 0,
            stats: Stats::default(),
            globals: [-1; 32],
            seed: DEFAULT_SEED,
            rng: DEFAULT_SEED,
            main_volume: 127,
            channel_priority: 64,
            release_priority_fix: true,
            capture: Capture::default(),
        }
    }

    /// Sets which tracks may play notes; muted tracks still run their other commands.
    pub fn set_note_mask(&mut self, mask: u32) {
        self.note_mask = mask;
    }

    /// Mutes or unmutes the tracks whose bits are set in `tracks`, where bit `n` is track `n`.
    pub fn set_track_mute(&mut self, tracks: u32, mute: TrackMute, mixer: &mut Mixer) {
        if mute == TrackMute::Off {
            self.mute_mask &= !tracks;
            return;
        }
        self.mute_mask |= tracks;
        for i in (0..TRACKS).filter(|i| tracks & (1 << i) != 0) {
            match mute {
                TrackMute::Release => mixer.release_track(i),
                TrackMute::Stop => mixer.kill_track(i),
                TrackMute::Off | TrackMute::NoStop => {}
            }
        }
    }

    /// Sets the sound's channel priority, added to each track's priority, and whether released notes keep their priority.
    pub fn set_priority(&mut self, channel: u8, release_priority_fix: bool) {
        self.channel_priority = channel;
        self.release_priority_fix = release_priority_fix;
    }

    /// Sets a linear volume on the tracks whose bits are set in `tracks`, applied from the next tick.
    pub fn set_track_volume(&mut self, tracks: u32, volume: f32) {
        for t in &mut self.tracks {
            if tracks & (1 << t.id) != 0 {
                t.user_volume = volume.max(0.0);
            }
        }
    }

    /// Player variable `index` (0 to 15).
    pub fn variable(&self, index: usize) -> Option<i16> {
        self.globals.get(..16)?.get(index).copied()
    }

    /// Sets player variable `index` (0 to 15); returns false if there is no such variable.
    pub fn set_variable(&mut self, index: usize, value: i16) -> bool {
        self.globals[..16]
            .get_mut(index)
            .map(|v| *v = value)
            .is_some()
    }

    /// Global variables (16 to 31 in sequence commands).
    pub fn globals(&self) -> &[i16; 16] {
        self.globals[16..].try_into().expect("16 globals")
    }

    /// Mutable global variables (16 to 31 in sequence commands).
    pub fn globals_mut(&mut self) -> &mut [i16; 16] {
        (&mut self.globals[16..]).try_into().expect("16 globals")
    }

    /// Variable `index` (0 to 15) of `track`.
    pub fn track_variable(&self, track: usize, index: usize) -> Option<i16> {
        self.tracks.get(track)?.vars.get(index).copied()
    }

    /// Sets variable `index` (0 to 15) of `track`; returns false if there is no such variable.
    pub fn set_track_variable(&mut self, track: usize, index: usize, value: i16) -> bool {
        let cell = self
            .tracks
            .get_mut(track)
            .and_then(|t| t.vars.get_mut(index));
        cell.map(|v| *v = value).is_some()
    }

    /// Sets the seed of random arguments and random variable values, applied by [`Sequencer::start`].
    pub fn set_seed(&mut self, seed: u32) {
        self.seed = seed;
    }

    /// Resets every track and variable and starts track 0 at `offset`.
    pub fn start(&mut self, offset: u32) {
        self.tracks = (0..TRACKS).map(Track::new).collect();
        self.globals = [-1; 32];
        self.rng = self.seed;
        self.main_volume = 127;
        self.tracks[0].active = true;
        self.tracks[0].pc = offset as usize;
        self.ticks = 0;
        self.capture = Capture {
            reported: false,
            seen: vec![BTreeMap::new(); TRACKS],
            looped: vec![None; TRACKS],
        };
    }

    /// The bank instruments are taken from.
    pub fn bank(&self) -> &ResolvedBank {
        self.bank.borrow()
    }

    /// Tempo in beats per minute.
    pub fn tempo(&self) -> i32 {
        self.tempo
    }

    /// Ticks per quarter note.
    pub fn timebase(&self) -> i32 {
        self.timebase
    }

    /// Ticks played so far.
    pub fn ticks(&self) -> i64 {
        self.ticks
    }

    /// Number of running tracks.
    pub fn active_tracks(&self) -> usize {
        self.tracks.iter().filter(|t| t.active).count()
    }

    /// Statistics so far.
    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    /// Plays one tick; returns false once no track was running.
    pub fn tick(&mut self, mixer: &mut Mixer) -> bool {
        self.tick_observed(mixer, None)
    }

    /// Plays one tick and reports to `observer`.
    pub fn tick_observed(
        &mut self,
        mixer: &mut Mixer,
        mut observer: Option<&mut dyn Observer>,
    ) -> bool {
        let mut any = false;
        // Before parsing, note lengths count down and sweeps take their next step.
        mixer.tick_gates();
        let mut was_sweeping = [[false; 4]; TRACKS];
        for (t, was) in self.tracks.iter_mut().zip(&mut was_sweeping) {
            if !t.active {
                continue;
            }
            *was = [
                t.volume.sweeping(),
                t.expression.sweeping(),
                t.pan.sweeping(),
                t.pitch_bend.sweeping(),
            ];
            t.volume.advance();
            t.expression.advance();
            t.pan.advance();
            t.pitch_bend.advance();
        }
        for i in 0..TRACKS {
            let t = &mut self.tracks[i];
            if !t.active {
                continue;
            }
            any = true;
            // A track holding a gate-0 note waits until that voice ends.
            if t.wait_note_end {
                if mixer.track_has_voice(i) {
                    continue;
                }
                t.wait_note_end = false;
            }
            if t.wait > 0 {
                t.wait -= 1;
            }
            if t.wait == 0 {
                self.run_track(i, mixer, &mut observer);
            }
        }
        for (t, was) in self.tracks.iter_mut().zip(was_sweeping) {
            if !t.active {
                continue;
            }
            // A sweep is reported while it moves, including the tick it ends on.
            let now = [
                t.volume.sweeping(),
                t.expression.sweeping(),
                t.pan.sweeping(),
                t.pitch_bend.sweeping(),
            ];
            let sweeping: [bool; 4] = core::array::from_fn(|k| was[k] || now[k]);
            mixer.update_track(t.id, t.controls(self.main_volume));
            if let Some(obs) = observer.as_deref_mut() {
                let level = |v: f32| ((v + 0.5) as i32).clamp(0, 127);
                if sweeping[0] {
                    obs.controller(
                        t.id,
                        Controller::Volume,
                        level(t.volume.value()),
                        self.ticks,
                    );
                }
                if sweeping[1] {
                    let v = level(t.expression.value());
                    obs.controller(t.id, Controller::Expression, v, self.ticks);
                }
                if sweeping[2] {
                    obs.controller(t.id, Controller::Pan, t.pan_value(), self.ticks);
                }
                if sweeping[3] {
                    let wheel = math::roundf(t.pitch_bend.value() * 64.0) as i32 + 8192;
                    let wheel = wheel.clamp(0, 16383);
                    obs.controller(t.id, Controller::PitchBend, wheel, self.ticks);
                }
            }
        }
        if let Some(obs) = observer {
            self.report_loop(obs);
        }
        self.ticks += 1;
        any
    }

    /// Reports the song loop once every still-running track has looped, using the longest track loop.
    fn report_loop(&mut self, obs: &mut dyn Observer) {
        if self.capture.reported {
            return;
        }
        let (mut any, mut all) = (false, true);
        let (mut max_end, mut start_of_max) = (-1, 0);
        for t in &self.tracks {
            if let Some((start, end)) = self.capture.looped[t.id] {
                any = true;
                if end > max_end {
                    max_end = end;
                    start_of_max = start;
                }
            } else if t.active && !t.done && !t.wait_note_end {
                all = false;
            }
        }
        if any && all {
            obs.loop_point(start_of_max, max_end);
            self.capture.reported = true;
        }
    }

    /// Records the first time `track` jumps back to a command it ran on an earlier tick.
    fn check_loop(&mut self, track: usize, target: usize, observed: bool) {
        let c = &mut self.capture;
        if !observed || c.reported || c.looped[track].is_some() {
            return;
        }
        if let Some(&first) = c.seen[track].get(&target) {
            if first < self.ticks {
                c.looped[track] = Some((first, self.ticks));
            }
        }
    }

    fn run_track(&mut self, i: usize, mixer: &mut Mixer, observer: &mut Option<&mut dyn Observer>) {
        let observed = observer.is_some();
        for _ in 0..COMMAND_LIMIT {
            let t = &self.tracks[i];
            if !t.active || t.done {
                return;
            }
            let pc = t.pc;
            if observed {
                self.capture.seen[i].entry(pc).or_insert(self.ticks);
            }
            let Some(mut ev) = SeqEvent::decode(self.data.as_ref(), pc, self.endian) else {
                self.tracks[i].stop();
                return;
            };
            // Arguments are read even when the command is skipped by a false compare.
            self.resolve(i, &mut ev);
            let gated = ev.conditional && !self.tracks[i].cond;
            if !gated && ev.kind != Kind::Note {
                if let Some(obs) = observer.as_deref_mut() {
                    obs.command(i, &ev, self.ticks);
                }
            }
            if gated {
                self.tracks[i].pc = ev.next_pc;
            } else if self.execute(i, &ev, mixer, observer) {
                return;
            }
            if self.tracks[i].pc >= self.data.as_ref().len() {
                self.tracks[i].stop();
                return;
            }
        }
    }

    /// The variable cell for `index`: 0–15 player, 16–31 global, 32–47 track; others have none.
    fn var(&mut self, track: usize, index: i64) -> Option<&mut i16> {
        match index {
            0..32 => Some(&mut self.globals[index as usize]),
            32..48 => Some(&mut self.tracks[track].vars[index as usize - 32]),
            _ => None,
        }
    }

    /// The next 16 random bits.
    fn rand16(&mut self) -> u32 {
        self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.rng >> 16) & 0xffff
    }

    /// A random value in `0..=range`, or in `range..=0` when `range` is negative.
    fn rand_var(&mut self, range: i32) -> i32 {
        let r = self.rand16();
        let m = range.unsigned_abs();
        let v = (r.wrapping_mul(m.wrapping_add(1)) >> 16) as i32;
        if range < 0 { -v } else { v }
    }

    /// A random value in `lo..=hi`, in either order.
    fn rand_range(&mut self, lo: i32, hi: i32) -> i32 {
        let (lo, hi) = if hi < lo { (hi, lo) } else { (lo, hi) };
        let r = self.rand16();
        let span = (hi.wrapping_sub(lo).wrapping_add(1)) as u32;
        lo.wrapping_add((span.wrapping_mul(r) >> 16) as i32)
    }

    fn resolve_one(&mut self, track: usize, value: &mut i64, source: Source) {
        match source {
            Source::Literal => {}
            Source::Random(max) => *value = i64::from(self.rand_range(*value as i32, max as i32)),
            Source::Variable => *value = self.var(track, *value).map_or(0, |v| i64::from(*v)),
        }
    }

    /// Fills in random and variable arguments, the main one first.
    fn resolve(&mut self, track: usize, ev: &mut SeqEvent) {
        if ev.kind == Kind::Note {
            self.resolve_one(track, &mut ev.gate, ev.source);
        } else {
            self.resolve_one(track, &mut ev.value, ev.source);
        }
        self.resolve_one(track, &mut ev.value2, ev.source2);
    }

    fn var_math(&mut self, track: usize, ev: &SeqEvent) {
        let a = ev.value2 as i32;
        if self.var(track, ev.value).is_none() {
            return;
        }
        let random = (ev.sub == 0x86).then(|| self.rand_var(a));
        let Some(cell) = self.var(track, ev.value) else {
            return;
        };
        let v = i32::from(*cell);
        let v = match ev.sub {
            0x80 => a,
            0x81 => v.wrapping_add(a),
            0x82 => v.wrapping_sub(a),
            0x83 => v.wrapping_mul(a),
            0x84 if a != 0 => v.wrapping_div(a),
            0x85 if a >= 0 => {
                if a < 31 {
                    v.wrapping_shl(a as u32)
                } else {
                    0
                }
            }
            0x85 => v >> a.unsigned_abs().min(31),
            0x86 => random.unwrap_or(v),
            0x87 => v & a,
            0x88 => v | a,
            0x89 => v ^ a,
            0x8a => !a,
            0x8b if a != 0 => v.wrapping_rem(a),
            _ => v,
        };
        *cell = v as i16;
    }

    fn var_compare(&mut self, track: usize, ev: &SeqEvent) {
        let a = ev.value2 as i32;
        let Some(cell) = self.var(track, ev.value) else {
            return;
        };
        let v = i32::from(*cell);
        let flag = match ev.sub {
            0x90 => v == a,
            0x91 => v >= a,
            0x92 => v > a,
            0x93 => v <= a,
            0x94 => v < a,
            0x95 => v != a,
            _ => return,
        };
        self.tracks[track].cond = flag;
    }

    /// Runs one command; returns true when the track stops parsing for this tick.
    fn execute(
        &mut self,
        i: usize,
        ev: &SeqEvent,
        mixer: &mut Mixer,
        observer: &mut Option<&mut dyn Observer>,
    ) -> bool {
        let observed = observer.is_some();
        let switch = mixer.platform() == PlatformProfile::Nx;
        let t = &mut self.tracks[i];
        let next = ev.next_pc;
        t.pc = next;
        match ev.kind {
            Kind::Note => {
                let enabled = self.note_mask & !self.mute_mask & (1 << i) != 0;
                let velocity = t.scaled_velocity(ev.velocity);
                let found = if enabled {
                    usize::try_from(t.program).ok().and_then(|p| {
                        self.bank
                            .borrow()
                            .find_layer_in(usize::from(t.bank), p, ev.key, velocity)
                    })
                } else {
                    None
                };
                if enabled {
                    self.stats.attempts += 1;
                    if found.is_none() {
                        self.stats.misses += 1;
                        if (0..32).contains(&t.program) {
                            self.stats.missing_programs |= 1 << t.program;
                        }
                    }
                }
                let target = i32::from(ev.key).wrapping_add(t.transpose);
                if enabled {
                    if let Some(obs) = observer.as_deref_mut() {
                        let ctx = NoteContext {
                            program: t.program,
                            envelope: t.envelope,
                            mod_speed: t.mod_speed,
                            mod_type: t.mod_type,
                            mod_range: t.mod_range,
                        };
                        let key = target.clamp(0, 127) as u8;
                        obs.note_on(i, key, ev.velocity, ev.gate, &ctx, self.ticks);
                    }
                }
                let portamento = t.glide(target, ev.gate);
                if let Some((region, _)) = found {
                    let note = Note {
                        track: i,
                        key: i32::from(ev.key),
                        velocity,
                        transpose: t.transpose,
                        gate: ev.gate,
                        controls: t.controls(self.main_volume),
                        envelope: t.envelope_overrides(),
                        tie: t.tie,
                        monophonic: t.monophonic,
                        init_pan: t.init_pan,
                        damper: t.damper,
                        priority: self.channel_priority.saturating_add(t.priority),
                        release_priority_fix: self.release_priority_fix,
                        portamento,
                    };
                    mixer.note_on(self.bank.borrow(), region, &note);
                    self.stats.track_notes[i] += 1;
                }
                t.porta_source = target.clamp(0, 127);
                if t.note_wait {
                    // With note wait on, a gate of 0 holds the note and parks the track until the voice ends.
                    if ev.gate > 0 {
                        t.wait = ev.gate;
                    } else {
                        t.wait_note_end = true;
                        t.wait = 0;
                    }
                    return true;
                }
            }
            Kind::Wait => {
                t.wait = ev.value;
                if t.wait > 0 {
                    return true;
                }
            }
            Kind::Program => {
                t.program = i64::from(ev.value as i32);
            }
            Kind::Tempo => {
                self.tempo = ev.value as i32;
            }
            Kind::Timebase => {
                if ev.value > 0 {
                    self.timebase = ev.value as i32;
                }
            }
            Kind::Pan => sweep(&mut t.pan, ev),
            Kind::Volume => sweep(&mut t.volume, ev),
            // Unlike volume, expression ignores a sweep time and changes at once.
            Kind::Expression => t.expression.set(ev.value as f32, 0),
            Kind::PitchBend => sweep(&mut t.pitch_bend, ev),
            Kind::BendRange => t.bend_range = ev.value as i32,
            Kind::ModDepth => t.mod_depth = ev.value as f32 / 128.0,
            Kind::ModSpeed => t.mod_speed = ev.value as f32 * 0.390_62,
            Kind::ModType => t.mod_type = ev.value as i32,
            Kind::ModRange => t.mod_range = ev.value as i32,
            // Stored as a byte, so values past 255 wrap.
            Kind::MainVolume => self.main_volume = ev.value as u8,
            // 5 ms per unit.
            Kind::ModDelay => t.mod_delay = (ev.value as i32).wrapping_mul(5),
            Kind::ModPhase if switch => t.mod_phase = ev.value as u8,
            Kind::ModCurve if switch => t.mod_curve = ev.value as u8,
            Kind::ModPeriod if switch => {
                // The period is in units of 10 ms, and 0 holds the LFO still.
                let period = ev.value as i16;
                t.mod_speed = if period == 0 {
                    0.0
                } else {
                    100.0 / f32::from(period)
                };
            }
            Kind::ExtraLfo if switch => set_extra_lfo(&mut t.extra_lfos, ev.sub, ev.value),
            Kind::SweepPitch => t.sweep_pitch = ev.value as i16 as f32 / 64.0,
            Kind::EnvHold => t.hold = i64::from(ev.value as i16),
            Kind::EnvReset => {
                // Every envelope override goes back to the region's.
                t.envelope = [-1; 4];
                t.hold = 255;
            }
            Kind::Monophonic => {
                // Turning it on lets go of the track's notes, as a tie switch does.
                t.monophonic = ev.value != 0;
                if t.monophonic {
                    mixer.release_track(i);
                }
            }
            Kind::VelocityRange => t.velocity_range = ev.value as u8,
            Kind::BankSelect => t.bank = ev.value as u8,
            Kind::Priority => t.priority = ev.value as u8,
            Kind::MainSend => t.main_send = ev.value as u8,
            Kind::InitPan => t.init_pan = i32::from(ev.value as u8) - 64,
            Kind::Damper => {
                t.damper = ev.value as u8 >= 64;
                mixer.set_track_damper(i, t.damper);
            }
            Kind::Mute => {
                let mute = match ev.value as u8 {
                    0 => Some(TrackMute::Off),
                    1 => Some(TrackMute::NoStop),
                    2 => Some(TrackMute::Release),
                    3 => Some(TrackMute::Stop),
                    _ => None,
                };
                if let Some(mute) = mute {
                    self.set_track_mute(1 << i, mute, mixer);
                }
            }
            Kind::BiquadType => t.filter_kind = u8::try_from(ev.value as i32).unwrap_or(u8::MAX),
            Kind::BiquadValue => t.filter_value = ev.value as f32 / 127.0,
            Kind::LowpassCutoff => t.lowpass = (ev.value as f32 - 64.0) / 64.0,
            Kind::Transpose => t.transpose = i32::from(ev.value as i8),
            Kind::Attack => t.envelope[0] = i64::from(ev.value as i32),
            Kind::Decay => t.envelope[1] = i64::from(ev.value as i32),
            Kind::Sustain => t.envelope[2] = i64::from(ev.value as i32),
            Kind::Release => t.envelope[3] = i64::from(ev.value as i32),
            Kind::NoteWait => t.note_wait = ev.value != 0,
            Kind::Tie => {
                // Changing the tie mode also releases the track's notes.
                t.tie = ev.value != 0;
                mixer.release_track(i);
            }
            Kind::Porta => {
                t.porta_on = true;
                t.porta_source = (ev.value as i32).wrapping_add(t.transpose);
            }
            Kind::PortaSwitch => t.porta_on = ev.value != 0,
            Kind::PortaTime => t.porta_time = ev.value as i32,
            Kind::VarMath => self.var_math(i, ev),
            Kind::VarCompare => self.var_compare(i, ev),
            Kind::OpenTrack => {
                if let Some(nt) = self.tracks.get_mut(usize::from(ev.track)) {
                    nt.active = true;
                    nt.done = false;
                    nt.pc = ev.value as usize;
                }
                // A track that opens itself carries on after the command.
                self.tracks[i].pc = next;
                return false;
            }
            Kind::Jump => {
                self.check_loop(i, ev.value as usize, observed);
                self.tracks[i].pc = ev.value as usize;
                return false;
            }
            Kind::Call => {
                t.calls.push(next);
                t.pc = ev.value as usize;
            }
            Kind::Ret => match t.calls.pop() {
                Some(back) => t.pc = back,
                None => {
                    t.stop();
                    return true;
                }
            },
            Kind::LoopStart => {
                t.loops.push(LoopFrame {
                    pc: next,
                    count: ev.value,
                });
            }
            Kind::LoopEnd => {
                let Some(top) = t.loops.last_mut() else {
                    return false;
                };
                if top.count == 0 {
                    let back = top.pc;
                    self.check_loop(i, back, observed);
                    self.tracks[i].pc = back;
                } else {
                    top.count -= 1;
                    if top.count > 0 {
                        t.pc = top.pc;
                    } else {
                        t.loops.pop();
                    }
                }
                return false;
            }
            Kind::Fin => {
                t.stop();
                return true;
            }
            Kind::AllocTrack
            | Kind::ModPhase
            | Kind::ModCurve
            | Kind::ModPeriod
            | Kind::ExtraLfo
            | Kind::Other => {}
        }
        false
    }
}

fn sweep(s: &mut Sweep, ev: &SeqEvent) {
    s.set(ev.value as f32, ev.value2 as i32);
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn empty_bank() -> ResolvedBank {
        ResolvedBank {
            waves: vec![],
            wave_names: vec![],
            bank_bases: vec![],
            other_banks: Vec::new(),
            programs: vec![],
        }
    }

    /// Runs `code` on track 0 until it ends and returns the player.
    fn run<'a>(code: &'a [u8], bank: &'a ResolvedBank) -> Sequencer<&'a [u8], &'a ResolvedBank> {
        let mut player = Sequencer::new(code, Endian::Big, bank);
        let mut mixer = Mixer::new(48000, 4);
        player.start(0);
        for _ in 0..1000 {
            if !player.tick(&mut mixer) {
                break;
            }
        }
        player
    }

    fn math(sub: u8, var: u8, operand: i16) -> [u8; 5] {
        let [hi, lo] = operand.to_be_bytes();
        [0xf0, sub, var, hi, lo]
    }

    #[test]
    fn main_volume_scales_every_track_by_its_square() {
        let bank = empty_bank();
        // main_volume 64, then volume 127 on track 0.
        let player = run(&[0xc2, 64, 0xc1, 127, 0xff], &bank);
        assert_eq!(player.main_volume, 64);
        let m = 64.0f32 / 127.0;
        assert_eq!(player.tracks[0].gain(player.main_volume), m * m);
        // The default leaves the gain alone, and starting again restores it.
        assert_eq!(player.tracks[0].gain(127), 1.0);
        let mut again = run(&[0xc2, 64, 0xff], &bank);
        again.start(0);
        assert_eq!(again.main_volume, 127);
    }

    #[test]
    fn timbre_commands_set_track_state() {
        let bank = empty_bank();
        let code = [
            0xb1, 40, // env_hold
            0xb3, 64, // velocity_range
            0xb6, 2, // bank_select
            0xdb, 100, // mainsend
            0xdc, 0, // init_pan
            0xdf, 64, // damper
            0xb2, 1, // monophonic
            0xff,
        ];
        let player = run(&code, &bank);
        let t = &player.tracks[0];
        assert_eq!(t.envelope_overrides().hold, Some(40));
        assert_eq!(t.scaled_velocity(127), 64);
        assert_eq!(t.scaled_velocity(100), 50);
        assert_eq!(t.bank, 2);
        assert_eq!(t.init_pan, -64);
        assert!(t.damper && t.monophonic);
        let send = 100.0f32 / 127.0;
        assert_eq!(t.gain(127), send);
        // The default hold of 255 leaves the region's.
        assert_eq!(
            run(&[0xff], &bank).tracks[0].envelope_overrides().hold,
            None
        );
    }

    #[test]
    fn mute_command_masks_the_track() {
        let bank = empty_bank();
        assert_eq!(run(&[0xdd, 2, 0xff], &bank).mute_mask, 1);
        assert_eq!(run(&[0xdd, 2, 0xdd, 0, 0xff], &bank).mute_mask, 0);
        // Values past 3 are ignored.
        assert_eq!(run(&[0xdd, 9, 0xff], &bank).mute_mask, 0);
    }

    #[test]
    fn mod_delay_is_five_milliseconds_per_unit() {
        let bank = empty_bank();
        let player = run(&[0xe0, 0, 20, 0xff], &bank);
        assert_eq!(player.tracks[0].lfo().delay_ms, 100);
    }

    #[test]
    fn switch_sets_lfos_two_to_four() {
        let bank = empty_bank();
        let code = [
            0xf0, 0xa8, 64, // mod3_depth
            0xf0, 0xa9, 16, // mod3_speed
            0xf0, 0xb0, 2, // mod4_type
            0xf0, 0xb1, 3, // mod4_range
            0xf0, 0xac, 1, // mod4_curve
            0xf0, 0xad, 10, // mod4_phase
            0xf0, 0xe5, 4, 0, // mod4_delay
            0xf0, 0xe2, 50, 0, // mod2_period
            0xff,
        ];
        let mut player = Sequencer::new(&code[..], Endian::Little, &bank);
        let mut mixer = Mixer::new(48000, 4);
        mixer.set_platform(PlatformProfile::Nx);
        player.start(0);
        player.tick(&mut mixer);
        let l = player.tracks[0].extra_lfos;
        assert_eq!((l[0].speed, l[0].depth), (2.0, 0.0));
        assert_eq!((l[1].depth, l[1].speed), (0.5, 6.25));
        assert_eq!((l[2].target, l[2].range), (LfoTarget::Pan, 3));
        assert_eq!((l[2].curve, l[2].phase, l[2].delay_ms), (1, 10, 20));
        // Other consoles leave them alone.
        let mut player = Sequencer::new(&code[..], Endian::Little, &bank);
        player.start(0);
        player.tick(&mut Mixer::new(48000, 4));
        assert_eq!(player.tracks[0].extra_lfos, [IDLE_LFO; 3]);
    }

    #[test]
    fn sweep_pitch_glides_over_the_note_length() {
        let bank = empty_bank();
        // sweep_pitch -128 is two semitones down.
        let player = run(&[0xe3, 0xff, 0x80, 0xff], &bank);
        let t = &player.tracks[0];
        assert_eq!(t.sweep_pitch, -2.0);
        let g = t.glide(60, 48);
        assert_eq!((g.start, g.frames, g.by_tick), (-2.0, 48, true));
    }

    #[test]
    fn portamento_starts_from_key_60_and_times_in_frames() {
        let bank = empty_bank();
        // porta_on, porta_time 8.
        let player = run(&[0xce, 1, 0xcf, 8, 0xff], &bank);
        let g = player.tracks[0].glide(64, 48);
        // 4 semitones × 8² / 32 = 8 frames.
        assert_eq!((g.start, g.frames, g.by_tick), (-4.0, 8, false));
        // With porta_time 3, a one-semitone glide rounds down to no frames, so the note starts on pitch.
        let player = run(&[0xce, 1, 0xcf, 3, 0xff], &bank);
        assert_eq!(player.tracks[0].glide(61, 48).frames, 0);
        // With porta_time 0, the glide lasts the note.
        let player = run(&[0xce, 1, 0xff], &bank);
        let g = player.tracks[0].glide(67, 30);
        assert_eq!((g.start, g.frames, g.by_tick), (-7.0, 30, true));
    }

    #[test]
    fn lowpass_cutoff_is_centred_on_64() {
        let bank = empty_bank();
        let player = run(&[0xd8, 32, 0xff], &bank);
        assert_eq!(player.tracks[0].controls(127).lowpass, 0.5);
        let player = run(&[0xff], &bank);
        assert_eq!(player.tracks[0].controls(127).lowpass, 1.0);
    }

    #[test]
    fn env_reset_returns_the_envelope_to_the_region() {
        let bank = empty_bank();
        // attack 10, env_hold 20, env_reset.
        let player = run(&[0xd0, 10, 0xb1, 20, 0xfb, 0xff], &bank);
        assert_eq!(
            player.tracks[0].envelope_overrides(),
            EnvelopeOverrides::default()
        );
    }

    #[test]
    fn expression_ignores_a_sweep_time() {
        let bank = empty_bank();
        // volume2_t 30, 96 then volume_t 30, 96: only volume sweeps.
        let mut player = Sequencer::new(
            &[0xa3, 0xd5, 30, 0, 96, 0xa3, 0xc1, 30, 0, 96, 0x80, 10, 0xff][..],
            Endian::Big,
            &bank,
        );
        let mut mixer = Mixer::new(48000, 4);
        player.start(0);
        player.tick(&mut mixer);
        assert_eq!(player.tracks[0].expression.value(), 30.0);
        // A sweep takes its first step on the tick after it is set, in whole values rounded toward the start.
        assert_eq!(player.tracks[0].volume.value(), 127.0);
        player.tick(&mut mixer);
        assert_eq!(player.tracks[0].volume.value(), 126.0);
        player.tick(&mut mixer);
        assert_eq!(player.tracks[0].volume.value(), 125.0);
    }

    #[test]
    fn variable_math() {
        let bank = empty_bank();
        let cases: [(u8, i16, i16, i16); 12] = [
            (0x80, 0, 7, 7),
            (0x81, 5, 3, 8),
            (0x82, 5, 3, 2),
            (0x83, 300, 300, 24464),
            (0x84, 7, 2, 3),
            (0x84, 7, 0, 7),
            (0x85, 3, 2, 12),
            (0x85, -16, -2, -4),
            (0x87, 6, 3, 2),
            (0x8a, 0, 5, -6),
            (0x8b, -7, 3, -1),
            (0x81, 32767, 1, -32768),
        ];
        for (sub, start, operand, want) in cases {
            let mut code = Vec::new();
            code.extend(math(0x80, 40, start));
            code.extend(math(sub, 40, operand));
            code.push(0xff);
            let player = run(&code, &bank);
            assert_eq!(
                player.tracks[0].vars[8], want,
                "op {sub:#x} {start} {operand}"
            );
        }
    }

    #[test]
    fn variables_start_at_minus_one() {
        let bank = empty_bank();
        let player = run(&[0xff], &bank);
        assert!(player.globals.iter().all(|&v| v == -1));
    }

    #[test]
    fn compare_gates_the_next_command() {
        let bank = empty_bank();
        // var 0 = 3; if var 0 > 2 then wait 10; if var 0 == 2 then wait 50; fin.
        let mut code = Vec::new();
        code.extend(math(0x80, 0, 3));
        code.extend(math(0x92, 0, 2));
        code.extend([0xa2, 0x80, 10]);
        code.extend(math(0x90, 0, 2));
        code.extend([0xa2, 0x80, 50]);
        code.push(0xff);
        // Ten ticks of waiting, the tick that ends the track and the idle tick after it.
        assert_eq!(run(&code, &bank).ticks(), 12);
    }

    #[test]
    fn random_arguments_follow_the_seed() {
        let bank = empty_bank();
        // var 32 = random(10, 20); fin.
        let code = [0xa0, 0xf0, 0x80, 32, 0, 10, 0, 20, 0xff];
        let mut values = Vec::new();
        for seed in [DEFAULT_SEED, 1, 2, 3] {
            let mut player = Sequencer::new(&code, Endian::Big, &bank);
            let mut mixer = Mixer::new(48000, 4);
            player.set_seed(seed);
            player.start(0);
            player.tick(&mut mixer);
            let v = player.tracks[0].vars[0];
            assert!((10..=20).contains(&v), "{v}");
            values.push(v);
        }
        assert!(values.iter().any(|&v| v != values[0]));
    }
}
