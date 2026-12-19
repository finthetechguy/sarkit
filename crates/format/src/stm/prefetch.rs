//! Stream prefetch files (`FSTP`): the start of a stream, kept in memory so playback can begin before the stream
//! file is read.

use alloc::vec::Vec;

use super::{
    ALIGN, Region, Stream, StreamInfo, Track, read_head, read_regions, to_u32, write_head,
    write_regions,
};
use crate::common::{
    FileHeader, FileKind, Reference, SizedReference, block_body, open_file, type_id, write_file,
};
use crate::error::{Context, Error, ErrorKind, Result};
use crate::reader::Reader;
use crate::wav::{AdpcmInfo, Codec};
use crate::writer::Writer;

/// Size of one prefetch data entry.
const ENTRY_SIZE: usize = 20;

/// The number of stream blocks that retail prefetch files hold.
pub const PREFETCH_BLOCKS: u32 = 5;

/// Size of the file header written by [`StreamPrefetch::from_stream`].
const HEADER_SIZE: u16 = 0x40;

/// One piece of prefetched sample data.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PrefetchData {
    /// The first sample frame it holds.
    pub start_frame: u32,
    /// Reserved word after the size.
    pub reserved: u32,
    /// The sample data, in the stream's block layout.
    pub data: Vec<u8>,
}

/// A parsed stream prefetch file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamPrefetch {
    /// The file header.
    pub header: FileHeader,
    /// The stream settings, as in the stream file.
    pub info: StreamInfo,
    /// Tracks, or `None` if the INFO block has no track table.
    pub tracks: Option<Vec<Track>>,
    /// Codec settings of each channel.
    pub channels: Vec<AdpcmInfo>,
    /// Regions, or `None` if the file has no REGN block.
    pub regions: Option<Vec<Region>>,
    /// The PDAT block entries.
    pub prefetch: Vec<PrefetchData>,
}

/// The blocks of a prefetch file: INFO, REGN if present, and PDAT.
type Blocks<'a, 'b> = (&'b Reader<'a>, Option<&'b Reader<'a>>, &'b Reader<'a>);

fn prefetch_blocks<'a, 'b>(blocks: &'b [(u16, Reader<'a>)]) -> Result<Blocks<'a, 'b>> {
    use type_id::{STREAM_INFO_BLOCK, STREAM_PREFETCH_DATA_BLOCK, STREAM_REGION_BLOCK};
    match blocks {
        [
            (STREAM_INFO_BLOCK, info),
            (STREAM_PREFETCH_DATA_BLOCK, pdat),
        ] => Ok((info, None, pdat)),
        [
            (STREAM_INFO_BLOCK, info),
            (STREAM_REGION_BLOCK, regn),
            (STREAM_PREFETCH_DATA_BLOCK, pdat),
        ] => Ok((info, Some(regn), pdat)),
        _ => Err(Error::new(
            ErrorKind::Invalid("expected INFO, an optional REGN and PDAT blocks"),
            0,
        )),
    }
}

fn read_prefetch(block: &Reader<'_>) -> Result<Vec<PrefetchData>> {
    let body = block_body(block, *b"PDAT")?;
    let mut r = body.at(0)?;
    let count = r.u32()? as usize;
    r.check_count(count, ENTRY_SIZE)?;
    (0..count)
        .map(|i| {
            let entry = 4 + i * ENTRY_SIZE;
            let start_frame = r.u32()?;
            let size = r.u32()? as usize;
            let reserved = r.u32()?;
            let reference = Reference::read(&mut r)?;
            let at = match reference.target(entry) {
                Some(at) if reference.type_id == 0 => at,
                _ => return Err(r.error(ErrorKind::Invalid("bad prefetch data reference"))),
            };
            Ok(PrefetchData {
                start_frame,
                reserved,
                data: body.at(at)?.bytes(size)?.to_vec(),
            })
        })
        .collect::<Result<Vec<_>>>()
        .context("PDAT")
}

/// The PDAT block in the standard layout, given where it starts in the file.
fn write_prefetch(header: &FileHeader, start: usize, entries: &[PrefetchData]) -> Result<Writer> {
    let align = header.flavor().map_or(ALIGN, |f| f.file_align());
    let mut w = Writer::new(header.endian);
    w.bytes(b"PDAT");
    let size = w.reserve_u32();
    w.u32(to_u32(entries.len())?);
    let mut at = start + 12 + entries.len() * ENTRY_SIZE;
    for (i, e) in entries.iter().enumerate() {
        let entry = start + 12 + i * ENTRY_SIZE;
        at = at.next_multiple_of(align);
        w.u32(e.start_frame);
        w.u32(to_u32(e.data.len())?);
        w.u32(e.reserved);
        Reference::new(0, to_u32(at - entry)?).write(&mut w);
        at += e.data.len();
    }
    for e in entries {
        w.pad_to((start + w.pos()).next_multiple_of(align) - start, 0)?;
        w.bytes(&e.data);
    }
    w.pad_to((start + w.pos()).next_multiple_of(ALIGN) - start, 0)?;
    w.patch_offset(size, 0)?;
    Ok(w)
}

impl StreamPrefetch {
    /// The prefetch file of `stream` as file `version`: the first `blocks` blocks of its data, or all of them if it
    /// has fewer, with the stream's settings.
    pub fn from_stream(stream: &Stream, version: u32, blocks: u32) -> Result<Self> {
        let bad = |what| Error::new(ErrorKind::Invalid(what), 0);
        let flavor = stream
            .header
            .flavor()
            .ok_or_else(|| bad("unknown stream family"))?;
        let info = stream.info;
        let channels = usize::from(info.channel_count);
        let count = blocks.min(info.block_count) as usize;
        let size = match count {
            0 => 0,
            n if n == info.block_count as usize => {
                (n - 1) * info.block_size as usize * channels
                    + info.last_block_padded_size as usize * channels
            }
            n => n * info.block_size as usize * channels,
        };
        let start = info.sample_offset as usize;
        let data = stream
            .data
            .get(start..start + size)
            .ok_or_else(|| bad("stream data is shorter than its blocks"))?
            .to_vec();
        let mut kinds = alloc::vec![type_id::STREAM_INFO_BLOCK];
        if stream.regions.is_some() {
            kinds.push(type_id::STREAM_REGION_BLOCK);
        }
        kinds.push(type_id::STREAM_PREFETCH_DATA_BLOCK);
        let header = FileHeader {
            magic: FileKind::StreamPrefetch.magic(flavor),
            endian: stream.header.endian,
            header_size: HEADER_SIZE,
            version,
            file_size: 0,
            reserved: 0,
            padding: alloc::vec![0; usize::from(HEADER_SIZE) - 0x14 - kinds.len() * 12],
            blocks: kinds
                .into_iter()
                .map(|k| SizedReference::new(k, 0, 0))
                .collect(),
        };
        let mut file = StreamPrefetch {
            header,
            info,
            tracks: stream.tracks.clone(),
            channels: stream.channels.clone(),
            regions: stream.regions.clone(),
            prefetch: alloc::vec![PrefetchData {
                start_frame: 0,
                reserved: 0,
                data,
            }],
        };
        // The sample reference points at the prefetched data, from the start of the file.
        let (head, _) = write_head(
            &file.header,
            &file.info,
            file.tracks.as_deref(),
            &file.channels,
            &[],
        )?;
        let regions = file
            .regions
            .as_ref()
            .map(|r| write_regions(&file.header, &file.info, r))
            .transpose()?;
        let pdat = usize::from(HEADER_SIZE)
            + head.as_slice().len()
            + regions.as_ref().map_or(0, |r| r.as_slice().len());
        file.info.sample_offset =
            to_u32((pdat + 12 + ENTRY_SIZE).next_multiple_of(flavor.file_align()))?;
        Ok(file)
    }

    /// Whether the file version is one seen in real files, so its layout is known.
    pub fn version_known(&self) -> bool {
        matches!(
            self.header.version_parts(),
            Some((2, 1, 0) | (4, 0, 0) | (5, 1, 0))
        )
    }

    /// Parses a stream prefetch file; only files in the standard layout are accepted.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let (header, blocks) = open_file(bytes, b"STP", *b"FSTP")?;
        let (info_block, regn_block, pdat) = prefetch_blocks(&blocks)?;
        let (info, tracks, channels, _) = read_head(info_block, None, 0, false)?;
        let regions = regn_block.map(|b| read_regions(b, &info)).transpose()?;
        let prefetch = read_prefetch(pdat)?;
        let file = StreamPrefetch {
            header,
            info,
            tracks,
            channels,
            regions,
            prefetch,
        };
        if file.to_bytes()? != bytes {
            return Err(Error::new(
                ErrorKind::Invalid("stream prefetch file is not in the standard layout"),
                0,
            ));
        }
        Ok(file)
    }

    /// Writes the file in the standard layout.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let (w, _) = write_head(
            &self.header,
            &self.info,
            self.tracks.as_deref(),
            &self.channels,
            &[],
        )?;
        let r = self
            .regions
            .as_ref()
            .map(|regions| write_regions(&self.header, &self.info, regions))
            .transpose()?;
        let start = usize::from(self.header.header_size)
            + w.as_slice().len()
            + r.as_ref().map_or(0, |r| r.as_slice().len());
        let p = write_prefetch(&self.header, start, &self.prefetch)?;
        let blocks: Vec<&[u8]> = [Some(&w), r.as_ref(), Some(&p)]
            .into_iter()
            .flatten()
            .map(Writer::as_slice)
            .collect();
        write_file(&self.header, &blocks)
    }

    /// The codec, if the encoding is known.
    pub fn codec(&self) -> Option<Codec> {
        Codec::from_u8(self.info.encoding)
    }
}

#[cfg(test)]
mod tests {
    use super::super::RegionInfo;
    use super::*;
    use crate::common::SizedReference;
    use crate::reader::Endian;
    use crate::wav::{DspAdpcmInfo, DspContext};
    use alloc::vec;

    fn sample(regions: bool) -> StreamPrefetch {
        let mut blocks = vec![SizedReference::new(type_id::STREAM_INFO_BLOCK, 0, 0)];
        if regions {
            blocks.push(SizedReference::new(type_id::STREAM_REGION_BLOCK, 0, 0));
        }
        blocks.push(SizedReference::new(
            type_id::STREAM_PREFETCH_DATA_BLOCK,
            0,
            0,
        ));
        let context = DspContext {
            predictor_scale: 0x17,
            history1: 3,
            history2: -3,
        };
        StreamPrefetch {
            header: FileHeader {
                magic: *b"FSTP",
                endian: Endian::Little,
                header_size: 0x40,
                version: 0x0005_0100,
                file_size: 0,
                reserved: 0,
                blocks,
                padding: vec![0; 0x40 - 0x14 - 12 * (2 + usize::from(regions))],
            },
            info: StreamInfo {
                encoding: 2,
                loop_flag: 1,
                channel_count: 1,
                region_count: u8::from(regions),
                sample_rate: 48000,
                loop_start: 0,
                loop_end: 0x1000,
                block_count: 2,
                block_size: 0x2000,
                block_samples: 0x3800,
                last_block_size: 0x100,
                last_block_samples: 0x1c0,
                last_block_padded_size: 0x100,
                seek_size: 4,
                seek_interval: 0x3800,
                sample_offset: 0x180,
                region: Some(RegionInfo {
                    size: 0x100,
                    reserved: 0,
                    reference: Reference::new(0, 0x18),
                }),
                original_loop: Some((0, 0x1000)),
                extra: Some(0x1234_5678),
                no_tracks_type: 0,
            },
            tracks: None,
            channels: vec![AdpcmInfo::Dsp(DspAdpcmInfo {
                coefficients: core::array::from_fn(|i| i as i16),
                context,
                loop_context: context,
                reserved: 0,
            })],
            regions: regions.then(|| {
                vec![Region {
                    start: 0,
                    end: 0x1000,
                    contexts: vec![context],
                    flags: 1,
                    name: b"LoopStart".to_vec(),
                }]
            }),
            prefetch: vec![PrefetchData {
                start_frame: 0,
                reserved: 0,
                data: (0..0x2000).map(|i| i as u8).collect(),
            }],
        }
    }

    #[test]
    fn round_trip() {
        for regions in [false, true] {
            let file = sample(regions);
            let bytes = file.to_bytes().unwrap();
            let back = StreamPrefetch::from_bytes(&bytes).unwrap();
            assert_eq!(
                back,
                StreamPrefetch {
                    header: back.header.clone(),
                    ..file
                }
            );
            let pdat = back.header.blocks.last().unwrap().reference.offset as usize;
            let at = pdat + 12 + 12;
            let offset = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
            assert_eq!((pdat + 12 + offset) % 0x40, 0);
            assert_eq!(back.codec(), Some(Codec::DspAdpcm));
        }
    }

    /// A stream with the settings of [`sample`] and two blocks of data.
    fn stream(regions: bool) -> Stream {
        let p = sample(regions);
        let mut blocks = vec![SizedReference::new(type_id::STREAM_INFO_BLOCK, 0, 0)];
        if regions {
            blocks.push(SizedReference::new(type_id::STREAM_SEEK_BLOCK, 0, 0));
            blocks.push(SizedReference::new(type_id::STREAM_REGION_BLOCK, 0, 0));
        }
        blocks.push(SizedReference::new(type_id::STREAM_DATA_BLOCK, 0, 0));
        let mut info = p.info;
        info.sample_offset = 0x18;
        Stream {
            header: FileHeader {
                magic: *b"FSTM",
                version: 0x0006_0100,
                header_size: 0x60,
                padding: vec![0; 0x60 - 0x14 - 12 * blocks.len()],
                blocks,
                ..p.header
            },
            info,
            tracks: None,
            channels: p.channels,
            seek: match regions {
                true => vec![super::super::SeekEntry::default(); 2],
                false => Vec::new(),
            },
            regions: p.regions,
            data: (0..0x18 + 0x2000 + 0x100).map(|i| (i / 3) as u8).collect(),
        }
    }

    #[test]
    fn from_stream_takes_the_first_blocks() {
        for regions in [false, true] {
            let s = Stream::from_bytes(&stream(regions).to_bytes().unwrap()).unwrap();
            for (blocks, len) in [(5, 0x2100), (2, 0x2100), (1, 0x2000), (0, 0)] {
                let p = StreamPrefetch::from_stream(&s, 0x0005_0100, blocks).unwrap();
                let bytes = p.to_bytes().unwrap();
                let back = StreamPrefetch::from_bytes(&bytes).unwrap();
                assert_eq!(back.info, p.info);
                assert_eq!(back.prefetch, p.prefetch);
                assert_eq!(&bytes[..4], b"FSTP");
                let data = &p.prefetch[0].data;
                assert_eq!(data.len(), len);
                assert_eq!(data[..], s.data[0x18..0x18 + len]);
                let at = p.info.sample_offset as usize;
                assert_eq!(at % 0x40, 0);
                assert_eq!(bytes[at..at + len], data[..]);
                assert_eq!(
                    StreamInfo {
                        sample_offset: 0x18,
                        ..p.info
                    },
                    s.info
                );
                assert_eq!(p.regions, s.regions);
            }
        }
    }

    #[test]
    fn rejects_bad_input() {
        let bytes = sample(false).to_bytes().unwrap();
        for len in 0..bytes.len().min(0x200) {
            assert!(StreamPrefetch::from_bytes(&bytes[..len]).is_err());
        }
        let back = StreamPrefetch::from_bytes(&bytes).unwrap();
        let count_at = back.header.blocks[1].reference.offset as usize + 8;
        let mut bad = bytes.clone();
        bad[count_at..count_at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(StreamPrefetch::from_bytes(&bad).is_err());
    }
}
