//! Sequence bytecode to text MML, in the style of SoundMaker sources.
//!
//! [`disassemble`] lists only the code that can run from a start offset. Jumps, calls and
//! `opentrack` targets are followed, and each target gets a label. [`listing`] lists a whole
//! sequence file, which [`crate::asm::assemble`] turns back into the same bytes.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write};

use sarkit_format::seq::{Arg, ArgMode, Command, Event, Sequence, TimeMode, decode, encode};
use sarkit_format::{Endian, Writer};

/// Something that stops the listing from being trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Problem {
    /// A command could not be decoded.
    Decode {
        /// Offset of the command.
        offset: u32,
        /// The decoder message.
        message: String,
    },
    /// A target lands inside another command, so the two readings disagree.
    Overlap {
        /// The target offset.
        offset: u32,
        /// Start of the command that covers it.
        inside: u32,
    },
    /// A target or the next command is past the end of the data.
    OutOfRange {
        /// The offset.
        offset: u32,
    },
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::Decode { offset, message } => write!(f, "0x{offset:04x}: {message}"),
            Problem::Overlap { offset, inside } => write!(
                f,
                "0x{offset:04x}: target is inside the command at 0x{inside:04x}"
            ),
            Problem::OutOfRange { offset } => write!(f, "0x{offset:04x}: past the end of the data"),
        }
    }
}

/// The result of [`disassemble`].
#[derive(Debug, Clone)]
pub struct Listing {
    /// The MML text.
    pub text: String,
    /// Every listed command with its offset, in order.
    pub commands: Vec<(u32, Event)>,
    /// Problems found while following the code.
    pub problems: Vec<Problem>,
}

/// How a target was reached, which picks its generated label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Target {
    Track(u8),
    Call,
    Jump,
}

pub(crate) const NOTE_NAMES: [&str; 12] = [
    "cn", "cs", "dn", "ds", "en", "fn", "fs", "gn", "gs", "an", "as", "bn",
];

/// The MML name of a key, where `cn4` is key 60.
pub fn note_name(key: u8) -> String {
    let octave = i32::from(key / 12) - 1;
    let name = NOTE_NAMES[usize::from(key % 12)];
    if octave < 0 {
        format!("{name}m{}", -octave)
    } else {
        format!("{name}{octave}")
    }
}

pub(crate) fn control_name(op: u8) -> Option<&'static str> {
    Some(match op {
        0xb0 => "timebase",
        0xb1 => "env_hold",
        0xb2 => "monophonic",
        0xb3 => "velocity_range",
        0xb4 => "biquad_type",
        0xb5 => "biquad_value",
        0xb6 => "bank_select",
        0xbd => "mod_phase",
        0xbe => "mod_curve",
        0xbf => "frontbypass",
        0xc0 => "pan",
        0xc1 => "volume",
        0xc2 => "main_volume",
        0xc3 => "transpose",
        0xc4 => "pitchbend",
        0xc5 => "bendrange",
        0xc6 => "prio",
        0xc7 => "notewait",
        0xc8 => "tie",
        0xc9 => "porta",
        0xca => "mod_depth",
        0xcb => "mod_speed",
        0xcc => "mod_type",
        0xcd => "mod_range",
        0xce => "porta_sw",
        0xcf => "porta_time",
        0xd0 => "attack",
        0xd1 => "decay",
        0xd2 => "sustain",
        0xd3 => "release",
        0xd4 => "loop_start",
        0xd5 => "volume2",
        0xd6 => "printvar",
        0xd7 => "span",
        0xd8 => "lpf_cutoff",
        0xd9 => "fxsend_a",
        0xda => "fxsend_b",
        0xdb => "mainsend",
        0xdc => "init_pan",
        0xdd => "mute",
        0xde => "fxsend_c",
        0xdf => "damper",
        0xe0 => "mod_delay",
        0xe1 => "tempo",
        0xe3 => "sweep_pitch",
        _ => return None,
    })
}

/// Names for an on/off control with a plain 0 or 1 value.
pub(crate) fn switch_names(op: u8) -> Option<(&'static str, &'static str)> {
    Some(match op {
        0xb2 => ("monophonic_off", "monophonic_on"),
        0xbf => ("frontbypass_off", "frontbypass_on"),
        0xc7 => ("notewait_off", "notewait_on"),
        0xc8 => ("tieoff", "tieon"),
        0xce => ("porta_off", "porta_on"),
        0xdf => ("damper_off", "damper_on"),
        _ => return None,
    })
}

pub(crate) fn variable_name(sub: u8) -> Option<&'static str> {
    Some(match sub {
        0x80 => "setvar",
        0x81 => "addvar",
        0x82 => "subvar",
        0x83 => "mulvar",
        0x84 => "divvar",
        0x85 => "shiftvar",
        0x86 => "randvar",
        0x87 => "andvar",
        0x88 => "orvar",
        0x89 => "xorvar",
        0x8a => "notvar",
        0x8b => "modvar",
        0x90 => "cmp_eq",
        0x91 => "cmp_ge",
        0x92 => "cmp_gt",
        0x93 => "cmp_le",
        0x94 => "cmp_lt",
        0x95 => "cmp_ne",
        _ => return None,
    })
}

/// Names of the Switch LFO 2–4 settings, `0xF0 0xA0`–`0xB1` and `0xF0 0xE1`–`0xE6`.
pub(crate) fn extra_lfo_name(sub: u8) -> Option<&'static str> {
    Some(match sub {
        0xa0 => "mod2_curve",
        0xa1 => "mod2_phase",
        0xa2 => "mod2_depth",
        0xa3 => "mod2_speed",
        0xa4 => "mod2_type",
        0xa5 => "mod2_range",
        0xa6 => "mod3_curve",
        0xa7 => "mod3_phase",
        0xa8 => "mod3_depth",
        0xa9 => "mod3_speed",
        0xaa => "mod3_type",
        0xab => "mod3_range",
        0xac => "mod4_curve",
        0xad => "mod4_phase",
        0xae => "mod4_depth",
        0xaf => "mod4_speed",
        0xb0 => "mod4_type",
        0xb1 => "mod4_range",
        0xe1 => "mod2_delay",
        0xe2 => "mod2_period",
        0xe3 => "mod3_delay",
        0xe4 => "mod3_period",
        0xe5 => "mod4_delay",
        0xe6 => "mod4_period",
        _ => return None,
    })
}

/// A key for the kind of command: the command byte, `0x00` for every note, or
/// `0xF0nn` for an `0xF0` sub-command. Prefixes are not part of the key.
pub fn command_code(command: &Command) -> u16 {
    match *command {
        Command::Note { .. } => 0x00,
        Command::Wait(_) => 0x80,
        Command::Program(_) => 0x81,
        Command::OpenTrack { .. } => 0x88,
        Command::Jump(_) => 0x89,
        Command::Call(_) => 0x8a,
        Command::Control { op, .. } | Command::Control16 { op, .. } | Command::Other(op) => {
            u16::from(op)
        }
        Command::Variable { sub, .. }
        | Command::UserCall { sub, .. }
        | Command::Extended(sub)
        | Command::ExtendedArg { sub, .. } => 0xf000 | u16::from(sub),
        Command::AllocTrack(_) => 0xfe,
        Command::LoopEnd => 0xfc,
        Command::Ret => 0xfd,
        Command::Fin => 0xff,
    }
}

/// The MML name for a [`command_code`] key, such as `porta` for `0xC9`.
pub fn code_name(code: u16) -> String {
    let named = match code {
        0x00 => Some("note"),
        0x80 => Some("wait"),
        0x81 => Some("prg"),
        0x88 => Some("opentrack"),
        0x89 => Some("jump"),
        0x8a => Some("call"),
        0xfb => Some("env_reset"),
        0xfc => Some("loop_end"),
        0xfd => Some("ret"),
        0xfe => Some("alloctrack"),
        0xff => Some("fin"),
        0xf0e0 => Some("userproc"),
        0xf000..=0xf0ff => variable_name(code as u8),
        0x01..=0xff => control_name(code as u8),
        _ => None,
    };
    match named {
        Some(n) => n.to_string(),
        None if code > 0xff => format!("cmd_0xf0_0x{:02x}", code & 0xff),
        None => format!("cmd_0x{code:02x}"),
    }
}

/// The MML name of a variable: `VAR_n`, `GVAR_n` or `TVAR_n`.
pub fn var_name(index: u8) -> String {
    match index {
        0..=15 => format!("VAR_{index}"),
        16..=31 => format!("GVAR_{}", index - 16),
        32..=47 => format!("TVAR_{}", index - 32),
        _ => format!("{index}"),
    }
}

fn arg_text(arg: Arg, signed: bool) -> String {
    match arg {
        Arg::U8(v) if signed => (v as i8).to_string(),
        Arg::U8(v) => v.to_string(),
        Arg::S16(v) => v.to_string(),
        Arg::VarLen { value, .. } => value.to_string(),
        Arg::Random { min, max } => format!("{min}, {max}"),
        Arg::Variable(v) => var_name(v),
    }
}

fn track_mask(mask: u16) -> String {
    if mask == 0 {
        return "0".into();
    }
    (0..16)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| format!("TRACK_{i}"))
        .collect::<Vec<_>>()
        .join(" | ")
}

fn mod_type(v: u8) -> String {
    match v {
        0 => "MOD_TYPE_PITCH".into(),
        1 => "MOD_TYPE_VOLUME".into(),
        2 => "MOD_TYPE_PAN".into(),
        _ => v.to_string(),
    }
}

/// Builds `name[_r|_v][_t|_tr|_tv][_if] args`.
fn format_event(ev: &Event, labels: &BTreeMap<u32, String>) -> String {
    let label = |o: u32| {
        labels
            .get(&o)
            .cloned()
            .unwrap_or_else(|| format!("0x{o:x}"))
    };
    let mut args: Vec<String> = Vec::new();
    let name: String = match ev.command {
        Command::Note {
            key,
            velocity,
            gate,
        } => {
            args.push(velocity.to_string());
            args.push(arg_text(gate, false));
            note_name(key)
        }
        Command::Wait(a) => {
            args.push(arg_text(a, false));
            "wait".into()
        }
        Command::Program(a) => {
            args.push(arg_text(a, false));
            "prg".into()
        }
        Command::OpenTrack { track, offset } => {
            args.push(track.to_string());
            args.push(label(offset));
            "opentrack".into()
        }
        Command::Jump(o) => {
            args.push(label(o));
            "jump".into()
        }
        Command::Call(o) => {
            args.push(label(o));
            "call".into()
        }
        Command::Control { op, value, time } => {
            let plain = ev.arg_mode.is_none() && time.is_none();
            match (switch_names(op), value) {
                (Some((off, _)), Arg::U8(0)) if plain => off.into(),
                (Some((_, on)), Arg::U8(1)) if plain => on.into(),
                _ => {
                    args.push(match (op, value) {
                        (0xcc, Arg::U8(v)) => mod_type(v),
                        (0xc9, Arg::U8(v)) if v < 0x80 => note_name(v),
                        (0xc3 | 0xc4, a) => arg_text(a, true),
                        (_, a) => arg_text(a, false),
                    });
                    if let Some(t) = time {
                        args.push(arg_text(t, false));
                    }
                    control_name(op).map_or_else(|| format!("cmd_0x{op:02x}"), str::to_string)
                }
            }
        }
        Command::Control16 { op, value } => {
            args.push(arg_text(value, false));
            control_name(op).map_or_else(|| format!("cmd_0x{op:02x}"), str::to_string)
        }
        Command::Variable { sub, var, operand } => {
            args.push(var_name(var));
            args.push(arg_text(operand, false));
            variable_name(sub).map_or_else(|| format!("cmd_0xf0_0x{sub:02x}"), str::to_string)
        }
        Command::UserCall { sub, arg } => {
            args.push(arg_text(arg, false));
            match sub {
                0xe0 => "userproc".into(),
                _ => format!("cmd_0xf0_0x{sub:02x}"),
            }
        }
        Command::Extended(sub) => format!("cmd_0xf0_0x{sub:02x}"),
        Command::ExtendedArg { sub, value } => {
            args.push(match (sub, value) {
                (0xa4 | 0xaa | 0xb0, Arg::U8(v)) => mod_type(v),
                (_, a) => arg_text(a, false),
            });
            extra_lfo_name(sub).map_or_else(|| format!("cmd_0xf0_0x{sub:02x}"), str::to_string)
        }
        Command::AllocTrack(mask) => {
            args.push(track_mask(mask));
            "alloctrack".into()
        }
        Command::LoopEnd => "loop_end".into(),
        Command::Ret => "ret".into(),
        Command::Fin => "fin".into(),
        Command::Other(0xfb) => "env_reset".into(),
        Command::Other(op) => format!("cmd_0x{op:02x}"),
    };
    let mut name = name;
    match ev.arg_mode {
        Some(ArgMode::Random) => name.push_str("_r"),
        Some(ArgMode::Variable) => name.push_str("_v"),
        None => {}
    }
    match ev.time_mode {
        Some(TimeMode::Time) => name.push_str("_t"),
        Some(TimeMode::Random) => name.push_str("_tr"),
        Some(TimeMode::Variable) => name.push_str("_tv"),
        None => {}
    }
    if ev.conditional {
        name.push_str("_if");
    }
    if args.is_empty() {
        name
    } else {
        format!("{name} {}", args.join(", "))
    }
}

/// Lists the code that can run from `start`.
///
/// `labels` gives names for offsets, such as those in the sequence's label
/// table; `start_name` names the start when no label does.
pub fn disassemble(
    data: &[u8],
    endian: Endian,
    start: u32,
    start_name: &str,
    labels: &[(u32, &str)],
) -> Listing {
    let mut events: BTreeMap<u32, (Event, u32)> = BTreeMap::new();
    let mut targets: BTreeMap<u32, Target> = BTreeMap::new();
    let mut problems = Vec::new();
    let mut work = vec![start];
    while let Some(mut pc) = work.pop() {
        loop {
            if events.contains_key(&pc) {
                break;
            }
            if let Some((&at, &(_, end))) = events.range(..pc).next_back() {
                if pc < end {
                    problems.push(Problem::Overlap {
                        offset: pc,
                        inside: at,
                    });
                    break;
                }
            }
            if pc as usize >= data.len() {
                problems.push(Problem::OutOfRange { offset: pc });
                break;
            }
            let (ev, next) = match decode(data, pc as usize, endian) {
                Ok(v) => v,
                Err(e) => {
                    problems.push(Problem::Decode {
                        offset: pc,
                        message: e.to_string(),
                    });
                    break;
                }
            };
            let next = next as u32;
            events.insert(pc, (ev, next));
            let mut add = |o: u32, t: Target| {
                let e = targets.entry(o).or_insert(t);
                *e = (*e).min(t);
                work.push(o);
            };
            let falls_through = match ev.command {
                Command::Jump(o) => {
                    add(o, Target::Jump);
                    ev.conditional
                }
                Command::Call(o) => {
                    add(o, Target::Call);
                    true
                }
                Command::OpenTrack { track, offset } => {
                    add(offset, Target::Track(track));
                    true
                }
                Command::Fin | Command::Ret => ev.conditional,
                _ => true,
            };
            if !falls_through {
                break;
            }
            pc = next;
        }
    }
    let given: BTreeMap<u32, &str> = labels.iter().map(|&(o, n)| (o, n)).collect();
    let mut names: BTreeMap<u32, String> = BTreeMap::new();
    let mut taken: BTreeSet<String> = BTreeSet::new();
    let mut name_for = |o: u32, fallback: String| {
        let mut n = given.get(&o).map_or(fallback, |s| s.to_string());
        if !taken.insert(n.clone()) {
            n = format!("{n}_{o:04x}");
            taken.insert(n.clone());
        }
        n
    };
    names.insert(start, name_for(start, start_name.to_string()));
    for (&o, &t) in &targets {
        if o == start || !events.contains_key(&o) {
            continue;
        }
        let fallback = match t {
            Target::Track(n) => format!("_track{n}_{o:04x}"),
            Target::Call => format!("_sub_{o:04x}"),
            Target::Jump => format!("_loop_{o:04x}"),
        };
        names.insert(o, name_for(o, fallback));
    }
    let mut text = String::new();
    let mut last_end = None;
    for (&o, &(ev, end)) in &events {
        let label = names.get(&o);
        if last_end != Some(o) || label.is_some() {
            if last_end.is_some() {
                text.push('\n');
            }
            if last_end != Some(o) {
                let _ = writeln!(text, "; 0x{o:04x}");
            }
        }
        if let Some(l) = label {
            let _ = writeln!(text, "{l}:");
        }
        let _ = writeln!(text, "    {}", format_event(&ev, &names));
        last_end = Some(end);
    }
    Listing {
        text,
        commands: events.iter().map(|(&o, &(ev, _))| (o, ev)).collect(),
        problems,
    }
}

/// One item of a whole-file listing.
#[derive(Debug, Clone, Copy)]
enum Item {
    Event(Event),
    Byte(u8),
}

/// Lists a whole sequence file as text that assembles back to the same bytes.
///
/// Bytes that no command covers exactly, such as data cut off by a label, are kept with
/// `#bytes`. The 0xFF that ends the data and the zeros after it are left out, since the
/// assembler adds them back; data that does not end that way is listed whole.
pub fn listing(seq: &Sequence) -> String {
    let data = seq.data();
    let endian = seq.data_endian();
    let header = usize::from(seq.header.header_size);
    let padded = |n: usize| (header + 8 + n).next_multiple_of(0x20) - header - 8;
    let mut end = data.len();
    while end > 0 && data[end - 1] == 0 {
        end -= 1;
    }
    // The assembler adds back the last 0xFF and the zeros after it.
    if end > 0 && data[end - 1] == 0xff && padded(end) == data.len() {
        end -= 1;
    } else {
        end = data.len();
    }

    let mut bounds: BTreeSet<u32> = seq
        .labels
        .iter()
        .map(|l| l.offset)
        .filter(|&o| (o as usize) < end)
        .collect();
    let mut targets: BTreeMap<u32, Target> = BTreeMap::new();
    let items = loop {
        let items = sweep(data, end, endian, &bounds);
        let before = bounds.len();
        for item in items.values() {
            let Item::Event(ev) = item else {
                continue;
            };
            let (o, t) = match ev.command {
                Command::Jump(o) => (o, Target::Jump),
                Command::Call(o) => (o, Target::Call),
                Command::OpenTrack { track, offset } => (offset, Target::Track(track)),
                _ => continue,
            };
            if (o as usize) <= end {
                bounds.insert(o);
                let e = targets.entry(o).or_insert(t);
                *e = (*e).min(t);
            }
        }
        if bounds.len() == before {
            break items;
        }
    };

    let mut names: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    let mut sorted: Vec<_> = seq
        .labels
        .iter()
        .filter(|l| (l.offset as usize) <= end)
        .collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    for l in sorted {
        names
            .entry(l.offset)
            .or_default()
            .push(String::from_utf8_lossy(&l.name).into_owned());
    }
    for (&o, &t) in &targets {
        names.entry(o).or_insert_with(|| {
            vec![match t {
                Target::Track(n) => format!("_track{n}_{o:04x}"),
                Target::Call => format!("_sub_{o:04x}"),
                Target::Jump => format!("_loop_{o:04x}"),
            }]
        });
    }
    let first: BTreeMap<u32, String> = names.iter().map(|(&o, n)| (o, n[0].clone())).collect();

    let mut text = String::new();
    if seq.header.version != crate::asm::VERSION {
        let _ = writeln!(text, "#version 0x{:08x}", seq.header.version);
    }
    let mut raw: Vec<u8> = Vec::new();
    let flush = |text: &mut String, raw: &mut Vec<u8>| {
        for chunk in raw.chunks(16) {
            let bytes: Vec<String> = chunk.iter().map(|b| format!("0x{b:02x}")).collect();
            let _ = writeln!(text, "    #bytes {}", bytes.join(", "));
        }
        raw.clear();
    };
    for (&at, item) in &items {
        if let Some(labels) = names.get(&at) {
            flush(&mut text, &mut raw);
            if !text.is_empty() {
                text.push('\n');
            }
            for l in labels {
                let _ = writeln!(text, "{l}:");
            }
        }
        match item {
            Item::Byte(b) => raw.push(*b),
            Item::Event(ev) => {
                flush(&mut text, &mut raw);
                let _ = writeln!(text, "    {}", format_event(ev, &first));
            }
        }
    }
    flush(&mut text, &mut raw);
    // Labels on the end marker, which the assembler adds after the last line.
    for l in names.get(&(end as u32)).into_iter().flatten() {
        let _ = writeln!(text, "{l}:");
    }
    text
}

/// Decodes `data[..end]` front to back, with a command wherever one fits between the bounds
/// and encodes back to the same bytes, and single bytes elsewhere.
fn sweep(data: &[u8], end: usize, endian: Endian, bounds: &BTreeSet<u32>) -> BTreeMap<u32, Item> {
    let mut items = BTreeMap::new();
    let mut pc = 0;
    while pc < end {
        let fits = decode(data, pc, endian).ok().filter(|&(ev, next)| {
            let inside = bounds.range(pc as u32 + 1..next as u32).next().is_some();
            let mut w = Writer::new(endian);
            next <= end && !inside && encode(&ev, &mut w).is_ok() && w.as_slice() == &data[pc..next]
        });
        match fits {
            Some((ev, next)) => {
                items.insert(pc as u32, Item::Event(ev));
                pc = next;
            }
            None => {
                items.insert(pc as u32, Item::Byte(data[pc]));
                pc += 1;
            }
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(data: &[u8]) -> Listing {
        disassemble(data, Endian::Big, 0, "main", &[])
    }

    #[test]
    fn codes() {
        let porta = Command::Control {
            op: 0xc9,
            value: Arg::U8(60),
            time: None,
        };
        assert_eq!(command_code(&porta), 0xc9);
        assert_eq!(code_name(0xc9), "porta");
        assert_eq!(code_name(0xf080), "setvar");
        assert_eq!(code_name(0xf0e0), "userproc");
        assert_eq!(code_name(0xf0a0), "cmd_0xf0_0xa0");
        assert_eq!(code_name(0x00), "note");
        assert_eq!(code_name(0xe2), "cmd_0xe2");
    }

    #[test]
    fn note_names() {
        assert_eq!(note_name(60), "cn4");
        assert_eq!(note_name(82), "as5");
        assert_eq!(note_name(0), "cnm1");
        assert_eq!(note_name(11), "bnm1");
        assert_eq!(note_name(127), "gn9");
    }

    #[test]
    fn follows_calls_and_tracks() {
        let data = [
            0xfe, 0x00, 0x03, // alloctrack
            0x88, 0x01, 0x00, 0x00, 0x10, // opentrack 1
            0x8a, 0x00, 0x00, 0x0d, // call
            0xff, // fin
            0x3c, 0x7f, 0x0a, // cn4
            0xfd, // ret at 0x10 is the track start too
        ];
        let l = listing(&data);
        assert_eq!(l.problems, []);
        assert_eq!(
            l.text,
            "; 0x0000\nmain:\n    alloctrack TRACK_0 | TRACK_1\n    opentrack 1, _track1_0010\n    call _sub_000d\n    fin\n\n_sub_000d:\n    cn4 127, 10\n\n_track1_0010:\n    ret\n"
        );
    }

    #[test]
    fn suffixes() {
        let data = [
            0xa4, 0xa0, 0xc1, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x36, // volume_r_tr
            0xa2, 0xff, // fin_if
            0xa1, 0x80, 0x03, // wait_v
            0xc8, 0x01, // tieon
            0xa3, 0xc8, 0x01, 0x00, 0x05, // tie_t
            0xf0, 0x80, 0x00, 0x00, 0x05, // setvar
            0xc3, 0xfe, // transpose -2
            0xcc, 0x01, // mod_type
            0xc9, 0x3c, // porta cn4
            0x89, 0x00, 0x00, 0x00, // jump back
        ];
        let l = listing(&data);
        assert_eq!(l.problems, []);
        let lines: Vec<&str> = l.text.lines().map(str::trim).collect();
        assert_eq!(
            lines,
            [
                "; 0x0000",
                "main:",
                "volume_r_tr 0, 64, 0, 54",
                "fin_if",
                "wait_v VAR_3",
                "tieon",
                "tie_t 1, 5",
                "setvar VAR_0, 5",
                "transpose -2",
                "mod_type MOD_TYPE_VOLUME",
                "porta cn4",
                "jump main",
            ]
        );
    }

    #[test]
    fn reports_problems() {
        let overlap = [0x80, 0x82, 0x01, 0x89, 0x00, 0x00, 0x01];
        assert_eq!(
            listing(&overlap).problems,
            [Problem::Overlap {
                offset: 1,
                inside: 0
            }]
        );
        let off_end = [0x80, 0x01];
        assert_eq!(
            listing(&off_end).problems,
            [Problem::OutOfRange { offset: 2 }]
        );
        let cut = [0x81];
        assert!(matches!(
            listing(&cut).problems[..],
            [Problem::Decode { offset: 0, .. }]
        ));
    }

    #[test]
    fn given_labels_win() {
        let data = [0x8a, 0x00, 0x00, 0x05, 0xff, 0xfd];
        let l = disassemble(
            &data,
            Endian::Big,
            0,
            "main",
            &[(0, "start"), (5, "_pattern")],
        );
        assert_eq!(
            l.text,
            "; 0x0000\nstart:\n    call _pattern\n    fin\n\n_pattern:\n    ret\n"
        );
    }
}
