//! The sequence player: up to 16 tracks run sequence commands one tick at a time and drive a mixer.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use sarkit_format::Endian;
use sarkit_format::seq::event::{self, Arg, Command};

use crate::bank::ResolvedBank;
use crate::math;
use crate::mixer::Mixer;
use crate::voice::{Controls, EnvelopeOverrides, Lfo, LfoTarget, Note, Portamento};

/// Number of tracks.
pub const TRACKS: usize = 16;

/// Commands one track may run in one tick before it is stopped as a runaway loop.
const COMMAND_LIMIT: u32 = 100_000;

/// Kind of a decoded command, after its arguments are resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
        0xb4 => Kind::BiquadType,
        0xb5 => Kind::BiquadValue,
        0xc0 => Kind::Pan,
        0xc1 => Kind::Volume,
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
                ev.kind = if op == 0xe1 { Kind::Tempo } else { Kind::Other };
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
            Command::Other(op) => ev.op = op,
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
        self.start + (self.target - self.start) * (self.elapsed as f32 / self.time as f32)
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
    cond: bool,
    volume: Sweep,
    expression: Sweep,
    pan: Sweep,
    pitch_bend: Sweep,
    bend_range: i32,
    mod_depth: f32,
    mod_speed: f32,
    mod_type: i32,
    mod_range: i32,
    filter_kind: u8,
    filter_value: f32,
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
            porta_source: -1,
            porta_time: 0,
            cond: false,
            volume: Sweep::new(127.0),
            expression: Sweep::new(127.0),
            pan: Sweep::new(64.0),
            pitch_bend: Sweep::new(0.0),
            bend_range: 2,
            mod_depth: 0.0,
            mod_speed: 6.25,
            mod_type: 0,
            mod_range: 1,
            filter_kind: 0,
            filter_value: 0.0,
            calls: Vec::new(),
            loops: Vec::new(),
        }
    }

    /// Volume and expression, each squared, as one linear gain.
    fn gain(&self) -> f32 {
        let v = self.volume.value() / 127.0;
        let x = self.expression.value() / 127.0;
        (v * v) * (x * x)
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
        }
    }

    fn controls(&self) -> Controls {
        Controls {
            gain: self.gain(),
            pan: self.pan_value(),
            bend: self.bend_semitones(),
            lfo: self.lfo(),
            filter_kind: self.filter_kind,
            filter_value: self.filter_value,
        }
    }

    fn envelope_overrides(&self) -> EnvelopeOverrides {
        let o = |v: i64| (v >= 0).then(|| v.min(127) as u8);
        EnvelopeOverrides {
            attack: o(self.envelope[0]),
            decay: o(self.envelope[1]),
            sustain: o(self.envelope[2]),
            release: o(self.envelope[3]),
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

/// Converts a sound's track mask, where bit `15 - n` is track `n`, into a note mask where bit `n` is track `n`.
pub fn note_mask_from_track_mask(mask: u16) -> u32 {
    if mask == 0 {
        return u32::MAX;
    }
    u32::from(mask.reverse_bits())
}

/// Plays one sequence.
#[derive(Debug, Clone)]
pub struct Sequencer<'a> {
    data: &'a [u8],
    endian: Endian,
    bank: &'a ResolvedBank,
    tracks: Vec<Track>,
    tempo: i32,
    timebase: i32,
    ticks: i64,
    note_mask: u32,
    stats: Stats,
    capture: Capture,
}

impl<'a> Sequencer<'a> {
    /// A player for sequence `data` that takes instruments from `bank`.
    pub fn new(data: &'a [u8], endian: Endian, bank: &'a ResolvedBank) -> Self {
        Self {
            data,
            endian,
            bank,
            tracks: (0..TRACKS).map(Track::new).collect(),
            tempo: 120,
            timebase: 48,
            ticks: 0,
            note_mask: u32::MAX,
            stats: Stats::default(),
            capture: Capture::default(),
        }
    }

    /// Sets which tracks may play notes; muted tracks still run their other commands.
    pub fn set_note_mask(&mut self, mask: u32) {
        self.note_mask = mask;
    }

    /// Resets every track and starts track 0 at `offset`.
    pub fn start(&mut self, offset: u32) {
        self.tracks = (0..TRACKS).map(Track::new).collect();
        self.tracks[0].active = true;
        self.tracks[0].pc = offset as usize;
        self.ticks = 0;
        self.capture = Capture {
            reported: false,
            seen: vec![BTreeMap::new(); TRACKS],
            looped: vec![None; TRACKS],
        };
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
        for t in &mut self.tracks {
            if !t.active {
                continue;
            }
            let sweeping = [
                t.volume.sweeping(),
                t.expression.sweeping(),
                t.pan.sweeping(),
                t.pitch_bend.sweeping(),
            ];
            t.volume.advance();
            t.expression.advance();
            t.pan.advance();
            t.pitch_bend.advance();
            mixer.update_track(t.id, t.controls());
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
        mixer.tick_gates();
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
            let Some(ev) = SeqEvent::decode(self.data, pc, self.endian) else {
                self.tracks[i].stop();
                return;
            };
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
            if self.tracks[i].pc >= self.data.len() {
                self.tracks[i].stop();
                return;
            }
        }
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
        let t = &mut self.tracks[i];
        let next = ev.next_pc;
        t.pc = next;
        match ev.kind {
            Kind::Note => {
                let enabled = self.note_mask & (1 << i) != 0;
                let found = if enabled {
                    usize::try_from(t.program)
                        .ok()
                        .and_then(|p| self.bank.find(p, ev.key))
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
                let mut portamento = Portamento::default();
                if t.porta_on && t.porta_source >= 0 && t.porta_time > 0 {
                    let diff = t.porta_source - target;
                    if diff != 0 {
                        portamento = Portamento {
                            start: diff as f32,
                            frames: (diff
                                .abs()
                                .wrapping_mul(t.porta_time)
                                .wrapping_mul(t.porta_time)
                                / 32)
                                .max(1),
                        };
                    }
                }
                if let Some((region, _)) = found {
                    let note = Note {
                        track: i,
                        key: i32::from(ev.key),
                        velocity: ev.velocity,
                        transpose: t.transpose,
                        gate: ev.gate,
                        controls: t.controls(),
                        envelope: t.envelope_overrides(),
                        tie: t.tie,
                        portamento,
                    };
                    mixer.note_on(self.bank, region, &note);
                    self.stats.track_notes[i] += 1;
                }
                t.porta_source = target;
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
            Kind::Expression => sweep(&mut t.expression, ev),
            Kind::PitchBend => sweep(&mut t.pitch_bend, ev),
            Kind::BendRange => t.bend_range = ev.value as i32,
            Kind::ModDepth => t.mod_depth = ev.value as f32 / 128.0,
            Kind::ModSpeed => t.mod_speed = ev.value as f32 * 0.390_62,
            Kind::ModType => t.mod_type = ev.value as i32,
            Kind::ModRange => t.mod_range = ev.value as i32,
            Kind::BiquadType => t.filter_kind = u8::try_from(ev.value as i32).unwrap_or(u8::MAX),
            Kind::BiquadValue => t.filter_value = ev.value as f32 / 127.0,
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
            Kind::VarMath | Kind::VarCompare => {}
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
            Kind::AllocTrack | Kind::Other => {}
        }
        false
    }
}

fn sweep(s: &mut Sweep, ev: &SeqEvent) {
    s.set(ev.value as f32, ev.value2 as i32);
}
