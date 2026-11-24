//! IMA-ADPCM: four-bit samples, low nibble first, with a predictor and step index carried between them.

use alloc::vec::Vec;

use crate::{Result, check_len};

const STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

const INDEX_STEPS: [i8; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];

/// Highest step index.
pub const MAX_STEP_INDEX: u8 = 88;

/// Decoder state between two samples.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ImaState {
    /// Last decoded sample.
    pub predictor: i16,
    /// Index into the step table.
    pub step_index: u8,
}

/// An IMA-ADPCM channel decoder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImaDecoder {
    state: ImaState,
}

impl ImaDecoder {
    /// A decoder with the given starting state; a step index above 88 is clamped.
    pub fn new(state: ImaState) -> Self {
        let mut dec = Self { state };
        dec.set_state(state);
        dec
    }

    /// The current state.
    pub fn state(&self) -> ImaState {
        self.state
    }

    /// Replaces the state, for example with the loop context when jumping to the loop start.
    pub fn set_state(&mut self, state: ImaState) {
        self.state = ImaState {
            predictor: state.predictor,
            step_index: state.step_index.min(MAX_STEP_INDEX),
        };
    }

    /// Decodes `out.len()` samples starting at sample `start` of `data`.
    ///
    /// The state must belong to the sample just before `start`.
    pub fn decode_into(&mut self, data: &[u8], start: usize, out: &mut [i16]) -> Result<()> {
        if out.is_empty() {
            return Ok(());
        }
        check_len(data, start.saturating_add(out.len()).div_ceil(2))?;
        let mut predictor = i32::from(self.state.predictor);
        let mut index = self.state.step_index;
        for (pos, sample) in (start..).zip(out.iter_mut()) {
            let byte = data[pos / 2];
            let nibble = if pos & 1 == 0 { byte & 0xF } else { byte >> 4 };
            let step = STEPS[usize::from(index)];
            let mut delta = step >> 3;
            if nibble & 1 != 0 {
                delta += step >> 2;
            }
            if nibble & 2 != 0 {
                delta += step >> 1;
            }
            if nibble & 4 != 0 {
                delta += step;
            }
            if nibble & 8 != 0 {
                delta = -delta;
            }
            predictor = (predictor + delta).clamp(-32768, 32767);
            let next = i16::from(index as i8) + i16::from(INDEX_STEPS[usize::from(nibble & 7)]);
            index = next.clamp(0, i16::from(MAX_STEP_INDEX)) as u8;
            *sample = predictor as i16;
        }
        self.state = ImaState {
            predictor: predictor as i16,
            step_index: index,
        };
        Ok(())
    }

    /// Decodes the first `count` samples of `data`.
    pub fn decode(&mut self, data: &[u8], count: usize) -> Result<Vec<i16>> {
        check_len(data, count.div_ceil(2))?;
        let mut out = alloc::vec![0; count];
        self.decode_into(data, 0, &mut out)?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use alloc::vec;

    fn state(predictor: i16, step_index: u8) -> ImaState {
        ImaState {
            predictor,
            step_index,
        }
    }

    #[test]
    fn known_vectors() {
        // Nibbles 7, 7, 0, 8 (low nibble first).
        let mut dec = ImaDecoder::new(state(0, 0));
        let out = dec.decode(&[0x77, 0x80], 4).unwrap();
        // 0 + (0 + 1 + 3 + 7); index 8 (step 16): 11 + (2 + 4 + 8 + 16); index 16 (step 34):
        // 41 + 4, index 15 (step 31): 45 - 3.
        assert_eq!(out, vec![11, 41, 45, 42]);
        assert_eq!(dec.state(), state(42, 14));
    }

    #[test]
    fn output_and_index_clamp() {
        let mut dec = ImaDecoder::new(state(32000, 88));
        assert_eq!(dec.decode(&[0x07], 1).unwrap(), vec![32767]);
        assert_eq!(dec.state().step_index, 88);

        let mut dec = ImaDecoder::new(state(-32000, 0));
        assert_eq!(dec.decode(&[0x0F], 1).unwrap(), vec![-32011]);
        let mut dec = ImaDecoder::new(state(-32760, 88));
        assert_eq!(dec.decode(&[0x0F], 1).unwrap(), vec![-32768]);

        let mut dec = ImaDecoder::new(state(0, 0));
        dec.decode(&[0x00], 1).unwrap();
        assert_eq!(dec.state().step_index, 0);
    }

    #[test]
    fn step_index_above_table_is_clamped() {
        assert_eq!(ImaDecoder::new(state(5, 200)).state(), state(5, 88));
    }

    #[test]
    fn mid_byte_start_matches_full_decode() {
        let data = [0x3A, 0xC1, 0x7F, 0x08, 0x95, 0x6E];
        let mut dec = ImaDecoder::new(state(100, 10));
        let mut full = vec![0; 12];
        let mut states = vec![dec.state()];
        for i in 0..12 {
            dec.decode_into(&data, i, &mut full[i..i + 1]).unwrap();
            states.push(dec.state());
        }
        assert_eq!(
            ImaDecoder::new(state(100, 10)).decode(&data, 12).unwrap(),
            full
        );
        for start in [1, 5, 6] {
            let mut part = vec![0; 12 - start];
            ImaDecoder::new(states[start])
                .decode_into(&data, start, &mut part)
                .unwrap();
            assert_eq!(part, full[start..], "start {start}");
        }
    }

    #[test]
    fn truncation() {
        assert_eq!(
            ImaDecoder::new(state(0, 0)).decode(&[0], 3),
            Err(Error::Truncated { needed: 2, have: 1 })
        );
    }
}
