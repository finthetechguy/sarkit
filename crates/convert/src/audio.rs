//! WAV and AIFF input: PCM and float samples with their loop points, as 16-bit channels.

use std::fmt;

/// Decoded audio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Audio {
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// One buffer of 16-bit samples per channel.
    pub channels: Vec<Vec<i16>>,
    /// Loop start and end in samples, the end being the first sample after the loop.
    pub loop_points: Option<(u32, u32)>,
    /// MIDI key the sample plays at its own pitch, if the file says.
    pub root_key: Option<u8>,
    /// Bits per sample in the file.
    pub bits: u16,
}

impl Audio {
    /// Samples per channel.
    pub fn len(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }

    /// True if there are no samples.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Channel `ch` as floats in -1 to 1.
    pub fn to_f32(&self, ch: usize) -> Vec<f32> {
        self.channels[ch]
            .iter()
            .map(|&s| sarkit_codec::pcm::i16_to_f32(s))
            .collect()
    }
}

/// Why a file could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AudioError {
    /// Not a WAV or AIFF file.
    UnknownFormat,
    /// A required chunk is missing.
    MissingChunk(&'static str),
    /// The sample format is not supported.
    Unsupported(String),
    /// The file is cut short or a field is out of range.
    Malformed(&'static str),
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioError::UnknownFormat => write!(f, "not a WAV or AIFF file"),
            AudioError::MissingChunk(c) => write!(f, "no {c} chunk"),
            AudioError::Unsupported(what) => write!(f, "unsupported sample format: {what}"),
            AudioError::Malformed(what) => write!(f, "malformed file: {what}"),
        }
    }
}

impl std::error::Error for AudioError {}

/// Reads a WAV or AIFF file, chosen by its first bytes.
pub fn read(bytes: &[u8]) -> Result<Audio, AudioError> {
    match bytes.get(..4) {
        Some(b"RIFF") => read_wav(bytes),
        Some(b"FORM") => read_aiff(bytes),
        _ => Err(AudioError::UnknownFormat),
    }
}

/// The chunks after a 12-byte file header, as (id, body); a short last chunk is cut to what is there.
fn chunks(bytes: &[u8], big_endian: bool) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut b = bytes.get(12..).unwrap_or(&[]);
    while b.len() >= 8 {
        let id: [u8; 4] = b[..4].try_into().unwrap_or_default();
        let raw = [b[4], b[5], b[6], b[7]];
        let len = if big_endian {
            u32::from_be_bytes(raw)
        } else {
            u32::from_le_bytes(raw)
        } as usize;
        let end = 8usize.saturating_add(len).min(b.len());
        out.push((id, &b[8..end]));
        b = &b[end.saturating_add(len & 1).min(b.len())..];
    }
    out
}

fn find<'a>(chunks: &[([u8; 4], &'a [u8])], id: &[u8; 4]) -> Option<&'a [u8]> {
    chunks.iter().find(|(i, _)| i == id).map(|(_, b)| *b)
}

fn le16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// How the bytes of one sample are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sample {
    /// Integer of this many bytes; 8-bit WAV samples are unsigned.
    Int {
        bytes: usize,
        big_endian: bool,
        unsigned: bool,
    },
    /// IEEE float of 4 or 8 bytes.
    Float { bytes: usize, big_endian: bool },
}

impl Sample {
    fn size(self) -> usize {
        match self {
            Sample::Int { bytes, .. } | Sample::Float { bytes, .. } => bytes,
        }
    }

    /// One sample as 16 bits; wider integers round half away from zero.
    fn to_i16(self, b: &[u8]) -> i16 {
        match self {
            Sample::Int {
                bytes,
                big_endian,
                unsigned,
            } => {
                let mut v: i64 = 0;
                for i in 0..bytes {
                    let byte = if big_endian { b[i] } else { b[bytes - 1 - i] };
                    v = (v << 8) | i64::from(byte);
                }
                if unsigned {
                    v -= 1 << (bytes * 8 - 1);
                } else if v >= 1 << (bytes * 8 - 1) {
                    v -= 1 << (bytes * 8);
                }
                let shift = bytes as i64 * 8 - 16;
                let v = if shift > 0 {
                    let half = 1i64 << (shift - 1);
                    if v >= 0 {
                        (v + half) >> shift
                    } else {
                        -((-v + half) >> shift)
                    }
                } else {
                    v << -shift
                };
                v.clamp(-32768, 32767) as i16
            }
            Sample::Float { bytes, big_endian } => {
                let x = match (bytes, big_endian) {
                    (4, false) => f64::from(f32::from_le_bytes(b[..4].try_into().unwrap())),
                    (4, true) => f64::from(f32::from_be_bytes(b[..4].try_into().unwrap())),
                    (_, false) => f64::from_le_bytes(b[..8].try_into().unwrap()),
                    (_, true) => f64::from_be_bytes(b[..8].try_into().unwrap()),
                };
                sarkit_codec::pcm::f32_to_i16(x as f32)
            }
        }
    }
}

/// Splits interleaved frames into 16-bit channels.
fn samples(data: &[u8], channels: usize, format: Sample, frames: usize) -> Vec<Vec<i16>> {
    let frame = channels * format.size();
    let frames = frames.min(data.len() / frame.max(1));
    let mut out = vec![Vec::with_capacity(frames); channels];
    for f in data.chunks_exact(frame).take(frames) {
        for (ch, s) in out.iter_mut().zip(f.chunks_exact(format.size())) {
            ch.push(format.to_i16(s));
        }
    }
    out
}

/// The channel count of a WAV or AIFF file, from its header alone; `bytes` may be just the start of the file.
pub fn channel_count(bytes: &[u8]) -> Result<u16, AudioError> {
    let (big_endian, id, at): (bool, &[u8; 4], usize) = match (bytes.get(..4), bytes.get(8..12)) {
        (Some(b"RIFF"), Some(b"WAVE")) => (false, b"fmt ", 2),
        (Some(b"FORM"), Some(b"AIFF" | b"AIFC")) => (true, b"COMM", 0),
        _ => return Err(AudioError::UnknownFormat),
    };
    let chunks = chunks(bytes, big_endian);
    let header = find(&chunks, id).ok_or(AudioError::MissingChunk(match big_endian {
        true => "COMM",
        false => "fmt",
    }))?;
    let count = match big_endian {
        true => be16(header, at),
        false => le16(header, at),
    };
    match count {
        Some(0) => Err(AudioError::Malformed("no channels")),
        Some(n) => Ok(n),
        None => Err(AudioError::Malformed("header chunk too short")),
    }
}

/// Reads a WAV file: PCM of 8 to 32 bits or float, with the first `smpl` loop.
pub fn read_wav(bytes: &[u8]) -> Result<Audio, AudioError> {
    if bytes.get(8..12) != Some(b"WAVE") {
        return Err(AudioError::UnknownFormat);
    }
    let chunks = chunks(bytes, false);
    let fmt = find(&chunks, b"fmt ").ok_or(AudioError::MissingChunk("fmt"))?;
    let data = find(&chunks, b"data").ok_or(AudioError::MissingChunk("data"))?;
    let short = AudioError::Malformed("fmt chunk too short");
    let mut tag = le16(fmt, 0).ok_or(short.clone())?;
    let channels = usize::from(le16(fmt, 2).ok_or(short.clone())?);
    let sample_rate = le32(fmt, 4).ok_or(short.clone())?;
    let bits = le16(fmt, 14).ok_or(short)?;
    if tag == 0xFFFE {
        tag = le16(fmt, 24).ok_or(AudioError::Malformed("extensible fmt too short"))?;
    }
    if channels == 0 {
        return Err(AudioError::Malformed("no channels"));
    }
    let bytes_per = usize::from(bits).div_ceil(8);
    let format = match (tag, bits) {
        (1, 8) => Sample::Int {
            bytes: 1,
            big_endian: false,
            unsigned: true,
        },
        (1, 16 | 24 | 32) => Sample::Int {
            bytes: bytes_per,
            big_endian: false,
            unsigned: false,
        },
        (3, 32 | 64) => Sample::Float {
            bytes: bytes_per,
            big_endian: false,
        },
        _ => {
            return Err(AudioError::Unsupported(format!(
                "WAV format tag {tag} with {bits} bits"
            )));
        }
    };
    let frames = data.len() / (channels * format.size());
    let channels = samples(data, channels, format, frames);

    let (mut loop_points, mut root_key) = (None, None);
    if let Some(smpl) = find(&chunks, b"smpl") {
        let note = le32(smpl, 12).unwrap_or(60);
        root_key = u8::try_from(note).ok().filter(|&k| k < 128);
        if le32(smpl, 28).unwrap_or(0) > 0 {
            let start = le32(smpl, 36 + 8).ok_or(AudioError::Malformed("smpl loop"))?;
            let end = le32(smpl, 36 + 12).ok_or(AudioError::Malformed("smpl loop"))?;
            // The end in `smpl` is the last sample of the loop.
            loop_points = Some((start, end.saturating_add(1)));
        }
    }
    finish(Audio {
        sample_rate,
        channels,
        loop_points,
        root_key,
        bits,
    })
}

/// Converts an 80-bit extended float to the nearest whole number.
fn extended_to_u32(b: &[u8]) -> Option<u32> {
    let exp = i32::from(be16(b, 0)? & 0x7FFF);
    let mantissa = u64::from_be_bytes(b.get(2..10)?.try_into().ok()?);
    if exp == 0 || mantissa == 0 {
        return Some(0);
    }
    let shift = 16383 + 63 - exp;
    if !(0..64).contains(&shift) {
        return None;
    }
    let whole = mantissa >> shift;
    let round = if shift > 0 {
        (mantissa >> (shift - 1)) & 1
    } else {
        0
    };
    u32::try_from(whole + round).ok()
}

/// Reads an AIFF or AIFF-C file: big- or little-endian PCM or float, with the INST sustain loop.
pub fn read_aiff(bytes: &[u8]) -> Result<Audio, AudioError> {
    let aifc = match bytes.get(8..12) {
        Some(b"AIFF") => false,
        Some(b"AIFC") => true,
        _ => return Err(AudioError::UnknownFormat),
    };
    let chunks = chunks(bytes, true);
    let comm = find(&chunks, b"COMM").ok_or(AudioError::MissingChunk("COMM"))?;
    let ssnd = find(&chunks, b"SSND").ok_or(AudioError::MissingChunk("SSND"))?;
    let short = AudioError::Malformed("COMM chunk too short");
    let channels = usize::from(be16(comm, 0).ok_or(short.clone())?);
    let frames = be32(comm, 2).ok_or(short.clone())? as usize;
    let bits = be16(comm, 6).ok_or(short.clone())?;
    let sample_rate = extended_to_u32(comm.get(8..18).ok_or(short)?)
        .ok_or(AudioError::Malformed("sample rate out of range"))?;
    if channels == 0 {
        return Err(AudioError::Malformed("no channels"));
    }
    let compression = if aifc {
        comm.get(18..22)
            .ok_or(AudioError::Malformed("AIFF-C COMM too short"))?
    } else {
        b"NONE"
    };
    let bytes_per = usize::from(bits).div_ceil(8);
    let format = match (compression, bits) {
        (b"NONE" | b"twos", 8 | 16 | 24 | 32) => Sample::Int {
            bytes: bytes_per,
            big_endian: true,
            unsigned: false,
        },
        (b"sowt", 16 | 24 | 32) => Sample::Int {
            bytes: bytes_per,
            big_endian: false,
            unsigned: false,
        },
        (b"fl32" | b"FL32", _) => Sample::Float {
            bytes: 4,
            big_endian: true,
        },
        (b"fl64" | b"FL64", _) => Sample::Float {
            bytes: 8,
            big_endian: true,
        },
        _ => {
            return Err(AudioError::Unsupported(format!(
                "AIFF compression {} with {bits} bits",
                String::from_utf8_lossy(compression)
            )));
        }
    };
    let offset = be32(ssnd, 0).ok_or(AudioError::Malformed("SSND chunk too short"))? as usize;
    let data = ssnd
        .get(8usize.saturating_add(offset)..)
        .ok_or(AudioError::Malformed("SSND offset"))?;
    let channels = samples(data, channels, format, frames);

    let markers = find(&chunks, b"MARK").map(read_markers).unwrap_or_default();
    let (mut loop_points, mut root_key) = (None, None);
    if let Some(inst) = find(&chunks, b"INST") {
        root_key = inst.first().copied().filter(|&k| k < 128);
        let mode = be16(inst, 8).unwrap_or(0);
        let begin = be16(inst, 10).unwrap_or(0);
        let end = be16(inst, 12).unwrap_or(0);
        let pos = |id: u16| markers.iter().find(|m| m.0 == id).map(|m| m.1);
        if mode != 0 {
            if let (Some(start), Some(end)) = (pos(begin), pos(end)) {
                loop_points = Some((start, end));
            }
        }
    }
    finish(Audio {
        sample_rate,
        channels,
        loop_points,
        root_key,
        bits,
    })
}

/// Marker ids and positions from a MARK chunk.
fn read_markers(b: &[u8]) -> Vec<(u16, u32)> {
    let count = be16(b, 0).unwrap_or(0);
    let mut at = 2;
    let mut out = Vec::new();
    for _ in 0..count {
        let (Some(id), Some(pos), Some(&len)) = (be16(b, at), be32(b, at + 2), b.get(at + 6))
        else {
            break;
        };
        out.push((id, pos));
        // The name is a Pascal string padded to an even length, count byte included.
        at += 6 + (1 + usize::from(len)).next_multiple_of(2);
    }
    out
}

/// Drops a loop that does not fit the samples.
fn finish(mut audio: Audio) -> Result<Audio, AudioError> {
    let len = audio.len() as u32;
    if let Some((start, end)) = audio.loop_points {
        if start >= end || end > len {
            audio.loop_points = None;
        }
    }
    Ok(audio)
}

/// Zero crossings of the resampling filter on each side.
const TAPS: f64 = 16.0;
/// Filter table entries per input sample.
const TABLE_STEPS: usize = 512;

/// Converts one channel from `from` Hz to `to` Hz with a windowed-sinc filter.
pub fn resample(samples: &[i16], from: u32, to: u32) -> Vec<i16> {
    if from == to || from == 0 || to == 0 {
        return samples.to_vec();
    }
    let cutoff = (f64::from(to) / f64::from(from)).min(1.0);
    let width = TAPS / cutoff;
    let table: Vec<f64> = (0..=(width * TABLE_STEPS as f64).ceil() as usize + 1)
        .map(|i| {
            let x = i as f64 / TABLE_STEPS as f64;
            if x >= width {
                return 0.0;
            }
            let sinc = if x == 0.0 {
                1.0
            } else {
                let a = core::f64::consts::PI * cutoff * x;
                a.sin() / a
            };
            // Blackman window over the filter width.
            let w = core::f64::consts::PI * (x / width + 1.0);
            let window = 0.42 - 0.5 * w.cos() + 0.08 * (2.0 * w).cos();
            cutoff * sinc * window
        })
        .collect();
    let kernel = |x: f64| {
        let pos = x.abs() * TABLE_STEPS as f64;
        let i = pos as usize;
        let f = pos - i as f64;
        match (table.get(i), table.get(i + 1)) {
            (Some(a), Some(b)) => a + (b - a) * f,
            _ => 0.0,
        }
    };
    let out_len = scale(samples.len() as u64, from, to) as usize;
    let span = width.ceil() as i64;
    (0..out_len as u64)
        .map(|n| {
            let pos = n * u64::from(from);
            let base = (pos / u64::from(to)) as i64;
            let frac = (pos % u64::from(to)) as f64 / f64::from(to);
            let mut sum = 0.0;
            for i in (base - span + 1)..=(base + span) {
                let Some(&s) = usize::try_from(i).ok().and_then(|i| samples.get(i)) else {
                    continue;
                };
                sum += f64::from(s) * kernel((i - base) as f64 - frac);
            }
            sum.round().clamp(-32768.0, 32767.0) as i16
        })
        .collect()
}

/// A sample position or count at `from` Hz moved to `to` Hz, rounded to the nearest sample.
pub fn scale(pos: u64, from: u32, to: u32) -> u64 {
    if from == 0 {
        return pos;
    }
    (pos * u64::from(to) * 2 + u64::from(from)) / (u64::from(from) * 2)
}

impl Audio {
    /// The audio converted to `rate` Hz, with the loop moved to match.
    pub fn resampled(&self, rate: u32) -> Audio {
        let from = self.sample_rate;
        let at = |p: u32| u32::try_from(scale(u64::from(p), from, rate)).unwrap_or(u32::MAX);
        Audio {
            sample_rate: rate,
            channels: self
                .channels
                .iter()
                .map(|c| resample(c, from, rate))
                .collect(),
            loop_points: self.loop_points.map(|(s, e)| (at(s), at(e))),
            root_key: self.root_key,
            bits: self.bits,
        }
    }
}

/// The WAV file of 16-bit channels with an optional loop in a `smpl` chunk.
pub fn wav_bytes(
    channels: &[Vec<i16>],
    sample_rate: u32,
    loop_points: Option<(u32, u32)>,
) -> Vec<u8> {
    let interleaved = sarkit_codec::pcm::interleave(channels);
    let mut out = crate::wav::pcm16_to_bytes(&interleaved, sample_rate, channels.len() as u16);
    if let Some((start, end)) = loop_points {
        let mut smpl = Vec::with_capacity(68);
        let period = 1_000_000_000u32.checked_div(sample_rate).unwrap_or(0);
        for v in [0, 0, period, 60, 0, 0, 0, 1, 0] {
            smpl.extend_from_slice(&u32::to_le_bytes(v));
        }
        for v in [0, 0, start, end.saturating_sub(1), 0, 0] {
            smpl.extend_from_slice(&u32::to_le_bytes(v));
        }
        out.extend_from_slice(b"smpl");
        out.extend_from_slice(&(smpl.len() as u32).to_le_bytes());
        out.extend_from_slice(&smpl);
        let riff = (out.len() - 8) as u32;
        out[4..8].copy_from_slice(&riff.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_with_loop_round_trips() {
        let a: Vec<i16> = (0..100).map(|i| i * 300 - 15000).collect();
        let b: Vec<i16> = a.iter().map(|s| -s).collect();
        let bytes = wav_bytes(&[a.clone(), b.clone()], 32000, Some((10, 90)));
        let audio = read(&bytes).unwrap();
        assert_eq!(audio.channels, vec![a.clone(), b]);
        assert_eq!(audio.sample_rate, 32000);
        assert_eq!(audio.loop_points, Some((10, 90)));
        assert_eq!(audio.root_key, Some(60));
        assert_eq!(audio.bits, 16);
        let plain = read(&wav_bytes(&[a], 22050, None)).unwrap();
        assert_eq!(plain.loop_points, None);
    }

    /// A WAV file with one channel of the given format and raw sample bytes.
    fn wav(tag: u16, bits: u16, data: &[u8]) -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&8000u32.to_le_bytes());
        out.extend_from_slice(&(8000 * u32::from(bits / 8)).to_le_bytes());
        out.extend_from_slice(&(bits / 8).to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn wav_sample_formats() {
        let u8s = read(&wav(1, 8, &[0x80, 0xFF, 0x00])).unwrap();
        assert_eq!(u8s.channels[0], [0, 127 << 8, -32768]);
        let s24 = read(&wav(
            1,
            24,
            &[0x00, 0x02, 0x00, 0xFF, 0xFF, 0x7F, 0x80, 0xFF, 0xFF],
        ))
        .unwrap();
        assert_eq!(s24.channels[0], [2, 32767, -1]);
        let s32 = read(&wav(1, 32, &[0, 0, 0, 0x80, 0, 0x80, 0, 0])).unwrap();
        assert_eq!(s32.channels[0], [-32768, 1]);
        let mut f = Vec::new();
        for x in [0.5f32, -1.0, 2.0] {
            f.extend_from_slice(&x.to_le_bytes());
        }
        assert_eq!(
            read(&wav(3, 32, &f)).unwrap().channels[0],
            [16384, -32768, 32767]
        );
        assert!(matches!(
            read(&wav(2, 4, &[0])),
            Err(AudioError::Unsupported(_))
        ));
    }

    /// An AIFF file with 16-bit mono samples and an optional sustain loop.
    fn aiff(samples: &[i16], looped: Option<(u32, u32)>) -> Vec<u8> {
        let mut body = b"AIFF".to_vec();
        let chunk = |out: &mut Vec<u8>, id: &[u8; 4], data: &[u8]| {
            out.extend_from_slice(id);
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(data);
            if data.len() % 2 == 1 {
                out.push(0);
            }
        };
        let mut comm = vec![0, 1];
        comm.extend_from_slice(&(samples.len() as u32).to_be_bytes());
        comm.extend_from_slice(&16u16.to_be_bytes());
        // 32000 Hz as an 80-bit extended float.
        comm.extend_from_slice(&[0x40, 0x0D, 0xFA, 0, 0, 0, 0, 0, 0, 0]);
        chunk(&mut body, b"COMM", &comm);
        let mut ssnd = vec![0; 8];
        for s in samples {
            ssnd.extend_from_slice(&s.to_be_bytes());
        }
        chunk(&mut body, b"SSND", &ssnd);
        if let Some((start, end)) = looped {
            let mut mark = vec![0, 2];
            for (id, pos, name) in [(1u16, start, &b"beg"[..]), (2, end, b"end loop")] {
                mark.extend_from_slice(&id.to_be_bytes());
                mark.extend_from_slice(&pos.to_be_bytes());
                mark.push(name.len() as u8);
                mark.extend_from_slice(name);
                if name.len() % 2 == 0 {
                    mark.push(0);
                }
            }
            chunk(&mut body, b"MARK", &mark);
            let inst = [
                62, 0, 0, 127, 0, 127, 0, 0, 0, 1, 0, 1, 0, 2, 0, 0, 0, 0, 0, 0,
            ];
            chunk(&mut body, b"INST", &inst);
        }
        let mut out = b"FORM".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn aiff_with_sustain_loop() {
        let s: Vec<i16> = (0..50).map(|i| i * 100 - 2500).collect();
        let audio = read(&aiff(&s, Some((7, 44)))).unwrap();
        assert_eq!(audio.channels[0], s);
        assert_eq!(audio.sample_rate, 32000);
        assert_eq!(audio.loop_points, Some((7, 44)));
        assert_eq!(audio.root_key, Some(62));
        let plain = read(&aiff(&s, None)).unwrap();
        assert_eq!((plain.loop_points, plain.root_key), (None, None));
        // A loop past the end is dropped.
        assert_eq!(read(&aiff(&s, Some((7, 51)))).unwrap().loop_points, None);
    }

    #[test]
    fn extended_rates() {
        let rate = |b: [u8; 10]| extended_to_u32(&b).unwrap();
        assert_eq!(rate([0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]), 44100);
        assert_eq!(rate([0x40, 0x0D, 0xFA, 0, 0, 0, 0, 0, 0, 0]), 32000);
        assert_eq!(rate([0x40, 0x0B, 0xFA, 0, 0, 0, 0, 0, 0, 0]), 8000);
        assert_eq!(rate([0; 10]), 0);
    }

    #[test]
    fn bad_input_fails_cleanly() {
        assert_eq!(read(b"OggS"), Err(AudioError::UnknownFormat));
        let good = aiff(&[1, 2, 3], Some((0, 2)));
        for len in 0..good.len() {
            let _ = read(&good[..len]);
        }
        let good = wav_bytes(&[vec![1, 2, 3]], 8000, Some((0, 2)));
        for len in 0..good.len() {
            let _ = read(&good[..len]);
        }
    }
    #[test]
    fn resampling_keeps_a_tone() {
        let tone = |rate: u32, n: usize| -> Vec<i16> {
            (0..n)
                .map(|i| {
                    let t = i as f64 / f64::from(rate);
                    ((2.0 * core::f64::consts::PI * 1000.0 * t).sin() * 16000.0).round() as i16
                })
                .collect()
        };
        for (from, to) in [(48000, 32000), (22050, 32000), (44100, 32728)] {
            let src = tone(from, from as usize / 4);
            let out = resample(&src, from, to);
            let want = tone(to, out.len());
            assert_eq!(out.len() as u64, scale(src.len() as u64, from, to));
            // Away from the edges the result is within a few steps of the ideal tone.
            let worst = out[100..out.len() - 100]
                .iter()
                .zip(&want[100..])
                .map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs())
                .max()
                .unwrap();
            assert!(worst <= 40, "{from} to {to}: {worst}");
        }
        assert_eq!(resample(&[1, 2, 3], 8000, 8000), [1, 2, 3]);
        let audio = Audio {
            sample_rate: 48000,
            channels: vec![vec![0; 4800]],
            loop_points: Some((300, 4800)),
            root_key: None,
            bits: 16,
        };
        let moved = audio.resampled(32000);
        assert_eq!((moved.len(), moved.loop_points), (3200, Some((200, 3200))));
    }
}
