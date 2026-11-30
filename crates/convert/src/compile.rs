//! Standard MIDI Files to sequence files, laid out as SoundMaker's converter writes them.
//!
//! MIDI channel N plays on track N, and track 0 is always present. Times are rescaled from the
//! file's division to a timebase of 96 by default, rounding down, and a note's length is its
//! own length rescaled the same way. Whole bars before the first note are dropped.
//!
//! | MIDI | Command |
//! |------|---------|
//! | Program change, with CC0 as the bank | `prg bank * 128 + program` |
//! | CC1 | `mod_depth` |
//! | CC7 | `volume` |
//! | CC10 | `pan` |
//! | CC20 | `bendrange` |
//! | CC21 | `mod_speed` |
//! | Pitch bend | `pitchbend`, the bend divided by 64 |
//! | Tempo | `tempo`, in beats per minute, on track 0 |
//! | Markers `[` and `]` | loop start, and a jump back to it |
//!
//! Other controls are read as `volume2` (CC11), `porta_time` (CC5), `mod_type` (CC22),
//! `mod_range` (CC23), `porta_on`/`porta_off` (CC65), `tieon`/`tieoff` (CC68), `porta` (CC84)
//! and `attack`, `decay`, `sustain`, `release` (CC85 to CC88), with a warning, as no file
//! shows which control numbers SoundMaker uses for them. The bend range RPN and CC111 are
//! skipped, as the events above already carry what they say.
//!
//! Bars count from the loop start. A bar after the first one that has a note, appears at least
//! twice, and takes at least 21 bytes as a subroutine is stored once and played with `call`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt::{self, Write};

use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};

use crate::asm::{self, Assembled};

/// Settings for [`compile`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CompileOptions {
    /// Name used in the labels, such as `SMF_name_Start`.
    pub name: String,
    /// Ticks per quarter note of the sequence.
    pub timebase: u16,
}

impl CompileOptions {
    /// Options with the given label name and SoundMaker's default timebase of 96.
    pub fn new(name: &str) -> Self {
        CompileOptions {
            name: name.to_string(),
            timebase: 96,
        }
    }
}

/// A compiled sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Compiled {
    /// The text MML.
    pub text: String,
    /// The assembled sequence.
    pub sequence: Assembled,
    /// Number of tracks.
    pub tracks: usize,
    /// Number of bars stored once and played with `call`.
    pub shared_bars: usize,
    /// Things in the MIDI file that were skipped or guessed.
    pub warnings: Vec<String>,
}

/// Why a MIDI file could not be compiled.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CompileError {
    /// The file is not a valid MIDI file.
    Midi(String),
    /// The file counts time in SMPTE frames, not ticks per quarter note.
    Timecode,
    /// The timebase is 0.
    Timebase,
    /// The file has no notes.
    NoNotes,
    /// The `]` marker comes before the `[` marker.
    LoopOrder,
    /// The generated text did not assemble.
    Assemble(asm::AsmError),
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompileError::Midi(e) => write!(f, "not a MIDI file: {e}"),
            CompileError::Timecode => f.write_str("SMPTE time is not supported"),
            CompileError::Timebase => f.write_str("the timebase must be above 0"),
            CompileError::NoNotes => f.write_str("the MIDI file has no notes"),
            CompileError::LoopOrder => f.write_str("the `]` marker comes before `[`"),
            CompileError::Assemble(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for CompileError {}

/// One command of a track, at a tick of the sequence.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Item {
    time: u64,
    kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Kind {
    /// A note and its length.
    Note {
        key: u8,
        velocity: u8,
        gate: u64,
    },
    Command(String),
}

impl Item {
    fn text(&self) -> String {
        match &self.kind {
            Kind::Note {
                key,
                velocity,
                gate,
            } => format!("{} {velocity}, {gate}", crate::mml::note_name(*key)),
            Kind::Command(text) => text.clone(),
        }
    }
}

/// A MIDI event at a tick of the source file.
#[derive(Debug, Clone, Copy)]
enum Source<'a> {
    Midi(u8, MidiMessage),
    Meta(MetaMessage<'a>),
}

/// Control numbers whose meaning is a guess, with their command.
fn guessed(cc: u8, value: u8) -> Option<String> {
    let switch = |on: &str, off: &str| if value >= 64 { on } else { off }.to_string();
    Some(match cc {
        5 => format!("porta_time {value}"),
        11 => format!("volume2 {value}"),
        22 => format!("mod_type {value}"),
        23 => format!("mod_range {value}"),
        65 => switch("porta_on", "porta_off"),
        68 => switch("tieon", "tieoff"),
        84 => format!("porta {value}"),
        85 => format!("attack {value}"),
        86 => format!("decay {value}"),
        87 => format!("sustain {value}"),
        88 => format!("release {value}"),
        _ => return None,
    })
}

/// A label part made only of letters, digits and `_`.
fn label_name(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if s.is_empty() { "_".into() } else { s }
}

/// A note waiting for its note-off: whether it is after the loop start, its index, and its tick.
type Held = (bool, usize, u64);

/// Commands of one track, split at the loop start.
#[derive(Debug, Default)]
struct Track {
    before: Vec<Item>,
    after: Vec<Item>,
}

/// Compiles a Standard MIDI File.
pub fn compile(bytes: &[u8], options: &CompileOptions) -> Result<Compiled, CompileError> {
    let smf = Smf::parse(bytes).map_err(|e| CompileError::Midi(e.to_string()))?;
    let Timing::Metrical(division) = smf.header.timing else {
        return Err(CompileError::Timecode);
    };
    let division = u64::from(division.as_int());
    let timebase = u64::from(options.timebase);
    if division == 0 || timebase == 0 {
        return Err(CompileError::Timebase);
    }

    // All tracks merged by tick, keeping file order within a tick.
    let mut events: Vec<(u64, usize, usize, Source)> = Vec::new();
    for (t, track) in smf.tracks.iter().enumerate() {
        let mut tick = 0u64;
        for (i, e) in track.iter().enumerate() {
            tick += u64::from(e.delta.as_int());
            let source = match e.kind {
                TrackEventKind::Midi { channel, message } => {
                    Source::Midi(channel.as_int(), message)
                }
                TrackEventKind::Meta(m) => Source::Meta(m),
                _ => continue,
            };
            events.push((tick, t, i, source));
        }
    }
    events.sort_by_key(|e| (e.0, e.1, e.2));

    let first_note = events
        .iter()
        .find(
            |e| matches!(e.3, Source::Midi(_, MidiMessage::NoteOn { vel, .. }) if vel.as_int() > 0),
        )
        .map(|e| e.0)
        .ok_or(CompileError::NoNotes)?;
    // The tick of a marker, and its place among the events.
    let marker = |text: &[u8]| {
        events.iter().enumerate().find_map(|(i, e)| match e.3 {
            Source::Meta(MetaMessage::Marker(m)) if m == text => Some((e.0, i)),
            _ => None,
        })
    };
    let loop_mark = marker(b"[");
    let loop_start = loop_mark.map(|m| m.0);
    let loop_end = marker(b"]").filter(|_| loop_start.is_some()).map(|m| m.0);
    if let (Some(s), Some(e)) = (loop_start, loop_end) {
        if e < s {
            return Err(CompileError::LoopOrder);
        }
    }
    // Whole bars with no notes before the first note are dropped.
    let (num, den) = time_signature(&events);
    let source_bar = ((num * division * 4) >> den).max(1);
    let origin = loop_start.map_or(first_note, |s| s.min(first_note)) / source_bar * source_bar;
    let at = |tick: u64| (tick.max(origin) - origin) * timebase / division;
    let last_tick = events.last().map_or(0, |e| e.0);
    let end = at(loop_end.unwrap_or(last_tick));

    let mut warnings: Vec<String> = Vec::new();
    let mut warn = |w: String| {
        if !warnings.contains(&w) {
            warnings.push(w);
        }
    };

    let mut tracks: BTreeMap<u8, Track> = BTreeMap::new();
    tracks.entry(0).or_default();
    let mut banks = [0u32; 16];
    let mut held: HashMap<(u8, u8), VecDeque<Held>> = HashMap::new();
    for (index, &(tick, _, _, source)) in events.iter().enumerate() {
        let time = at(tick);
        let looped = loop_mark.is_none_or(|m| index > m.1);
        let past_end = loop_end.is_some_and(|e| tick >= e);
        let (ch, msg) = match source {
            Source::Meta(MetaMessage::Tempo(us)) if !past_end => {
                let bpm = (60_000_000.0 / f64::from(us.as_int().max(1))).round() as u32;
                let t = tracks.entry(0).or_default();
                let part = if looped { &mut t.after } else { &mut t.before };
                part.push(Item {
                    time,
                    kind: Kind::Command(format!("tempo {bpm}")),
                });
                continue;
            }
            Source::Midi(ch, msg) => (ch, msg),
            Source::Meta(_) => continue,
        };
        // Note-offs past the loop end still end their notes.
        if let MidiMessage::NoteOff { key, .. } | MidiMessage::NoteOn { key, .. } = msg {
            let on = matches!(msg, MidiMessage::NoteOn { vel, .. } if vel.as_int() > 0);
            if !on {
                if let Some((l, i, on)) = held
                    .get_mut(&(ch, key.as_int()))
                    .and_then(VecDeque::pop_front)
                {
                    let t = tracks.entry(ch).or_default();
                    let part = if l { &mut t.after } else { &mut t.before };
                    if let Kind::Note { gate, .. } = &mut part[i].kind {
                        *gate = (tick - on) * timebase / division;
                    }
                }
                continue;
            }
        }
        if past_end {
            continue;
        }
        let kind = match msg {
            MidiMessage::NoteOn { key, vel } => {
                let t = tracks.entry(ch).or_default();
                let part = if looped { &t.after } else { &t.before };
                held.entry((ch, key.as_int()))
                    .or_default()
                    .push_back((looped, part.len(), tick));
                Kind::Note {
                    key: key.as_int(),
                    velocity: vel.as_int(),
                    gate: end.saturating_sub(time),
                }
            }
            MidiMessage::NoteOff { .. } => continue,
            MidiMessage::ProgramChange { program } => Kind::Command(format!(
                "prg {}",
                banks[usize::from(ch)] * 128 + u32::from(program.as_int())
            )),
            MidiMessage::PitchBend { bend } => {
                Kind::Command(format!("pitchbend {}", bend.as_int().div_euclid(64)))
            }
            MidiMessage::Controller { controller, value } => {
                let (cc, v) = (controller.as_int(), value.as_int());
                Kind::Command(match cc {
                    0 => {
                        banks[usize::from(ch)] = u32::from(v);
                        continue;
                    }
                    1 => format!("mod_depth {v}"),
                    7 => format!("volume {v}"),
                    10 => format!("pan {v}"),
                    20 => format!("bendrange {v}"),
                    21 => format!("mod_speed {v}"),
                    // Bend range RPNs and the loop control repeat what other events say.
                    6 | 38 | 100 | 101 | 111 => continue,
                    _ => match guessed(cc, v) {
                        Some(text) => {
                            let name = text.split(' ').next().unwrap_or_default();
                            warn(format!("CC{cc} is read as `{name}`, which is a guess"));
                            text
                        }
                        None => {
                            warn(format!("CC{cc} is not used"));
                            continue;
                        }
                    },
                })
            }
            MidiMessage::Aftertouch { .. } | MidiMessage::ChannelAftertouch { .. } => {
                warn("aftertouch is not used".into());
                continue;
            }
        };
        let t = tracks.entry(ch).or_default();
        let part = if looped { &mut t.after } else { &mut t.before };
        part.push(Item { time, kind });
    }

    let bar = ((num * timebase * 4) >> den).max(1);
    let body = Body {
        looped: loop_start.is_some(),
        start: loop_start.map_or(0, at),
        end,
        bar,
    };
    let (text, shared_bars) = layout(&tracks, &label_name(&options.name), options.timebase, &body);
    let sequence = asm::assemble(&text).map_err(CompileError::Assemble)?;
    Ok(Compiled {
        text,
        sequence,
        tracks: tracks.len(),
        shared_bars,
        warnings,
    })
}

/// The first time signature as beats and the power of two of the beat note, or 4/4.
fn time_signature(events: &[(u64, usize, usize, Source)]) -> (u64, u32) {
    events
        .iter()
        .find_map(|e| match e.3 {
            Source::Meta(MetaMessage::TimeSignature(n, d, _, _)) => {
                Some((u64::from(n), u32::from(d).min(6)))
            }
            _ => None,
        })
        .unwrap_or((4, 2))
}

/// Where the looping part of each track starts and ends, and the bar length, in sequence ticks.
struct Body {
    looped: bool,
    start: u64,
    end: u64,
    bar: u64,
}

/// Smallest size in bytes of a bar, `ret` included, that is stored once and called.
const MIN_CALLED_BYTES: usize = 21;

/// Size of the bytecode for some text.
fn code_size(text: &str) -> usize {
    asm::assemble(text).map_or(usize::MAX, |a| a.data.len())
}

/// Text of a bar on its own, ending with `ret`.
fn bar_text(items: &[Item], bar: u64) -> String {
    let mut out = String::new();
    let mut now = 0;
    for item in items {
        wait(&mut out, &mut now, item.time);
        let _ = writeln!(out, "    {}", item.text());
    }
    wait(&mut out, &mut now, bar);
    out.push_str("    ret\n");
    out
}

/// Writes the text of all tracks, and counts the shared bars.
fn layout(tracks: &BTreeMap<u8, Track>, name: &str, timebase: u16, body: &Body) -> (String, usize) {
    let mut out = String::new();
    let mut shared = 0;
    let mask: Vec<String> = tracks.keys().map(|t| format!("TRACK_{t}")).collect();
    let _ = writeln!(
        out,
        "SMF_{name}_Begin:\n    alloctrack {}\n",
        mask.join(" | ")
    );
    let _ = writeln!(out, "SMF_{name}_Start:");
    if timebase != 48 {
        let _ = writeln!(out, "    timebase {timebase}");
    }
    for t in tracks.keys().filter(|&&t| t != 0) {
        let _ = writeln!(out, "    opentrack {t}, SMF_{name}_Track_{t}");
    }
    let Body {
        looped,
        start,
        end,
        bar,
    } = *body;
    for (t, track) in tracks {
        let label = format!("SMF_{name}_Track_{t}");
        let _ = writeln!(out, "\n{label}:\n    notewait_off");
        let mut now = 0;
        for item in &track.before {
            wait(&mut out, &mut now, item.time);
            let _ = writeln!(out, "    {}", item.text());
        }
        if looped {
            wait(&mut out, &mut now, start);
            let _ = writeln!(out, "\n{label}_LoopStart:");
        }

        // Bars from the loop start, each with times from the bar start. Only bars with an item
        // are kept, as an empty bar writes nothing and a long silence can span millions of bars.
        let count = end.saturating_sub(start).div_ceil(bar);
        let mut bars: BTreeMap<u64, Vec<Item>> = BTreeMap::new();
        for item in &track.after {
            let b = (item.time - start) / bar;
            if b < count {
                let mut it = item.clone();
                it.time -= start + b * bar;
                bars.entry(b).or_default().push(it);
            }
        }
        // The first bar is always written out, and only whole bars with a note are shared.
        let can_share = |b: u64, items: &[Item]| {
            b > 0
                && start + (b + 1) * bar <= end
                && items.iter().any(|i| matches!(i.kind, Kind::Note { .. }))
        };
        let mut seen: HashMap<&[Item], usize> = HashMap::new();
        for (&b, items) in &bars {
            if can_share(b, items) {
                *seen.entry(items).or_default() += 1;
            }
        }
        let mut subs: Vec<String> = Vec::new();
        let mut ids: HashMap<&[Item], Option<usize>> = HashMap::new();
        for (&b, items) in &bars {
            let bar_start = start + b * bar;
            let id = if can_share(b, items) && seen[items.as_slice()] >= 2 {
                *ids.entry(items).or_insert_with(|| {
                    let text = bar_text(items, bar);
                    (code_size(&text) >= MIN_CALLED_BYTES).then(|| {
                        subs.push(text);
                        subs.len() - 1
                    })
                })
            } else {
                None
            };
            if let Some(id) = id {
                wait(&mut out, &mut now, bar_start);
                let _ = writeln!(out, "    call {label}_{id}");
                now = bar_start + bar;
                continue;
            }
            for item in items {
                wait(&mut out, &mut now, bar_start + item.time);
                let _ = writeln!(out, "    {}", item.text());
            }
        }
        wait(&mut out, &mut now, end);
        if looped {
            let _ = writeln!(out, "    jump {label}_LoopStart");
        }
        let _ = writeln!(out, "    fin");
        shared += subs.len();
        for (id, text) in subs.iter().enumerate() {
            let _ = write!(out, "\n{label}_{id}:\n{text}");
        }
    }
    let _ = writeln!(out, "SMF_{name}_End:");
    (out, shared)
}

fn wait(out: &mut String, now: &mut u64, to: u64) {
    if to > *now {
        let _ = writeln!(out, "    wait {}", to - *now);
        *now = to;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smf::{MidiFile, TextKind};

    /// A format 0 file at 480 ticks per quarter note with one track.
    fn midi() -> (MidiFile, usize) {
        let mut mf = MidiFile::new(480, 0);
        let t = mf.add_track();
        (mf, t)
    }

    fn text(mf: &MidiFile) -> String {
        compile(&mf.to_bytes(), &CompileOptions::new("song"))
            .unwrap()
            .text
    }

    /// The commands of one track, without the label and `notewait_off`.
    fn track(text: &str, n: u8) -> Vec<String> {
        let start = format!("SMF_song_Track_{n}:");
        text.lines()
            .skip_while(|l| *l != start)
            .skip(2)
            .take_while(|l| !l.starts_with("SMF_") || l.ends_with("_LoopStart:"))
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    }

    #[test]
    fn a_long_silence_does_not_store_every_bar() {
        // 100,000 bars of 4/4 at 480 ticks per quarter note before the last note, near the
        // longest delta time a MIDI file holds.
        let (mut mf, t) = midi();
        mf.note_on(t, 0, 0, 60, 100);
        mf.note_off(t, 480, 0, 60);
        let far = 480 * 4 * 100_000;
        mf.note_on(t, far, 0, 62, 100);
        mf.note_off(t, far + 480, 0, 62);
        let out = text(&mf);
        let cmds = track(&out, 0);
        assert_eq!(
            cmds,
            [
                "cn4 100, 96",
                "wait 38400000",
                "dn4 100, 96",
                "wait 96",
                "fin"
            ],
            "{out}"
        );
    }

    #[test]
    fn controls_notes_and_rounding() {
        let (mut mf, t) = midi();
        mf.tempo(t, 0, 140);
        mf.program(t, 0, 0, 5);
        mf.cc(t, 0, 0, 7, 100);
        mf.cc(t, 0, 0, 10, 20);
        mf.cc(t, 0, 0, 20, 2);
        mf.cc(t, 0, 0, 21, 16);
        mf.cc(t, 0, 0, 1, 30);
        mf.pitch_bend(t, 0, 0, 0);
        // 480 ticks are 96; the note at 487 starts at 97, and its 477 ticks last 95.
        mf.note_on(t, 0, 0, 60, 100);
        mf.note_off(t, 480, 0, 60);
        mf.note_on(t, 487, 0, 62, 90);
        mf.note_off(t, 964, 0, 62);
        let out = text(&mf);
        assert!(out.starts_with(
            "SMF_song_Begin:\n    alloctrack TRACK_0\n\nSMF_song_Start:\n    timebase 96\n\nSMF_song_Track_0:\n    notewait_off\n"
        ), "{out}");
        assert_eq!(
            track(&out, 0),
            [
                "tempo 140",
                "prg 5",
                "volume 100",
                "pan 20",
                "bendrange 2",
                "mod_speed 16",
                "mod_depth 30",
                "pitchbend -128",
                "cn4 100, 96",
                "wait 97",
                "dn4 90, 95",
                "wait 95",
                "fin",
            ]
        );
        assert!(out.ends_with("SMF_song_End:\n"));
    }

    #[test]
    fn channels_banks_and_guessed_controls() {
        let (mut mf, t) = midi();
        mf.cc(t, 0, 3, 0, 2);
        mf.program(t, 0, 3, 7);
        mf.cc(t, 0, 3, 11, 90);
        mf.cc(t, 0, 3, 65, 127);
        mf.cc(t, 0, 3, 101, 0);
        mf.cc(t, 0, 3, 70, 1);
        mf.note_on(t, 0, 3, 48, 64);
        mf.note_off(t, 240, 3, 48);
        let c = compile(&mf.to_bytes(), &CompileOptions::new("song")).unwrap();
        assert!(c.text.contains("    alloctrack TRACK_0 | TRACK_3\n"));
        assert!(c.text.contains("    opentrack 3, SMF_song_Track_3\n"));
        assert_eq!(
            track(&c.text, 3),
            [
                "prg 263",
                "volume2 90",
                "porta_on",
                "cn3 64, 48",
                "wait 48",
                "fin"
            ]
        );
        assert_eq!(track(&c.text, 0), ["wait 48", "fin"]);
        assert_eq!(
            c.warnings,
            [
                "CC11 is read as `volume2`, which is a guess",
                "CC65 is read as `porta_on`, which is a guess",
                "CC70 is not used",
            ]
        );
    }

    #[test]
    fn empty_bars_before_the_first_note_are_dropped() {
        let (mut mf, t) = midi();
        mf.time_signature_4_4(t, 0);
        mf.cc(t, 10, 0, 7, 100);
        // The first note is in the third bar, a quarter note in.
        mf.note_on(t, 2 * 1920 + 480, 0, 60, 100);
        mf.note_off(t, 2 * 1920 + 960, 0, 60);
        assert_eq!(
            track(&text(&mf), 0),
            ["volume 100", "wait 96", "cn4 100, 96", "wait 96", "fin"]
        );
    }

    /// One bar of four quarter notes, with the key of the first one given.
    fn bar_of_notes(mf: &mut MidiFile, t: usize, bar: u64, key: u8) {
        for (i, k) in [key, 62, 64, 65].into_iter().enumerate() {
            let at = bar * 1920 + i as u64 * 480;
            mf.note_on(t, at, 0, k, 100);
            mf.note_off(t, at + 240, 0, k);
        }
    }

    #[test]
    fn repeated_bars_are_called() {
        let (mut mf, t) = midi();
        mf.time_signature_4_4(t, 0);
        mf.text(t, 0, TextKind::Marker, "[");
        // Bars 0, 1 and 3 are the same, but the first bar of the loop is never called.
        for bar in [0, 1, 3] {
            bar_of_notes(&mut mf, t, bar, 60);
        }
        // Bars 2 and 4 hold one note each.
        for bar in [2, 4] {
            mf.note_on(t, bar * 1920, 0, 67, 100);
            mf.note_off(t, bar * 1920 + 240, 0, 67);
        }
        mf.text(t, 5 * 1920, TextKind::Marker, "]");
        let out = text(&mf);
        let body = track(&out, 0);
        assert_eq!(body[0], "SMF_song_Track_0_LoopStart:");
        let calls: Vec<&String> = body.iter().filter(|l| l.starts_with("call")).collect();
        assert_eq!(calls, ["call SMF_song_Track_0_0"; 2]);
        assert_eq!(
            &body[body.len() - 2..],
            ["jump SMF_song_Track_0_LoopStart", "fin"]
        );
        assert!(out.contains(
            "SMF_song_Track_0_0:\n    cn4 100, 48\n    wait 96\n    dn4 100, 48\n    wait 96\n    en4 100, 48\n    wait 96\n    fn4 100, 48\n    wait 96\n    ret\n"
        ));
        // Bar 2 repeats in bar 4, but 7 bytes are too few to call.
        assert_eq!(body.iter().filter(|l| *l == "gn4 100, 48").count(), 2);
        let seq = compile(&mf.to_bytes(), &CompileOptions::new("song"))
            .unwrap()
            .sequence;
        let names: Vec<&str> = seq.labels.iter().map(|l| l.0.as_str()).collect();
        assert_eq!(
            names,
            [
                "SMF_song_Begin",
                "SMF_song_End",
                "SMF_song_Start",
                "SMF_song_Track_0",
                "SMF_song_Track_0_0",
                "SMF_song_Track_0_LoopStart",
            ]
        );
    }

    #[test]
    fn bad_files() {
        assert!(matches!(
            compile(b"MThd", &CompileOptions::new("x")),
            Err(CompileError::Midi(_))
        ));
        let (mut mf, t) = midi();
        mf.cc(t, 0, 0, 7, 1);
        assert_eq!(
            compile(&mf.to_bytes(), &CompileOptions::new("x")),
            Err(CompileError::NoNotes)
        );
        mf.note_on(t, 0, 0, 60, 1);
        mf.text(t, 10, TextKind::Marker, "]");
        mf.text(t, 20, TextKind::Marker, "[");
        assert_eq!(
            compile(&mf.to_bytes(), &CompileOptions::new("x")),
            Err(CompileError::LoopOrder)
        );
    }
}
