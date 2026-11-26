//! DSP-ADPCM: 8-byte frames of 14 four-bit samples, each frame led by a predictor and scale byte.

use alloc::vec::Vec;

use crate::{Result, check_len};

mod encode;

pub use encode::{DspEncoder, DspEncoding, DspFrameState, design_coefficients, encode};

/// Samples in one frame.
pub const FRAME_SAMPLES: usize = 14;
/// Bytes in one frame.
pub const FRAME_BYTES: usize = 8;

/// The last two decoded samples, which seed the predictor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct DspHistory {
    /// Previous sample.
    pub history1: i16,
    /// Sample before the previous one.
    pub history2: i16,
}

/// A DSP-ADPCM channel decoder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DspDecoder {
    coefficients: [i16; 16],
    history: DspHistory,
}

impl DspDecoder {
    /// A decoder with the channel's eight coefficient pairs and starting history.
    pub fn new(coefficients: [i16; 16], history: DspHistory) -> Self {
        Self {
            coefficients,
            history,
        }
    }

    /// The current history.
    pub fn history(&self) -> DspHistory {
        self.history
    }

    /// Replaces the history, for example with the loop context when jumping to the loop start.
    pub fn set_history(&mut self, history: DspHistory) {
        self.history = history;
    }

    /// Decodes `out.len()` samples from sample `start` of `data`, given the history of the sample before `start`.
    pub fn decode_into(&mut self, data: &[u8], start: usize, out: &mut [i16]) -> Result<()> {
        if out.is_empty() {
            return Ok(());
        }
        let end = start.saturating_add(out.len());
        check_len(data, frame_bytes(end))?;

        let mut h1 = i32::from(self.history.history1);
        let mut h2 = i32::from(self.history.history2);
        for (pos, sample) in (start..).zip(out.iter_mut()) {
            let frame = pos / FRAME_SAMPLES;
            let index = pos % FRAME_SAMPLES;
            let base = frame * FRAME_BYTES;
            let header = data[base];
            let shift = header & 0xF;
            let pair = usize::from(header >> 4) * 2;
            let c1 = i32::from(self.coefficients[pair & 15]);
            let c2 = i32::from(self.coefficients[(pair + 1) & 15]);

            let byte = data[base + 1 + index / 2];
            let nibble = if index & 1 == 0 {
                byte >> 4
            } else {
                byte & 0xF
            };
            let nibble = i32::from(((nibble << 4) as i8) >> 4);

            let value = (nibble << shift << 11)
                .wrapping_add(1024)
                .wrapping_add(c1 * h1)
                .wrapping_add(c2 * h2);
            let decoded = (value >> 11).clamp(-32768, 32767);
            h2 = h1;
            h1 = decoded;
            *sample = decoded as i16;
        }
        self.history = DspHistory {
            history1: h1 as i16,
            history2: h2 as i16,
        };
        Ok(())
    }

    /// Decodes the first `count` samples of `data`.
    pub fn decode(&mut self, data: &[u8], count: usize) -> Result<Vec<i16>> {
        check_len(data, frame_bytes(count))?;
        let mut out = alloc::vec![0; count];
        self.decode_into(data, 0, &mut out)?;
        Ok(out)
    }
}

/// Bytes that hold the first `samples` samples.
pub fn frame_bytes(samples: usize) -> usize {
    samples.div_ceil(FRAME_SAMPLES) * FRAME_BYTES
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use alloc::vec;

    /// Builds one frame from a header byte and 14 nibble values.
    fn frame(header: u8, nibbles: [i8; 14]) -> [u8; 8] {
        let mut out = [header, 0, 0, 0, 0, 0, 0, 0];
        for (i, n) in nibbles.iter().enumerate() {
            let n = (*n as u8) & 0xF;
            out[1 + i / 2] |= if i % 2 == 0 { n << 4 } else { n };
        }
        out
    }

    fn coefs(c1: i16, c2: i16) -> [i16; 16] {
        let mut c = [0; 16];
        c[0] = c1;
        c[1] = c2;
        c
    }

    #[test]
    fn plain_nibbles_without_prediction() {
        let data = frame(0x00, [1, -1, 7, -8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let out = DspDecoder::new([0; 16], DspHistory::default())
            .decode(&data, 4)
            .unwrap();
        assert_eq!(out, vec![1, -1, 7, -8]);
    }

    #[test]
    fn scale_shifts_the_nibble() {
        let data = frame(0x04, [1, -2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let out = DspDecoder::new([0; 16], DspHistory::default())
            .decode(&data, 2)
            .unwrap();
        assert_eq!(out, vec![16, -32]);
    }

    #[test]
    fn prediction_carries_across_frames() {
        let mut data = frame(0x00, [1; 14]).to_vec();
        data.extend(frame(0x00, [2; 14]));
        let mut dec = DspDecoder::new(coefs(2048, 0), DspHistory::default());
        let out = dec.decode(&data, 28).unwrap();
        let expected: Vec<i16> = (1..=14).chain((1..=14).map(|i| 14 + 2 * i)).collect();
        assert_eq!(out, expected);
        assert_eq!(
            dec.history(),
            DspHistory {
                history1: 42,
                history2: 40
            }
        );
    }

    #[test]
    fn second_coefficient_uses_older_sample() {
        let data = frame(0x00, [0; 14]);
        let history = DspHistory {
            history1: 0,
            history2: 100,
        };
        let out = DspDecoder::new(coefs(0, 2048), history)
            .decode(&data, 3)
            .unwrap();
        assert_eq!(out, vec![100, 0, 100]);
    }

    #[test]
    fn output_clamps() {
        let data = frame(0x0F, [7, -8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let out = DspDecoder::new([0; 16], DspHistory::default())
            .decode(&data, 2)
            .unwrap();
        assert_eq!(out, vec![32767, -32768]);
    }

    #[test]
    fn high_predictor_index_wraps() {
        let data = frame(0x90, [0; 14]);
        let history = DspHistory {
            history1: 50,
            history2: 0,
        };
        let mut c = [0; 16];
        c[2] = 2048;
        let out = DspDecoder::new(c, history).decode(&data, 1).unwrap();
        assert_eq!(out, vec![50]);
    }

    #[test]
    fn mid_frame_start_matches_full_decode() {
        let mut data = Vec::new();
        for h in 0..3u8 {
            data.extend(frame(h, [3, -2, 1, 0, -1, 2, -3, 4, -4, 5, -5, 6, -6, 7]));
        }
        let c = coefs(1800, -700);
        let full = DspDecoder::new(c, DspHistory::default())
            .decode(&data, 42)
            .unwrap();
        for start in [1, 13, 14, 20] {
            let history = DspHistory {
                history1: full[start - 1],
                history2: if start >= 2 { full[start - 2] } else { 0 },
            };
            let mut part = vec![0; 42 - start];
            DspDecoder::new(c, history)
                .decode_into(&data, start, &mut part)
                .unwrap();
            assert_eq!(part, full[start..], "start {start}");
        }
    }

    #[test]
    fn partial_last_frame_and_truncation() {
        let data = frame(0x00, [1; 14]);
        let mut dec = DspDecoder::new([0; 16], DspHistory::default());
        assert_eq!(dec.decode(&data, 5).unwrap().len(), 5);
        assert_eq!(
            dec.decode(&data, 15),
            Err(Error::Truncated {
                needed: 16,
                have: 8
            })
        );
    }
}
