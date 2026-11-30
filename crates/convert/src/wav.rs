//! WAV output of interleaved samples, as 16-bit PCM or 32-bit float.

use std::io::{self, Write};

/// Sample format of a WAV file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WavFormat {
    /// 16-bit PCM, rounded half to even.
    #[default]
    Pcm16,
    /// 16-bit PCM with triangular dither of ±1 step from a fixed seed, so output is repeatable.
    Pcm16Dither,
    /// 32-bit IEEE float.
    Float32,
}

/// Xorshift source of the dither, starting from the same seed for every file.
struct Dither(u32);

impl Dither {
    fn next(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x as f32 * (1.0 / 4_294_967_296.0)
    }
}

/// Converts one sample to 16 bits; a value too large for a 64-bit integer becomes the lowest sample, as C `lrintf` gives.
fn to_pcm16(x: f32) -> i16 {
    let r = x.round_ties_even();
    let v = if r.is_nan() || !(-9.2e18..9.2e18).contains(&r) {
        i64::MIN
    } else {
        r as i64
    };
    v.clamp(-32768, 32767) as i16
}

/// Writes `samples` (interleaved over `channels`) as a WAV file at `sample_rate` Hz.
pub fn write<W: Write>(
    w: &mut W,
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
    format: WavFormat,
) -> io::Result<()> {
    let (tag, bytes): (u16, u16) = match format {
        WavFormat::Float32 => (3, 4),
        _ => (1, 2),
    };
    let mut out = header(samples.len(), sample_rate, channels, tag, bytes);
    let mut dither = Dither(1);
    for &s in samples {
        match format {
            WavFormat::Float32 => out.extend_from_slice(&s.to_le_bytes()),
            WavFormat::Pcm16 => out.extend_from_slice(&to_pcm16(s * 32767.0).to_le_bytes()),
            WavFormat::Pcm16Dither => {
                let a = dither.next();
                let d = a - dither.next();
                out.extend_from_slice(&to_pcm16(s * 32767.0 + d).to_le_bytes());
            }
        }
    }
    w.write_all(&out)
}

/// The WAV file of 16-bit `samples` (interleaved over `channels`), written unchanged.
pub fn pcm16_to_bytes(samples: &[i16], sample_rate: u32, channels: u16) -> Vec<u8> {
    let mut out = header(samples.len(), sample_rate, channels, 1, 2);
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// The 44-byte header of a WAV file holding `count` samples of `bytes` bytes each.
fn header(count: usize, sample_rate: u32, channels: u16, tag: u16, bytes: u16) -> Vec<u8> {
    let data_len = (count as u32).wrapping_mul(u32::from(bytes));
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&36u32.wrapping_add(data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    let block = channels.wrapping_mul(bytes);
    out.extend_from_slice(&sample_rate.wrapping_mul(u32::from(block)).to_le_bytes());
    out.extend_from_slice(&block.to_le_bytes());
    out.extend_from_slice(&(bytes * 8).to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out
}

/// The WAV file of `samples` as bytes.
pub fn to_bytes(samples: &[f32], sample_rate: u32, channels: u16, format: WavFormat) -> Vec<u8> {
    let mut out = Vec::new();
    write(&mut out, samples, sample_rate, channels, format).expect("writing to a Vec cannot fail");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_is_half_to_even() {
        assert_eq!(to_pcm16(0.5), 0);
        assert_eq!(to_pcm16(1.5), 2);
        assert_eq!(to_pcm16(2.5), 2);
        assert_eq!(to_pcm16(-2.5), -2);
        assert_eq!(to_pcm16(40000.0), 32767);
        assert_eq!(to_pcm16(-40000.0), -32768);
        assert_eq!(to_pcm16(f32::NAN), -32768);
        assert_eq!(to_pcm16(f32::INFINITY), -32768);
    }

    #[test]
    fn pcm16_samples_are_written_unchanged() {
        let bytes = pcm16_to_bytes(&[-32768, 1, 32767], 32000, 1);
        assert_eq!(bytes.len(), 50);
        assert_eq!(&bytes[22..24], &1u16.to_le_bytes());
        assert_eq!(&bytes[44..], &[0x00, 0x80, 0x01, 0x00, 0xff, 0x7f]);
        assert_eq!(
            bytes[..44],
            to_bytes(&[0.0; 3], 32000, 1, WavFormat::Pcm16)[..44]
        );
    }

    #[test]
    fn float_header() {
        let bytes = to_bytes(&[0.25, -0.25], 44100, 2, WavFormat::Float32);
        assert_eq!(bytes.len(), 52);
        assert_eq!(&bytes[20..24], &[3, 0, 2, 0]);
        assert_eq!(&bytes[32..36], &[8, 0, 32, 0]);
        assert_eq!(&bytes[44..48], &0.25f32.to_le_bytes());
    }
}
