//! Wave files (`CWAV` / `FWAV`): one sound in PCM or ADPCM form.

use alloc::vec::Vec;

use crate::common::{Reference, block_body, open_file, type_id, write_file};
use crate::error::{Context, Error, ErrorKind, Result};
use crate::reader::Reader;
use crate::writer::Writer;

mod build;

pub(crate) use build::header;
pub use build::{
    EncodedChannel, LOOP_TAIL, SOUND_MAKER_ALIGN, SOUND_MAKER_MIN_LOOP, SOUND_MAKER_VERSION,
    VERSION, WaveSpec, align_loop, encode_channel, unroll_loop, with_loop_tail,
};

/// Reference type of a channel info entry.
const CHANNEL_INFO: u16 = 0x7100;
/// Block alignment, from the start of the file.
const BLOCK_ALIGN: usize = 0x20;

/// Sample encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Codec {
    /// Signed 8-bit PCM.
    Pcm8,
    /// Signed 16-bit PCM.
    Pcm16,
    /// Nintendo DSP-ADPCM.
    DspAdpcm,
    /// IMA-ADPCM.
    ImaAdpcm,
}

impl Codec {
    /// The codec for a stored encoding value.
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Codec::Pcm8,
            1 => Codec::Pcm16,
            2 => Codec::DspAdpcm,
            3 => Codec::ImaAdpcm,
            _ => return None,
        })
    }

    /// Bytes needed for `frames` samples of one channel.
    pub fn data_size(self, frames: u32) -> usize {
        let n = frames as usize;
        match self {
            Codec::Pcm8 => n,
            Codec::Pcm16 => n * 2,
            Codec::DspAdpcm => n.div_ceil(14) * 8,
            Codec::ImaAdpcm => n.div_ceil(2),
        }
    }
}

/// DSP-ADPCM decoder state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct DspContext {
    /// Predictor and scale of the first frame.
    pub predictor_scale: u16,
    /// Previous sample.
    pub history1: i16,
    /// Sample before the previous one.
    pub history2: i16,
}

/// DSP-ADPCM settings of one channel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct DspAdpcmInfo {
    /// Eight coefficient pairs.
    pub coefficients: [i16; 16],
    /// State at the start.
    pub context: DspContext,
    /// State at the loop start.
    pub loop_context: DspContext,
    /// Padding at the end, kept as read.
    pub reserved: u16,
}

/// IMA-ADPCM decoder state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ImaContext {
    /// Predicted sample.
    pub data: i16,
    /// Step table index.
    pub index: u8,
    /// Padding, kept as read.
    pub reserved: u8,
}

/// IMA-ADPCM settings of one channel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ImaAdpcmInfo {
    /// State at the start.
    pub context: ImaContext,
    /// State at the loop start.
    pub loop_context: ImaContext,
}

/// ADPCM settings of a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AdpcmInfo {
    /// No settings; the null reference type is kept as read.
    None {
        /// Type of the null reference.
        type_id: u16,
    },
    /// DSP-ADPCM.
    Dsp(DspAdpcmInfo),
    /// IMA-ADPCM.
    Ima(ImaAdpcmInfo),
}

/// One channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Channel {
    /// Offset of the samples in the DATA block body.
    pub sample_offset: u32,
    /// ADPCM settings.
    pub adpcm: AdpcmInfo,
    /// Last field, kept as read.
    pub reserved: u32,
}

/// A wave file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Wave {
    /// The file header; block offsets and sizes are recomputed on write.
    pub header: crate::common::FileHeader,
    /// Stored encoding; see [`Codec::from_u8`].
    pub encoding: u8,
    /// Non-zero if the wave loops.
    pub loop_flag: u8,
    /// Padding after the loop flag, kept as read.
    pub reserved: u16,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Loop start in samples.
    pub loop_start: u32,
    /// Loop end in samples, which is also the length.
    pub loop_end: u32,
    /// Loop start before alignment on newer versions, otherwise 0.
    pub original_loop_start: u32,
    /// Channels.
    pub channels: Vec<Channel>,
    /// The DATA block body.
    pub data: Vec<u8>,
}

pub(crate) fn read_dsp_context(r: &mut Reader<'_>) -> Result<DspContext> {
    Ok(DspContext {
        predictor_scale: r.u16()?,
        history1: r.i16()?,
        history2: r.i16()?,
    })
}

fn read_ima_context(r: &mut Reader<'_>) -> Result<ImaContext> {
    Ok(ImaContext {
        data: r.i16()?,
        index: r.u8()?,
        reserved: r.u8()?,
    })
}

impl AdpcmInfo {
    /// Reads the settings that `reference` points at, with offsets counted from `base`.
    pub(crate) fn read(r: &Reader<'_>, reference: Reference, base: usize) -> Result<Self> {
        let Some(p) = reference.target(base) else {
            return Ok(AdpcmInfo::None {
                type_id: reference.type_id,
            });
        };
        let mut a = r.at(p)?;
        Ok(match reference.type_id {
            type_id::DSP_ADPCM_INFO => {
                let mut coefficients = [0i16; 16];
                for c in &mut coefficients {
                    *c = a.i16()?;
                }
                AdpcmInfo::Dsp(DspAdpcmInfo {
                    coefficients,
                    context: read_dsp_context(&mut a)?,
                    loop_context: read_dsp_context(&mut a)?,
                    reserved: a.u16()?,
                })
            }
            type_id::IMA_ADPCM_INFO => AdpcmInfo::Ima(ImaAdpcmInfo {
                context: read_ima_context(&mut a)?,
                loop_context: read_ima_context(&mut a)?,
            }),
            _ => return Err(a.error(ErrorKind::Invalid("unknown ADPCM info type"))),
        })
    }

    /// Size in bytes when written.
    pub(crate) fn size(&self) -> usize {
        match self {
            AdpcmInfo::None { .. } => 0,
            AdpcmInfo::Dsp(_) => 0x2e,
            AdpcmInfo::Ima(_) => 8,
        }
    }

    /// The reference to these settings when they sit `offset` bytes away.
    pub(crate) fn reference(&self, offset: u32) -> Reference {
        match self {
            AdpcmInfo::None { type_id } => Reference {
                type_id: *type_id,
                reserved: 0,
                offset: u32::MAX,
            },
            AdpcmInfo::Dsp(_) => Reference::new(type_id::DSP_ADPCM_INFO, offset),
            AdpcmInfo::Ima(_) => Reference::new(type_id::IMA_ADPCM_INFO, offset),
        }
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            AdpcmInfo::None { .. } => {}
            AdpcmInfo::Dsp(d) => {
                for c in d.coefficients {
                    w.i16(c);
                }
                for c in [d.context, d.loop_context] {
                    w.u16(c.predictor_scale);
                    w.i16(c.history1);
                    w.i16(c.history2);
                }
                w.u16(d.reserved);
            }
            AdpcmInfo::Ima(d) => {
                for c in [d.context, d.loop_context] {
                    w.i16(c.data);
                    w.u8(c.index);
                    w.u8(c.reserved);
                }
            }
        }
    }
}

fn read_channel(body: &Reader<'_>, at: usize) -> Result<Channel> {
    let mut r = body.at(at)?;
    let sample = Reference::read(&mut r)?;
    if sample.type_id != type_id::SAMPLE_DATA || sample.is_null() {
        return Err(r.error_at(at, ErrorKind::Invalid("bad sample reference")));
    }
    let adpcm_ref = Reference::read(&mut r)?;
    let reserved = r.u32()?;
    let adpcm = AdpcmInfo::read(body, adpcm_ref, at)?;
    Ok(Channel {
        sample_offset: sample.offset,
        adpcm,
        reserved,
    })
}

impl Wave {
    /// Parses a wave file; only files in the standard layout are accepted.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let (header, blocks) = open_file(bytes, b"WAV", *b"CWAV")?;
        let [
            (type_id::WAVE_INFO_BLOCK, info),
            (type_id::WAVE_DATA_BLOCK, data),
        ] = blocks.as_slice()
        else {
            return Err(Error::new(
                ErrorKind::Invalid("expected INFO and DATA blocks"),
                0,
            ));
        };
        let body = block_body(info, *b"INFO").context("INFO")?;
        let mut r = body.at(0)?;
        let encoding = r.u8()?;
        let loop_flag = r.u8()?;
        let reserved = r.u16()?;
        let sample_rate = r.u32()?;
        let loop_start = r.u32()?;
        let loop_end = r.u32()?;
        let original_loop_start = r.u32()?;
        let table = r.pos();
        let count = r.u32()? as usize;
        r.check_count(count, Reference::SIZE)?;
        let mut channels = Vec::with_capacity(count);
        for i in 0..count {
            let reference = Reference::read(&mut r)?;
            let at = match reference.target(table) {
                Some(at) if reference.type_id == CHANNEL_INFO => at,
                _ => return Err(r.error(ErrorKind::Invalid("bad channel reference"))),
            };
            channels.push(
                read_channel(&body, at)
                    .context(("channel", i))
                    .context("INFO")?,
            );
        }
        let data = block_body(data, *b"DATA").context("DATA")?.data().to_vec();
        let wave = Wave {
            header,
            encoding,
            loop_flag,
            reserved,
            sample_rate,
            loop_start,
            loop_end,
            original_loop_start,
            channels,
            data,
        };
        if wave.to_bytes()? != bytes {
            return Err(Error::new(
                ErrorKind::Invalid("wave is not in the standard layout"),
                0,
            ));
        }
        Ok(wave)
    }

    /// Writes the file in the standard layout.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let endian = self.header.endian;
        let mut w = Writer::new(endian);
        w.bytes(b"INFO");
        let size = w.reserve_u32();
        w.u8(self.encoding);
        w.u8(self.loop_flag);
        w.u16(self.reserved);
        w.u32(self.sample_rate);
        w.u32(self.loop_start);
        w.u32(self.loop_end);
        w.u32(self.original_loop_start);
        let table = w.pos();
        let count = self.channels.len();
        w.u32(to_u32(count)?);
        for i in 0..count {
            Reference::new(CHANNEL_INFO, to_u32(4 + count * 8 + i * 0x14)?).write(&mut w);
        }
        let infos = table + 4 + count * 8;
        let mut adpcm_at = infos + count * 0x14;
        for (i, ch) in self.channels.iter().enumerate() {
            Reference::new(type_id::SAMPLE_DATA, ch.sample_offset).write(&mut w);
            let at = infos + i * 0x14;
            ch.adpcm.reference(to_u32(adpcm_at - at)?).write(&mut w);
            adpcm_at += ch.adpcm.size();
            w.u32(ch.reserved);
        }
        for ch in &self.channels {
            ch.adpcm.write(&mut w);
        }
        let info_start = usize::from(self.header.header_size);
        w.pad_to(
            (info_start + w.pos()).next_multiple_of(BLOCK_ALIGN) - info_start,
            0,
        )?;
        w.patch_offset(size, 0)?;

        let mut data = Writer::new(endian);
        data.bytes(b"DATA");
        data.u32(to_u32(8 + self.data.len())?);
        data.bytes(&self.data);
        write_file(&self.header, &[w.as_slice(), data.as_slice()])
    }

    /// The codec, if the encoding is known.
    pub fn codec(&self) -> Option<Codec> {
        Codec::from_u8(self.encoding)
    }

    /// True if the wave loops.
    pub fn looped(&self) -> bool {
        self.loop_flag != 0
    }

    /// The encoded samples of a channel.
    pub fn samples(&self, channel: usize) -> Option<&[u8]> {
        let start = self.channels.get(channel)?.sample_offset as usize;
        let len = self.codec()?.data_size(self.loop_end);
        self.data.get(start..start.checked_add(len)?)
    }
}

fn to_u32(v: usize) -> Result<u32> {
    u32::try_from(v).map_err(|_| Error::new(ErrorKind::Invalid("wave too large"), 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{FileHeader, SizedReference};
    use crate::reader::Endian;
    use alloc::vec;

    fn sample(endian: Endian, adpcm: AdpcmInfo, encoding: u8) -> Wave {
        let magic = if endian == Endian::Little {
            *b"CWAV"
        } else {
            *b"FWAV"
        };
        Wave {
            header: FileHeader {
                magic,
                endian,
                header_size: 0x40,
                version: 0x0201_0000,
                file_size: 0,
                reserved: 0,
                blocks: vec![
                    SizedReference::new(type_id::WAVE_INFO_BLOCK, 0, 0),
                    SizedReference::new(type_id::WAVE_DATA_BLOCK, 0, 0),
                ],
                padding: vec![0; 0x14],
            },
            encoding,
            loop_flag: 1,
            reserved: 0,
            sample_rate: 32000,
            loop_start: 0,
            loop_end: 28,
            original_loop_start: 0,
            channels: vec![
                Channel {
                    sample_offset: 0x18,
                    adpcm,
                    reserved: 0,
                },
                Channel {
                    sample_offset: 0x38,
                    adpcm,
                    reserved: 0,
                },
            ],
            data: (0..0x80).map(|i| i as u8).collect(),
        }
    }

    #[test]
    fn round_trip_each_codec() {
        let dsp = AdpcmInfo::Dsp(DspAdpcmInfo {
            coefficients: core::array::from_fn(|i| i as i16 - 8),
            context: DspContext {
                predictor_scale: 0x5c,
                history1: 0,
                history2: 0,
            },
            loop_context: DspContext {
                predictor_scale: 0x4c,
                history1: 0x1c76,
                history2: -2,
            },
            reserved: 0,
        });
        let ima = AdpcmInfo::Ima(ImaAdpcmInfo {
            context: ImaContext {
                data: -5,
                index: 0x1a,
                reserved: 0,
            },
            loop_context: ImaContext::default(),
        });
        let pcm = AdpcmInfo::None { type_id: 0 };
        for endian in [Endian::Little, Endian::Big] {
            for (adpcm, encoding, len) in [(dsp, 2, 16), (ima, 3, 14), (pcm, 1, 56)] {
                let wave = sample(endian, adpcm, encoding);
                let bytes = wave.to_bytes().unwrap();
                let back = Wave::from_bytes(&bytes).unwrap();
                assert_eq!(
                    back,
                    Wave {
                        header: back.header.clone(),
                        ..wave
                    }
                );
                assert_eq!(back.samples(1).unwrap().len(), len);
                assert_eq!(back.samples(1).unwrap()[0], 0x38);
                assert!(back.samples(2).is_none());
            }
        }
    }

    #[test]
    fn rejects_bad_input() {
        let wave = sample(Endian::Little, AdpcmInfo::None { type_id: 0 }, 1);
        let bytes = wave.to_bytes().unwrap();
        for len in 0..bytes.len() {
            assert!(Wave::from_bytes(&bytes[..len]).is_err());
        }
        let mut seed = 0x2545_f491u32;
        for _ in 0..2000 {
            let mut b = bytes.clone();
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let i = (seed >> 8) as usize % 0xa0;
            b[i] ^= (seed >> 24) as u8 | 1;
            let _ = Wave::from_bytes(&b);
        }
    }
}
