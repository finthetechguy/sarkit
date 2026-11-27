//! DSP-ADPCM encoding: coefficient design and per-frame predictor and scale search.

use alloc::vec;
use alloc::vec::Vec;

use super::{DspHistory, FRAME_BYTES, FRAME_SAMPLES};

/// Samples the coefficient design reads at a time.
const BLOCK_SAMPLES: usize = 0x3800;

type Vec3 = [f64; 3];

fn abs(x: f64) -> f64 {
    if x < 0.0 { -x } else { x }
}

/// Rounds half away from zero.
fn round(x: f64) -> i64 {
    let t = x as i64;
    let frac = x - t as f64;
    if frac >= 0.5 {
        t + 1
    } else if frac <= -0.5 {
        t - 1
    } else {
        t
    }
}

/// Predictor, scale and history at one point of the encoded data.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct DspFrameState {
    /// Header byte of the frame: predictor index in the high nibble, scale in the low nibble.
    pub predictor_scale: u8,
    /// The two decoded samples before this point.
    pub history: DspHistory,
}

/// One encoded channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DspEncoding {
    /// The frames.
    pub data: Vec<u8>,
    /// Eight coefficient pairs.
    pub coefficients: [i16; 16],
    /// State at the first sample.
    pub start: DspFrameState,
    /// State at the loop start, or the start state when there is no loop.
    pub loop_start: DspFrameState,
}

/// Encodes one channel with coefficients designed for it, recording the state at `loop_start`.
pub fn encode(samples: &[i16], loop_start: Option<usize>) -> DspEncoding {
    let coefficients = design_coefficients(samples);
    let mut encoder = DspEncoder::new(coefficients, DspHistory::default());
    let data = encoder.encode(samples);
    let start = state_at(&data, &[], 0);
    let loop_start = match loop_start {
        Some(at) if at < samples.len() => {
            let decoded = super::DspDecoder::new(coefficients, DspHistory::default())
                .decode(&data, at)
                .unwrap_or_default();
            state_at(&data, &decoded, at)
        }
        _ => start,
    };
    DspEncoding {
        data,
        coefficients,
        start,
        loop_start,
    }
}

/// The state at sample `at`, given the samples decoded before it.
fn state_at(data: &[u8], decoded: &[i16], at: usize) -> DspFrameState {
    let sample = |back: usize| {
        at.checked_sub(back)
            .and_then(|i| decoded.get(i).copied())
            .unwrap_or(0)
    };
    DspFrameState {
        predictor_scale: data
            .get(at / FRAME_SAMPLES * FRAME_BYTES)
            .copied()
            .unwrap_or(0),
        history: DspHistory {
            history1: sample(1),
            history2: sample(2),
        },
    }
}

/// A DSP-ADPCM channel encoder with fixed coefficients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DspEncoder {
    coefficients: [i16; 16],
    history: DspHistory,
}

impl DspEncoder {
    /// An encoder with eight coefficient pairs and the decoded history before the first sample.
    pub fn new(coefficients: [i16; 16], history: DspHistory) -> Self {
        Self {
            coefficients,
            history,
        }
    }

    /// The decoded history after the last encoded sample.
    pub fn history(&self) -> DspHistory {
        self.history
    }

    /// Encodes `samples` into whole frames; a short last frame is encoded as if padded with zero samples.
    pub fn encode(&mut self, samples: &[i16]) -> Vec<u8> {
        let mut out = Vec::with_capacity(super::frame_bytes(samples.len()));
        for chunk in samples.chunks(FRAME_SAMPLES) {
            out.extend_from_slice(&self.encode_frame(chunk));
        }
        out
    }

    /// Encodes up to 14 samples into one frame, treating missing samples as zero.
    pub fn encode_frame(&mut self, samples: &[i16]) -> [u8; FRAME_BYTES] {
        let count = samples.len().min(FRAME_SAMPLES);
        let mut pcm = [0i32; FRAME_SAMPLES + 2];
        pcm[0] = i32::from(self.history.history2);
        pcm[1] = i32::from(self.history.history1);
        for (p, s) in pcm[2..].iter_mut().zip(samples) {
            *p = i32::from(*s);
        }

        let mut best = Trial::default();
        let mut best_error = f64::MAX;
        for index in 0..8 {
            let c1 = i32::from(self.coefficients[index * 2]);
            let c2 = i32::from(self.coefficients[index * 2 + 1]);
            // A short frame is encoded as if the missing samples were zero.
            let trial = Trial::run(&pcm, c1, c2);
            if trial.error < best_error {
                best_error = trial.error;
                best = Trial { index, ..trial };
            }
        }

        let mut frame = [0u8; FRAME_BYTES];
        frame[0] = ((best.index as u8) << 4) | (best.scale as u8 & 0xF);
        for (i, pair) in best.nibbles.chunks_exact(2).enumerate() {
            frame[1 + i] = ((pair[0] as u8) << 4) | (pair[1] as u8 & 0xF);
        }
        if count >= 2 {
            self.history = DspHistory {
                history1: best.decoded[count + 1] as i16,
                history2: best.decoded[count] as i16,
            };
        } else if count == 1 {
            self.history = DspHistory {
                history1: best.decoded[2] as i16,
                history2: self.history.history1,
            };
        }
        frame
    }
}

/// The result of encoding one frame with one coefficient pair.
#[derive(Debug, Clone, Copy, Default)]
struct Trial {
    index: usize,
    scale: i32,
    error: f64,
    nibbles: [i32; FRAME_SAMPLES],
    decoded: [i32; FRAME_SAMPLES + 2],
}

impl Trial {
    fn run(pcm: &[i32; FRAME_SAMPLES + 2], c1: i32, c2: i32) -> Self {
        let mut decoded = [0i32; FRAME_SAMPLES + 2];
        decoded[0] = pcm[0];
        decoded[1] = pcm[1];

        let mut distance = 0i32;
        for s in 0..FRAME_SAMPLES {
            let predicted = (pcm[s] * c2 + pcm[s + 1] * c1) / 2048;
            decoded[s + 2] = predicted;
            let residual = (pcm[s + 2] - predicted).clamp(-32768, 32767);
            if residual.abs() > distance.abs() {
                distance = residual;
            }
        }

        let mut scale = 0i32;
        while scale <= 12 && !(-8..=7).contains(&distance) {
            scale += 1;
            distance /= 2;
        }
        scale = if scale <= 1 { -1 } else { scale - 2 };

        let mut nibbles = [0i32; FRAME_SAMPLES];
        let mut error;
        loop {
            scale += 1;
            error = 0.0;
            let mut overflow = 0;
            let step = f64::from(1i32 << scale);
            for s in 0..FRAME_SAMPLES {
                let predicted = decoded[s] * c2 + decoded[s + 1] * c1;
                let residual = f64::from((pcm[s + 2] << 11) - predicted) / 2048.0;
                let half = f64::from(0.4999999f32);
                let mut nibble = if residual > 0.0 {
                    (residual / step + half) as i32
                } else {
                    (residual / step - half) as i32
                };
                if nibble < -8 {
                    overflow = overflow.max(-8 - nibble);
                    nibble = -8;
                } else if nibble > 7 {
                    overflow = overflow.max(nibble - 7);
                    nibble = 7;
                }
                nibbles[s] = nibble;
                let value = (predicted + ((nibble << scale) << 11) + 1024) >> 11;
                let value = value.clamp(-32768, 32767);
                decoded[s + 2] = value;
                let diff = f64::from(pcm[s + 2] - value);
                error += diff * diff;
            }
            let mut x = overflow + 8;
            while x > 256 {
                scale += 1;
                if scale >= 12 {
                    scale = 11;
                }
                x >>= 1;
            }
            if scale >= 12 || overflow <= 1 {
                break;
            }
        }
        Trial {
            index: 0,
            scale,
            error,
            nibbles,
            decoded,
        }
    }
}

/// Designs eight coefficient pairs for `samples`.
pub fn design_coefficients(samples: &[i16]) -> [i16; 16] {
    let frames = samples.len().div_ceil(FRAME_SAMPLES);
    let mut records: Vec<Vec3> = Vec::with_capacity(frames);
    let mut block = vec![0i16; BLOCK_SAMPLES];
    let mut history = [0i16; FRAME_SAMPLES * 2];

    for chunk in samples.chunks(BLOCK_SAMPLES) {
        block[..chunk.len()].copy_from_slice(chunk);
        let tail = (chunk.len() + FRAME_SAMPLES).min(BLOCK_SAMPLES);
        block[chunk.len()..tail].fill(0);

        let mut i = 0;
        while i < chunk.len() {
            history.copy_within(FRAME_SAMPLES.., 0);
            history[FRAME_SAMPLES..].copy_from_slice(&block[i..i + FRAME_SAMPLES]);
            i += FRAME_SAMPLES;

            let mut vec1 = inner_product(&history);
            if abs(vec1[0]) > 10.0 {
                let mut mtx = outer_product(&history);
                let mut idx = [0usize; 3];
                if analyze_ranges(&mut mtx, &mut idx) {
                    bidirectional_filter(&mtx, &idx, &mut vec1);
                    if quadratic_merge(&mut vec1) {
                        records.push(finish_record(vec1));
                    }
                }
            }
        }
    }

    let mut best = [[0.0f64; 3]; 8];
    let mut mean = [1.0, 0.0, 0.0];
    for r in &records {
        let f = matrix_filter(r);
        mean[1] += f[1];
        mean[2] += f[2];
    }
    if !records.is_empty() {
        let n = records.len() as f64;
        mean[1] /= n;
        mean[2] /= n;
    }
    best[0] = merge_finish_record(&mean);

    let mut count = 1;
    for w in 1..=3 {
        for i in 0..count {
            best[count + i] = [best[i][0], best[i][1] - 0.01, best[i][2]];
        }
        count = 1 << w;
        filter_records(&mut best, count, &records);
    }

    let mut out = [0i16; 16];
    for (pair, b) in out.chunks_exact_mut(2).zip(&best) {
        pair[0] = to_coefficient(b[1]);
        pair[1] = to_coefficient(b[2]);
    }
    out
}

fn to_coefficient(v: f64) -> i16 {
    let d = -v * 2048.0;
    if d.is_nan() {
        0
    } else {
        round(d).clamp(-32768, 32767) as i16
    }
}

/// Autocorrelation of the newest frame against lags 0 to 2.
fn inner_product(pcm: &[i16; FRAME_SAMPLES * 2]) -> Vec3 {
    let mut out = [0.0; 3];
    for (i, o) in out.iter_mut().enumerate() {
        for x in FRAME_SAMPLES..FRAME_SAMPLES * 2 {
            *o -= f64::from(pcm[x - i]) * f64::from(pcm[x]);
        }
    }
    out
}

fn outer_product(pcm: &[i16; FRAME_SAMPLES * 2]) -> [Vec3; 3] {
    let mut out = [[0.0; 3]; 3];
    for x in 1..=2 {
        for y in 1..=2 {
            for z in FRAME_SAMPLES..FRAME_SAMPLES * 2 {
                out[x][y] += f64::from(pcm[z - x]) * f64::from(pcm[z - y]);
            }
        }
    }
    out
}

/// LU decomposition with pivoting; false when the matrix is close to singular.
fn analyze_ranges(mtx: &mut [Vec3; 3], idx: &mut [usize; 3]) -> bool {
    let mut recips = [0.0; 3];
    for x in 1..=2 {
        let val = abs(mtx[x][1]).max(abs(mtx[x][2]));
        if val < f64::EPSILON {
            return false;
        }
        recips[x] = 1.0 / val;
    }

    let mut max_index = 0;
    for i in 1..=2 {
        for x in 1..i {
            let mut tmp = mtx[x][i];
            for y in 1..x {
                tmp -= mtx[x][y] * mtx[y][i];
            }
            mtx[x][i] = tmp;
        }

        let mut val = 0.0;
        for x in i..=2 {
            let mut tmp = mtx[x][i];
            for y in 1..i {
                tmp -= mtx[x][y] * mtx[y][i];
            }
            mtx[x][i] = tmp;
            let scaled = abs(tmp) * recips[x];
            if scaled >= val {
                val = scaled;
                max_index = x;
            }
        }

        if max_index != i {
            for y in 1..=2 {
                let tmp = mtx[max_index][y];
                mtx[max_index][y] = mtx[i][y];
                mtx[i][y] = tmp;
            }
            recips[max_index] = recips[i];
        }
        idx[i] = max_index;

        if mtx[i][i] == 0.0 {
            return false;
        }
        if i != 2 {
            let tmp = 1.0 / mtx[i][i];
            for row in mtx.iter_mut().skip(i + 1) {
                row[i] *= tmp;
            }
        }
    }

    let mut min = 1.0e10;
    let mut max = 0.0;
    for (i, row) in mtx.iter().enumerate().skip(1) {
        let tmp = abs(row[i]);
        if tmp < min {
            min = tmp;
        }
        if tmp > max {
            max = tmp;
        }
    }
    min / max >= 1.0e-10
}

fn bidirectional_filter(mtx: &[Vec3; 3], idx: &[usize; 3], v: &mut Vec3) {
    let mut x = 0;
    for i in 1..=2 {
        let index = idx[i];
        let mut tmp = v[index];
        v[index] = v[i];
        if x != 0 {
            for y in x..i {
                tmp -= v[y] * mtx[i][y];
            }
        } else if tmp != 0.0 {
            x = i;
        }
        v[i] = tmp;
    }
    for i in (1..=2).rev() {
        let mut tmp = v[i];
        for y in i + 1..=2 {
            tmp -= v[y] * mtx[i][y];
        }
        v[i] = tmp / mtx[i][i];
    }
    v[0] = 1.0;
}

/// Converts the predictor to reflection form; false when it is unstable.
fn quadratic_merge(v: &mut Vec3) -> bool {
    let v2 = v[2];
    let tmp = 1.0 - v2 * v2;
    if tmp == 0.0 {
        return false;
    }
    let v0 = (v[0] - v2 * v2) / tmp;
    let v1 = (v[1] - v[1] * v2) / tmp;
    v[0] = v0;
    v[1] = v1;
    abs(v1) <= 1.0
}

fn finish_record(mut v: Vec3) -> Vec3 {
    for x in &mut v[1..] {
        if *x >= 1.0 {
            *x = 0.9999999999;
        } else if *x <= -1.0 {
            *x = -0.9999999999;
        }
    }
    [1.0, v[2] * v[1] + v[1], v[2]]
}

fn matrix_filter(src: &Vec3) -> Vec3 {
    let mut mtx = [[0.0f64; 3]; 3];
    mtx[2][0] = 1.0;
    mtx[2][1] = -src[1];
    mtx[2][2] = -src[2];
    for i in (1..=2).rev() {
        let val = 1.0 - mtx[i][i] * mtx[i][i];
        for y in 1..=i {
            mtx[i - 1][y] = (mtx[i][i] * mtx[i][y] + mtx[i][y]) / val;
        }
    }
    let mut dst = [1.0, 0.0, 0.0];
    for i in 1..=2 {
        for y in 1..=i {
            dst[i] += mtx[i][y] * dst[i - y];
        }
    }
    dst
}

fn merge_finish_record(src: &Vec3) -> Vec3 {
    let mut dst = [1.0, 0.0, 0.0];
    let mut tmp = [0.0; 3];
    let mut val = src[0];
    for i in 1..=2 {
        let mut v2 = 0.0;
        for y in 1..i {
            v2 += dst[y] * src[i - y];
        }
        dst[i] = if val > 0.0 { -(v2 + src[i]) / val } else { 0.0 };
        tmp[i] = dst[i];
        for y in 1..i {
            dst[y] += dst[i] * dst[i - y];
        }
        val *= 1.0 - dst[i] * dst[i];
    }
    finish_record(tmp)
}

fn contrast(a: &Vec3, b: &Vec3) -> f64 {
    let val = (b[2] * b[1] + -b[1]) / (1.0 - b[2] * b[2]);
    let val1 = a[0] * a[0] + a[1] * a[1] + a[2] * a[2];
    let val2 = a[0] * a[1] + a[1] * a[2];
    let val3 = a[0] * a[2];
    val1 + 2.0 * val * val2 + 2.0 * (-b[1] * val + -b[2]) * val3
}

/// Two rounds of assigning each record to its nearest pair and averaging.
fn filter_records(best: &mut [Vec3; 8], count: usize, records: &[Vec3]) {
    for _ in 0..2 {
        let mut sums = [[0.0f64; 3]; 8];
        let mut counts = [0u32; 8];
        for r in records {
            let mut index = 0;
            let mut value = 1.0e30;
            for (i, b) in best.iter().enumerate().take(count) {
                let d = contrast(b, r);
                if d < value {
                    value = d;
                    index = i;
                }
            }
            counts[index] += 1;
            let f = matrix_filter(r);
            for (s, v) in sums[index].iter_mut().zip(f) {
                *s += v;
            }
        }
        for i in 0..count {
            if counts[i] > 0 {
                for s in &mut sums[i] {
                    *s /= f64::from(counts[i]);
                }
            }
            best[i] = merge_finish_record(&sums[i]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DspDecoder;

    fn sine(len: usize, period: f64, amp: f64) -> Vec<i16> {
        // A cheap polynomial sine keeps the tests free of libm.
        (0..len)
            .map(|i| {
                let t = (i as f64 / period) % 1.0;
                let x = if t < 0.5 {
                    4.0 * t - 1.0
                } else {
                    3.0 - 4.0 * t
                };
                let y = x * (1.5 - 0.5 * x * x);
                (y * amp) as i16
            })
            .collect()
    }

    fn snr(a: &[i16], b: &[i16]) -> f64 {
        let mut signal = 0.0;
        let mut noise = 0.0;
        for (x, y) in a.iter().zip(b) {
            let x = f64::from(*x);
            signal += x * x;
            noise += (x - f64::from(*y)) * (x - f64::from(*y));
        }
        if noise == 0.0 {
            return f64::INFINITY;
        }
        let ratio = signal / noise;
        // log10 via the bit pattern is enough for a threshold check.
        let bits = ratio.to_bits();
        let exp = ((bits >> 52) & 0x7FF) as f64 - 1023.0;
        10.0 * exp * core::f64::consts::LOG10_2
    }

    fn roundtrip(samples: &[i16]) -> (DspEncoding, Vec<i16>) {
        let enc = encode(samples, None);
        let dec = DspDecoder::new(enc.coefficients, DspHistory::default())
            .decode(&enc.data, samples.len())
            .unwrap();
        (enc, dec)
    }

    #[test]
    fn short_frame_is_encoded_as_if_padded_with_zeros() {
        let input = sine(19, 31.0, 9000.0);
        let coefs = design_coefficients(&input);
        let short = DspEncoder::new(coefs, DspHistory::default()).encode(&input);
        let mut padded = input.clone();
        padded.resize(28, 0);
        let mut enc = DspEncoder::new(coefs, DspHistory::default());
        assert_eq!(short, enc.encode(&padded));
        // The history still ends at the last real sample.
        let mut enc = DspEncoder::new(coefs, DspHistory::default());
        enc.encode(&input);
        let dec = crate::DspDecoder::new(coefs, DspHistory::default())
            .decode(&short, 19)
            .unwrap();
        assert_eq!(enc.history().history1, dec[18]);
        assert_eq!(enc.history().history2, dec[17]);
    }

    #[test]
    fn silence_encodes_to_zero() {
        let (enc, dec) = roundtrip(&[0; 100]);
        assert_eq!(enc.coefficients, [0; 16]);
        assert!(enc.data.iter().all(|&b| b == 0));
        assert_eq!(enc.data.len(), 64);
        assert!(dec.iter().all(|&s| s == 0));
    }

    #[test]
    fn dc_settles_on_the_level() {
        let input = vec![12000i16; 1400];
        let (_, dec) = roundtrip(&input);
        for (i, s) in dec.iter().enumerate().skip(28) {
            assert!((i32::from(*s) - 12000).abs() <= 8, "sample {i} is {s}");
        }
    }

    #[test]
    fn full_scale_does_not_wrap() {
        let input: Vec<i16> = (0..2800)
            .map(|i| if (i / 50) % 2 == 0 { 32767 } else { -32768 })
            .collect();
        let (_, dec) = roundtrip(&input);
        assert!(snr(&input, &dec) > 10.0);
        let input = sine(14_000, 97.3, 32767.0);
        let (_, dec) = roundtrip(&input);
        assert!(snr(&input, &dec) > 30.0, "{}", snr(&input, &dec));
    }

    #[test]
    fn sine_reaches_high_snr() {
        let input = sine(48_000, 109.0, 20000.0);
        let (_, dec) = roundtrip(&input);
        assert!(snr(&input, &dec) > 35.0, "{}", snr(&input, &dec));
    }

    #[test]
    fn same_input_gives_same_output() {
        let input = sine(30_000, 61.0, 9000.0);
        assert_eq!(encode(&input, Some(700)), encode(&input, Some(700)));
    }

    #[test]
    fn loop_context_resumes_the_decode() {
        let input = sine(14 * 300, 77.0, 15000.0);
        for at in [14 * 64, 14 * 64 + 5, 1] {
            let enc = encode(&input, Some(at));
            let full = DspDecoder::new(enc.coefficients, DspHistory::default())
                .decode(&enc.data, input.len())
                .unwrap();
            assert_eq!(
                enc.loop_start.predictor_scale,
                enc.data[at / 14 * 8],
                "at {at}"
            );
            let mut tail = vec![0; input.len() - at];
            DspDecoder::new(enc.coefficients, enc.loop_start.history)
                .decode_into(&enc.data, at, &mut tail)
                .unwrap();
            assert_eq!(tail, full[at..], "at {at}");
        }
    }

    #[test]
    fn encoder_history_matches_decoder() {
        let input = sine(14 * 10 + 3, 33.0, 12000.0);
        let coefficients = design_coefficients(&input);
        let mut enc = DspEncoder::new(coefficients, DspHistory::default());
        let mut data = enc.encode(&input[..70]);
        let mid = enc.history();
        data.extend(enc.encode(&input[70..]));
        let mut dec = DspDecoder::new(coefficients, DspHistory::default());
        let out = dec.decode(&data, input.len()).unwrap();
        assert_eq!(
            mid,
            DspHistory {
                history1: out[69],
                history2: out[68]
            }
        );
        assert_eq!(enc.history(), dec.history());
    }

    #[test]
    fn rounding_is_half_away_from_zero() {
        assert_eq!(round(2.5), 3);
        assert_eq!(round(-2.5), -3);
        assert_eq!(round(2.4999), 2);
        assert_eq!(round(-0.2), 0);
    }
}
