//! Stream files (`CSTM` / `FSTM`): long sounds stored in interleaved blocks.

use alloc::vec::Vec;
use core::ops::Range;

use crate::common::{
    FileHeader, Flavor, Reference, block_body, crc32, open_file, type_id, write_file,
};
use crate::error::{Context, Error, ErrorKind, Result};
use crate::reader::{Endian, Reader};
use crate::wav::{AdpcmInfo, Codec, DspContext, read_dsp_context};
use crate::writer::Writer;

mod build;
mod prefetch;

pub use build::{BLOCK_BYTES, StreamSpec, VERSION, VERSION_ORIGINAL_LOOP, block_samples};
pub use prefetch::{PREFETCH_BLOCKS, PrefetchData, StreamPrefetch};

/// Reference type of the stream info.
const STREAM_INFO: u16 = 0x4100;
/// Reference type of a track info entry.
const TRACK_INFO: u16 = 0x4101;
/// Reference type of a channel info entry.
const CHANNEL_INFO: u16 = 0x4102;
/// Block alignment, from the start of the file.
const ALIGN: usize = 0x20;

/// Settings of the whole stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct StreamInfo {
    /// Stored encoding; see [`Codec::from_u8`].
    pub encoding: u8,
    /// Non-zero if the stream loops.
    pub loop_flag: u8,
    /// Number of channels.
    pub channel_count: u8,
    /// Number of regions, which is zero when there is no REGN block.
    pub region_count: u8,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Loop start in samples.
    pub loop_start: u32,
    /// Loop end in samples, which is also the length.
    pub loop_end: u32,
    /// Number of blocks.
    pub block_count: u32,
    /// Bytes per channel in each block but the last.
    pub block_size: u32,
    /// Samples per block.
    pub block_samples: u32,
    /// Bytes per channel in the last block, without padding.
    pub last_block_size: u32,
    /// Samples in the last block.
    pub last_block_samples: u32,
    /// Bytes per channel in the last block, with padding.
    pub last_block_padded_size: u32,
    /// Bytes of seek data per channel and block.
    pub seek_size: u32,
    /// Samples between seek entries.
    pub seek_interval: u32,
    /// Offset of the first block in the DATA block body.
    pub sample_offset: u32,
    /// Region settings, which version 2.2 files add after the sample reference.
    pub region: Option<RegionInfo>,
    /// Loop start and end before the loop was moved to a block boundary, which version 2.3 files
    /// add after the region settings.
    pub original_loop: Option<(u32, u32)>,
    /// Checksum that version 5.0 files add after the original loop points; see
    /// [`Stream::checksum`].
    pub extra: Option<u32>,
    /// Type of the track table reference when there is no track table, kept as read.
    pub no_tracks_type: u16,
}

/// Region settings of a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RegionInfo {
    /// Size of one region entry.
    pub size: u16,
    /// Padding, kept as read.
    pub reserved: u16,
    /// Reference to the region table in the REGN block body, or null when there is none.
    pub reference: Reference,
}

/// A named sample range of a stream, with the ADPCM history of each channel at its start.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Region {
    /// First sample.
    pub start: u32,
    /// Sample after the last one.
    pub end: u32,
    /// DSP-ADPCM state of each channel at `start`.
    pub contexts: Vec<DspContext>,
    /// Value after the 16 context slots, kept as read; 0 when the entry is too small to hold it.
    pub flags: u32,
    /// Name bytes without NUL padding, empty for unnamed regions.
    pub name: Vec<u8>,
}

const REGION_NAME_AT: usize = 0xc0;
const REGION_NAME_LEN: usize = 0x40;

/// Where `Region::flags` sits in a region entry: after start, end and 16 context slots.
const REGION_FLAGS_AT: usize = 8 + 16 * 6;

/// Size of the region settings when written.
const REGION_INFO_SIZE: usize = 12;
/// Size of the original loop points when written.
const ORIGINAL_LOOP_SIZE: usize = 8;
/// Size of the extra value when written.
const EXTRA_SIZE: usize = 4;

/// A track: a group of channels played together.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Track {
    /// Volume.
    pub volume: u8,
    /// Pan, where 64 is the centre.
    pub pan: u8,
    /// Padding, kept as read.
    pub reserved: u16,
    /// Indices of the channels in this track.
    pub channels: Vec<u8>,
}

/// ADPCM history of one channel at the start of a block.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct SeekEntry {
    /// Previous sample.
    pub history1: i16,
    /// Sample before the previous one.
    pub history2: i16,
}

/// A stream file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Stream {
    /// The file header; block offsets and sizes are recomputed on write.
    pub header: FileHeader,
    /// Stream settings.
    pub info: StreamInfo,
    /// Tracks, or `None` if the file has no track table.
    pub tracks: Option<Vec<Track>>,
    /// ADPCM settings of each channel.
    pub channels: Vec<AdpcmInfo>,
    /// Seek entries, block by block and channel by channel inside each block; empty when the
    /// header lists no SEEK block.
    pub seek: Vec<SeekEntry>,
    /// Regions, or `None` if the file has no REGN block.
    pub regions: Option<Vec<Region>>,
    /// The DATA block body.
    pub data: Vec<u8>,
}

fn read_stream_info(r: &mut Reader<'_>) -> Result<StreamInfo> {
    let mut info = StreamInfo {
        encoding: r.u8()?,
        loop_flag: r.u8()?,
        channel_count: r.u8()?,
        region_count: r.u8()?,
        sample_rate: r.u32()?,
        loop_start: r.u32()?,
        loop_end: r.u32()?,
        block_count: r.u32()?,
        block_size: r.u32()?,
        block_samples: r.u32()?,
        last_block_size: r.u32()?,
        last_block_samples: r.u32()?,
        last_block_padded_size: r.u32()?,
        seek_size: r.u32()?,
        seek_interval: r.u32()?,
        sample_offset: 0,
        region: None,
        original_loop: None,
        extra: None,
        no_tracks_type: 0,
    };
    let sample = Reference::read(r)?;
    if sample.type_id != type_id::SAMPLE_DATA || sample.is_null() {
        return Err(r.error(ErrorKind::Invalid("bad sample reference")));
    }
    info.sample_offset = sample.offset;
    Ok(info)
}

fn write_stream_info(i: &StreamInfo, w: &mut Writer) {
    w.u8(i.encoding);
    w.u8(i.loop_flag);
    w.u8(i.channel_count);
    w.u8(i.region_count);
    for v in [
        i.sample_rate,
        i.loop_start,
        i.loop_end,
        i.block_count,
        i.block_size,
        i.block_samples,
        i.last_block_size,
        i.last_block_samples,
        i.last_block_padded_size,
        i.seek_size,
        i.seek_interval,
    ] {
        w.u32(v);
    }
    Reference::new(type_id::SAMPLE_DATA, i.sample_offset).write(w);
    if let Some(region) = i.region {
        w.u16(region.size);
        w.u16(region.reserved);
        region.reference.write(w);
    }
    if let Some((start, end)) = i.original_loop {
        w.u32(start);
        w.u32(end);
    }
    if let Some(extra) = i.extra {
        w.u32(extra);
    }
}

fn read_region(r: &mut Reader<'_>) -> Result<RegionInfo> {
    Ok(RegionInfo {
        size: r.u16()?,
        reserved: r.u16()?,
        reference: Reference::read(r)?,
    })
}

/// Size of the stream info when written.
const STREAM_INFO_SIZE: usize = 0x38;

/// Reads a reference table and returns the target of each entry.
fn read_ref_table(r: &Reader<'_>, at: usize, expected: u16) -> Result<Vec<usize>> {
    let mut c = r.at(at)?;
    let count = c.u32()? as usize;
    c.check_count(count, Reference::SIZE)?;
    (0..count)
        .map(|_| {
            let reference = Reference::read(&mut c)?;
            match reference.target(at) {
                Some(t) if reference.type_id == expected => Ok(t),
                _ => Err(c.error(ErrorKind::Invalid("bad table reference"))),
            }
        })
        .collect()
}

fn read_track(r: &Reader<'_>, at: usize) -> Result<Track> {
    let mut c = r.at(at)?;
    let volume = c.u8()?;
    let pan = c.u8()?;
    let reserved = c.u16()?;
    let table = Reference::read(&mut c)?;
    let channels = match table.target(at) {
        Some(t) if table.type_id == type_id::BYTE_TABLE => {
            let mut c = r.at(t)?;
            let count = c.u32()? as usize;
            c.bytes(count)?.to_vec()
        }
        _ => return Err(c.error(ErrorKind::Invalid("bad channel table reference"))),
    };
    Ok(Track {
        volume,
        pan,
        reserved,
        channels,
    })
}

impl Track {
    fn size(&self) -> usize {
        12 + (4 + self.channels.len()).next_multiple_of(4)
    }
}

/// The parsed INFO and SEEK blocks: stream info, tracks, channels and seek entries.
type Head = (
    StreamInfo,
    Option<Vec<Track>>,
    Vec<AdpcmInfo>,
    Vec<SeekEntry>,
);

/// Reads the INFO and SEEK block bodies, given the size of the DATA block body; `extra` reads
/// the seek entries of one more block, as some encoders write.
fn read_head(
    info: &Reader<'_>,
    seek: Option<&Reader<'_>>,
    data_len: usize,
    extra: bool,
) -> Result<Head> {
    let body = block_body(info, *b"INFO").context("INFO")?;
    let mut r = body.at(0)?;
    let info_ref = Reference::read(&mut r)?;
    let tracks_ref = Reference::read(&mut r)?;
    let channels_ref = Reference::read(&mut r)?;
    let mut info = match info_ref.target(0) {
        Some(at) if info_ref.type_id == STREAM_INFO => {
            let mut r = body.at(at)?;
            let mut info = read_stream_info(&mut r).context("INFO")?;
            // The region settings are there when the next table leaves room for them.
            let next = tracks_ref.target(0).or(channels_ref.target(0));
            let room = |size| next.is_some_and(|n| n >= at + STREAM_INFO_SIZE + size);
            if room(REGION_INFO_SIZE) {
                info.region = Some(read_region(&mut r).context("INFO")?);
            }
            if room(REGION_INFO_SIZE + ORIGINAL_LOOP_SIZE) {
                info.original_loop = Some((r.u32()?, r.u32()?));
            }
            if room(REGION_INFO_SIZE + ORIGINAL_LOOP_SIZE + EXTRA_SIZE) {
                info.extra = Some(r.u32()?);
            }
            info
        }
        _ => {
            return Err(r.error_at(0, ErrorKind::Invalid("bad stream info reference")))
                .context("INFO");
        }
    };
    let tracks = match tracks_ref.target(0) {
        Some(at) => Some(
            read_ref_table(&body, at, TRACK_INFO)?
                .into_iter()
                .enumerate()
                .map(|(i, t)| read_track(&body, t).context(("track", i)))
                .collect::<Result<Vec<_>>>()
                .context("INFO")?,
        ),
        None => {
            info.no_tracks_type = tracks_ref.type_id;
            None
        }
    };
    let mut channels = Vec::new();
    if let Some(at) = channels_ref.target(0) {
        for (i, t) in read_ref_table(&body, at, CHANNEL_INFO)?
            .into_iter()
            .enumerate()
        {
            let reference = Reference::read(&mut body.at(t)?)?;
            channels.push(
                AdpcmInfo::read(&body, reference, t)
                    .context(("channel", i))
                    .context("INFO")?,
            );
        }
    }
    let Some(seek) = seek else {
        return Ok((info, tracks, channels, Vec::new()));
    };
    let seek_body = block_body(seek, *b"SEEK").context("SEEK")?;
    let mut s = seek_body.at(0)?;
    let entries =
        (info.seek_blocks(data_len) + usize::from(extra)) * usize::from(info.channel_count);
    s.check_count(entries, 4).context("SEEK")?;
    let seek = (0..entries)
        .map(|_| {
            Ok(SeekEntry {
                history1: s.i16()?,
                history2: s.i16()?,
            })
        })
        .collect::<Result<Vec<_>>>()
        .context("SEEK")?;
    Ok((info, tracks, channels, seek))
}

/// The INFO and SEEK blocks of a stream in the standard layout, with no SEEK block when the
/// header lists none.
fn write_head(
    header: &FileHeader,
    info: &StreamInfo,
    tracks: Option<&[Track]>,
    channels: &[AdpcmInfo],
    seek: &[SeekEntry],
) -> Result<(Writer, Option<Writer>)> {
    let endian = header.endian;
    let start = usize::from(header.header_size);
    let mut w = Writer::new(endian);
    w.bytes(b"INFO");
    let size = w.reserve_u32();
    let body = w.pos();

    let has_tracks = tracks.is_some();
    let tracks = tracks.unwrap_or(&[]);
    let region = match (info.region, info.original_loop, info.extra) {
        (None, None, None) => 0,
        (Some(_), None, None) => REGION_INFO_SIZE,
        (Some(_), Some(_), None) => REGION_INFO_SIZE + ORIGINAL_LOOP_SIZE,
        (Some(_), Some(_), Some(_)) => REGION_INFO_SIZE + ORIGINAL_LOOP_SIZE + EXTRA_SIZE,
        (None, Some(_), _) => {
            return Err(Error::new(
                ErrorKind::Invalid("original loop points need region settings"),
                0,
            ));
        }
        (_, None, Some(_)) => {
            return Err(Error::new(
                ErrorKind::Invalid("extra value needs original loop points"),
                0,
            ));
        }
    };
    let track_table = 0x18 + STREAM_INFO_SIZE + region;
    let channel_table = if has_tracks {
        track_table + 4 + tracks.len() * Reference::SIZE
    } else {
        track_table
    };
    let track_infos = channel_table + 4 + channels.len() * Reference::SIZE;
    let channel_infos = track_infos + tracks.iter().map(Track::size).sum::<usize>();
    let adpcm_infos = channel_infos + channels.len() * Reference::SIZE;

    Reference::new(STREAM_INFO, 0x18).write(&mut w);
    if has_tracks {
        Reference::new(type_id::REFERENCE_TABLE, to_u32(track_table)?)
    } else {
        Reference {
            type_id: info.no_tracks_type,
            reserved: 0,
            offset: u32::MAX,
        }
    }
    .write(&mut w);
    Reference::new(type_id::REFERENCE_TABLE, to_u32(channel_table)?).write(&mut w);
    write_stream_info(info, &mut w);

    if has_tracks {
        w.u32(to_u32(tracks.len())?);
        let mut at = track_infos;
        for t in tracks {
            Reference::new(TRACK_INFO, to_u32(at - track_table)?).write(&mut w);
            at += t.size();
        }
    }
    w.u32(to_u32(channels.len())?);
    for i in 0..channels.len() {
        let at = channel_infos + i * Reference::SIZE;
        Reference::new(CHANNEL_INFO, to_u32(at - channel_table)?).write(&mut w);
    }
    for t in tracks {
        w.u8(t.volume);
        w.u8(t.pan);
        w.u16(t.reserved);
        Reference::new(type_id::BYTE_TABLE, 12).write(&mut w);
        w.u32(to_u32(t.channels.len())?);
        w.bytes(&t.channels);
        w.align(4, 0);
    }
    let mut adpcm = adpcm_infos;
    for (i, ch) in channels.iter().enumerate() {
        let at = channel_infos + i * Reference::SIZE;
        ch.reference(to_u32(adpcm - at)?).write(&mut w);
        adpcm += ch.size();
    }
    for ch in channels {
        ch.write(&mut w);
    }
    if w.pos() - body != adpcm {
        return Err(Error::new(
            ErrorKind::Invalid("INFO layout mismatch"),
            w.pos(),
        ));
    }
    w.pad_to((start + w.pos()).next_multiple_of(ALIGN) - start, 0)?;
    w.patch_offset(size, 0)?;

    if header.block(type_id::STREAM_SEEK_BLOCK).is_none() {
        if !seek.is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid("seek entries need a SEEK block"),
                0,
            ));
        }
        return Ok((w, None));
    }
    let seek_start = start + w.pos();
    let mut s = Writer::new(endian);
    s.bytes(b"SEEK");
    let seek_size = s.reserve_u32();
    for e in seek {
        s.i16(e.history1);
        s.i16(e.history2);
    }
    s.pad_to(
        (seek_start + s.pos()).next_multiple_of(ALIGN) - seek_start,
        0,
    )?;
    s.patch_offset(seek_size, 0)?;
    Ok((w, Some(s)))
}

/// Where the region table starts in the REGN block body and the size of one entry.
fn region_layout(info: &StreamInfo) -> Result<(usize, usize)> {
    let bad = |what| Error::new(ErrorKind::Invalid(what), 0);
    let region = info
        .region
        .ok_or_else(|| bad("regions need region settings"))?;
    let at = region
        .reference
        .target(0)
        .ok_or_else(|| bad("null region reference"))?;
    let size = usize::from(region.size);
    if size < 8 + 6 * usize::from(info.channel_count) {
        return Err(bad("region entry too small"));
    }
    Ok((at, size))
}

/// Reads the REGN block.
fn read_regions(block: &Reader<'_>, info: &StreamInfo) -> Result<Vec<Region>> {
    let body = block_body(block, *b"REGN")?;
    let (at, size) = region_layout(info)?;
    let count = usize::from(info.region_count);
    (0..count)
        .map(|i| {
            let entry = at + i * size;
            let mut r = body.at(entry)?;
            Ok(Region {
                start: r.u32()?,
                end: r.u32()?,
                contexts: (0..info.channel_count)
                    .map(|_| read_dsp_context(&mut r))
                    .collect::<Result<_>>()?,
                flags: if size >= REGION_FLAGS_AT + 4 {
                    body.at(entry + REGION_FLAGS_AT)?.u32()?
                } else {
                    0
                },
                name: if size >= REGION_NAME_AT + REGION_NAME_LEN {
                    let field = body.at(entry + REGION_NAME_AT)?.bytes(REGION_NAME_LEN)?;
                    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
                    field[..end].to_vec()
                } else {
                    Vec::new()
                },
            })
        })
        .collect::<Result<Vec<_>>>()
        .context("REGN")
}

/// The REGN block in the standard layout.
fn write_regions(header: &FileHeader, info: &StreamInfo, regions: &[Region]) -> Result<Writer> {
    let (at, size) = region_layout(info)?;
    let bad = |what| Error::new(ErrorKind::Invalid(what), 0);
    if regions.len() != usize::from(info.region_count) {
        return Err(bad("region count does not match"));
    }
    let mut w = Writer::new(header.endian);
    w.bytes(b"REGN");
    let block_size = w.reserve_u32();
    w.pad_to(8 + at, 0)?;
    for region in regions {
        if region.contexts.len() != usize::from(info.channel_count) {
            return Err(bad("region context count does not match"));
        }
        let entry = w.pos();
        w.u32(region.start);
        w.u32(region.end);
        for c in &region.contexts {
            w.u16(c.predictor_scale);
            w.i16(c.history1);
            w.i16(c.history2);
        }
        if size >= REGION_FLAGS_AT + 4 {
            w.pad_to(entry + REGION_FLAGS_AT, 0)?;
            w.u32(region.flags);
        } else if region.flags != 0 {
            return Err(bad("region entry too small for flags"));
        }
        if !region.name.is_empty() {
            if size < REGION_NAME_AT + REGION_NAME_LEN {
                return Err(bad("region entry too small for name"));
            }
            if region.name.len() > REGION_NAME_LEN || region.name.contains(&0) {
                return Err(bad("invalid region name"));
            }
            w.pad_to(entry + REGION_NAME_AT, 0)?;
            w.bytes(&region.name);
        }
        w.pad_to(entry + size, 0)?;
    }
    w.pad_to(w.pos().next_multiple_of(ALIGN), 0)?;
    w.patch_offset(block_size, 0)?;
    Ok(w)
}

/// The blocks of a stream: INFO, SEEK and REGN if present, and DATA.
type Blocks<T> = (T, Option<T>, Option<T>, T);

/// Splits the blocks of a stream into INFO, SEEK if present, REGN if present, and DATA.
fn stream_blocks<T: Copy>(blocks: &[(u16, T)]) -> Result<Blocks<T>> {
    use type_id::{STREAM_DATA_BLOCK, STREAM_INFO_BLOCK, STREAM_REGION_BLOCK, STREAM_SEEK_BLOCK};
    match blocks {
        // PCM streams may have no SEEK block, as they need no ADPCM history.
        [(STREAM_INFO_BLOCK, info), (STREAM_DATA_BLOCK, data)] => Ok((*info, None, None, *data)),
        [
            (STREAM_INFO_BLOCK, info),
            (STREAM_SEEK_BLOCK, seek),
            (STREAM_DATA_BLOCK, data),
        ] => Ok((*info, Some(*seek), None, *data)),
        [
            (STREAM_INFO_BLOCK, info),
            (STREAM_SEEK_BLOCK, seek),
            (STREAM_REGION_BLOCK, regn),
            (STREAM_DATA_BLOCK, data),
        ] => Ok((*info, Some(*seek), Some(*regn), *data)),
        _ => Err(Error::new(
            ErrorKind::Invalid("expected INFO, an optional SEEK, an optional REGN and DATA blocks"),
            0,
        )),
    }
}

impl Stream {
    /// Parses a stream file; only files in the standard layout are accepted.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let (header, blocks) = open_file(bytes, b"STM", *b"CSTM")?;
        let refs: Vec<_> = blocks.iter().map(|(t, b)| (*t, b)).collect();
        let (info_block, seek_block, regn_block, data) = stream_blocks(&refs)?;
        let data = block_body(data, *b"DATA").context("DATA")?.data().to_vec();
        let (info, tracks, channels, seek) = read_head(info_block, seek_block, data.len(), false)?;
        let regions = regn_block.map(|b| read_regions(b, &info)).transpose()?;
        let mut stream = Stream {
            header,
            info,
            tracks,
            channels,
            seek,
            regions,
            data,
        };
        if stream.to_bytes()? == bytes {
            return Ok(stream);
        }
        let extra = seek_block.map(|b| read_head(info_block, Some(b), stream.data.len(), true));
        if let Some(Ok((.., seek))) = extra {
            stream.seek = seek;
            if stream.to_bytes()? == bytes {
                return Ok(stream);
            }
        }
        Err(Error::new(
            ErrorKind::Invalid("stream is not in the standard layout"),
            0,
        ))
    }

    /// Writes the file in the standard layout.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let (w, s) = write_head(
            &self.header,
            &self.info,
            self.tracks.as_deref(),
            &self.channels,
            &self.seek,
        )?;
        let mut d = Writer::new(self.header.endian);
        d.bytes(b"DATA");
        d.u32(to_u32(8 + self.data.len())?);
        d.bytes(&self.data);
        let r = self
            .regions
            .as_ref()
            .map(|regions| write_regions(&self.header, &self.info, regions))
            .transpose()?;
        let blocks: Vec<&[u8]> = [Some(&w), s.as_ref(), r.as_ref(), Some(&d)]
            .into_iter()
            .flatten()
            .map(Writer::as_slice)
            .collect();
        write_file(&self.header, &blocks)
    }

    /// Whether the file version is one seen in real files, so its layout is known.
    pub fn version_known(&self) -> bool {
        match (self.header.flavor(), self.header.version_parts()) {
            (Some(Flavor::Ctr), Some((major, _, _))) => major == 2,
            (Some(_), Some(v)) => matches!(v, (3..=5, 0, 0) | (6, 1, 0)),
            _ => false,
        }
    }

    /// The checksum that version 5.0 files store in [`StreamInfo::extra`], or `None` if the
    /// stream has no such field: the CRC-32 of the whole file with the field set to zero, stored
    /// big-endian.
    pub fn checksum(&self) -> Result<Option<u32>> {
        if self.info.extra.is_none() {
            return Ok(None);
        }
        let mut bytes = self.to_bytes()?;
        let header = FileHeader::read(&mut Reader::new(&bytes, Endian::Little))?;
        let info = header
            .block(type_id::STREAM_INFO_BLOCK)
            .ok_or_else(|| Error::new(ErrorKind::Invalid("no INFO block"), 0))?;
        let at = info.reference.offset as usize
            + 8
            + 0x18
            + STREAM_INFO_SIZE
            + REGION_INFO_SIZE
            + ORIGINAL_LOOP_SIZE;
        bytes[at..at + EXTRA_SIZE].fill(0);
        let crc = crc32(&bytes).to_be_bytes();
        Ok(Some(match header.endian {
            Endian::Little => u32::from_le_bytes(crc),
            Endian::Big => u32::from_be_bytes(crc),
        }))
    }

    /// The codec, if the encoding is known.
    pub fn codec(&self) -> Option<Codec> {
        Codec::from_u8(self.info.encoding)
    }

    /// True if the stream loops.
    pub fn looped(&self) -> bool {
        self.info.loop_flag != 0
    }

    /// The encoded data of one channel in one block, without padding.
    pub fn block(&self, index: u32, channel: u8) -> Option<&[u8]> {
        self.data.get(self.info.block_range(index, channel)?)
    }

    /// The seek entry of one channel at the start of a block.
    pub fn seek_entry(&self, index: u32, channel: u8) -> Option<SeekEntry> {
        seek_entry(&self.info, &self.seek, index, channel)
    }
}

fn seek_entry(info: &StreamInfo, seek: &[SeekEntry], index: u32, channel: u8) -> Option<SeekEntry> {
    if channel >= info.channel_count {
        return None;
    }
    let i = (index as usize)
        .checked_mul(usize::from(info.channel_count))?
        .checked_add(usize::from(channel))?;
    seek.get(i).copied()
}

impl StreamInfo {
    /// Blocks with a seek entry: one more than the block count when the DATA block body
    /// holds samples past the last block, as when a loop tail does not fit in it.
    pub fn seek_blocks(&self, data_len: usize) -> usize {
        let blocks = self.block_count as usize;
        let channels = usize::from(self.channel_count);
        let end = (self.sample_offset as usize)
            .saturating_add(
                blocks
                    .saturating_sub(1)
                    .saturating_mul(self.block_size as usize)
                    .saturating_mul(channels),
            )
            .saturating_add((self.last_block_padded_size as usize).saturating_mul(channels));
        if blocks > 0 && data_len > end {
            blocks + 1
        } else {
            blocks
        }
    }

    /// Where block `index` lies in the DATA block body, all channels together, without the padding of the last channel.
    pub fn block_span(&self, index: u32) -> Option<Range<usize>> {
        if index >= self.block_count || self.channel_count == 0 {
            return None;
        }
        let channels = usize::from(self.channel_count);
        let stride = (self.block_size as usize).checked_mul(channels)?;
        let start =
            (self.sample_offset as usize).checked_add(stride.checked_mul(index as usize)?)?;
        let len = if index + 1 == self.block_count {
            (self.last_block_padded_size as usize)
                .checked_mul(channels - 1)?
                .checked_add(self.last_block_size as usize)?
        } else {
            stride
        };
        Some(start..start.checked_add(len)?)
    }

    /// Where the data of `channel` in block `index` lies in the DATA block body, without padding.
    pub fn block_range(&self, index: u32, channel: u8) -> Option<Range<usize>> {
        if channel >= self.channel_count {
            return None;
        }
        let span = self.block_span(index)?;
        let (size, len) = if index + 1 == self.block_count {
            (self.last_block_padded_size, self.last_block_size)
        } else {
            (self.block_size, self.block_size)
        };
        let start = span
            .start
            .checked_add((size as usize).checked_mul(usize::from(channel))?)?;
        Some(start..start.checked_add(len as usize)?)
    }
}

/// Everything of a stream file but its sample data, for playing it block by block.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StreamHeader {
    /// The file header.
    pub header: FileHeader,
    /// Stream settings.
    pub info: StreamInfo,
    /// Tracks, or `None` if the file has no track table.
    pub tracks: Option<Vec<Track>>,
    /// ADPCM settings of each channel.
    pub channels: Vec<AdpcmInfo>,
    /// Seek entries, block by block and channel by channel inside each block.
    pub seek: Vec<SeekEntry>,
    /// Regions, or `None` if the file has no REGN block.
    pub regions: Option<Vec<Region>>,
    /// Offset of the DATA block body from the start of the file.
    pub data_offset: u32,
    /// Size of the DATA block body in bytes.
    pub data_size: u32,
}

impl StreamHeader {
    /// How many leading bytes of the file [`StreamHeader::from_prefix`] needs.
    ///
    /// While `bytes` does not hold the whole file header, the answer may cover only that
    /// header, so ask again once that many bytes are read; the answer is final when it is
    /// no more than `bytes.len()`.
    pub fn prefix_len(bytes: &[u8]) -> Result<usize> {
        const FIXED: usize = FileHeader::FIXED_SIZE;
        if bytes.len() < FIXED {
            return Ok(FIXED);
        }
        let endian = Endian::from_bom([bytes[4], bytes[5]])
            .ok_or_else(|| Error::new(ErrorKind::Invalid("bad byte order mark"), 4))?;
        let header_size = usize::from(Reader::new(bytes, endian).at(6)?.u16()?);
        if bytes.len() < header_size.max(FIXED) {
            return Ok(header_size.max(FIXED));
        }
        let header = FileHeader::read(&mut Reader::new(bytes, Endian::Little)).context("header")?;
        let data = header
            .block(type_id::STREAM_DATA_BLOCK)
            .ok_or_else(|| Error::new(ErrorKind::Invalid("no DATA block"), 0))?;
        Ok(data.reference.offset as usize + 8)
    }

    /// Parses the header, INFO, SEEK and REGN blocks from the first [`StreamHeader::prefix_len`]
    /// bytes of a stream file; the file must be in the standard layout.
    pub fn from_prefix(bytes: &[u8]) -> Result<Self> {
        let header = FileHeader::read(&mut Reader::new(bytes, Endian::Little)).context("header")?;
        if &header.magic[1..] != b"STM" {
            return Err(Error::new(
                ErrorKind::BadMagic {
                    expected: *b"CSTM",
                    found: header.magic,
                },
                0,
            ));
        }
        let refs: Vec<_> = header
            .blocks
            .iter()
            .map(|b| (b.reference.type_id, b))
            .collect();
        let (info, seek, regn, data) = stream_blocks(&refs)?;
        let mut pos = usize::from(header.header_size);
        for (i, b) in header.blocks.iter().enumerate() {
            let at = b.reference.offset as usize;
            if at != pos || (b.size as usize) < 8 {
                return Err(Error::new(
                    ErrorKind::Invalid("blocks are not back to back"),
                    at,
                ))
                .context(("block", i));
            }
            pos = at + b.size as usize;
        }
        if header.file_size as usize != pos {
            return Err(Error::new(
                ErrorKind::Invalid("file size does not match"),
                pos,
            ));
        }
        let file = Reader::new(bytes, header.endian);
        let info_block = file.sub(info.reference.offset as usize, info.size as usize)?;
        let seek_block = seek
            .map(|b| file.sub(b.reference.offset as usize, b.size as usize))
            .transpose()?;
        let regn_block = regn
            .map(|b| file.sub(b.reference.offset as usize, b.size as usize))
            .transpose()?;
        let data_at = data.reference.offset as usize;
        let mut d = file.sub(data_at, 8).context("DATA")?;
        d.expect_magic(*b"DATA").context("DATA")?;
        if d.u32()? != data.size {
            return Err(d.error_at(4, ErrorKind::Invalid("block size does not match")))
                .context("DATA");
        }
        let data_len = data.size as usize - 8;
        let (stream_info, tracks, channels, mut seek_entries) =
            read_head(&info_block, seek_block.as_ref(), data_len, false)?;
        let regions = match &regn_block {
            Some(b) => {
                let regions = read_regions(b, &stream_info)?;
                if write_regions(&header, &stream_info, &regions)?.as_slice() != b.data() {
                    return Err(Error::new(
                        ErrorKind::Invalid("stream is not in the standard layout"),
                        0,
                    ));
                }
                Some(regions)
            }
            None => None,
        };
        let standard = |seek: &[SeekEntry]| -> Result<bool> {
            let (w, s) = write_head(&header, &stream_info, tracks.as_deref(), &channels, seek)?;
            Ok(w.as_slice() == info_block.data()
                && s.as_ref().map(Writer::as_slice) == seek_block.as_ref().map(Reader::data))
        };
        if !standard(&seek_entries)? {
            match read_head(&info_block, seek_block.as_ref(), data_len, true) {
                Ok((.., seek)) if standard(&seek)? => seek_entries = seek,
                _ => {
                    return Err(Error::new(
                        ErrorKind::Invalid("stream is not in the standard layout"),
                        0,
                    ));
                }
            }
        }
        Ok(StreamHeader {
            data_offset: to_u32(data_at + 8)?,
            data_size: data.size - 8,
            header,
            info: stream_info,
            tracks,
            channels,
            seek: seek_entries,
            regions,
        })
    }

    /// The codec, if the encoding is known.
    pub fn codec(&self) -> Option<Codec> {
        Codec::from_u8(self.info.encoding)
    }

    /// True if the stream loops.
    pub fn looped(&self) -> bool {
        self.info.loop_flag != 0
    }

    /// The seek entry of one channel at the start of a block.
    pub fn seek_entry(&self, index: u32, channel: u8) -> Option<SeekEntry> {
        seek_entry(&self.info, &self.seek, index, channel)
    }
}

fn to_u32(v: usize) -> Result<u32> {
    u32::try_from(v).map_err(|_| Error::new(ErrorKind::Invalid("stream too large"), 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::SizedReference;
    use crate::wav::{DspAdpcmInfo, DspContext};
    use alloc::vec;

    fn sample(endian: Endian, tracks: bool) -> Stream {
        let magic = if endian == Endian::Little {
            *b"CSTM"
        } else {
            *b"FSTM"
        };
        let dsp = |n: i16| {
            AdpcmInfo::Dsp(DspAdpcmInfo {
                coefficients: core::array::from_fn(|i| i as i16 * n),
                context: DspContext {
                    predictor_scale: 0x17,
                    history1: 0,
                    history2: 0,
                },
                loop_context: DspContext {
                    predictor_scale: 0x22,
                    history1: n,
                    history2: -n,
                },
                reserved: 0,
            })
        };
        let data_len = 0x18 + 2 * 0x20 * 2 + 2 * 0x20;
        Stream {
            header: FileHeader {
                magic,
                endian,
                header_size: 0x40,
                version: 0x0200_0000,
                file_size: 0,
                reserved: 0,
                blocks: vec![
                    SizedReference::new(type_id::STREAM_INFO_BLOCK, 0, 0),
                    SizedReference::new(type_id::STREAM_SEEK_BLOCK, 0, 0),
                    SizedReference::new(type_id::STREAM_DATA_BLOCK, 0, 0),
                ],
                padding: vec![0; 8],
            },
            info: StreamInfo {
                encoding: 2,
                loop_flag: 1,
                channel_count: 2,
                region_count: 0,
                sample_rate: 32000,
                loop_start: 14,
                loop_end: 140,
                block_count: 3,
                block_size: 0x20,
                block_samples: 56,
                last_block_size: 0x10,
                last_block_samples: 28,
                last_block_padded_size: 0x20,
                seek_size: 4,
                seek_interval: 56,
                sample_offset: 0x18,
                region: None,
                original_loop: None,
                extra: None,
                no_tracks_type: if tracks { 0 } else { type_id::REFERENCE_TABLE },
            },
            tracks: tracks.then(|| {
                vec![Track {
                    volume: 127,
                    pan: 64,
                    reserved: 0,
                    channels: vec![0, 1],
                }]
            }),
            channels: vec![dsp(1), dsp(2)],
            seek: (0..6)
                .map(|i| SeekEntry {
                    history1: i,
                    history2: -i,
                })
                .collect(),
            regions: None,
            data: (0..data_len).map(|i| i as u8).collect(),
        }
    }

    #[test]
    fn round_trip() {
        for endian in [Endian::Little, Endian::Big] {
            for tracks in [true, false] {
                let stream = sample(endian, tracks);
                let bytes = stream.to_bytes().unwrap();
                let back = Stream::from_bytes(&bytes).unwrap();
                assert_eq!(
                    back,
                    Stream {
                        header: back.header.clone(),
                        ..stream
                    }
                );
                assert_eq!(back.header.blocks[0].reference.offset, 0x40);
                assert_eq!(back.header.blocks[1].reference.offset % 0x20, 0);
                assert_eq!(back.header.blocks[2].reference.offset % 0x20, 0);
                assert_eq!(back.codec(), Some(Codec::DspAdpcm));
                assert!(back.looped());
            }
        }
    }

    #[test]
    fn region_settings_round_trip() {
        for tracks in [true, false] {
            let mut stream = sample(Endian::Little, tracks);
            stream.header.version = 0x0202_0000;
            stream.info.region = Some(RegionInfo {
                size: 0x100,
                reserved: 0,
                reference: Reference {
                    type_id: 0,
                    reserved: 0,
                    offset: u32::MAX,
                },
            });
            stream.info.no_tracks_type = 0;
            let bytes = stream.to_bytes().unwrap();
            let back = Stream::from_bytes(&bytes).unwrap();
            assert_eq!(back.info, stream.info);
            assert_eq!(back.tracks, stream.tracks);

            stream.header.version = 0x0203_0000;
            stream.info.original_loop = Some((5, 131));
            let bytes = stream.to_bytes().unwrap();
            let back = Stream::from_bytes(&bytes).unwrap();
            assert_eq!(back.info, stream.info);
            assert_eq!(back.tracks, stream.tracks);
            assert_eq!(back.to_bytes().unwrap(), bytes);

            stream.info.extra = Some(0x970D_DAD8);
            let bytes = stream.to_bytes().unwrap();
            let back = Stream::from_bytes(&bytes).unwrap();
            assert_eq!(back.info, stream.info);
            assert_eq!(back.tracks, stream.tracks);
            assert_eq!(back.to_bytes().unwrap(), bytes);
        }
        let mut stream = sample(Endian::Little, false);
        stream.info.original_loop = Some((0, 140));
        assert!(stream.to_bytes().is_err());
        stream.info.original_loop = None;
        stream.info.extra = Some(1);
        assert!(stream.to_bytes().is_err());
    }

    fn with_regions(endian: Endian) -> Stream {
        let mut stream = sample(endian, true);
        stream.header.version = 0x0005_0000;
        stream.header.header_size = 0x60;
        stream.header.padding = vec![0; 0x1c];
        stream
            .header
            .blocks
            .insert(2, SizedReference::new(type_id::STREAM_REGION_BLOCK, 0, 0));
        stream.info.region = Some(RegionInfo {
            size: 0x100,
            reserved: 0,
            reference: Reference::new(0, 0x18),
        });
        stream.info.original_loop = Some((14, 140));
        stream.info.extra = Some(7);
        stream.info.region_count = 2;
        let context = |n: i16| DspContext {
            predictor_scale: 0x40 + n as u16,
            history1: n,
            history2: -n,
        };
        stream.regions = Some(vec![
            Region {
                start: 0,
                end: 56,
                contexts: vec![context(0), context(0)],
                flags: 1,
                name: b"Intro".to_vec(),
            },
            Region {
                start: 56,
                end: 140,
                contexts: vec![context(3), context(4)],
                flags: 0,
                name: Vec::new(),
            },
        ]);
        stream
    }

    #[test]
    fn regions_round_trip() {
        for endian in [Endian::Little, Endian::Big] {
            let stream = with_regions(endian);
            let bytes = stream.to_bytes().unwrap();
            let back = Stream::from_bytes(&bytes).unwrap();
            assert_eq!(back.regions, stream.regions);
            assert_eq!(back.to_bytes().unwrap(), bytes);
            let regn = back.header.blocks[2];
            assert_eq!(regn.reference.offset % 0x20, 0);
            assert_eq!(regn.size, 8 + 0x18 + 2 * 0x100);
            let name = regn.reference.offset as usize + 0x20 + 0xc0;
            assert_eq!(&bytes[name..name + 6], b"Intro\0");
            let h = read_prefix(&bytes).unwrap();
            assert_eq!(h.regions, stream.regions);
            assert_eq!(&bytes[h.data_offset as usize..], &stream.data[..]);
        }
        let mut stream = with_regions(Endian::Little);
        stream.info.region_count = 3;
        assert!(stream.to_bytes().is_err());
        let mut stream = with_regions(Endian::Little);
        stream.regions.as_mut().unwrap()[1].contexts.pop();
        assert!(stream.to_bytes().is_err());
    }

    #[test]
    fn region_name_limits() {
        let mut stream = with_regions(Endian::Little);
        for name in [vec![b'a'; 65], b"a\0b".to_vec()] {
            stream.regions.as_mut().unwrap()[0].name = name;
            assert!(stream.to_bytes().is_err());
        }
        stream.regions.as_mut().unwrap()[0].name = vec![0xff; 64];
        let back = Stream::from_bytes(&stream.to_bytes().unwrap()).unwrap();
        assert_eq!(back.regions, stream.regions);
        stream.info.region.as_mut().unwrap().size = 0xc0;
        assert!(stream.to_bytes().is_err());
        stream.regions.as_mut().unwrap()[0].name.clear();
        let back = Stream::from_bytes(&stream.to_bytes().unwrap()).unwrap();
        assert_eq!(back.regions, stream.regions);
    }

    #[test]
    fn blocks_and_seek() {
        let s = sample(Endian::Little, true);
        assert_eq!(s.block(0, 0).unwrap()[0], 0x18);
        assert_eq!(s.block(0, 1).unwrap()[0], 0x38);
        assert_eq!(s.block(1, 0).unwrap()[0], 0x58);
        assert_eq!(s.block(2, 1).unwrap(), &s.data[0xb8..0xc8]);
        assert!(s.block(3, 0).is_none());
        assert!(s.block(0, 2).is_none());
        assert_eq!(s.seek_entry(2, 1).unwrap().history1, 5);
        assert!(s.seek_entry(3, 0).is_none());
    }

    #[test]
    fn seek_entry_past_the_last_block() {
        for endian in [Endian::Little, Endian::Big] {
            let mut stream = sample(endian, true);
            stream.seek.extend([
                SeekEntry {
                    history1: 7,
                    history2: -7,
                },
                SeekEntry {
                    history1: 8,
                    history2: -8,
                },
            ]);
            let bytes = stream.to_bytes().unwrap();
            let back = Stream::from_bytes(&bytes).unwrap();
            assert_eq!(back.seek, stream.seek);
            assert_eq!(back.to_bytes().unwrap(), bytes);
            let h = read_prefix(&bytes).unwrap();
            assert_eq!(h.seek, stream.seek);
        }
    }

    #[test]
    fn no_seek_block_round_trips() {
        for endian in [Endian::Little, Endian::Big] {
            let mut stream = sample(endian, false);
            stream.header.blocks.remove(1);
            stream.header.padding.extend([0; 12]);
            stream.info.encoding = Codec::Pcm16 as u8;
            stream.seek.clear();
            let bytes = stream.to_bytes().unwrap();
            let back = Stream::from_bytes(&bytes).unwrap();
            assert_eq!(
                (back.info, &back.seek, &back.data),
                (stream.info, &stream.seek, &stream.data)
            );
            assert_eq!(back.to_bytes().unwrap(), bytes);
            let h = read_prefix(&bytes).unwrap();
            assert_eq!(h.header, back.header);
            assert!(h.seek.is_empty());
            assert_eq!(&bytes[h.data_offset as usize..], &stream.data[..]);

            stream.seek.push(SeekEntry::default());
            assert!(stream.to_bytes().is_err());
        }
    }

    /// Reads a prefix the way a host would: asking [`StreamHeader::prefix_len`] until it settles.
    fn read_prefix(bytes: &[u8]) -> Result<StreamHeader> {
        let mut have = 0;
        loop {
            let need = StreamHeader::prefix_len(&bytes[..have])?;
            if need <= have {
                return StreamHeader::from_prefix(&bytes[..have]);
            }
            have = need.min(bytes.len());
            if have < need {
                return StreamHeader::from_prefix(&bytes[..have]);
            }
        }
    }

    #[test]
    fn header_from_prefix_matches_the_whole_file() {
        for endian in [Endian::Little, Endian::Big] {
            for tracks in [true, false] {
                let bytes = sample(endian, tracks).to_bytes().unwrap();
                let stream = Stream::from_bytes(&bytes).unwrap();
                let need = StreamHeader::prefix_len(&bytes).unwrap();
                let h = StreamHeader::from_prefix(&bytes[..need]).unwrap();
                assert_eq!(read_prefix(&bytes).unwrap(), h);
                assert_eq!(h.header, stream.header);
                assert_eq!(h.info, stream.info);
                assert_eq!(h.tracks, stream.tracks);
                assert_eq!(h.channels, stream.channels);
                assert_eq!(h.seek, stream.seek);
                let at = h.data_offset as usize;
                assert_eq!(need, at);
                assert_eq!(&bytes[at..], &stream.data[..]);
                assert_eq!(h.data_size as usize, stream.data.len());
                assert_eq!(h.seek_entry(2, 1), stream.seek_entry(2, 1));
                assert!(StreamHeader::from_prefix(&bytes[..need - 1]).is_err());
            }
        }
    }

    #[test]
    fn header_rejects_what_the_full_parse_rejects() {
        let bytes = sample(Endian::Little, true).to_bytes().unwrap();
        let need = StreamHeader::prefix_len(&bytes).unwrap();
        let mut seed = 0x5eed_0badu32;
        for _ in 0..3000 {
            let mut b = bytes.clone();
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let i = (seed >> 8) as usize % need;
            b[i] ^= (seed >> 24) as u8 | 1;
            if let Ok(h) = read_prefix(&b) {
                // A header that parses belongs to a file the full parse accepts too.
                let full = Stream::from_bytes(&b).unwrap();
                assert_eq!(h.info, full.info);
            }
        }
    }

    #[test]
    fn block_spans_cover_every_channel() {
        let s = sample(Endian::Little, true);
        assert_eq!(s.info.block_span(0), Some(0x18..0x58));
        assert_eq!(s.info.block_span(2), Some(0x98..0xc8));
        assert_eq!(s.info.block_range(2, 1), Some(0xb8..0xc8));
        assert_eq!(s.info.block_span(3), None);
    }

    #[test]
    fn rejects_bad_input() {
        let bytes = sample(Endian::Little, true).to_bytes().unwrap();
        for len in 0..bytes.len() {
            assert!(Stream::from_bytes(&bytes[..len]).is_err());
        }
        let mut seed = 0x0bad_5eedu32;
        for _ in 0..3000 {
            let mut b = bytes.clone();
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let i = (seed >> 8) as usize % 0x140;
            b[i] ^= (seed >> 24) as u8 | 1;
            let _ = Stream::from_bytes(&b);
        }
    }
}
