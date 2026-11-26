//! Signed 8-bit and 16-bit PCM.

use alloc::vec::Vec;

use crate::{ByteOrder, Result, check_len};

/// Decodes `count` signed 8-bit samples, scaled to 16 bits.
pub fn decode_pcm8(data: &[u8], count: usize) -> Result<Vec<i16>> {
    check_len(data, count)?;
    Ok(data[..count]
        .iter()
        .map(|&b| i16::from(b as i8) << 8)
        .collect())
}

/// Decodes `count` signed 16-bit samples.
pub fn decode_pcm16(data: &[u8], order: ByteOrder, count: usize) -> Result<Vec<i16>> {
    let needed = count.saturating_mul(2);
    check_len(data, needed)?;
    Ok(data[..needed]
        .chunks_exact(2)
        .map(|b| match order {
            ByteOrder::Little => i16::from_le_bytes([b[0], b[1]]),
            ByteOrder::Big => i16::from_be_bytes([b[0], b[1]]),
        })
        .collect())
}

/// Rounds a 16-bit sample to 8 bits, half away from zero, saturating at 127.
pub fn to_pcm8(sample: i16) -> i8 {
    let s = i32::from(sample);
    let r = if s >= 0 {
        (s + 128) >> 8
    } else {
        -((-s + 128) >> 8)
    };
    r.clamp(-128, 127) as i8
}

/// Encodes 16-bit samples as signed 8-bit PCM, rounding each one.
pub fn encode_pcm8(samples: &[i16]) -> Vec<u8> {
    samples.iter().map(|&s| to_pcm8(s) as u8).collect()
}

/// Encodes 16-bit samples as signed 16-bit PCM.
pub fn encode_pcm16(samples: &[i16], order: ByteOrder) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        out.extend_from_slice(&match order {
            ByteOrder::Little => s.to_le_bytes(),
            ByteOrder::Big => s.to_be_bytes(),
        });
    }
    out
}

/// Converts a float sample in -1 to 1 to 16 bits, rounding half away from zero and clamping.
pub fn f32_to_i16(sample: f32) -> i16 {
    let x = sample * 32768.0;
    if x.is_nan() {
        return 0;
    }
    let r = if x >= 0.0 { x + 0.5 } else { x - 0.5 };
    // A float to int cast truncates and saturates.
    r.clamp(-32768.0, 32767.0) as i16
}

/// Converts a 16-bit sample to a float in -1 to 1.
pub fn i16_to_f32(sample: i16) -> f32 {
    f32::from(sample) / 32768.0
}

/// Splits interleaved frames into one buffer per channel; a short last frame is dropped.
pub fn deinterleave<T: Copy>(interleaved: &[T], channels: usize) -> Vec<Vec<T>> {
    if channels == 0 {
        return Vec::new();
    }
    let frames = interleaved.len() / channels;
    let mut out: Vec<Vec<T>> = (0..channels).map(|_| Vec::with_capacity(frames)).collect();
    for frame in interleaved.chunks_exact(channels) {
        for (ch, s) in out.iter_mut().zip(frame) {
            ch.push(*s);
        }
    }
    out
}

/// Joins per-channel buffers into interleaved frames, stopping at the shortest channel.
pub fn interleave<T: Copy>(channels: &[Vec<T>]) -> Vec<T> {
    let frames = channels.iter().map(Vec::len).min().unwrap_or(0);
    let mut out = Vec::with_capacity(frames * channels.len());
    for i in 0..frames {
        for ch in channels {
            out.push(ch[i]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use alloc::vec;

    #[test]
    fn pcm8_scales_to_16_bits() {
        let out = decode_pcm8(&[0x00, 0x01, 0x7F, 0x80, 0xFF], 5).unwrap();
        assert_eq!(out, vec![0, 256, 32512, -32768, -256]);
    }

    #[test]
    fn pcm16_both_orders() {
        let data = [0x34, 0x12, 0x00, 0x80];
        assert_eq!(
            decode_pcm16(&data, ByteOrder::Little, 2).unwrap(),
            vec![0x1234, -32768]
        );
        assert_eq!(
            decode_pcm16(&data, ByteOrder::Big, 2).unwrap(),
            vec![0x3412, 0x0080]
        );
    }

    #[test]
    fn short_input_fails() {
        assert_eq!(
            decode_pcm16(&[0; 3], ByteOrder::Little, 2),
            Err(Error::Truncated { needed: 4, have: 3 })
        );
        assert!(decode_pcm8(&[0; 3], 4).is_err());
    }

    #[test]
    fn pcm8_rounds_half_away_from_zero() {
        assert_eq!(to_pcm8(0), 0);
        assert_eq!(to_pcm8(127), 0);
        assert_eq!(to_pcm8(128), 1);
        assert_eq!(to_pcm8(-128), -1);
        assert_eq!(to_pcm8(-127), 0);
        assert_eq!(to_pcm8(32767), 127);
        assert_eq!(to_pcm8(-32768), -128);
        let samples = [-32768, -256, 0, 256, 32512];
        assert_eq!(
            decode_pcm8(&encode_pcm8(&samples), 5).unwrap(),
            samples.to_vec()
        );
    }

    #[test]
    fn pcm16_round_trips() {
        let samples = [0x1234, -2, i16::MIN, i16::MAX];
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let bytes = encode_pcm16(&samples, order);
            assert_eq!(decode_pcm16(&bytes, order, 4).unwrap(), samples.to_vec());
        }
    }

    #[test]
    fn float_conversion() {
        assert_eq!(f32_to_i16(0.0), 0);
        assert_eq!(f32_to_i16(1.0), 32767);
        assert_eq!(f32_to_i16(-1.0), -32768);
        assert_eq!(f32_to_i16(2.0), 32767);
        assert_eq!(f32_to_i16(f32::NAN), 0);
        for s in [-32768, -5, 0, 7, 32767] {
            assert_eq!(f32_to_i16(i16_to_f32(s)), s);
        }
    }

    #[test]
    fn channel_layout() {
        let split = deinterleave(&[1, 2, 3, 4, 5, 6, 7], 2);
        assert_eq!(split, vec![vec![1, 3, 5], vec![2, 4, 6]]);
        assert_eq!(interleave(&split), vec![1, 2, 3, 4, 5, 6]);
        assert!(deinterleave::<i16>(&[1], 0).is_empty());
    }
}
