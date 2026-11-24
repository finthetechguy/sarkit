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
}
