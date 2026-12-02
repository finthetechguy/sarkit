//! Text MML to sequence files: an assembler for SoundMaker's sequence syntax, which also reads
//! the listings of [`crate::mml`].
//!
//! A line holds labels (`name:`), a command and a `;` comment, each optional. Labels that start
//! with `_` are local; every other label is written to the label table, where sounds can start.
//! Arguments are expressions with C operators, numbers, `#define` names, note names such as
//! `cn4`, `VAR_n`, `GVAR_n`, `TVAR_n`, `TRACK_n` and `MOD_TYPE_PITCH`, `_VOLUME` and `_PAN`.
//!
//! Directives:
//! - `#define NAME expr` names a value;
//! - `#version expr` sets the file version, 0x01000000 by default, with major version 1 packed as on 3DS (0x01000000) or
//!   Wii U (0x00010000), or major version 2 packed as on Wii U;
//! - `#bytes expr, …` stores bytes as they are.

use std::collections::HashMap;
use std::fmt;

use sarkit_format::common::{FileHeader, FileKind, Flavor, SizedReference, type_id};
use sarkit_format::seq::{Arg, ArgMode, Command, Event, Label, Sequence, TimeMode, encode};
use sarkit_format::{Endian, Writer};

use crate::mml;

/// The sequence file version SoundMaker writes.
pub const VERSION: u32 = 0x0100_0000;
/// Size of the file header.
const HEADER_SIZE: u16 = 0x40;
/// Alignment of each block from the start of the file.
const ALIGN: usize = 0x20;

/// Why a text could not be assembled.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AsmError {
    /// Line number, from 1.
    pub line: usize,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for AsmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for AsmError {}

/// Assembled sequence data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assembled {
    /// The bytecode, without the end marker and padding.
    pub data: Vec<u8>,
    /// Labels for the label table, sorted by name.
    pub labels: Vec<(String, u32)>,
    /// The file version.
    pub version: u32,
}

impl Assembled {
    /// A 3DS sequence file holding the bytecode and labels, laid out as SoundMaker writes it:
    /// the data ends with one more `0xFF` and zeros up to a multiple of 0x20 bytes.
    pub fn to_sequence(&self) -> Sequence {
        self.to_sequence_for(Flavor::Ctr)
    }

    /// The version packed for `flavor`; a version packed for the other family is packed again.
    fn version_for(&self, flavor: Flavor) -> u32 {
        let packed_for = if self.version >> 24 == 0 {
            Flavor::Cafe
        } else {
            Flavor::Ctr
        };
        let (major, minor, revision) = packed_for.version_parts(self.version);
        flavor.pack_version(major, minor, revision)
    }

    /// The sequence file of [`Assembled::to_sequence`] for the family `flavor`.
    pub fn to_sequence_for(&self, flavor: Flavor) -> Sequence {
        let header_size = usize::from(HEADER_SIZE);
        let mut data = self.data.clone();
        data.push(0xff);
        data.resize(
            (header_size + 8 + data.len()).next_multiple_of(ALIGN) - header_size - 8,
            0,
        );
        let labels: Vec<Label> = self
            .labels
            .iter()
            .map(|(name, offset)| Label {
                type_id: type_id::SAMPLE_DATA,
                reserved: 0,
                offset: *offset,
                name: name.as_bytes().to_vec(),
            })
            .collect();
        let table: usize = 12
            + labels
                .iter()
                .map(|l| 8 + (12 + l.name.len() + 1).next_multiple_of(4))
                .sum::<usize>();
        let blocks = vec![
            SizedReference::new(type_id::SEQ_DATA_BLOCK, 0, 0),
            SizedReference::new(type_id::SEQ_LABEL_BLOCK, 0, 0),
        ];
        let version = self.version_for(flavor);
        Sequence {
            header: FileHeader {
                magic: FileKind::Sequence.magic(flavor),
                endian: flavor.endian(),
                header_size: HEADER_SIZE,
                version,
                file_size: 0,
                reserved: 0,
                padding: vec![0; header_size - 0x14 - blocks.len() * 12],
                blocks,
            },
            data,
            labels,
            label_padding: vec![0; table.next_multiple_of(ALIGN) - table],
        }
    }
}

/// Text from file bytes: UTF-8 when the bytes are valid UTF-8, otherwise Shift-JIS.
pub fn decode_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.strip_prefix('\u{feff}').unwrap_or(s).to_string(),
        Err(_) => encoding_rs::SHIFT_JIS.decode(bytes).0.into_owned(),
    }
}

/// What a command name stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Base {
    Note(u8),
    Wait,
    Program,
    OpenTrack,
    Jump,
    Call,
    Control(u8),
    Switch(u8, u8),
    Control16(u8),
    Variable(u8),
    UserCall(u8),
    Extended(u8),
    ExtendedArg(u8),
    AllocTrack,
    LoopEnd,
    Ret,
    Fin,
    Other(u8),
}

/// The command a byte starts, as the decoder reads it.
fn by_op(op: u8) -> Option<Base> {
    Some(match op {
        0x00..=0x7f => Base::Note(op),
        0x80 => Base::Wait,
        0x81 => Base::Program,
        0x88 => Base::OpenTrack,
        0x89 => Base::Jump,
        0x8a => Base::Call,
        0xb0..=0xdf => Base::Control(op),
        0xe0..=0xef => Base::Control16(op),
        0xf0 => return None,
        0xfe => Base::AllocTrack,
        0xfc => Base::LoopEnd,
        0xfd => Base::Ret,
        0xff => Base::Fin,
        _ => Base::Other(op),
    })
}

fn by_sub(sub: u8) -> Base {
    match sub & 0xf0 {
        0x80 | 0x90 => Base::Variable(sub),
        0xe0 => Base::UserCall(sub),
        _ => Base::Extended(sub),
    }
}

/// The key of a note name such as `cn4`, `fs5` or `cnm1`.
fn note_key(name: &str) -> Option<u8> {
    let b = name.as_bytes();
    if b.len() < 3 {
        return None;
    }
    let pitch = mml::NOTE_NAMES
        .iter()
        .position(|n| n.as_bytes() == &b[..2])?;
    let rest = &name[2..];
    let octave: i32 = match rest.strip_prefix('m') {
        Some(neg) => -neg.parse::<i32>().ok().filter(|_| !neg.starts_with('+'))?,
        None if rest.bytes().all(|c| c.is_ascii_digit()) => rest.parse().ok()?,
        None => return None,
    };
    u8::try_from((octave + 1) * 12 + pitch as i32)
        .ok()
        .filter(|&k| k < 128)
}

fn hex_byte(s: &str) -> Option<u8> {
    let h = s.strip_prefix("0x")?;
    if h.len() != 2 {
        return None;
    }
    u8::from_str_radix(h, 16).ok()
}

fn base(name: &str) -> Option<Base> {
    if let Some(key) = note_key(name) {
        return Some(Base::Note(key));
    }
    if let Some(rest) = name.strip_prefix("cmd_") {
        if let Some(sub) = rest.strip_prefix("0xf0_") {
            return hex_byte(sub).map(by_sub);
        }
        return by_op(hex_byte(rest)?);
    }
    Some(match name {
        "wait" => Base::Wait,
        "prg" => Base::Program,
        "opentrack" => Base::OpenTrack,
        "jump" => Base::Jump,
        "call" => Base::Call,
        "alloctrack" => Base::AllocTrack,
        "loop_end" => Base::LoopEnd,
        "ret" => Base::Ret,
        "fin" => Base::Fin,
        "env_reset" => Base::Other(0xfb),
        "userproc" => Base::UserCall(0xe0),
        _ => {
            for op in 0xb0..=0xefu8 {
                if mml::control_name(op) == Some(name) {
                    return by_op(op);
                }
                if let Some((off, on)) = mml::switch_names(op) {
                    if name == off {
                        return Some(Base::Switch(op, 0));
                    }
                    if name == on {
                        return Some(Base::Switch(op, 1));
                    }
                }
            }
            if let Some(sub) = (0xa0..=0xe6u8).find(|&s| mml::extra_lfo_name(s) == Some(name)) {
                return Some(Base::ExtendedArg(sub));
            }
            let sub = (0x80..=0x9fu8).find(|&s| mml::variable_name(s) == Some(name))?;
            Base::Variable(sub)
        }
    })
}

/// A command name split into its base and the `_r`/`_v`, `_t`/`_tr`/`_tv` and `_if` suffixes.
fn split_name(name: &str) -> Option<(Base, Option<ArgMode>, Option<TimeMode>, bool)> {
    let conds: &[(&str, bool)] = &[("", false), ("_if", true)];
    let times: &[(&str, Option<TimeMode>)] = &[
        ("", None),
        ("_t", Some(TimeMode::Time)),
        ("_tr", Some(TimeMode::Random)),
        ("_tv", Some(TimeMode::Variable)),
    ];
    let args: &[(&str, Option<ArgMode>)] = &[
        ("", None),
        ("_r", Some(ArgMode::Random)),
        ("_v", Some(ArgMode::Variable)),
    ];
    for &(c, cond) in conds {
        let Some(s) = name.strip_suffix(c) else {
            continue;
        };
        for &(t, time) in times {
            let Some(s) = s.strip_suffix(t) else {
                continue;
            };
            for &(a, arg) in args {
                if let Some(b) = s.strip_suffix(a).and_then(base) {
                    return Some((b, arg, time, cond));
                }
            }
        }
    }
    None
}

/// Splits arguments at the commas outside parentheses.
fn split_args(s: &str) -> Vec<&str> {
    let s = s.trim();
    if s.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let (mut depth, mut start) = (0i32, 0);
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out
}

fn is_ident(s: &str) -> bool {
    let mut c = s.chars();
    c.next()
        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// The value of a built-in name.
fn builtin(name: &str) -> Option<i64> {
    let numbered = |prefix: &str, max: i64| {
        name.strip_prefix(prefix)
            .filter(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
            .and_then(|n| n.parse::<i64>().ok())
            .filter(|&n| n < max)
    };
    if let Some(n) = numbered("VAR_", 16) {
        return Some(n);
    }
    if let Some(n) = numbered("GVAR_", 16) {
        return Some(16 + n);
    }
    if let Some(n) = numbered("TVAR_", 16) {
        return Some(32 + n);
    }
    if let Some(n) = numbered("TRACK_", 16) {
        return Some(1 << n);
    }
    match name {
        "MOD_TYPE_PITCH" => Some(0),
        "MOD_TYPE_VOLUME" => Some(1),
        "MOD_TYPE_PAN" => Some(2),
        _ => note_key(name).map(i64::from),
    }
}

/// How deeply parentheses and unary operators may nest, so a hostile expression cannot
/// overflow the stack.
const MAX_DEPTH: usize = 64;

/// A recursive-descent reader of one expression.
struct Expr<'a> {
    s: &'a [u8],
    pos: usize,
    defines: &'a HashMap<String, i64>,
    depth: usize,
}

impl Expr<'_> {
    fn eval(text: &str, defines: &HashMap<String, i64>) -> Result<i64, String> {
        let mut e = Expr {
            s: text.as_bytes(),
            pos: 0,
            defines,
            depth: 0,
        };
        let v = e.binary(0)?;
        e.space();
        if e.pos != e.s.len() {
            return Err(format!("unexpected `{}` in `{text}`", &text[e.pos..]));
        }
        Ok(v)
    }

    fn space(&mut self) {
        while self.s.get(self.pos).is_some_and(u8::is_ascii_whitespace) {
            self.pos += 1;
        }
    }

    fn peek(&mut self, op: &str) -> bool {
        self.space();
        self.s[self.pos..].starts_with(op.as_bytes())
    }

    /// Binary operators by precedence, lowest first.
    fn binary(&mut self, level: usize) -> Result<i64, String> {
        const LEVELS: [&[&str]; 6] = [
            &["|"],
            &["^"],
            &["&"],
            &["<<", ">>"],
            &["+", "-"],
            &["*", "/", "%"],
        ];
        let Some(ops) = LEVELS.get(level) else {
            return self.unary();
        };
        let mut v = self.binary(level + 1)?;
        'more: loop {
            for op in *ops {
                if self.peek(op) {
                    self.pos += op.len();
                    let r = self.binary(level + 1)?;
                    v = match *op {
                        "|" => v | r,
                        "^" => v ^ r,
                        "&" => v & r,
                        "<<" => v.checked_shl(r as u32).ok_or("shift too large")?,
                        ">>" => v.checked_shr(r as u32).ok_or("shift too large")?,
                        "+" => v.wrapping_add(r),
                        "-" => v.wrapping_sub(r),
                        "*" => v.wrapping_mul(r),
                        "/" => v.checked_div(r).ok_or("division by zero")?,
                        _ => v.checked_rem(r).ok_or("division by zero")?,
                    };
                    continue 'more;
                }
            }
            return Ok(v);
        }
    }

    fn unary(&mut self) -> Result<i64, String> {
        if self.depth == MAX_DEPTH {
            return Err(format!("expression nests deeper than {MAX_DEPTH}"));
        }
        self.depth += 1;
        let v = self.operand();
        self.depth -= 1;
        v
    }

    fn operand(&mut self) -> Result<i64, String> {
        self.space();
        match self.s.get(self.pos) {
            Some(b'-') => {
                self.pos += 1;
                Ok(self.unary()?.wrapping_neg())
            }
            Some(b'+') => {
                self.pos += 1;
                self.unary()
            }
            Some(b'~') => {
                self.pos += 1;
                Ok(!self.unary()?)
            }
            Some(b'(') => {
                self.pos += 1;
                let v = self.binary(0)?;
                if !self.peek(")") {
                    return Err("missing `)`".into());
                }
                self.pos += 1;
                Ok(v)
            }
            Some(c) if c.is_ascii_digit() => {
                let start = self.pos;
                while self
                    .s
                    .get(self.pos)
                    .is_some_and(|c| c.is_ascii_alphanumeric())
                {
                    self.pos += 1;
                }
                let t = std::str::from_utf8(&self.s[start..self.pos]).unwrap_or_default();
                let parsed = match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                    Some(h) => i64::from_str_radix(h, 16),
                    None => t.parse(),
                };
                parsed.map_err(|_| format!("`{t}` is not a number"))
            }
            Some(c) if c.is_ascii_alphabetic() || *c == b'_' => {
                let start = self.pos;
                while self
                    .s
                    .get(self.pos)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
                {
                    self.pos += 1;
                }
                let t = std::str::from_utf8(&self.s[start..self.pos]).unwrap_or_default();
                self.defines
                    .get(t)
                    .copied()
                    .or_else(|| builtin(t))
                    .ok_or_else(|| format!("unknown name `{t}`"))
            }
            _ => Err("missing value".into()),
        }
    }
}

/// A reference to a label, patched once every label is known.
struct Fixup {
    at: usize,
    label: String,
    line: usize,
}

struct Assembler {
    w: Writer,
    labels: Vec<(String, u32, usize)>,
    fixups: Vec<Fixup>,
    defines: HashMap<String, i64>,
    version: u32,
}

impl Assembler {
    fn value(&self, text: &str) -> Result<i64, String> {
        Expr::eval(text, &self.defines)
    }

    fn ranged(&self, text: &str, min: i64, max: i64) -> Result<i64, String> {
        let v = self.value(text)?;
        if (min..=max).contains(&v) {
            Ok(v)
        } else {
            Err(format!("`{text}` is {v}, outside {min} to {max}"))
        }
    }

    fn u8(&self, text: &str) -> Result<u8, String> {
        Ok(self.ranged(text, -128, 255)? as u8)
    }

    fn s16(&self, text: &str) -> Result<i16, String> {
        Ok(self.ranged(text, -32768, 65535)? as i16)
    }

    /// One argument, or two for a random range, in the form `mode` asks for.
    fn arg(
        &self,
        args: &mut std::slice::Iter<'_, &str>,
        mode: Option<ArgMode>,
        plain: fn(&Self, &str) -> Result<Arg, String>,
    ) -> Result<Arg, String> {
        let mut next = || args.next().copied().ok_or("too few arguments");
        Ok(match mode {
            Some(ArgMode::Random) => Arg::Random {
                min: self.s16(next()?)?,
                max: self.s16(next()?)?,
            },
            Some(ArgMode::Variable) => Arg::Variable(self.u8(next()?)?),
            None => plain(self, next()?)?,
        })
    }

    fn command(&mut self, name: &str, rest: &str, line: usize) -> Result<(), String> {
        let (base, arg_mode, time_mode, conditional) =
            split_name(name).ok_or_else(|| format!("unknown command `{name}`"))?;
        let args = split_args(rest);
        let mut it = args.iter();
        let u8_arg = |a: &Self, t: &str| a.u8(t).map(Arg::U8);
        let s16_arg = |a: &Self, t: &str| a.s16(t).map(Arg::S16);
        let varlen = |a: &Self, t: &str| a.ranged(t, 0, 0x0fff_ffff).map(|v| Arg::varlen(v as u32));
        let mut target = None;
        let mut take_target = |it: &mut std::slice::Iter<'_, &str>| -> Result<u32, String> {
            let t = it.next().copied().ok_or("too few arguments")?;
            if is_ident(t) && !self.defines.contains_key(t) && builtin(t).is_none() {
                target = Some(t.to_string());
                Ok(0)
            } else {
                Ok(self.ranged(t, 0, 0x00ff_ffff)? as u32)
            }
        };
        let command = match base {
            Base::Note(key) => {
                let velocity = self.u8(it.next().ok_or("too few arguments")?)?;
                Command::Note {
                    key,
                    velocity,
                    gate: self.arg(&mut it, arg_mode, varlen)?,
                }
            }
            Base::Wait => Command::Wait(self.arg(&mut it, arg_mode, varlen)?),
            Base::Program => Command::Program(self.arg(&mut it, arg_mode, varlen)?),
            Base::OpenTrack => {
                let track = self.u8(it.next().ok_or("too few arguments")?)?;
                Command::OpenTrack {
                    track,
                    offset: take_target(&mut it)?,
                }
            }
            Base::Jump => Command::Jump(take_target(&mut it)?),
            Base::Call => Command::Call(take_target(&mut it)?),
            Base::Control(op) => {
                let value = self.arg(&mut it, arg_mode, u8_arg)?;
                let time = match time_mode {
                    Some(TimeMode::Time) => Some(self.arg(&mut it, None, s16_arg)?),
                    Some(TimeMode::Random) => {
                        Some(self.arg(&mut it, Some(ArgMode::Random), s16_arg)?)
                    }
                    Some(TimeMode::Variable) => {
                        Some(self.arg(&mut it, Some(ArgMode::Variable), s16_arg)?)
                    }
                    None => None,
                };
                Command::Control { op, value, time }
            }
            Base::Switch(op, value) => {
                if arg_mode.is_some() || time_mode.is_some() {
                    return Err(format!("`{name}` takes no suffix other than `_if`"));
                }
                Command::Control {
                    op,
                    value: Arg::U8(value),
                    time: None,
                }
            }
            Base::Control16(op) => Command::Control16 {
                op,
                value: self.arg(&mut it, arg_mode, s16_arg)?,
            },
            Base::Variable(sub) => {
                let var = self.u8(it.next().ok_or("too few arguments")?)?;
                Command::Variable {
                    sub,
                    var,
                    operand: self.arg(&mut it, arg_mode, s16_arg)?,
                }
            }
            Base::UserCall(sub) => Command::UserCall {
                sub,
                arg: self.arg(&mut it, arg_mode, s16_arg)?,
            },
            Base::Extended(sub) => Command::Extended(sub),
            Base::ExtendedArg(sub) => Command::ExtendedArg {
                sub,
                value: if sub < 0xe0 {
                    self.arg(&mut it, arg_mode, u8_arg)?
                } else {
                    self.arg(&mut it, arg_mode, s16_arg)?
                },
            },
            Base::AllocTrack => {
                Command::AllocTrack(
                    self.ranged(it.next().ok_or("too few arguments")?, 0, 0xffff)? as u16,
                )
            }
            Base::LoopEnd => Command::LoopEnd,
            Base::Ret => Command::Ret,
            Base::Fin => Command::Fin,
            Base::Other(op) => Command::Other(op),
        };
        if it.next().is_some() {
            return Err(format!("too many arguments for `{name}`"));
        }
        let event = Event {
            conditional,
            time_mode,
            arg_mode,
            command,
        };
        encode(&event, &mut self.w).map_err(|e| e.to_string())?;
        if let Some(label) = target {
            self.fixups.push(Fixup {
                at: self.w.pos() - 3,
                label,
                line,
            });
        }
        Ok(())
    }

    fn directive(&mut self, text: &str) -> Result<(), String> {
        let (name, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        match name {
            "#define" => {
                let (key, value) = rest
                    .trim()
                    .split_once(char::is_whitespace)
                    .ok_or("`#define` needs a name and a value")?;
                if !is_ident(key) {
                    return Err(format!("`{key}` is not a name"));
                }
                let v = self.value(value.trim())?;
                self.defines.insert(key.to_string(), v);
            }
            "#version" => {
                let v = self.ranged(rest.trim(), 0, 0xffff_ffff)? as u32;
                // 3DS packs major version 1 in the top byte; Wii U packs major version 1 or 2 in the next one.
                let wii_u = v >> 24 == 0 && matches!(v >> 16, 1 | 2);
                if v >> 24 != 1 && !wii_u {
                    return Err(format!("version {v:#010x} is not 1.x.x"));
                }
                self.version = v;
            }
            "#bytes" => {
                for b in split_args(rest) {
                    let v = self.ranged(b, 0, 255)?;
                    self.w.u8(v as u8);
                }
            }
            _ => return Err(format!("unknown directive `{name}`")),
        }
        Ok(())
    }

    fn line(&mut self, mut text: &str, line: usize) -> Result<(), String> {
        loop {
            text = text.trim();
            let Some((head, tail)) = text.split_once(':') else {
                break;
            };
            if !is_ident(head.trim()) {
                break;
            }
            let name = head.trim().to_string();
            if self.labels.iter().any(|l| l.0 == name) {
                return Err(format!("label `{name}` is defined twice"));
            }
            self.labels.push((name, self.w.pos() as u32, line));
            text = tail;
        }
        if text.is_empty() {
            return Ok(());
        }
        if text.starts_with('#') {
            return self.directive(text);
        }
        let (name, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        self.command(name, rest, line)
    }
}

/// Assembles text MML into big-endian bytecode, as 3DS and Wii U sequences store it.
pub fn assemble(text: &str) -> Result<Assembled, AsmError> {
    assemble_for(text, Endian::Big)
}

/// Assembles text MML into bytecode of byte order `endian`; Switch sequences are little-endian.
pub fn assemble_for(text: &str, endian: Endian) -> Result<Assembled, AsmError> {
    let mut a = Assembler {
        w: Writer::new(endian),
        labels: Vec::new(),
        fixups: Vec::new(),
        defines: HashMap::new(),
        version: VERSION,
    };
    for (i, raw) in text.lines().enumerate() {
        let code = raw.split(';').next().unwrap_or_default();
        a.line(code, i + 1).map_err(|message| AsmError {
            line: i + 1,
            message,
        })?;
    }
    let mut data = a.w.into_inner();
    for f in &a.fixups {
        let offset = a
            .labels
            .iter()
            .find(|l| l.0 == f.label)
            .map(|l| l.1)
            .ok_or_else(|| AsmError {
                line: f.line,
                message: format!("unknown label `{}`", f.label),
            })?;
        let bytes = match endian {
            Endian::Big => &offset.to_be_bytes()[1..],
            Endian::Little => &offset.to_le_bytes()[..3],
        };
        data[f.at..f.at + 3].copy_from_slice(bytes);
    }
    if data.len() > 0x00ff_ffff {
        return Err(AsmError {
            line: text.lines().count(),
            message: "sequence data is larger than 24-bit offsets reach".into(),
        });
    }
    let mut labels: Vec<(String, u32)> = a
        .labels
        .into_iter()
        .filter(|l| !l.0.starts_with('_'))
        .map(|l| (l.0, l.1))
        .collect();
    labels.sort();
    Ok(Assembled {
        data,
        labels,
        version: a.version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(text: &str) -> Vec<u8> {
        assemble(text).unwrap().data
    }

    #[test]
    fn notes_and_controls() {
        assert_eq!(data("cn4 127, 10"), [0x3c, 0x7f, 0x0a]);
        assert_eq!(data("cnm1 1, 200"), [0x00, 0x01, 0x81, 0x48]);
        assert_eq!(data("gn9 1, 0"), [0x7f, 0x01, 0x00]);
        assert_eq!(data("prg 0\nwait 12"), [0x81, 0x00, 0x80, 0x0c]);
        assert_eq!(data("porta cn4"), [0xc9, 0x3c]);
        assert_eq!(data("mod_type MOD_TYPE_PITCH"), [0xcc, 0x00]);
        assert_eq!(data("transpose -2"), [0xc3, 0xfe]);
        assert_eq!(data("sweep_pitch -64*2"), [0xe3, 0xff, 0x80]);
        assert_eq!(data("tempo 103"), [0xe1, 0x00, 0x67]);
        assert_eq!(data("tieon\ntieoff"), [0xc8, 0x01, 0xc8, 0x00]);
        assert_eq!(data("porta_off\nnotewait_off"), [0xce, 0x00, 0xc7, 0x00]);
        assert_eq!(data("alloctrack TRACK_1 | TRACK_3"), [0xfe, 0x00, 0x0a]);
        assert_eq!(
            data("loop_start 6\nloop_end\nret\nfin"),
            [0xd4, 6, 0xfc, 0xfd, 0xff]
        );
        assert_eq!(data("env_reset"), [0xfb]);
    }

    #[test]
    fn suffixes() {
        assert_eq!(
            data("volume_r_tr 0, 64, 0, 54"),
            [0xa4, 0xa0, 0xc1, 0, 0, 0, 64, 0, 0, 0, 54]
        );
        assert_eq!(data("bank_select_r 0, 1"), [0xa0, 0xb6, 0, 0, 0, 1]);
        assert_eq!(data("bank_select_v VAR_0"), [0xa1, 0xb6, 0]);
        assert_eq!(data("fin_if"), [0xa2, 0xff]);
        assert_eq!(data("tie_t 1, 5"), [0xa3, 0xc8, 1, 0, 5]);
        assert_eq!(data("wait_v GVAR_1"), [0xa1, 0x80, 17]);
        assert_eq!(data("cn4_r 100, 5, 10"), [0xa0, 0x3c, 100, 0, 5, 0, 10]);
        assert_eq!(data("tieon_if"), [0xa2, 0xc8, 1]);
        assert!(assemble("tieon_t 3").is_err());
    }

    #[test]
    fn variables_and_raw_commands() {
        assert_eq!(data("setvar VAR_0, 0"), [0xf0, 0x80, 0, 0, 0]);
        assert_eq!(data("cmp_ge TVAR_2, -1"), [0xf0, 0x91, 34, 0xff, 0xff]);
        assert_eq!(data("userproc 7"), [0xf0, 0xe0, 0, 7]);
        assert_eq!(data("cmd_0xf0_0x8c VAR_1, 2"), [0xf0, 0x8c, 1, 0, 2]);
        assert_eq!(data("cmd_0xf0_0xa0"), [0xf0, 0xa0]);
        assert_eq!(data("cmd_0xb7 9"), [0xb7, 9]);
        assert_eq!(data("cmd_0xe2 300"), [0xe2, 0x01, 0x2c]);
        assert_eq!(data("cmd_0x90"), [0x90]);
        assert_eq!(data("#bytes 1, 0x02, 255"), [1, 2, 255]);
    }

    #[test]
    fn labels_and_targets() {
        let a = assemble(
            "start:\n    call _sub ; comment\n    jump start\n_sub: ret\nend: opentrack 1, 0x10\n",
        )
        .unwrap();
        assert_eq!(
            a.data,
            [0x8a, 0, 0, 8, 0x89, 0, 0, 0, 0xfd, 0x88, 1, 0, 0, 0x10]
        );
        assert_eq!(a.labels, [("end".to_string(), 9), ("start".to_string(), 0)]);
        assert!(assemble("jump nowhere").is_err());
        assert!(assemble("a:\na:").is_err());
    }

    #[test]
    fn defines_and_expressions() {
        assert_eq!(
            data(
                "#define BASE 60\n#define OCT 12\nporta BASE + OCT\nvolume (1 << 6) | 3\nvolume 100 % 7 * 2"
            ),
            [0xc9, 72, 0xc1, 67, 0xc1, 4]
        );
        let err = assemble("prg 0\nvolume 300").unwrap_err();
        assert_eq!(err.line, 2);
        assert!(err.to_string().contains("outside"), "{err}");
        assert!(assemble("volume 1, 2").is_err());
        assert!(assemble("nonsense 1").is_err());
        assert!(assemble("volume 1 +").is_err());
        assert!(assemble("volume 4 / 0").is_err());
    }

    #[test]
    fn padding_follows_the_retail_layout() {
        let a = assemble("#version 0x01010000\nmain:\n    fin").unwrap();
        let bytes = a.to_sequence().to_bytes().unwrap();
        assert_eq!(bytes.len() % 0x20, 0);
        let back = Sequence::from_bytes(&bytes).unwrap();
        assert_eq!(back.header.version, 0x0101_0000);
        assert_eq!((back.data.len() + 0x48) % 0x20, 0);
        assert_eq!(back.label("main").unwrap().offset, 0);
    }

    #[test]
    fn deep_nesting_is_an_error() {
        let ok = format!(
            "main:\n    tempo {}1{}\n    fin",
            "(".repeat(60),
            ")".repeat(60)
        );
        assert!(assemble(&ok).is_ok());
        let deep = format!("main:\n    tempo {}1\n    fin", "-(".repeat(10_000));
        let e = assemble(&deep).unwrap_err();
        assert!(e.message.contains("nests deeper"), "{e}");
    }

    #[test]
    fn versions_the_reader_rejects_are_errors() {
        let e = assemble("#version 47\nmain:\n    fin").unwrap_err();
        assert_eq!(e.line, 1);
        assert!(e.message.contains("not 1.x.x"), "{e}");
        assert!(assemble("#version 0x02000000\nmain:\n    fin").is_err());
    }

    #[test]
    fn shift_jis_text() {
        let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode("; コイン音\ncoin:\n    fin\n");
        assert_eq!(assemble(&decode_text(&sjis)).unwrap().data, [0xff]);
        assert_eq!(decode_text("\u{feff}fin".as_bytes()), "fin");
    }
}
