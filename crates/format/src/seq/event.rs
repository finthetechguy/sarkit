//! Decoding and encoding of single sequence commands.

use crate::error::{Error, ErrorKind, Result};
use crate::reader::{Endian, Reader};
use crate::writer::Writer;

/// An argument value, in the form it is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Arg {
    /// An unsigned byte.
    U8(u8),
    /// A signed 16-bit value.
    S16(i16),
    /// A variable-length value, with the number of bytes it was stored in.
    VarLen {
        /// The value.
        value: u32,
        /// Bytes used, 1 to 5.
        len: u8,
    },
    /// A random value in `min..=max`, picked when the command runs.
    Random {
        /// Lowest value.
        min: i16,
        /// Highest value.
        max: i16,
    },
    /// The value of a sequence variable.
    Variable(u8),
}

impl Arg {
    /// A variable-length value in its shortest form.
    pub fn varlen(value: u32) -> Self {
        let mut len = 1;
        while len < 5 && value >> (7 * len) != 0 {
            len += 1;
        }
        Arg::VarLen { value, len }
    }

    /// The fixed value, or `None` for random and variable arguments.
    pub fn value(self) -> Option<i32> {
        match self {
            Arg::U8(v) => Some(i32::from(v)),
            Arg::S16(v) => Some(i32::from(v)),
            Arg::VarLen { value, .. } => Some(value as i32),
            Arg::Random { .. } | Arg::Variable(_) => None,
        }
    }
}

/// How the main argument is read, from an `0xA0` or `0xA1` prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArgMode {
    /// `0xA0`: a random range.
    Random,
    /// `0xA1`: a variable index.
    Variable,
}

/// The second (time) argument, from an `0xA3`, `0xA4` or `0xA5` prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimeMode {
    /// `0xA3`: a signed 16-bit time.
    Time,
    /// `0xA4`: a random range.
    Random,
    /// `0xA5`: a variable index.
    Variable,
}

/// A sequence command without its prefixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Command {
    /// Plays a note (`0x00`–`0x7F`).
    Note {
        /// MIDI key.
        key: u8,
        /// Velocity.
        velocity: u8,
        /// Length in ticks.
        gate: Arg,
    },
    /// Waits for a number of ticks (`0x80`).
    Wait(Arg),
    /// Selects a program (`0x81`).
    Program(Arg),
    /// Starts another track at an offset (`0x88`).
    OpenTrack {
        /// Track number.
        track: u8,
        /// Offset into the sequence data.
        offset: u32,
    },
    /// Jumps to an offset (`0x89`).
    Jump(u32),
    /// Calls a subroutine at an offset (`0x8A`).
    Call(u32),
    /// A one-byte control (`0xB0`–`0xDF`), with a time argument when a time prefix is present.
    Control {
        /// The command byte.
        op: u8,
        /// The value.
        value: Arg,
        /// The time argument.
        time: Option<Arg>,
    },
    /// A two-byte control (`0xE0`–`0xEF`), such as tempo `0xE1`.
    Control16 {
        /// The command byte.
        op: u8,
        /// The value.
        value: Arg,
    },
    /// Variable math (`0xF0 0x80`–`0x8F`) or compare (`0xF0 0x90`–`0x9F`).
    Variable {
        /// The sub-command byte.
        sub: u8,
        /// Index of the target variable.
        var: u8,
        /// The operand.
        operand: Arg,
    },
    /// User callback (`0xF0 0xE0`–`0xEF`).
    UserCall {
        /// The sub-command byte.
        sub: u8,
        /// The argument passed to the callback.
        arg: Arg,
    },
    /// Any other `0xF0` sub-command, which has no arguments.
    Extended(u8),
    /// A Switch `0xF0` sub-command with one argument: a byte for `0xA0`–`0xB1`, a 16-bit value for `0xE1`–`0xE6`.
    ExtendedArg {
        /// The sub-command byte.
        sub: u8,
        /// The value.
        value: Arg,
    },
    /// Sets which tracks the sequence uses (`0xFE`).
    AllocTrack(u16),
    /// Ends a loop (`0xFC`).
    LoopEnd,
    /// Returns from a call (`0xFD`).
    Ret,
    /// Ends the track (`0xFF`).
    Fin,
    /// A command with no arguments.
    Other(u8),
}

/// A decoded command with its prefixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Event {
    /// `0xA2` prefix: runs only when the last compare was true.
    pub conditional: bool,
    /// `0xA3`–`0xA5` prefix.
    pub time_mode: Option<TimeMode>,
    /// `0xA0`–`0xA1` prefix.
    pub arg_mode: Option<ArgMode>,
    /// The command.
    pub command: Command,
}

impl Event {
    /// An event without prefixes.
    pub fn new(command: Command) -> Self {
        Event {
            conditional: false,
            time_mode: None,
            arg_mode: None,
            command,
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    U8,
    S16,
    VarLen,
}

fn read_arg(r: &mut Reader<'_>, kind: Kind, mode: Option<ArgMode>) -> Result<Arg> {
    Ok(match mode {
        Some(ArgMode::Random) => Arg::Random {
            min: r.i16()?,
            max: r.i16()?,
        },
        Some(ArgMode::Variable) => Arg::Variable(r.u8()?),
        None => match kind {
            Kind::U8 => Arg::U8(r.u8()?),
            Kind::S16 => Arg::S16(r.i16()?),
            Kind::VarLen => {
                let start = r.pos();
                let value = r.varlen()?;
                let len = r.pos() - start;
                if len > 5 || (len == 5 && r.data()[start] & 0x70 != 0) {
                    return Err(
                        r.error_at(start, ErrorKind::Invalid("variable-length value too large"))
                    );
                }
                Arg::VarLen {
                    value,
                    len: len as u8,
                }
            }
        },
    })
}

fn read_time(r: &mut Reader<'_>, mode: TimeMode) -> Result<Arg> {
    Ok(match mode {
        TimeMode::Time => Arg::S16(r.i16()?),
        TimeMode::Random => Arg::Random {
            min: r.i16()?,
            max: r.i16()?,
        },
        TimeMode::Variable => Arg::Variable(r.u8()?),
    })
}

/// Decodes the command at `pc` and returns it with the offset of the next command.
pub fn decode(data: &[u8], pc: usize, endian: Endian) -> Result<(Event, usize)> {
    let mut r = Reader::new(data, endian);
    r.seek(pc)?;
    let mut op = r.u8()?;
    let conditional = op == 0xa2;
    if conditional {
        op = r.u8()?;
    }
    let time_mode = match op {
        0xa3 => Some(TimeMode::Time),
        0xa4 => Some(TimeMode::Random),
        0xa5 => Some(TimeMode::Variable),
        _ => None,
    };
    if time_mode.is_some() {
        op = r.u8()?;
    }
    let arg_mode = match op {
        0xa0 => Some(ArgMode::Random),
        0xa1 => Some(ArgMode::Variable),
        _ => None,
    };
    if arg_mode.is_some() {
        op = r.u8()?;
    }
    let r = &mut r;
    let command = match op {
        0x00..=0x7f => Command::Note {
            key: op,
            velocity: r.u8()?,
            gate: read_arg(r, Kind::VarLen, arg_mode)?,
        },
        0x80 => Command::Wait(read_arg(r, Kind::VarLen, arg_mode)?),
        0x81 => Command::Program(read_arg(r, Kind::VarLen, arg_mode)?),
        0x88 => Command::OpenTrack {
            track: r.u8()?,
            offset: r.u24()?,
        },
        0x89 => Command::Jump(r.u24()?),
        0x8a => Command::Call(r.u24()?),
        0xb0..=0xdf => Command::Control {
            op,
            value: read_arg(r, Kind::U8, arg_mode)?,
            time: time_mode.map(|m| read_time(r, m)).transpose()?,
        },
        0xe0..=0xef => Command::Control16 {
            op,
            value: read_arg(r, Kind::S16, arg_mode)?,
        },
        0xf0 => {
            let sub = r.u8()?;
            let switch = endian == Endian::Little;
            match sub & 0xf0 {
                _ if switch && (0xa0..=0xb1).contains(&sub) => Command::ExtendedArg {
                    sub,
                    value: read_arg(r, Kind::U8, arg_mode)?,
                },
                _ if switch && (0xe1..=0xe6).contains(&sub) => Command::ExtendedArg {
                    sub,
                    value: read_arg(r, Kind::S16, arg_mode)?,
                },
                0x80 | 0x90 => Command::Variable {
                    sub,
                    var: r.u8()?,
                    operand: read_arg(r, Kind::S16, arg_mode)?,
                },
                0xe0 => Command::UserCall {
                    sub,
                    arg: read_arg(r, Kind::S16, arg_mode)?,
                },
                _ => Command::Extended(sub),
            }
        }
        // The mask is big-endian even in little-endian sequence data.
        0xfe => {
            let b = r.bytes(2)?;
            Command::AllocTrack(u16::from_be_bytes([b[0], b[1]]))
        }
        0xfc => Command::LoopEnd,
        0xfd => Command::Ret,
        0xff => Command::Fin,
        _ => Command::Other(op),
    };
    Ok((
        Event {
            conditional,
            time_mode,
            arg_mode,
            command,
        },
        r.pos(),
    ))
}

fn write_arg(w: &mut Writer, arg: Arg) -> Result<()> {
    match arg {
        Arg::U8(v) => w.u8(v),
        Arg::S16(v) => w.i16(v),
        Arg::VarLen { value, len } => {
            if !(1..=5).contains(&len) || (len < 5 && value >> (7 * u32::from(len)) != 0) {
                return Err(Error::new(
                    ErrorKind::Invalid("value does not fit its length"),
                    w.pos(),
                ));
            }
            for i in (0..len).rev() {
                let more = if i > 0 { 0x80 } else { 0 };
                w.u8(((value >> (7 * u32::from(i))) & 0x7f) as u8 | more);
            }
        }
        Arg::Random { min, max } => {
            w.i16(min);
            w.i16(max);
        }
        Arg::Variable(v) => w.u8(v),
    }
    Ok(())
}

fn write_u24(w: &mut Writer, v: u32) -> Result<()> {
    if v > 0x00ff_ffff {
        return Err(Error::new(
            ErrorKind::Invalid("offset does not fit in 24 bits"),
            w.pos(),
        ));
    }
    w.u24(v);
    Ok(())
}

/// Encodes one event in the byte order of the sequence data.
pub fn encode(event: &Event, w: &mut Writer) -> Result<()> {
    if event.conditional {
        w.u8(0xa2);
    }
    match event.time_mode {
        Some(TimeMode::Time) => w.u8(0xa3),
        Some(TimeMode::Random) => w.u8(0xa4),
        Some(TimeMode::Variable) => w.u8(0xa5),
        None => {}
    }
    match event.arg_mode {
        Some(ArgMode::Random) => w.u8(0xa0),
        Some(ArgMode::Variable) => w.u8(0xa1),
        None => {}
    }
    match event.command {
        Command::Note {
            key,
            velocity,
            gate,
        } => {
            w.u8(key & 0x7f);
            w.u8(velocity);
            write_arg(w, gate)?;
        }
        Command::Wait(a) => {
            w.u8(0x80);
            write_arg(w, a)?;
        }
        Command::Program(a) => {
            w.u8(0x81);
            write_arg(w, a)?;
        }
        Command::OpenTrack { track, offset } => {
            w.u8(0x88);
            w.u8(track);
            write_u24(w, offset)?;
        }
        Command::Jump(offset) => {
            w.u8(0x89);
            write_u24(w, offset)?;
        }
        Command::Call(offset) => {
            w.u8(0x8a);
            write_u24(w, offset)?;
        }
        Command::Control { op, value, time } => {
            w.u8(op);
            write_arg(w, value)?;
            if let Some(t) = time {
                write_arg(w, t)?;
            }
        }
        Command::Control16 { op, value } => {
            w.u8(op);
            write_arg(w, value)?;
        }
        Command::Variable { sub, var, operand } => {
            w.u8(0xf0);
            w.u8(sub);
            w.u8(var);
            write_arg(w, operand)?;
        }
        Command::UserCall { sub, arg } => {
            w.u8(0xf0);
            w.u8(sub);
            write_arg(w, arg)?;
        }
        Command::Extended(sub) => {
            w.u8(0xf0);
            w.u8(sub);
        }
        Command::ExtendedArg { sub, value } => {
            w.u8(0xf0);
            w.u8(sub);
            write_arg(w, value)?;
        }
        Command::AllocTrack(mask) => {
            w.u8(0xfe);
            w.bytes(&mask.to_be_bytes());
        }
        Command::LoopEnd => w.u8(0xfc),
        Command::Ret => w.u8(0xfd),
        Command::Fin => w.u8(0xff),
        Command::Other(op) => w.u8(op),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn round_trip(bytes: &[u8], endian: Endian) -> Event {
        let (ev, next) = decode(bytes, 0, endian).unwrap();
        assert_eq!(next, bytes.len(), "{bytes:02x?}");
        let mut w = Writer::new(endian);
        encode(&ev, &mut w).unwrap();
        assert_eq!(w.as_slice(), bytes);
        ev
    }

    #[test]
    fn notes_and_waits() {
        let ev = round_trip(&[0x3c, 0x64, 0x81, 0x00], Endian::Big);
        assert_eq!(
            ev.command,
            Command::Note {
                key: 0x3c,
                velocity: 0x64,
                gate: Arg::VarLen {
                    value: 0x80,
                    len: 2
                }
            }
        );
        round_trip(&[0x80, 0x80, 0x05], Endian::Big);
        let ev = round_trip(&[0xa0, 0x80, 0x00, 0x10, 0x00, 0x20], Endian::Big);
        assert_eq!(
            ev.command,
            Command::Wait(Arg::Random {
                min: 0x10,
                max: 0x20
            })
        );
        round_trip(&[0xa1, 0x81, 0x05], Endian::Big);
    }

    #[test]
    fn tracks_and_flow() {
        let ev = round_trip(&[0x88, 0x01, 0x00, 0x01, 0x23], Endian::Big);
        assert_eq!(
            ev.command,
            Command::OpenTrack {
                track: 1,
                offset: 0x123
            }
        );
        let ev = round_trip(&[0x88, 0x01, 0x23, 0x01, 0x00], Endian::Little);
        assert_eq!(
            ev.command,
            Command::OpenTrack {
                track: 1,
                offset: 0x123
            }
        );
        round_trip(&[0x89, 0x00, 0x00, 0x11], Endian::Big);
        round_trip(&[0x8a, 0x00, 0x00, 0x11], Endian::Big);
        assert_eq!(
            round_trip(&[0xfe, 0xff, 0xff], Endian::Big).command,
            Command::AllocTrack(0xffff)
        );
        assert_eq!(
            round_trip(&[0xfe, 0x00, 0x03], Endian::Big).command,
            Command::AllocTrack(0x0003)
        );
        assert_eq!(
            round_trip(&[0xfe, 0x00, 0x03], Endian::Little).command,
            Command::AllocTrack(0x0003)
        );
        assert_eq!(round_trip(&[0xff], Endian::Big).command, Command::Fin);
        assert_eq!(round_trip(&[0xfd], Endian::Big).command, Command::Ret);
        assert_eq!(round_trip(&[0xfc], Endian::Big).command, Command::LoopEnd);
        assert_eq!(
            round_trip(&[0xfb], Endian::Big).command,
            Command::Other(0xfb)
        );
    }

    #[test]
    fn controls_with_prefixes() {
        let ev = round_trip(&[0xc1, 0x7f], Endian::Big);
        assert_eq!(
            ev.command,
            Command::Control {
                op: 0xc1,
                value: Arg::U8(0x7f),
                time: None
            }
        );
        let ev = round_trip(&[0xa3, 0xc0, 0x40, 0x00, 0x30], Endian::Big);
        assert_eq!(
            ev.command,
            Command::Control {
                op: 0xc0,
                value: Arg::U8(0x40),
                time: Some(Arg::S16(0x30))
            }
        );
        round_trip(
            &[0xa2, 0xa5, 0xa0, 0xc1, 0x00, 0x10, 0x00, 0x7f, 0x02],
            Endian::Big,
        );
        let ev = round_trip(&[0xe1, 0x00, 0x88], Endian::Big);
        assert_eq!(
            ev.command,
            Command::Control16 {
                op: 0xe1,
                value: Arg::S16(0x88)
            }
        );
        round_trip(&[0xa4, 0xe1, 0x00, 0x88], Endian::Big);
    }

    #[test]
    fn extended_operand_honours_prefix() {
        let ev = round_trip(&[0xf0, 0x80, 0x00, 0x00, 0x05], Endian::Big);
        assert_eq!(
            ev.command,
            Command::Variable {
                sub: 0x80,
                var: 0,
                operand: Arg::S16(5)
            }
        );
        let ev = round_trip(
            &[0xa0, 0xf0, 0x80, 0x00, 0x00, 0x00, 0x00, 0x06],
            Endian::Big,
        );
        assert_eq!(
            ev.command,
            Command::Variable {
                sub: 0x80,
                var: 0,
                operand: Arg::Random { min: 0, max: 6 }
            }
        );
        let ev = round_trip(&[0xa1, 0xf0, 0x90, 0x00, 0x21], Endian::Big);
        assert_eq!(
            ev.command,
            Command::Variable {
                sub: 0x90,
                var: 0,
                operand: Arg::Variable(0x21)
            }
        );
        round_trip(&[0xf0, 0xe0, 0x00, 0x01], Endian::Big);
        round_trip(&[0xf0, 0x10], Endian::Big);
    }

    #[test]
    fn switch_lfo_settings_take_an_argument() {
        let ev = round_trip(&[0xf0, 0xa2, 0x40], Endian::Little);
        assert_eq!(
            ev.command,
            Command::ExtendedArg {
                sub: 0xa2,
                value: Arg::U8(0x40)
            }
        );
        let ev = round_trip(&[0xf0, 0xe2, 0x2c, 0x01], Endian::Little);
        assert_eq!(
            ev.command,
            Command::ExtendedArg {
                sub: 0xe2,
                value: Arg::S16(300)
            }
        );
        let ev = round_trip(&[0xa1, 0xf0, 0xb1, 0x03], Endian::Little);
        assert_eq!(
            ev.command,
            Command::ExtendedArg {
                sub: 0xb1,
                value: Arg::Variable(3)
            }
        );
        round_trip(&[0xa0, 0xf0, 0xa8, 0x01, 0x00, 0x05, 0x00], Endian::Little);
        // Big-endian data keeps them as plain sub-commands and user calls.
        assert_eq!(
            round_trip(&[0xf0, 0xa2], Endian::Big).command,
            Command::Extended(0xa2)
        );
        assert!(matches!(
            round_trip(&[0xf0, 0xe2, 0x01, 0x2c], Endian::Big).command,
            Command::UserCall { sub: 0xe2, .. }
        ));
        assert_eq!(
            round_trip(&[0xf0, 0xb2], Endian::Little).command,
            Command::Extended(0xb2)
        );
    }

    #[test]
    fn truncated_and_bad_input() {
        let samples: [&[u8]; 6] = [
            &[0x3c, 0x64, 0x81, 0x00],
            &[0x88, 0x01, 0x00, 0x01, 0x23],
            &[0xa2, 0xa5, 0xa0, 0xc1, 0x00, 0x10, 0x00, 0x7f, 0x02],
            &[0xa0, 0xf0, 0x80, 0x00, 0x00, 0x00, 0x00, 0x06],
            &[0xfe, 0xff, 0xff],
            &[0x80, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f],
        ];
        for s in samples {
            for len in 0..s.len() {
                assert!(decode(&s[..len], 0, Endian::Big).is_err());
            }
        }
        assert!(decode(&[0x80, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f], 0, Endian::Big).is_err());
        assert!(decode(&[0xff], 1, Endian::Big).is_err());
        assert!(decode(&[0xff], 9, Endian::Big).is_err());
        let mut w = Writer::new(Endian::Big);
        assert!(encode(&Event::new(Command::Jump(0x0100_0000)), &mut w).is_err());
        assert!(
            encode(
                &Event::new(Command::Wait(Arg::VarLen {
                    value: 0x80,
                    len: 1
                })),
                &mut w
            )
            .is_err()
        );
    }

    #[test]
    fn garbage_never_panics() {
        let mut seed = 0x1234_5678u32;
        for _ in 0..5000 {
            let bytes: Vec<u8> = (0..12)
                .map(|_| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    (seed >> 16) as u8
                })
                .collect();
            if let Ok((ev, next)) = decode(&bytes, 0, Endian::Big) {
                let mut w = Writer::new(Endian::Big);
                encode(&ev, &mut w).unwrap();
                assert_eq!(w.as_slice(), &bytes[..next]);
            }
        }
    }

    #[test]
    fn shortest_varlen() {
        assert_eq!(Arg::varlen(0), Arg::VarLen { value: 0, len: 1 });
        assert_eq!(
            Arg::varlen(0x7f),
            Arg::VarLen {
                value: 0x7f,
                len: 1
            }
        );
        assert_eq!(
            Arg::varlen(0x80),
            Arg::VarLen {
                value: 0x80,
                len: 2
            }
        );
        assert_eq!(
            Arg::varlen(u32::MAX),
            Arg::VarLen {
                value: u32::MAX,
                len: 5
            }
        );
        assert_eq!(Arg::VarLen { value: 7, len: 1 }.value(), Some(7));
        assert_eq!(Arg::Variable(1).value(), None);
    }
}
