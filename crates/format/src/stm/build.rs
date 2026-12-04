//! Building streams from samples.

use alloc::vec;
use alloc::vec::Vec;

use sarkit_codec::{ByteOrder, DspDecoder, DspHistory, ImaDecoder, ImaState, pcm};

use super::{RegionInfo, SeekEntry, Stream, StreamInfo, Track, to_u32};
use crate::common::{Flavor, Reference, type_id};
use crate::error::{Error, ErrorKind, Result};
use crate::wav::{AdpcmInfo, Codec, align_loop, encode_channel, header, with_loop_tail};

/// The stream version retail files use.
pub const VERSION: u32 = 0x0202_0000;
/// The first stream version that stores the original loop points.
pub const VERSION_ORIGINAL_LOOP: u32 = 0x0203_0000;
/// Bytes per channel in each block of retail streams.
pub const BLOCK_BYTES: u32 = 0x2000;
/// Offset of the first block in the DATA block body, so samples start 0x20-aligned.
const SAMPLE_OFFSET: usize = 0x18;

/// What to build a stream from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamSpec<'a> {
    /// One sample buffer per channel, all the same length.
    pub channels: Vec<&'a [i16]>,
    /// Codec to encode with.
    pub codec: Codec,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Loop start and end in samples; without a loop the stream ends with the samples.
    pub loop_points: Option<(u32, u32)>,
    /// Tracks, or `None` for no track table, as in most retail streams.
    pub tracks: Option<Vec<Track>>,
    /// File family.
    pub flavor: Flavor,
    /// File version; version 2.2 and later store the region settings, and 2.3 and later the
    /// original loop points.
    pub version: u32,
    /// Loop points stored as the original ones in version 2.3, or `None` for the loop points
    /// before alignment, or 0 and the length without a loop.
    pub original_loop: Option<(u32, u32)>,
    /// Moves the loop start to a block boundary by repeating the start of the loop after its end.
    pub align_loop: bool,
    /// Stores 128 samples from the loop start after the loop end, as retail 3DS streams do; Wii U
    /// and Switch streams never store one.
    pub loop_tail: bool,
    /// Bytes per channel in each block, a multiple of 0x20.
    pub block_bytes: u32,
    /// Fills the seek table with the source samples before each block instead of the decoded ones,
    /// as SoundMaker does.
    pub seek_from_source: bool,
}

impl<'a> StreamSpec<'a> {
    /// A one-shot 3DS stream in the retail version with no track table.
    pub fn new(channels: Vec<&'a [i16]>, codec: Codec, sample_rate: u32) -> Self {
        Self {
            channels,
            codec,
            sample_rate,
            loop_points: None,
            tracks: None,
            flavor: Flavor::Ctr,
            version: VERSION,
            original_loop: None,
            align_loop: true,
            loop_tail: true,
            block_bytes: BLOCK_BYTES,
            seek_from_source: false,
        }
    }

    /// A one-shot 3DS stream laid out as SoundMaker writes it.
    pub fn sound_maker(channels: Vec<&'a [i16]>, codec: Codec, sample_rate: u32) -> Self {
        Self {
            seek_from_source: true,
            ..Self::new(channels, codec, sample_rate)
        }
    }

    /// Sets the loop.
    pub fn looped(mut self, start: u32, end: u32) -> Self {
        self.loop_points = Some((start, end));
        self
    }
}

/// Samples in a block of `bytes` bytes.
pub fn block_samples(codec: Codec, bytes: u32) -> u32 {
    match codec {
        Codec::Pcm8 => bytes,
        Codec::Pcm16 => bytes / 2,
        Codec::DspAdpcm => bytes / 8 * 14,
        Codec::ImaAdpcm => bytes * 2,
    }
}

/// Bytes up to and including the last sample of `samples`, without rounding to a whole frame.
fn used_bytes(codec: Codec, samples: usize) -> usize {
    match codec {
        Codec::Pcm8 => samples,
        Codec::Pcm16 => samples * 2,
        Codec::DspAdpcm => {
            let rest = samples % 14;
            samples / 14 * 8 + if rest == 0 { 0 } else { 1 + rest.div_ceil(2) }
        }
        Codec::ImaAdpcm => samples.div_ceil(2),
    }
}

fn invalid(what: &'static str) -> Error {
    Error::new(ErrorKind::Invalid(what), 0)
}

/// Bytes of the last block that hold encoded data: whole DSP-ADPCM frames, as retail streams store.
fn stored_bytes(codec: Codec, used: usize) -> usize {
    match codec {
        Codec::DspAdpcm => used.next_multiple_of(sarkit_codec::dsp::FRAME_BYTES),
        _ => used,
    }
}

/// Decodes what [`encode_channel`] produced, to read the history at each block start.
fn decode(codec: Codec, data: &[u8], adpcm: &AdpcmInfo, count: usize) -> Result<Vec<i16>> {
    let out = match (codec, adpcm) {
        (Codec::Pcm8, _) => pcm::decode_pcm8(data, count),
        (Codec::Pcm16, _) => pcm::decode_pcm16(data, ByteOrder::Little, count),
        (Codec::DspAdpcm, AdpcmInfo::Dsp(d)) => {
            DspDecoder::new(d.coefficients, DspHistory::default()).decode(data, count)
        }
        (Codec::ImaAdpcm, AdpcmInfo::Ima(i)) => ImaDecoder::new(ImaState {
            predictor: i.context.data,
            step_index: i.context.index,
        })
        .decode(data, count),
        _ => return Err(invalid("codec without its ADPCM settings")),
    };
    out.map_err(|_| invalid("encoded channel is too short"))
}

fn pad(data: &mut Vec<u8>, bytes: &[u8], to: usize) {
    data.extend_from_slice(bytes);
    data.resize(data.len() + to - bytes.len(), 0);
}

impl Stream {
    /// Encodes samples into a stream laid out as retail files are.
    pub fn build(spec: &StreamSpec<'_>) -> Result<Self> {
        let len = spec.channels.first().ok_or(invalid("no channels"))?.len();
        if spec.channels.iter().any(|c| c.len() != len) {
            return Err(invalid("channels differ in length"));
        }
        let channel_count =
            u8::try_from(spec.channels.len()).map_err(|_| invalid("too many channels"))?;
        let used = spec.tracks.iter().flatten().flat_map(|t| &t.channels);
        if used.into_iter().any(|&c| c >= channel_count) {
            return Err(invalid("track uses a missing channel"));
        }
        if spec.block_bytes == 0 || spec.block_bytes % 0x20 != 0 {
            return Err(invalid("block size is not a multiple of 0x20"));
        }
        let bsm = block_samples(spec.codec, spec.block_bytes);
        let endian = spec.flavor.endian();

        let loop_tail = spec.loop_tail && spec.flavor == Flavor::Ctr;
        let mut sources = Vec::with_capacity(spec.channels.len());
        let mut loop_points = spec.loop_points;
        for samples in &spec.channels {
            let (samples, points) = match spec.loop_points {
                Some((start, end)) if start >= end || end as usize > len => {
                    return Err(invalid("loop is outside the samples"));
                }
                Some((start, end)) if spec.align_loop => {
                    let (s, a, b) = align_loop(samples, start, end, bsm);
                    (s, Some((a, b)))
                }
                Some((start, end)) => (samples[..end as usize].to_vec(), Some((start, end))),
                None => (samples.to_vec(), None),
            };
            loop_points = points;
            sources.push(with_loop_tail(&samples, points, loop_tail));
        }
        let (loop_start, loop_end) = loop_points.unwrap_or((0, to_u32(len)?));
        if loop_end == 0 {
            return Err(invalid("no samples"));
        }
        let total = sources[0].len();
        let tail = total - loop_end as usize;

        let bsm_n = bsm as usize;
        let block_count = loop_end.div_ceil(bsm);
        let last_samples = loop_end - (block_count - 1) * bsm;
        let last_size = used_bytes(spec.codec, (last_samples as usize + tail).min(bsm_n));
        let last_padded = last_size.next_multiple_of(0x20);
        let full_end = block_count as usize * bsm_n;
        let overflow = total.saturating_sub(full_end);
        // Samples that end on a block boundary also get an entry for the block after it.
        let seek_blocks = block_count as usize + usize::from(total >= full_end);

        let mut encoded = Vec::with_capacity(sources.len());
        let mut adpcm = Vec::with_capacity(sources.len());
        let mut histories = Vec::with_capacity(sources.len());
        for samples in &sources {
            let loop_at = loop_points.map(|(s, _)| s as usize);
            let enc = encode_channel(samples, spec.codec, loop_at, endian);
            let before = if spec.seek_from_source {
                samples.clone()
            } else {
                decode(spec.codec, &enc.data, &enc.adpcm, total)?
            };
            histories.push(
                (0..seek_blocks)
                    .map(|k| {
                        let at = k * bsm_n;
                        let h = |back: usize| at.checked_sub(back).map_or(0, |i| before[i]);
                        SeekEntry {
                            history1: h(1),
                            history2: h(2),
                        }
                    })
                    .collect::<Vec<_>>(),
            );
            adpcm.push(enc.adpcm);
            encoded.push(enc.data);
        }

        let block_bytes = spec.block_bytes as usize;
        let mut data = vec![0; SAMPLE_OFFSET];
        for k in 0..block_count as usize {
            let last = k + 1 == block_count as usize;
            for ch in &encoded {
                let start = k * block_bytes;
                if last {
                    let end = (start + stored_bytes(spec.codec, last_size)).min(ch.len());
                    pad(&mut data, &ch[start..end], last_padded);
                } else {
                    data.extend_from_slice(&ch[start..start + block_bytes]);
                }
            }
        }
        if overflow > 0 {
            let size = used_bytes(spec.codec, overflow);
            for ch in &encoded {
                let start = block_count as usize * block_bytes;
                let end = (start + stored_bytes(spec.codec, size)).min(ch.len());
                pad(&mut data, &ch[start..end], size.next_multiple_of(0x20));
            }
        }
        let (major, minor, _) = spec.flavor.version_parts(spec.version);
        // Switch streams from version 6.1 store no seek table for PCM16.
        let has_seek =
            !(spec.flavor == Flavor::Nx && (major, minor) >= (6, 1) && spec.codec == Codec::Pcm16);
        let seek = if has_seek {
            (0..seek_blocks)
                .flat_map(|k| histories.iter().map(move |h| h[k]))
                .collect()
        } else {
            Vec::new()
        };
        let blocks: &[u16] = if has_seek {
            &[
                type_id::STREAM_INFO_BLOCK,
                type_id::STREAM_SEEK_BLOCK,
                type_id::STREAM_DATA_BLOCK,
            ]
        } else {
            &[type_id::STREAM_INFO_BLOCK, type_id::STREAM_DATA_BLOCK]
        };
        let has_region = (major, minor) >= (2, 2);
        // Wii U streams never store the original loop points.
        let has_original_loop = match spec.flavor {
            Flavor::Ctr => (major, minor) >= (2, 3),
            Flavor::Cafe => false,
            Flavor::Nx => major >= 4,
        };
        let has_checksum = spec.flavor == Flavor::Nx && major >= 5;
        let mut stream = Stream {
            header: header(spec.flavor, *b"STM", spec.version, blocks),
            info: StreamInfo {
                encoding: spec.codec as u8,
                loop_flag: u8::from(loop_points.is_some()),
                channel_count,
                region_count: 0,
                sample_rate: spec.sample_rate,
                loop_start,
                loop_end,
                block_count,
                block_size: spec.block_bytes,
                block_samples: bsm,
                last_block_size: to_u32(last_size)?,
                last_block_samples: last_samples,
                last_block_padded_size: to_u32(last_padded)?,
                seek_size: 4,
                seek_interval: bsm,
                sample_offset: SAMPLE_OFFSET as u32,
                region: has_region.then_some(RegionInfo {
                    size: 0x100,
                    reserved: 0,
                    reference: Reference {
                        type_id: 0,
                        reserved: 0,
                        offset: u32::MAX,
                    },
                }),
                original_loop: has_original_loop.then(|| {
                    spec.original_loop
                        .or(spec.loop_points)
                        .unwrap_or((0, len as u32))
                }),
                extra: has_checksum.then_some(0),
                no_tracks_type: 0,
            },
            tracks: spec.tracks.clone(),
            channels: adpcm,
            seek,
            regions: None,
            data,
        };
        stream.info.extra = stream.checksum()?;
        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(len: usize, phase: usize) -> Vec<i16> {
        (0..len)
            .map(|i| {
                let t = ((i + phase) % 120) as i32;
                let tri = if t < 60 {
                    t * 600 - 18000
                } else {
                    54000 - t * 600
                };
                tri as i16
            })
            .collect()
    }

    /// Channel `ch` decoded block by block from each block's seek entry.
    fn decode_blocks(s: &Stream, ch: u8) -> Vec<i16> {
        let AdpcmInfo::Dsp(d) = s.channels[usize::from(ch)] else {
            panic!("not DSP");
        };
        let mut out = Vec::new();
        for b in 0..s.info.block_count {
            let e = s.seek_entry(b, ch).unwrap();
            let n = if b + 1 == s.info.block_count {
                s.info.last_block_samples
            } else {
                s.info.block_samples
            };
            let history = DspHistory {
                history1: e.history1,
                history2: e.history2,
            };
            out.extend(
                DspDecoder::new(d.coefficients, history)
                    .decode(s.block(b, ch).unwrap(), n as usize)
                    .unwrap(),
            );
        }
        out
    }

    #[test]
    fn version_2_3_stores_the_original_loop() {
        let samples = tone(40_000, 0);
        let mut spec = StreamSpec::new(vec![&samples], Codec::DspAdpcm, 32000).looped(1000, 30_000);
        spec.version = VERSION_ORIGINAL_LOOP;
        let s = Stream::build(&spec).unwrap();
        assert_eq!(s.info.loop_start, 14336);
        assert_eq!(s.info.original_loop, Some((1000, 30_000)));
        let back = Stream::from_bytes(&s.to_bytes().unwrap()).unwrap();
        assert_eq!(back.info, s.info);

        let one_shot = StreamSpec {
            version: VERSION_ORIGINAL_LOOP,
            ..StreamSpec::new(vec![&samples], Codec::DspAdpcm, 32000)
        };
        assert_eq!(
            Stream::build(&one_shot).unwrap().info.original_loop,
            Some((0, 40_000))
        );
        assert_eq!(
            Stream::build(&StreamSpec::new(vec![&samples], Codec::DspAdpcm, 32000))
                .unwrap()
                .info
                .original_loop,
            None
        );
    }

    #[test]
    fn switch_version_4_stores_the_original_loop() {
        let samples = tone(40_000, 0);
        let mut spec = StreamSpec::new(vec![&samples], Codec::DspAdpcm, 48000).looped(1000, 30_000);
        spec.flavor = Flavor::Nx;
        spec.version = 0x0004_0000;
        let s = Stream::build(&spec).unwrap();
        assert!(s.info.region.is_some());
        assert_eq!(s.info.original_loop, Some((1000, 30_000)));
        let bytes = s.to_bytes().unwrap();
        assert_eq!(&bytes[..6], b"FSTM\xff\xfe");
        let back = Stream::from_bytes(&bytes).unwrap();
        assert_eq!(back.info, s.info);
        assert_eq!(back.header.version_parts(), Some((4, 0, 0)));
    }

    #[test]
    fn switch_version_5_stores_a_checksum() {
        let samples = tone(40_000, 0);
        let mut spec = StreamSpec::new(vec![&samples], Codec::DspAdpcm, 48000).looped(1000, 30_000);
        spec.flavor = Flavor::Nx;
        spec.version = 0x0005_0000;
        let s = Stream::build(&spec).unwrap();
        let bytes = s.to_bytes().unwrap();
        let back = Stream::from_bytes(&bytes).unwrap();
        assert_eq!(back.info, s.info);
        assert_eq!(back.header.version_parts(), Some((5, 0, 0)));
        assert_eq!(back.checksum().unwrap(), s.info.extra);

        let info = back.header.block(type_id::STREAM_INFO_BLOCK).unwrap();
        let pos = info.reference.offset as usize + 8 + 0x18 + 0x38 + 12 + 8;
        assert_eq!(bytes[pos - 8..pos], [0xE8, 0x03, 0, 0, 0x30, 0x75, 0, 0]);
        let mut zeroed = bytes.clone();
        zeroed[pos..pos + 4].fill(0);
        assert_eq!(
            bytes[pos..pos + 4],
            crate::common::crc32(&zeroed).to_be_bytes()
        );
    }

    #[test]
    fn switch_streams_store_no_loop_tail() {
        let samples = tone(5000, 0);
        let mut spec = StreamSpec::new(vec![&samples], Codec::Pcm16, 48000).looped(0, 5000);
        spec.flavor = Flavor::Nx;
        spec.version = 0x0006_0100;
        assert_eq!(Stream::build(&spec).unwrap().info.last_block_size, 904 * 2);
        spec.flavor = Flavor::Ctr;
        spec.version = VERSION;
        assert_eq!(
            Stream::build(&spec).unwrap().info.last_block_size,
            (904 + 128) * 2
        );
    }

    #[test]
    fn switch_version_6_1_pcm16_has_no_seek_block() {
        let samples = tone(40_000, 0);
        let build = |codec, version| {
            let mut spec = StreamSpec::new(vec![&samples], codec, 48000).looped(1000, 30_000);
            spec.flavor = Flavor::Nx;
            spec.version = version;
            Stream::build(&spec).unwrap()
        };
        let s = build(Codec::Pcm16, 0x0006_0100);
        assert!(s.seek.is_empty());
        assert!(s.header.block(type_id::STREAM_SEEK_BLOCK).is_none());
        let bytes = s.to_bytes().unwrap();
        let back = Stream::from_bytes(&bytes).unwrap();
        assert_eq!(
            (back.info, &back.seek, &back.data),
            (s.info, &s.seek, &s.data)
        );
        assert_eq!(back.checksum().unwrap(), s.info.extra);
        for (codec, version) in [(Codec::DspAdpcm, 0x0006_0100), (Codec::Pcm16, 0x0005_0000)] {
            let s = build(codec, version);
            assert!(s.header.block(type_id::STREAM_SEEK_BLOCK).is_some());
            assert!(!s.seek.is_empty());
        }
    }

    #[test]
    fn samples_ending_on_a_block_boundary_get_one_more_seek_entry() {
        let samples = tone(14336 * 2, 0);
        let mut spec = StreamSpec::new(vec![&samples], Codec::DspAdpcm, 48000).looped(0, 14336 * 2);
        spec.flavor = Flavor::Nx;
        spec.version = 0x0006_0100;
        let s = Stream::build(&spec).unwrap();
        assert_eq!((s.info.block_count, s.seek.len()), (2, 3));
        let back = Stream::from_bytes(&s.to_bytes().unwrap()).unwrap();
        assert_eq!(back.seek, s.seek);
    }

    #[test]
    fn dsp_stereo_stream_parses_back_and_decodes() {
        let (a, b) = (tone(40_000, 0), tone(40_000, 30));
        let spec = StreamSpec::new(vec![&a, &b], Codec::DspAdpcm, 32728).looped(20_000, 39_000);
        let s = Stream::build(&spec).unwrap();
        let bytes = s.to_bytes().unwrap();
        let back = Stream::from_bytes(&bytes).unwrap();
        assert_eq!(back.to_bytes().unwrap(), bytes);
        let i = back.info;
        assert_eq!(back.header.version, VERSION);
        assert!(i.region.is_some());
        assert_eq!(
            (i.block_size, i.block_samples, i.seek_interval),
            (0x2000, 14336, 14336)
        );
        // The loop start moves to the next block and the loop end with it.
        assert_eq!((i.loop_start, i.loop_end), (28672, 39_000 + 8672));
        assert_eq!(i.block_count, 4);
        assert_eq!(i.last_block_samples, i.loop_end - 3 * 14336);
        assert_eq!(i.last_block_padded_size % 0x20, 0);
        for ch in 0..2 {
            let src = if ch == 0 { &a } else { &b };
            let got = decode_blocks(&back, ch);
            assert_eq!(got.len(), i.loop_end as usize);
            let worst = got
                .iter()
                .zip(src.iter())
                .skip(14)
                .take(39_000 - 14)
                .map(|(x, y)| (i32::from(*x) - i32::from(*y)).abs())
                .max()
                .unwrap();
            assert!(worst < 2000, "channel {ch}: {worst}");
            // The unrolled part repeats the loop start.
            assert!(
                (39_000..i.loop_end as usize)
                    .all(
                        |p| (i32::from(got[p]) - i32::from(src[20_000 + p - 39_000])).abs() < 2000
                    )
            );
            let AdpcmInfo::Dsp(d) = back.channels[usize::from(ch)] else {
                panic!("not DSP");
            };
            let at = i.loop_start as usize;
            assert_eq!(
                (d.loop_context.history1, d.loop_context.history2),
                (got[at - 1], got[at - 2])
            );
        }
    }

    #[test]
    fn loop_tail_that_does_not_fit_adds_a_seek_block() {
        let a = tone(14336 * 2 - 40, 0);
        let spec = StreamSpec::new(vec![&a], Codec::DspAdpcm, 32000).looped(0, a.len() as u32);
        let s = Stream::build(&spec).unwrap();
        assert_eq!(s.info.block_count, 2);
        assert_eq!(s.info.last_block_size, 0x2000);
        assert_eq!(s.seek.len(), 3);
        // 88 samples spill over: 6 frames and 4 samples, padded to 0x20.
        assert_eq!(s.data.len(), 0x18 + 2 * 0x2000 + 0x40);
        let back = Stream::from_bytes(&s.to_bytes().unwrap()).unwrap();
        assert_eq!(back.seek.len(), 3);
    }

    #[test]
    fn last_block_counts_the_tail_without_frame_rounding() {
        let a = tone(5000, 0);
        let s = Stream::build(&StreamSpec::new(vec![&a], Codec::DspAdpcm, 32000).looped(0, 5000))
            .unwrap();
        // 5128 samples: 366 frames and 4 samples.
        assert_eq!(s.info.last_block_size, 366 * 8 + 3);
        assert_eq!(
            s.info.last_block_padded_size,
            (366 * 8 + 3usize).next_multiple_of(0x20) as u32
        );
        let one_shot = Stream::build(&StreamSpec::new(vec![&a], Codec::DspAdpcm, 32000)).unwrap();
        assert_eq!(one_shot.info.loop_flag, 0);
        assert_eq!(one_shot.info.last_block_size, 357 * 8 + 1 + 1);
    }

    #[test]
    fn sound_maker_seek_entries_hold_the_source() {
        let a = tone(40_050, 0);
        let spec = StreamSpec::sound_maker(vec![&a], Codec::DspAdpcm, 32000).looped(0, 40_050);
        let s = Stream::build(&spec).unwrap();
        for b in 1..s.info.block_count {
            let at = (b * s.info.block_samples) as usize;
            let e = s.seek_entry(b, 0).unwrap();
            assert_eq!((e.history1, e.history2), (a[at - 1], a[at - 2]));
        }
        // The last block stores its last frame whole.
        let last = s.block(s.info.block_count - 1, 0).unwrap();
        assert_eq!(last.len(), s.info.last_block_size as usize);
        let used = s.info.last_block_size as usize;
        let start = s.data.len() - s.info.last_block_padded_size as usize;
        let stored = &s.data[start..];
        assert_eq!(stored[..used], *last);
        assert!(
            stored[used..used.next_multiple_of(8)]
                .iter()
                .any(|&b| b != 0)
        );
    }

    #[test]
    fn pcm16_tracks_and_small_blocks() {
        let a = tone(3000, 0);
        let b = tone(3000, 7);
        let mut spec = StreamSpec::new(vec![&a, &b], Codec::Pcm16, 48000).looped(100, 3000);
        spec.block_bytes = 0x400;
        spec.tracks = Some(vec![Track {
            volume: 100,
            pan: 20,
            reserved: 0,
            channels: vec![0, 1],
        }]);
        let s = Stream::build(&spec).unwrap();
        assert_eq!(s.info.block_samples, 512);
        assert_eq!(s.info.loop_start, 512);
        let back = Stream::from_bytes(&s.to_bytes().unwrap()).unwrap();
        assert_eq!(back.tracks, spec.tracks);
        let block = back.block(1, 1).unwrap();
        let got = pcm::decode_pcm16(block, ByteOrder::Little, 512).unwrap();
        assert_eq!(got, b[512..1024]);
        let e = back.seek_entry(1, 0).unwrap();
        assert_eq!((e.history1, e.history2), (a[511], a[510]));
        spec.tracks.as_mut().unwrap()[0].channels.push(2);
        assert!(Stream::build(&spec).is_err());
    }

    #[test]
    fn bad_specs_fail() {
        let a = tone(100, 0);
        let mut spec = StreamSpec::new(vec![&a], Codec::DspAdpcm, 32000);
        spec.block_bytes = 0x30;
        assert!(Stream::build(&spec).is_err());
        assert!(Stream::build(&StreamSpec::new(vec![], Codec::Pcm16, 1)).is_err());
        assert!(Stream::build(&StreamSpec::new(vec![&a], Codec::Pcm16, 1).looped(5, 101)).is_err());
        assert!(Stream::build(&StreamSpec::new(vec![&[]], Codec::Pcm16, 1)).is_err());
    }
}
