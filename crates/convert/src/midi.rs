//! Sequence to MIDI export: the sequence is played with a capture observer, and each command becomes one MIDI event at its tick, on the channel of its track.

use std::fmt;

use sarkit_engine::bank::ResolvedBank;
use sarkit_engine::seq::{
    Controller, DEFAULT_SEED, Kind, NoteContext, Observer, SeqEvent, Sequencer,
};
use sarkit_engine::{Interpolation, Mixer};
use sarkit_format::Endian;

use crate::plan::{ExportPlan, Planner};
use crate::smf::{MidiFile, TextKind};

/// Settings of a MIDI export.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MidiOptions {
    /// 1 writes one pass with loop markers; more unrolls the loop that many times.
    pub loops: u32,
    /// Longest capture in seconds for a sequence that does not loop.
    pub max_seconds: f64,
    /// Seed of random arguments.
    pub seed: u32,
    /// Tracks allowed to play notes.
    pub note_mask: u32,
    /// Sample rate of the silent render that keeps voice lifetimes as in playback.
    pub sample_rate: u32,
    /// Size of the voice pool.
    pub voices: usize,
    /// SMF format, 0 or 1.
    pub format: u16,
    /// Ticks per quarter note, a multiple of the sequence timebase, or 0 for the timebase itself.
    pub ppq: u32,
    /// Give notes with track envelope or LFO settings their own variant presets; false keeps plain programs only.
    pub variants: bool,
    /// Also write `0xD7` surround pan commands as text.
    pub verbose_text: bool,
    /// Sequence name written as the first track name.
    pub name: String,
}

impl Default for MidiOptions {
    fn default() -> Self {
        Self {
            loops: 1,
            max_seconds: 120.0,
            seed: DEFAULT_SEED,
            note_mask: u32::MAX,
            sample_rate: 48000,
            voices: 64,
            format: 0,
            ppq: 0,
            variants: true,
            verbose_text: false,
            name: "sequence".to_string(),
        }
    }
}

/// Why a MIDI export failed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MidiError {
    /// The requested ticks per quarter note is not a multiple of the timebase.
    Ppq {
        /// Requested ticks per quarter note.
        ppq: u32,
        /// Timebase of the sequence.
        timebase: i32,
    },
}

impl fmt::Display for MidiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MidiError::Ppq { ppq, timebase } => write!(
                f,
                "--ppq {ppq} is not a multiple of the sequence timebase {timebase}"
            ),
        }
    }
}

impl std::error::Error for MidiError {}

/// A finished MIDI export.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MidiExport {
    /// The `.mid` file.
    pub bytes: Vec<u8>,
    /// SMF format written.
    pub format: u16,
    /// Tracks with notes.
    pub tracks: usize,
    /// Notes written.
    pub notes: u64,
    /// Length in output ticks.
    pub ticks: i64,
    /// Ticks per quarter note.
    pub division: u32,
    /// Loop start and end in output ticks, when marked.
    pub loop_marks: Option<(i64, i64)>,
    /// Times the loop was unrolled, when the song loops and was unrolled.
    pub unrolled: Option<u32>,
    /// Commands written as text.
    pub text_events: u32,
    /// Surround pan commands left out.
    pub omitted_surround: u32,
    /// Presets the matching SoundFont needs.
    pub plan: ExportPlan,
    /// True if some notes fell back to their plain program for lack of MIDI bank numbers.
    pub variant_overflow: bool,
    /// Channel-10 presets played in more than one version, with the number of versions.
    pub drum_conflicts: Vec<(i64, usize)>,
}

/// What a track did, in the order it ran.
#[derive(Debug, Clone, Copy)]
enum Rec {
    Note {
        tick: i64,
        key: u8,
        velocity: u8,
        gate: i64,
        ctx: NoteContext,
    },
    Command {
        tick: i64,
        kind: Kind,
        op: u8,
        value: i64,
        value2: i64,
    },
    Sweep {
        tick: i64,
        controller: Controller,
        value: i32,
    },
}

impl Rec {
    fn tick(&self) -> i64 {
        match *self {
            Rec::Note { tick, .. } | Rec::Command { tick, .. } | Rec::Sweep { tick, .. } => tick,
        }
    }
}

#[derive(Debug, Default)]
struct Capture {
    recs: [Vec<Rec>; 16],
    tempos: Vec<(i64, i32)>,
    looped: Option<(i64, i64)>,
}

fn is_flow(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Wait
            | Kind::OpenTrack
            | Kind::Jump
            | Kind::Call
            | Kind::Ret
            | Kind::LoopStart
            | Kind::LoopEnd
            | Kind::Fin
            | Kind::AllocTrack
            | Kind::Timebase
            | Kind::Tempo
            | Kind::VarMath
            | Kind::VarCompare
    )
}

impl Observer for Capture {
    fn note_on(
        &mut self,
        track: usize,
        key: u8,
        velocity: u8,
        gate: i64,
        ctx: &NoteContext,
        tick: i64,
    ) {
        if let Some(recs) = self.recs.get_mut(track) {
            recs.push(Rec::Note {
                tick,
                key,
                velocity,
                gate,
                ctx: *ctx,
            });
        }
    }

    fn command(&mut self, track: usize, ev: &SeqEvent, tick: i64) {
        if ev.kind == Kind::Tempo {
            self.tempos.push((tick, ev.value as i32));
            return;
        }
        if is_flow(ev.kind) {
            return;
        }
        if let Some(recs) = self.recs.get_mut(track) {
            recs.push(Rec::Command {
                tick,
                kind: ev.kind,
                op: ev.op,
                value: ev.value,
                value2: ev.value2,
            });
        }
    }

    fn controller(&mut self, track: usize, controller: Controller, value: i32, tick: i64) {
        if let Some(recs) = self.recs.get_mut(track) {
            recs.push(Rec::Sweep {
                tick,
                controller,
                value,
            });
        }
    }

    fn loop_point(&mut self, start: i64, end: i64) {
        self.looped.get_or_insert((start, end));
    }
}

/// How a command is written: a control number, a program change, a pitch bend or text alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Program,
    PitchBend,
    Control(u8),
    TextOnly,
}

/// The MIDI form of a command, its MML name, and whether its MML form is also written as text because the control number is a guess.
fn mapping(kind: Kind) -> Option<(Target, &'static str, bool)> {
    use Target::*;
    Some(match kind {
        Kind::Program => (Program, "prg", false),
        Kind::Volume => (Control(7), "volume", false),
        Kind::Pan => (Control(10), "pan", false),
        Kind::ModDepth => (Control(1), "mod_depth", false),
        Kind::ModSpeed => (Control(21), "mod_speed", false),
        Kind::BendRange => (Control(20), "bendrange", false),
        Kind::PitchBend => (PitchBend, "pitchbend", false),
        Kind::Expression => (Control(11), "volume2", false),
        Kind::ModType => (Control(22), "mod_type", true),
        Kind::ModRange => (Control(23), "mod_range", true),
        Kind::PortaTime => (Control(5), "porta_time", true),
        Kind::PortaSwitch => (Control(65), "porta_on", true),
        Kind::Porta => (Control(84), "porta", true),
        Kind::Tie => (Control(68), "tieon", true),
        Kind::Attack => (Control(85), "attack", true),
        Kind::Decay => (Control(86), "decay", true),
        Kind::Sustain => (Control(87), "sustain", true),
        Kind::Release => (Control(88), "release", true),
        Kind::Transpose => (TextOnly, "transpose", true),
        Kind::NoteWait => (TextOnly, "notewait_on", true),
        Kind::BiquadType => (TextOnly, "biquad_type", true),
        Kind::BiquadValue => (TextOnly, "biquad_value", true),
        _ => return None,
    })
}

/// MML names of the remaining one-argument commands.
fn other_name(op: u8) -> Option<&'static str> {
    Some(match op {
        0xC2 => "main_volume",
        0xC6 => "prio",
        0xD8 => "span",
        0xDD => "mute",
        0xE0 => "mod_delay",
        _ => return None,
    })
}

fn clamp14(v: i64) -> u16 {
    v.clamp(0, 16383) as u16
}

/// Ticks after which a capture gives up on a sequence that never ends.
const HARD_CAP_TICKS: i64 = 2_000_000;

/// Plays the sequence silently and returns the capture and the tick to stop at.
fn capture<D: AsRef<[u8]>>(
    player: &mut Sequencer<D, &ResolvedBank>,
    options: &MidiOptions,
) -> (Capture, i64) {
    let sr = options.sample_rate;
    let mut mixer = Mixer::new(sr, options.voices);
    // Voice lifetimes do not depend on interpolation, so the cheap one is enough.
    mixer.set_interpolation(Interpolation::Linear);
    let bank = player.bank().clone();
    let mut cap = Capture::default();
    let mut scratch = Vec::new();
    let (mut accum, mut total, mut idle) = (0.0f64, 0i64, 0);
    let mut end;
    loop {
        let any = player.tick_observed(&mut mixer, Some(&mut cap));
        let bpm = if player.tempo() > 0 {
            f64::from(player.tempo())
        } else {
            1.0
        };
        accum += f64::from(sr) * 60.0 / (bpm * f64::from(player.timebase()));
        let n = accum as i32;
        accum -= f64::from(n);
        if n > 0 {
            scratch.clear();
            scratch.resize(n as usize * 2, 0.0);
            mixer.render(&bank, &mut scratch);
            total += i64::from(n);
        }
        if let Some((start, stop)) = cap.looped {
            let len = (stop - start).max(0);
            let target = stop + i64::from(options.loops.max(1) - 1) * len;
            if player.ticks() >= target {
                end = target;
                break;
            }
        } else {
            if !any && mixer.active_voices() == 0 {
                idle += 1;
                if idle > 4 {
                    end = player.ticks();
                    break;
                }
            } else {
                idle = 0;
            }
            if total as f64 / f64::from(sr) >= options.max_seconds {
                end = player.ticks();
                break;
            }
        }
        if player.ticks() >= HARD_CAP_TICKS {
            end = player.ticks();
            break;
        }
    }
    if end < 1 {
        end = player.ticks().max(1);
    }
    (cap, end)
}

/// Exports sequence `data`, started at `start` with instruments from `bank`, as a MIDI file.
pub fn export(
    data: &[u8],
    endian: Endian,
    bank: &ResolvedBank,
    start: u32,
    options: &MidiOptions,
) -> Result<MidiExport, MidiError> {
    let mut player = Sequencer::new(data, endian, bank);
    player.set_seed(options.seed);
    player.set_note_mask(options.note_mask);
    player.start(start);
    let (cap, end) = capture(&mut player, options);
    let mark_loop = cap.looped.is_some() && options.loops <= 1;

    let timebase = if player.timebase() > 0 {
        player.timebase()
    } else {
        48
    };
    let mut division = timebase as u32;
    if options.ppq > 0 {
        if options.ppq % timebase as u32 != 0 {
            return Err(MidiError::Ppq {
                ppq: options.ppq,
                timebase,
            });
        }
        division = options.ppq;
    }
    let scale = i64::from(division) / i64::from(timebase);
    let at = |tick: i64| (tick * scale) as u64;

    let format = if options.format == 0 { 0 } else { 1 };
    let mut mf = MidiFile::new(division as u16, format);
    let cond = mf.add_track();
    mf.text(cond, 0, TextKind::TrackName, &options.name);
    mf.time_signature_4_4(cond, 0);
    if !cap.tempos.iter().any(|&(t, _)| t == 0) {
        mf.tempo(cond, 0, 120);
    }
    for &(tick, bpm) in &cap.tempos {
        if tick < end {
            mf.tempo(cond, at(tick), bpm);
        }
    }

    let mut out = MidiExport {
        bytes: Vec::new(),
        format,
        tracks: 0,
        notes: 0,
        ticks: end * scale,
        division,
        loop_marks: None,
        unrolled: None,
        text_events: 0,
        omitted_surround: 0,
        plan: ExportPlan::default(),
        variant_overflow: false,
        drum_conflicts: Vec::new(),
    };
    let mut planner = Planner::new(bank, options.variants);
    let mut first_channel = None;
    for (t, recs) in cap.recs.iter().enumerate() {
        let note_ix: Vec<usize> = (0..recs.len())
            .filter(|&i| matches!(recs[i], Rec::Note { .. }))
            .collect();
        if note_ix.is_empty() {
            continue;
        }
        let mt = if format == 1 { mf.add_track() } else { cond };
        out.tracks += 1;
        first_channel.get_or_insert(t as u8);
        if format == 1 {
            mf.text(mt, 0, TextKind::TrackName, &format!("track {t}"));
        }
        let ch = t as u8;
        let mut track = TrackWriter {
            mf: &mut mf,
            mt,
            ch,
            scale,
            bank: 0,
            program: None,
            last: [-1; 4],
            text_events: &mut out.text_events,
        };
        let mut next_note = 0;
        for (i, rec) in recs.iter().enumerate() {
            let tick = rec.tick();
            if tick >= end {
                continue;
            }
            match *rec {
                Rec::Note {
                    key,
                    velocity,
                    gate,
                    ctx,
                    ..
                } => {
                    let want = planner.preset(&ctx);
                    match track.program {
                        None => track.select(0, want),
                        Some(p) if (track.bank, p) != want => track.select(tick, want),
                        Some(_) => {}
                    }
                    if ch == 9 {
                        planner.drum(want);
                    }
                    // A held note, or one overlapping the next onset of its key, ends there.
                    let mut off = if gate > 0 { tick + gate } else { end };
                    for &k in &note_ix[next_note + 1..] {
                        let next = recs[k].tick();
                        if next > off {
                            break;
                        }
                        if matches!(recs[k], Rec::Note { key: k2, .. } if k2 == key) {
                            off = next;
                            break;
                        }
                    }
                    off = off.min(end);
                    if off <= tick {
                        off = tick + 1;
                    }
                    track
                        .mf
                        .note_on(mt, at(tick), ch, key, velocity.clamp(1, 127));
                    track.mf.note_off(mt, at(off), ch, key);
                    out.notes += 1;
                    next_note += 1;
                }
                Rec::Sweep {
                    controller, value, ..
                } => {
                    let slot = controller as usize;
                    if value == track.last[slot] {
                        continue;
                    }
                    track.last[slot] = value;
                    match controller {
                        Controller::Volume => track.mf.cc(mt, at(tick), ch, 7, value),
                        Controller::Expression => track.mf.cc(mt, at(tick), ch, 11, value),
                        Controller::Pan => track.mf.cc(mt, at(tick), ch, 10, value),
                        Controller::PitchBend => {
                            track
                                .mf
                                .pitch_bend(mt, at(tick), ch, clamp14(i64::from(value)))
                        }
                    }
                }
                Rec::Command {
                    kind,
                    op,
                    value,
                    value2,
                    ..
                } => {
                    let Some((target, mml, also_text)) = mapping(kind) else {
                        // Surround pan is inaudible in stereo and dense enough to bury everything else.
                        if op == 0xD7 && !options.verbose_text {
                            out.omitted_surround += 1;
                            continue;
                        }
                        let text = match other_name(op) {
                            Some(name) => format!("{name} {value}"),
                            None => format!("cmd_0x{op:02x} {value}"),
                        };
                        track.text(tick, &format!("t{t} {text}"));
                        continue;
                    };
                    let swept = value2 > 0
                        && matches!(
                            kind,
                            Kind::Volume | Kind::Pan | Kind::Expression | Kind::PitchBend
                        );
                    if swept {
                        // The sweep's own controller events carry the motion.
                        track.text(tick, &format!("t{t} {mml} {value}, time {value2}"));
                        continue;
                    }
                    match target {
                        Target::Program => {
                            // A program change selects the preset the next note on the track needs.
                            let mut want = (value >> 7, value & 127);
                            let next = recs[i + 1..].iter().find_map(|r| match r {
                                Rec::Note { ctx, .. } => Some(ctx),
                                _ => None,
                            });
                            if let Some(ctx) = next.filter(|c| c.program == value) {
                                want = planner.preset(ctx);
                            }
                            track.select(tick, want);
                        }
                        Target::PitchBend => {
                            let wheel = clamp14(value * 64 + 8192);
                            track.mf.pitch_bend(mt, at(tick), ch, wheel);
                            track.last[Controller::PitchBend as usize] = i32::from(wheel);
                        }
                        Target::TextOnly => {}
                        Target::Control(cc) => {
                            let mut v = value as i32;
                            if matches!(kind, Kind::PortaSwitch | Kind::Tie) {
                                v = if v != 0 { 127 } else { 0 };
                            }
                            track.mf.cc(mt, at(tick), ch, cc, v);
                            match cc {
                                7 => track.last[Controller::Volume as usize] = v,
                                11 => track.last[Controller::Expression as usize] = v,
                                10 => track.last[Controller::Pan as usize] = v,
                                _ => {}
                            }
                            if kind == Kind::BendRange {
                                // RPN 0 lets standard players follow the bend range too.
                                for (c, x) in [(101, 0), (100, 0), (6, v), (38, 0)] {
                                    track.mf.cc(mt, at(tick), ch, c, x);
                                }
                            }
                        }
                    }
                    if also_text {
                        let switch = |on: &'static str, off: &'static str| {
                            if value != 0 { on } else { off }
                        };
                        let text = match kind {
                            Kind::PortaSwitch => switch("porta_on", "porta_off").to_string(),
                            Kind::Tie => switch("tieon", "tieoff").to_string(),
                            Kind::NoteWait => switch("notewait_on", "notewait_off").to_string(),
                            _ => format!("{mml} {value}"),
                        };
                        track.text(tick, &format!("t{t} {text}"));
                    }
                }
            }
        }
    }

    if let Some((loop_start, _)) = cap.looped.filter(|_| mark_loop) {
        mf.text(cond, at(loop_start), TextKind::Marker, "[");
        if let Some(ch) = first_channel {
            mf.cc(cond, at(loop_start), ch, 111, 0);
        }
        mf.text(cond, at(end), TextKind::Marker, "]");
        out.loop_marks = Some((loop_start * scale, end * scale));
    } else if cap.looped.is_some() {
        out.unrolled = Some(options.loops);
    }
    out.drum_conflicts = planner.finish();
    out.variant_overflow = planner.overflow;
    out.plan = planner.plan;
    out.bytes = mf.to_bytes();
    Ok(out)
}

/// Per-track writing state: the selected bank and program, and the last value of each swept controller.
struct TrackWriter<'a> {
    mf: &'a mut MidiFile,
    mt: usize,
    ch: u8,
    scale: i64,
    bank: i64,
    program: Option<i64>,
    last: [i32; 4],
    text_events: &'a mut u32,
}

impl TrackWriter<'_> {
    fn select(&mut self, tick: i64, (bank, program): (i64, i64)) {
        let at = (tick * self.scale) as u64;
        if bank != self.bank {
            self.mf.cc(self.mt, at, self.ch, 0, bank as i32);
            self.bank = bank;
        }
        self.mf.program(self.mt, at, self.ch, program);
        self.program = Some(program);
    }

    fn text(&mut self, tick: i64, text: &str) {
        let at = (tick * self.scale) as u64;
        self.mf.text(self.mt, at, TextKind::Text, text);
        *self.text_events += 1;
    }
}
