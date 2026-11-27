//! Building waves from samples.

use alloc::vec;
use alloc::vec::Vec;

use sarkit_codec::{ByteOrder, dsp, ima, pcm};

use super::{
    AdpcmInfo, Channel, Codec, DspAdpcmInfo, DspContext, ImaAdpcmInfo, ImaContext, Wave, to_u32,
};
use crate::common::{FileHeader, Flavor, SizedReference, type_id};
use crate::error::{Error, ErrorKind, Result};
use crate::reader::Endian;

/// Samples from the loop start that are stored again after the loop end.
pub const LOOP_TAIL: usize = 128;
/// The wave version most retail files use.
pub const VERSION: u32 = 0x0201_0000;
/// The wave version SoundMaker 2.0 writes.
pub const SOUND_MAKER_VERSION: u32 = 0x0200_0000;
/// SoundMaker moves a loop start forward to a multiple of this many samples.
pub const SOUND_MAKER_ALIGN: u32 = 896;
/// SoundMaker repeats a shorter loop until it is at least this many samples.
pub const SOUND_MAKER_MIN_LOOP: u32 = 1792;
/// Offset of the first channel in the DATA block body, so samples start 0x20-aligned.
const FIRST_CHANNEL: usize = 0x18;

/// What to build a wave from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaveSpec<'a> {
    /// One sample buffer per channel, all the same length.
    pub channels: Vec<&'a [i16]>,
    /// Codec to encode with.
    pub codec: Codec,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Loop start and end in samples; without a loop the wave ends with the samples.
    pub loop_points: Option<(u32, u32)>,
    /// File family.
    pub flavor: Flavor,
    /// File version.
    pub version: u32,
    /// Stored as the loop start before alignment.
    pub original_loop_start: u32,
    /// Stores [`LOOP_TAIL`] samples from the loop start after the loop end, as version 2.1 files do.
    pub loop_tail: bool,
    /// Moves the loop start forward to a multiple of this many samples, or 0 to keep it.
    pub loop_align: u32,
    /// Repeats a shorter loop a whole number of times until it is at least this many samples.
    pub min_loop: u32,
    /// Ends a one-shot one sample before its last sample, which is still stored.
    pub drop_last_sample: bool,
}

impl<'a> WaveSpec<'a> {
    /// A one-shot 3DS wave in the common version.
    pub fn new(channels: Vec<&'a [i16]>, codec: Codec, sample_rate: u32) -> Self {
        Self {
            channels,
            codec,
            sample_rate,
            loop_points: None,
            flavor: Flavor::Ctr,
            version: VERSION,
            original_loop_start: 0,
            loop_tail: true,
            loop_align: 0,
            min_loop: 0,
            drop_last_sample: false,
        }
    }

    /// A one-shot 3DS wave laid out as SoundMaker 2.0 writes it.
    pub fn sound_maker(channels: Vec<&'a [i16]>, codec: Codec, sample_rate: u32) -> Self {
        Self {
            version: SOUND_MAKER_VERSION,
            loop_tail: false,
            loop_align: SOUND_MAKER_ALIGN,
            min_loop: SOUND_MAKER_MIN_LOOP,
            drop_last_sample: true,
            ..Self::new(channels, codec, sample_rate)
        }
    }

    /// Sets the loop.
    pub fn looped(mut self, start: u32, end: u32) -> Self {
        self.loop_points = Some((start, end));
        self
    }
}

/// One encoded channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedChannel {
    /// The encoded samples.
    pub data: Vec<u8>,
    /// ADPCM settings, or none for PCM.
    pub adpcm: AdpcmInfo,
}

fn invalid(what: &'static str) -> Error {
    Error::new(ErrorKind::Invalid(what), 0)
}

/// The samples to encode: up to the loop end, then the tail from the loop start.
pub fn with_loop_tail(samples: &[i16], loop_points: Option<(u32, u32)>, tail: bool) -> Vec<i16> {
    let Some((start, end)) = loop_points else {
        return samples.to_vec();
    };
    let (start, end) = (start as usize, end as usize);
    let mut out = samples[..end].to_vec();
    if tail && start < end {
        out.extend((0..LOOP_TAIL).map(|i| samples[start + i % (end - start)]));
    }
    out
}

/// Moves the loop start forward to a multiple of `align` by repeating the start of the loop
/// after its end, so the sound plays the same; returns the samples and the new loop points.
pub fn align_loop(samples: &[i16], start: u32, end: u32, align: u32) -> (Vec<i16>, u32, u32) {
    unroll_loop(samples, start, end, align, 0)
}

/// Like [`align_loop`], but first repeats a loop shorter than `min_len` samples a whole number of
/// times until it is at least that long.
pub fn unroll_loop(
    samples: &[i16],
    start: u32,
    end: u32,
    align: u32,
    min_len: u32,
) -> (Vec<i16>, u32, u32) {
    let end_at = (end as usize).min(samples.len());
    let mut out = samples[..end_at].to_vec();
    let len = end_at.saturating_sub(start as usize);
    if len == 0 {
        return (out, start, end);
    }
    let repeats = (min_len as usize).div_ceil(len).max(1);
    let shift = if align == 0 {
        0
    } else {
        (align - start % align) % align
    };
    let total = start as usize + shift as usize + repeats * len;
    while out.len() < total {
        out.push(out[out.len() - len]);
    }
    let new_start = start + shift;
    (out, new_start, new_start + (repeats * len) as u32)
}

/// Encodes one channel; `samples` already holds any loop tail.
pub fn encode_channel(
    samples: &[i16],
    codec: Codec,
    loop_start: Option<usize>,
    endian: Endian,
) -> EncodedChannel {
    match codec {
        Codec::Pcm8 => EncodedChannel {
            data: pcm::encode_pcm8(samples),
            adpcm: AdpcmInfo::None { type_id: 0 },
        },
        Codec::Pcm16 => EncodedChannel {
            data: pcm::encode_pcm16(
                samples,
                match endian {
                    Endian::Little => ByteOrder::Little,
                    Endian::Big => ByteOrder::Big,
                },
            ),
            adpcm: AdpcmInfo::None { type_id: 0 },
        },
        Codec::DspAdpcm => {
            let enc = dsp::encode(samples, loop_start);
            let context = |s: dsp::DspFrameState| DspContext {
                predictor_scale: u16::from(s.predictor_scale),
                history1: s.history.history1,
                history2: s.history.history2,
            };
            EncodedChannel {
                data: enc.data,
                adpcm: AdpcmInfo::Dsp(DspAdpcmInfo {
                    coefficients: enc.coefficients,
                    context: context(enc.start),
                    loop_context: context(enc.loop_start),
                    reserved: 0,
                }),
            }
        }
        Codec::ImaAdpcm => {
            let mut enc = ima::encode(samples, loop_start);
            // Retail IMA-ADPCM waves store one byte more than an even sample count needs.
            enc.data.resize(samples.len() / 2 + 1, 0);
            let context = |s: sarkit_codec::ImaState| ImaContext {
                data: s.predictor,
                index: s.step_index,
                reserved: 0,
            };
            EncodedChannel {
                data: enc.data,
                adpcm: AdpcmInfo::Ima(ImaAdpcmInfo {
                    context: context(enc.start),
                    loop_context: context(enc.loop_start),
                }),
            }
        }
    }
}

/// A file header with zero offsets, which the writer fills in.
pub(crate) fn header(flavor: Flavor, kind: [u8; 3], version: u32, blocks: &[u16]) -> FileHeader {
    let header_size = 0x40;
    FileHeader {
        magic: [flavor.prefix(), kind[0], kind[1], kind[2]],
        endian: flavor.endian(),
        header_size,
        version,
        file_size: 0,
        reserved: 0,
        blocks: blocks
            .iter()
            .map(|&t| SizedReference::new(t, 0, 0))
            .collect(),
        padding: vec![0; usize::from(header_size) - 0x14 - blocks.len() * 12],
    }
}

impl Wave {
    /// Encodes samples into a wave laid out as retail files are.
    pub fn build(spec: &WaveSpec<'_>) -> Result<Self> {
        let len = spec.channels.first().ok_or(invalid("no channels"))?.len();
        if spec.channels.iter().any(|c| c.len() != len) {
            return Err(invalid("channels differ in length"));
        }
        if let Some((start, end)) = spec.loop_points {
            if start >= end || end as usize > len {
                return Err(invalid("loop is outside the samples"));
            }
        }
        let endian = spec.flavor.endian();
        let mut data = vec![0; FIRST_CHANNEL];
        let mut channels = Vec::with_capacity(spec.channels.len());
        let mut loop_points = spec.loop_points;
        for samples in &spec.channels {
            let (samples, points) = match spec.loop_points {
                Some((start, end)) if spec.loop_align > 0 || spec.min_loop > 0 => {
                    let (s, a, b) =
                        unroll_loop(samples, start, end, spec.loop_align, spec.min_loop);
                    (s, Some((a, b)))
                }
                points => (samples.to_vec(), points),
            };
            loop_points = points;
            let samples = with_loop_tail(&samples, points, spec.loop_tail);
            let loop_at = points.map(|(s, _)| s as usize);
            let enc = encode_channel(&samples, spec.codec, loop_at, endian);
            data.resize((data.len() + 8).next_multiple_of(0x20) - 8, 0);
            channels.push(Channel {
                sample_offset: to_u32(data.len())?,
                adpcm: enc.adpcm,
                reserved: 0,
            });
            data.extend_from_slice(&enc.data);
        }
        let (loop_start, loop_end) = match loop_points {
            Some(points) => points,
            None if spec.drop_last_sample => (0, to_u32(len.saturating_sub(1))?),
            None => (0, to_u32(len)?),
        };
        Ok(Wave {
            header: header(
                spec.flavor,
                *b"WAV",
                spec.version,
                &[type_id::WAVE_INFO_BLOCK, type_id::WAVE_DATA_BLOCK],
            ),
            encoding: spec.codec as u8,
            loop_flag: u8::from(loop_points.is_some()),
            reserved: 0,
            sample_rate: spec.sample_rate,
            loop_start,
            loop_end,
            original_loop_start: spec.original_loop_start,
            channels,
            data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sarkit_codec::{DspDecoder, DspHistory, ImaDecoder, ImaState};

    fn tone(len: usize) -> Vec<i16> {
        (0..len)
            .map(|i| {
                let t = (i % 100) as i32;
                let tri = if t < 50 {
                    t * 800 - 20000
                } else {
                    60000 - t * 800
                };
                (tri + (i % 7) as i32 * 30) as i16
            })
            .collect()
    }

    fn decode(wave: &Wave, ch: usize) -> Vec<i16> {
        let data = wave.samples(ch).unwrap();
        let n = wave.loop_end as usize;
        match wave.channels[ch].adpcm {
            AdpcmInfo::Dsp(d) => DspDecoder::new(d.coefficients, DspHistory::default())
                .decode(data, n)
                .unwrap(),
            AdpcmInfo::Ima(i) => ImaDecoder::new(ImaState {
                predictor: i.context.data,
                step_index: i.context.index,
            })
            .decode(data, n)
            .unwrap(),
            AdpcmInfo::None { .. } => match wave.codec().unwrap() {
                Codec::Pcm8 => pcm::decode_pcm8(data, n).unwrap(),
                _ => pcm::decode_pcm16(data, ByteOrder::Little, n).unwrap(),
            },
        }
    }

    #[test]
    fn each_codec_parses_back_within_its_error() {
        let a = tone(1000);
        let b: Vec<i16> = a.iter().map(|s| s / 2).collect();
        for (codec, max_error) in [
            (Codec::Pcm16, 0),
            (Codec::Pcm8, 128),
            (Codec::DspAdpcm, 1000),
            (Codec::ImaAdpcm, 2000),
        ] {
            let spec = WaveSpec::new(vec![&a, &b], codec, 22050).looped(100, 900);
            let wave = Wave::build(&spec).unwrap();
            let back = Wave::from_bytes(&wave.to_bytes().unwrap()).unwrap();
            assert_eq!(back.to_bytes().unwrap(), wave.to_bytes().unwrap());
            assert_eq!(back.channels[0].sample_offset, 0x18);
            assert_eq!((back.channels[1].sample_offset + 8) % 0x20, 0);
            assert_eq!(back.sample_rate, 22050);
            assert_eq!((back.loop_start, back.loop_end), (100, 900));
            for (ch, src) in [&a, &b].iter().enumerate() {
                let out = decode(&back, ch);
                // IMA-ADPCM starts from zero and needs a few samples to reach the level.
                let worst = out
                    .iter()
                    .zip(src.iter())
                    .skip(32)
                    .map(|(x, y)| (i32::from(*x) - i32::from(*y)).abs())
                    .max()
                    .unwrap();
                assert!(worst <= max_error, "{codec:?}: {worst}");
            }
        }
    }

    #[test]
    fn loop_tail_repeats_the_loop_start() {
        let a = tone(300);
        let wave =
            Wave::build(&WaveSpec::new(vec![&a], Codec::Pcm16, 32000).looped(40, 100)).unwrap();
        assert_eq!(wave.data.len(), 0x18 + (100 + LOOP_TAIL) * 2);
        let all =
            pcm::decode_pcm16(&wave.data[0x18..], ByteOrder::Little, 100 + LOOP_TAIL).unwrap();
        for i in 0..LOOP_TAIL {
            assert_eq!(all[100 + i], a[40 + i % 60]);
        }
        let mut spec = WaveSpec::new(vec![&a], Codec::DspAdpcm, 32000).looped(40, 100);
        spec.loop_tail = false;
        assert_eq!(Wave::build(&spec).unwrap().data.len(), 0x18 + 64);
        let one_shot = Wave::build(&WaveSpec::new(vec![&a], Codec::DspAdpcm, 32000)).unwrap();
        assert_eq!(one_shot.loop_flag, 0);
        assert_eq!(one_shot.loop_end, 300);
        assert_eq!(one_shot.data.len(), 0x18 + 22 * 8);
    }

    #[test]
    fn dsp_loop_context_is_recorded() {
        let a = tone(2000);
        let wave = Wave::build(&WaveSpec::new(vec![&a], Codec::DspAdpcm, 32000).looped(896, 2000))
            .unwrap();
        let AdpcmInfo::Dsp(d) = wave.channels[0].adpcm else {
            panic!("no DSP info");
        };
        let full = decode(&wave, 0);
        assert_eq!(d.loop_context.history1, full[895]);
        assert_eq!(d.loop_context.history2, full[894]);
        assert_eq!(
            d.loop_context.predictor_scale,
            u16::from(wave.data[0x18 + 896 / 14 * 8])
        );
        assert_eq!(d.context.predictor_scale, u16::from(wave.data[0x18]));
    }

    #[test]
    fn unroll_loop_repeats_a_short_loop() {
        let a: Vec<i16> = (0..8000).map(|i| (i % 3000) as i16).collect();
        let (out, start, end) = unroll_loop(&a, 6687, 7461, 896, 1792);
        assert_eq!((start, end), (7168, 9490));
        assert_eq!(out.len(), 9490);
        assert_eq!(out[..7461], a[..7461]);
        for (i, &s) in out.iter().enumerate().skip(6687) {
            assert_eq!(s, a[6687 + (i - 6687) % 774], "sample {i}");
        }
        // A loop already long enough is only moved.
        assert_eq!(
            unroll_loop(&a, 0, 2000, 896, 1792).1..unroll_loop(&a, 0, 2000, 896, 1792).2,
            0..2000
        );
    }

    #[test]
    fn sound_maker_layout() {
        let a = tone(1000);
        let w = Wave::build(&WaveSpec::sound_maker(vec![&a], Codec::DspAdpcm, 32000)).unwrap();
        assert_eq!(w.header.version, SOUND_MAKER_VERSION);
        // A one-shot ends one sample early but stores every sample.
        assert_eq!((w.loop_flag, w.loop_end), (0, 999));
        let all = Wave::build(&WaveSpec::new(vec![&a], Codec::DspAdpcm, 32000)).unwrap();
        assert_eq!(w.samples(0), all.samples(0));
        let looped =
            Wave::build(&WaveSpec::sound_maker(vec![&a], Codec::DspAdpcm, 32000).looped(100, 900))
                .unwrap();
        // The 800-sample loop is repeated 3 times to reach the minimum length.
        assert_eq!((looped.loop_start, looped.loop_end), (896, 3296));
        assert_eq!(looped.samples(0).unwrap().len(), dsp::frame_bytes(3296));
    }

    #[test]
    fn align_loop_unrolls_the_start() {
        let a: Vec<i16> = (0..100).collect();
        let (out, start, end) = align_loop(&a, 30, 90, 16);
        assert_eq!((start, end), (32, 92));
        assert_eq!(&out[..90], &a[..90]);
        assert_eq!(&out[90..], &[30, 31]);
        let (out, start, end) = align_loop(&a, 32, 90, 16);
        assert_eq!((out.len(), start, end), (90, 32, 90));
        let (out, start, end) = align_loop(&a, 10, 13, 16);
        assert_eq!((start, end), (16, 19));
        assert_eq!(&out[13..], &[10, 11, 12, 10, 11, 12]);
    }

    #[test]
    fn bad_specs_fail() {
        let a = tone(100);
        let b = tone(99);
        assert!(Wave::build(&WaveSpec::new(vec![], Codec::Pcm16, 1)).is_err());
        assert!(Wave::build(&WaveSpec::new(vec![&a, &b], Codec::Pcm16, 1)).is_err());
        assert!(Wave::build(&WaveSpec::new(vec![&a], Codec::Pcm16, 1).looped(50, 50)).is_err());
        assert!(Wave::build(&WaveSpec::new(vec![&a], Codec::Pcm16, 1).looped(0, 101)).is_err());
    }

    #[test]
    fn cafe_waves_are_big_endian() {
        let a = tone(10);
        let mut spec = WaveSpec::new(vec![&a], Codec::Pcm16, 48000);
        spec.flavor = Flavor::Cafe;
        let wave = Wave::build(&spec).unwrap();
        assert_eq!(&wave.header.magic, b"FWAV");
        let bytes = wave.to_bytes().unwrap();
        assert_eq!(Wave::from_bytes(&bytes).unwrap().to_bytes().unwrap(), bytes);
        assert_eq!(&wave.data[0x18..0x1a], &a[0].to_be_bytes());
    }
}
