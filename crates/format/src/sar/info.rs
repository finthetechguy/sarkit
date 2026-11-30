//! The INFO block: tables that describe every sound, bank, wave archive, group, player and file.

use alloc::vec::Vec;

use crate::common::{ItemId, OptionParams, Reference, SizedReference, type_id};
use crate::error::{Context, Error, ErrorKind, Result};
use crate::reader::{Endian, Reader};
use crate::writer::Writer;

/// Bits used in [`OptionParams`].
pub mod option_bit {
    /// String table index of the item name.
    pub const STRING_ID: u32 = 0;
    /// Offset of the 3D info of a sound.
    pub const SOUND_3D: u32 = 8;
    /// Sequence start offset in a sequence sound.
    pub const SEQ_START_OFFSET: u32 = 0;
    /// Channel priority and release priority flag in a sequence sound.
    pub const SEQ_PRIORITY: u32 = 1;
    /// Channel priority and release priority flag in a wave sound.
    pub const WAVE_PRIORITY: u32 = 0;
    /// Pan mode and pan curve of a sound.
    pub const SOUND_PAN: u32 = 1;
    /// Player priority and actor player of a sound.
    pub const SOUND_PRIORITY: u32 = 2;
    /// Front bypass flag of a sound.
    pub const SOUND_FRONT_BYPASS: u32 = 17;
    /// Offset of the extra data of a wave sound.
    pub const WAVE_EXTRA: u32 = 8;
    /// Player heap size of a player.
    pub const PLAYER_HEAP_SIZE: u32 = 1;
}

/// The 3D settings of a sound.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Sound3dInfo {
    /// Which 3D parameters are applied.
    pub flags: u32,
    /// Decay ratio, as `f32` bits.
    pub decay_ratio: u32,
    /// Decay curve.
    pub decay_curve: u8,
    /// Doppler factor.
    pub doppler_factor: u8,
    /// Bytes after the doppler factor, kept as read.
    pub reserved: [u8; 6],
    /// Bytes after the fixed part up to the next structure, kept as read.
    pub extra: Vec<u8>,
}

impl Sound3dInfo {
    const SIZE: usize = 16;

    fn read(r: &mut Reader<'_>, len: usize) -> Result<Self> {
        if len < Self::SIZE {
            return Err(r.error(ErrorKind::Invalid("3D info too small")));
        }
        Ok(Sound3dInfo {
            flags: r.u32()?,
            decay_ratio: r.u32()?,
            decay_curve: r.u8()?,
            doppler_factor: r.u8()?,
            reserved: r.array()?,
            extra: r.bytes(len - Self::SIZE)?.to_vec(),
        })
    }

    fn write(&self, w: &mut Writer) {
        w.u32(self.flags);
        w.u32(self.decay_ratio);
        w.u8(self.decay_curve);
        w.u8(self.doppler_factor);
        w.bytes(&self.reserved);
        w.bytes(&self.extra);
    }

    fn size(&self) -> usize {
        Self::SIZE + self.extra.len()
    }
}

/// Settings of a sequence sound.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SequenceSoundInfo {
    /// Type and padding of the bank table reference.
    pub bank_table_type: u16,
    /// Banks the sequence uses, in lookup order.
    pub banks: Vec<ItemId>,
    /// Bit mask of tracks to allocate.
    pub alloc_track_flags: u32,
    /// Start offset, priority and other options.
    pub options: OptionParams,
}

impl SequenceSoundInfo {
    /// Offset into the sequence data where playback starts.
    pub fn start_offset(&self) -> u32 {
        self.options.get(option_bit::SEQ_START_OFFSET).unwrap_or(0)
    }

    /// Priority of the sound's notes, added to each track's own; 64 when not set.
    pub fn channel_priority(&self) -> u8 {
        channel_priority(&self.options, option_bit::SEQ_PRIORITY)
    }

    /// True if released notes keep their priority; true when not set.
    pub fn release_priority_fix(&self) -> bool {
        release_priority_fix(&self.options, option_bit::SEQ_PRIORITY).unwrap_or(true)
    }
}

impl WaveSoundInfo {
    /// Priority of the sound's notes; 64 when not set.
    pub fn channel_priority(&self) -> u8 {
        channel_priority(&self.options, option_bit::WAVE_PRIORITY)
    }

    /// True if released notes keep their priority; false when not set.
    pub fn release_priority_fix(&self) -> bool {
        release_priority_fix(&self.options, option_bit::WAVE_PRIORITY).unwrap_or(false)
    }
}

/// The low byte of option `bit`, or 64.
fn channel_priority(options: &OptionParams, bit: u32) -> u8 {
    options.get(bit).map_or(64, |v| v as u8)
}

/// Whether the second byte of option `bit` is non-zero.
fn release_priority_fix(options: &OptionParams, bit: u32) -> Option<bool> {
    options.get(bit).map(|v| (v >> 8) as u8 != 0)
}

/// Settings of a wave sound.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WaveSoundInfo {
    /// Index of the wave sound in its file.
    pub index: u32,
    /// Number of tracks to allocate.
    pub alloc_track_count: u32,
    /// Priority and other options.
    pub options: OptionParams,
}

/// Type-specific part of a sound.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SoundDetail {
    /// Stream sound settings, kept as read.
    Stream(Vec<u8>),
    /// Wave sound settings.
    Wave(WaveSoundInfo),
    /// Sequence sound settings.
    Sequence(SequenceSoundInfo),
}

/// One entry of the sound table.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SoundInfo {
    /// File that holds the sound data.
    pub file_id: u32,
    /// Player the sound plays on.
    pub player_id: ItemId,
    /// Volume, 0 to 255.
    pub volume: u8,
    /// Remote filter value.
    pub remote_filter: u8,
    /// Padding after the remote filter, kept as read.
    pub reserved: u16,
    /// Padding of the detail reference, kept as read.
    pub detail_reserved: u16,
    /// Name, pan, priority and other options.
    pub options: OptionParams,
    /// 3D settings.
    pub sound_3d: Option<Sound3dInfo>,
    /// Type-specific settings.
    pub detail: SoundDetail,
    /// Bytes after the known structures, kept as read.
    pub tail: Vec<u8>,
}

impl SoundInfo {
    /// Pan mode: 0 dual, 1 balance; 0 when not set.
    pub fn pan_mode(&self) -> u8 {
        self.option_byte(option_bit::SOUND_PAN, 0).unwrap_or(0)
    }

    /// Pan curve, 0 to 8; 0, square root, when not set.
    pub fn pan_curve(&self) -> u8 {
        self.option_byte(option_bit::SOUND_PAN, 1).unwrap_or(0)
    }

    /// Player priority, 0 to 127; 64 when not set.
    pub fn player_priority(&self) -> u8 {
        self.option_byte(option_bit::SOUND_PRIORITY, 0)
            .unwrap_or(64)
    }

    /// Actor player, 0 to 3; 0 when not set.
    pub fn actor_player(&self) -> u8 {
        self.option_byte(option_bit::SOUND_PRIORITY, 1).unwrap_or(0)
    }

    /// Front bypass flag; off when not set.
    pub fn front_bypass(&self) -> bool {
        self.options
            .get(option_bit::SOUND_FRONT_BYPASS)
            .is_some_and(|v| v & 1 != 0)
    }

    /// Byte `n` (0 is the lowest) of option `bit`.
    fn option_byte(&self, bit: u32, n: u32) -> Option<u8> {
        self.options.get(bit).map(|v| (v >> (8 * n)) as u8)
    }

    /// The sequence settings, if this is a sequence sound.
    pub fn sequence(&self) -> Option<&SequenceSoundInfo> {
        match &self.detail {
            SoundDetail::Sequence(s) => Some(s),
            _ => None,
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let file_id = r.u32().context("file_id")?;
        let player_id = ItemId::read(r).context("player_id")?;
        let volume = r.u8()?;
        let remote_filter = r.u8()?;
        let reserved = r.u16()?;
        let detail_ref = Reference::read(r).context("detail")?;
        let options = OptionParams::read(r).context("options")?;

        let sound_3d = match options.get(option_bit::SOUND_3D) {
            Some(off) => {
                expect_at(r, off as usize).context("3d")?;
                let end = detail_ref.offset as usize;
                let len = end
                    .checked_sub(r.pos())
                    .ok_or_else(|| r.error(ErrorKind::Invalid("3D info overlaps the detail")))?;
                Some(Sound3dInfo::read(r, len).context("3d")?)
            }
            None => None,
        };

        expect_at(r, detail_ref.offset as usize).context("detail")?;
        let detail = match detail_ref.type_id {
            type_id::SEQUENCE_SOUND_INFO => {
                SoundDetail::Sequence(read_sequence(r).context("sequence")?)
            }
            type_id::WAVE_SOUND_INFO => SoundDetail::Wave(WaveSoundInfo {
                index: r.u32().context("wave")?,
                alloc_track_count: r.u32().context("wave")?,
                options: OptionParams::read(r).context("wave")?,
            }),
            type_id::STREAM_SOUND_INFO => SoundDetail::Stream(r.bytes(r.remaining())?.to_vec()),
            _ => {
                return Err(r
                    .error(ErrorKind::Invalid("unknown sound type"))
                    .context("detail"));
            }
        };
        let tail = r.bytes(r.remaining())?.to_vec();
        Ok(SoundInfo {
            file_id,
            player_id,
            volume,
            remote_filter,
            reserved,
            detail_reserved: detail_ref.reserved,
            options,
            sound_3d,
            detail,
            tail,
        })
    }

    fn write(&self, w: &mut Writer) -> Result<()> {
        let start = w.pos();
        let mut options = self.options.clone();
        if self.sound_3d.is_some() {
            options.set(option_bit::SOUND_3D, 0);
        }
        let head = 0x14 + options.size();
        if self.sound_3d.is_some() {
            options.set(option_bit::SOUND_3D, to_u32(head)?);
        }
        let detail_off = head + self.sound_3d.as_ref().map_or(0, Sound3dInfo::size);
        let detail_type = match &self.detail {
            SoundDetail::Stream(_) => type_id::STREAM_SOUND_INFO,
            SoundDetail::Wave(_) => type_id::WAVE_SOUND_INFO,
            SoundDetail::Sequence(_) => type_id::SEQUENCE_SOUND_INFO,
        };
        w.u32(self.file_id);
        self.player_id.write(w);
        w.u8(self.volume);
        w.u8(self.remote_filter);
        w.u16(self.reserved);
        Reference {
            type_id: detail_type,
            reserved: self.detail_reserved,
            offset: to_u32(detail_off)?,
        }
        .write(w);
        options.write(w);
        if let Some(s) = &self.sound_3d {
            s.write(w);
        }
        debug_assert_eq!(w.pos() - start, detail_off);
        match &self.detail {
            SoundDetail::Stream(raw) => w.bytes(raw),
            SoundDetail::Wave(s) => {
                w.u32(s.index);
                w.u32(s.alloc_track_count);
                s.options.write(w);
            }
            SoundDetail::Sequence(s) => write_sequence(s, w)?,
        }
        w.bytes(&self.tail);
        Ok(())
    }
}

fn read_sequence(r: &mut Reader<'_>) -> Result<SequenceSoundInfo> {
    let start = r.pos();
    let table = Reference::read(r).context("banks")?;
    let alloc_track_flags = r.u32()?;
    let options = OptionParams::read(r).context("options")?;
    let banks = if table.is_null() {
        Vec::new()
    } else {
        expect_at(r, start + table.offset as usize).context("banks")?;
        read_ids(r).context("banks")?
    };
    Ok(SequenceSoundInfo {
        bank_table_type: table.type_id,
        banks,
        alloc_track_flags,
        options,
    })
}

fn write_sequence(s: &SequenceSoundInfo, w: &mut Writer) -> Result<()> {
    let head = 0x0c + s.options.size();
    Reference::new(s.bank_table_type, to_u32(head)?).write(w);
    w.u32(s.alloc_track_flags);
    s.options.write(w);
    write_ids(&s.banks, w);
    Ok(())
}

/// Extra settings of a wave sound set.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WaveSoundGroupInfo {
    /// Type of the wave archive table reference.
    pub table_type: u16,
    /// Wave archives the set uses, or `None` if the reference is null.
    pub wave_archives: Option<Vec<ItemId>>,
    /// Options.
    pub options: OptionParams,
}

/// One entry of the sound group table.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SoundGroupInfo {
    /// First sound in the group.
    pub start_id: ItemId,
    /// Last sound in the group.
    pub end_id: ItemId,
    /// Type of the file table reference.
    pub file_table_type: u16,
    /// Files the group uses, or `None` if the reference is null.
    pub file_ids: Option<Vec<u32>>,
    /// Name and other options.
    pub options: OptionParams,
    /// Type of the wave sound set reference.
    pub detail_type: u16,
    /// Wave sound set settings.
    pub wave_sound_group: Option<WaveSoundGroupInfo>,
    /// Bytes after the known structures, kept as read.
    pub tail: Vec<u8>,
}

impl SoundGroupInfo {
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let start_id = ItemId::read(r)?;
        let end_id = ItemId::read(r)?;
        let files = Reference::read(r).context("files")?;
        let detail = Reference::read(r).context("detail")?;
        let options = OptionParams::read(r).context("options")?;
        let file_ids = match files.is_null() {
            true => None,
            false => {
                expect_at(r, files.offset as usize).context("files")?;
                Some(read_u32s(r).context("files")?)
            }
        };
        let wave_sound_group = match detail.is_null() {
            true => None,
            false => {
                expect_at(r, detail.offset as usize).context("detail")?;
                let base = r.pos();
                let table = Reference::read(r).context("detail")?;
                let options = OptionParams::read(r).context("detail")?;
                let wave_archives = match table.is_null() {
                    true => None,
                    false => {
                        expect_at(r, base + table.offset as usize).context("detail")?;
                        Some(read_ids(r).context("detail")?)
                    }
                };
                Some(WaveSoundGroupInfo {
                    table_type: table.type_id,
                    wave_archives,
                    options,
                })
            }
        };
        let tail = r.bytes(r.remaining())?.to_vec();
        Ok(SoundGroupInfo {
            start_id,
            end_id,
            file_table_type: files.type_id,
            file_ids,
            options,
            detail_type: detail.type_id,
            wave_sound_group,
            tail,
        })
    }

    fn write(&self, w: &mut Writer) -> Result<()> {
        let head = 0x18 + self.options.size();
        let files_size = self.file_ids.as_ref().map_or(0, |f| 4 + 4 * f.len());
        self.start_id.write(w);
        self.end_id.write(w);
        opt_ref(self.file_table_type, self.file_ids.is_some(), head)?.write(w);
        let detail = self.wave_sound_group.as_ref();
        opt_ref(self.detail_type, detail.is_some(), head + files_size)?.write(w);
        self.options.write(w);
        if let Some(f) = &self.file_ids {
            write_u32s(f, w);
        }
        if let Some(g) = detail {
            let head = 0x08 + g.options.size();
            opt_ref(g.table_type, g.wave_archives.is_some(), head)?.write(w);
            g.options.write(w);
            if let Some(ids) = &g.wave_archives {
                write_ids(ids, w);
            }
        }
        w.bytes(&self.tail);
        Ok(())
    }
}

/// One entry of the bank table.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BankInfo {
    /// File that holds the bank.
    pub file_id: u32,
    /// Type of the wave archive table reference.
    pub table_type: u16,
    /// Wave archives the bank uses, or `None` if the reference is null.
    pub wave_archives: Option<Vec<ItemId>>,
    /// Name and other options.
    pub options: OptionParams,
    /// Bytes after the known structures, kept as read.
    pub tail: Vec<u8>,
}

impl BankInfo {
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let file_id = r.u32()?;
        let table = Reference::read(r).context("wave_archives")?;
        let options = OptionParams::read(r).context("options")?;
        let wave_archives = match table.is_null() {
            true => None,
            false => {
                expect_at(r, table.offset as usize).context("wave_archives")?;
                Some(read_ids(r).context("wave_archives")?)
            }
        };
        let tail = r.bytes(r.remaining())?.to_vec();
        Ok(BankInfo {
            file_id,
            table_type: table.type_id,
            wave_archives,
            options,
            tail,
        })
    }

    fn write(&self, w: &mut Writer) -> Result<()> {
        let head = 0x0c + self.options.size();
        w.u32(self.file_id);
        opt_ref(self.table_type, self.wave_archives.is_some(), head)?.write(w);
        self.options.write(w);
        if let Some(ids) = &self.wave_archives {
            write_ids(ids, w);
        }
        w.bytes(&self.tail);
        Ok(())
    }
}

/// An entry made of fixed `u32` fields, options and kept trailing bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SimpleInfo<const N: usize> {
    /// The fixed fields.
    pub fields: [u32; N],
    /// Name and other options.
    pub options: OptionParams,
    /// Bytes after the options, kept as read.
    pub tail: Vec<u8>,
}

impl<const N: usize> SimpleInfo<N> {
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let mut fields = [0; N];
        for f in &mut fields {
            *f = r.u32()?;
        }
        let options = OptionParams::read(r).context("options")?;
        let tail = r.bytes(r.remaining())?.to_vec();
        Ok(SimpleInfo {
            fields,
            options,
            tail,
        })
    }

    fn write(&self, w: &mut Writer) -> Result<()> {
        for &f in &self.fields {
            w.u32(f);
        }
        self.options.write(w);
        w.bytes(&self.tail);
        Ok(())
    }
}

/// A wave archive entry: `fields` are the file ID and the individual-load flag.
pub type WaveArchiveInfo = SimpleInfo<2>;
/// A group entry: `fields` is the file ID.
pub type GroupInfo = SimpleInfo<1>;
/// A player entry: `fields` is the most sounds the player plays at once.
pub type PlayerInfo = SimpleInfo<1>;

/// Where a file is stored.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FileLocation {
    /// No data.
    None {
        /// Type of the null reference, kept as read.
        type_id: u16,
    },
    /// Data inside the FILE block, relative to its body.
    Internal(SizedReference),
    /// Data in a separate file, by path including the NUL and padding.
    External(Vec<u8>),
}

impl FileLocation {
    /// The external path without the NUL and padding.
    pub fn external_path(&self) -> Option<&[u8]> {
        match self {
            FileLocation::External(raw) => {
                Some(raw.split(|&b| b == 0).next().unwrap_or(raw.as_slice()))
            }
            _ => None,
        }
    }
}

/// One entry of the file table.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FileInfo {
    /// Location of the data.
    pub location: FileLocation,
    /// Padding of the location reference, kept as read.
    pub location_reserved: u16,
    /// Options.
    pub options: OptionParams,
    /// Bytes after the known structures, kept as read.
    pub tail: Vec<u8>,
}

impl FileInfo {
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let loc = Reference::read(r).context("location")?;
        let options = OptionParams::read(r).context("options")?;
        let location = if loc.is_null() {
            FileLocation::None {
                type_id: loc.type_id,
            }
        } else {
            expect_at(r, loc.offset as usize).context("location")?;
            match loc.type_id {
                type_id::INTERNAL_FILE_INFO => {
                    FileLocation::Internal(SizedReference::read(r).context("location")?)
                }
                type_id::EXTERNAL_FILE_INFO => {
                    let rest = r.data().get(r.pos()..).unwrap_or(&[]);
                    let len = rest
                        .iter()
                        .position(|&b| b == 0)
                        .ok_or_else(|| r.error(ErrorKind::Invalid("external path has no NUL")))?;
                    let padded = (len + 1).next_multiple_of(4).min(rest.len());
                    FileLocation::External(r.bytes(padded)?.to_vec())
                }
                _ => return Err(r.error(ErrorKind::Invalid("unknown file location"))),
            }
        };
        let tail = r.bytes(r.remaining())?.to_vec();
        Ok(FileInfo {
            location,
            location_reserved: loc.reserved,
            options,
            tail,
        })
    }

    fn write(&self, w: &mut Writer) -> Result<()> {
        let head = to_u32(0x08 + self.options.size())?;
        let loc = match &self.location {
            FileLocation::None { type_id } => Reference {
                offset: u32::MAX,
                ..Reference::new(*type_id, 0)
            },
            FileLocation::Internal(_) => Reference::new(type_id::INTERNAL_FILE_INFO, head),
            FileLocation::External(_) => Reference::new(type_id::EXTERNAL_FILE_INFO, head),
        };
        Reference {
            reserved: self.location_reserved,
            ..loc
        }
        .write(w);
        self.options.write(w);
        match &self.location {
            FileLocation::None { .. } => {}
            FileLocation::Internal(s) => s.write(w),
            FileLocation::External(raw) => w.bytes(raw),
        }
        w.bytes(&self.tail);
        Ok(())
    }
}

/// Section order in the INFO block.
const SECTIONS: [u16; 8] = [
    type_id::SOUND_INFO_SECTION,
    type_id::SOUND_GROUP_INFO_SECTION,
    type_id::BANK_INFO_SECTION,
    type_id::WAVE_ARCHIVE_INFO_SECTION,
    type_id::GROUP_INFO_SECTION,
    type_id::PLAYER_INFO_SECTION,
    type_id::FILE_INFO_SECTION,
    type_id::SOUND_ARCHIVE_PLAYER_INFO,
];

/// Entry type of each table section, in [`SECTIONS`] order.
const ENTRY_TYPES: [u16; 7] = [
    type_id::SOUND_INFO,
    type_id::SOUND_GROUP_INFO,
    type_id::BANK_INFO,
    type_id::WAVE_ARCHIVE_INFO,
    type_id::GROUP_INFO,
    type_id::PLAYER_INFO,
    type_id::FILE_INFO,
];

/// The INFO block of a sound archive.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Info {
    /// Sounds, by index.
    pub sounds: Vec<SoundInfo>,
    /// Sound groups (sequence sets and wave sound sets), by index.
    pub sound_groups: Vec<SoundGroupInfo>,
    /// Banks, by index.
    pub banks: Vec<BankInfo>,
    /// Wave archives, by index.
    pub wave_archives: Vec<WaveArchiveInfo>,
    /// Groups, by index.
    pub groups: Vec<GroupInfo>,
    /// Players, by index.
    pub players: Vec<PlayerInfo>,
    /// Files, by index.
    pub files: Vec<FileInfo>,
    /// Sound archive player settings and the block padding, kept as read.
    pub archive_player: Vec<u8>,
}

/// How many sounds and tracks of each kind can exist at once, from the sound archive player settings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct SoundCounts {
    /// Sequence sounds.
    pub sequences: u16,
    /// Sequence tracks.
    pub sequence_tracks: u16,
    /// Stream sounds.
    pub streams: u16,
    /// Stream tracks.
    pub stream_tracks: u16,
    /// Stream channels.
    pub stream_channels: u16,
    /// Wave sounds.
    pub waves: u16,
    /// Wave sound tracks.
    pub wave_tracks: u16,
}

impl Info {
    /// The counts in the sound archive player settings read as little-endian, as a 3DS archive stores them, or
    /// `None` if they are cut short. [`SoundArchive::sound_counts`](crate::SoundArchive::sound_counts) reads them
    /// in the archive's own byte order.
    pub fn sound_counts(&self) -> Option<SoundCounts> {
        self.sound_counts_in(Endian::Little)
    }

    /// The counts in the sound archive player settings read in `endian`, the byte order of the archive they come
    /// from, or `None` if they are cut short.
    pub fn sound_counts_in(&self, endian: Endian) -> Option<SoundCounts> {
        let c = |i: usize| {
            let b = self.archive_player.get(i * 2..i * 2 + 2)?;
            Reader::new(b, endian).u16().ok()
        };
        Some(SoundCounts {
            sequences: c(0)?,
            sequence_tracks: c(1)?,
            streams: c(2)?,
            stream_tracks: c(3)?,
            stream_channels: c(4)?,
            waves: c(5)?,
            wave_tracks: c(6)?,
        })
    }
}

/// Size of the block magic and size fields.
const BLOCK_HEADER: usize = 8;

impl Info {
    /// Reads the block from a reader over exactly the block bytes.
    pub fn read(block: &Reader<'_>) -> Result<Self> {
        Self::read_inner(block).context("INFO")
    }

    fn read_inner(block: &Reader<'_>) -> Result<Self> {
        let mut r = block.at(0)?;
        r.expect_magic(*b"INFO")?;
        let size = r.u32().context("size")? as usize;
        if size != block.len() {
            return Err(r.error_at(4, ErrorKind::Invalid("block size does not match")));
        }
        let body = block.sub(BLOCK_HEADER, size - BLOCK_HEADER)?;
        let mut r = body.clone();
        let mut starts = [0usize; 8];
        for (i, &want) in SECTIONS.iter().enumerate() {
            let rf = Reference::read(&mut r).context("sections")?;
            if rf.type_id != want || rf.reserved != 0 || rf.is_null() {
                return Err(r.error(ErrorKind::Invalid("unexpected section reference")));
            }
            starts[i] = rf.offset as usize;
        }

        // Each table entry runs up to the next structure start.
        let mut tables: Vec<Vec<usize>> = Vec::with_capacity(7);
        let mut bounds: Vec<usize> = starts.to_vec();
        bounds.push(body.len());
        for (i, &start) in starts[..7].iter().enumerate() {
            let mut tr = body.at(start).context(SECTION_NAMES[i])?;
            let count = tr.u32().context(SECTION_NAMES[i])? as usize;
            let count = tr
                .check_count(count, Reference::SIZE)
                .context(SECTION_NAMES[i])?;
            let mut entries = Vec::with_capacity(count);
            for j in 0..count {
                let rf = Reference::read(&mut tr).context((SECTION_NAMES[i], j))?;
                if rf.type_id != ENTRY_TYPES[i] || rf.reserved != 0 || rf.is_null() {
                    return Err(tr.error(ErrorKind::Invalid("unexpected entry reference")))
                        .context((SECTION_NAMES[i], j));
                }
                let at = start
                    .checked_add(rf.offset as usize)
                    .ok_or_else(|| tr.error(ErrorKind::Invalid("entry offset overflows")))?;
                entries.push(at);
                bounds.push(at);
            }
            tables.push(entries);
        }
        bounds.sort_unstable();
        bounds.dedup();

        let mut expected = SECTIONS.len() * Reference::SIZE;
        let mut info = Info {
            sounds: Vec::new(),
            sound_groups: Vec::new(),
            banks: Vec::new(),
            wave_archives: Vec::new(),
            groups: Vec::new(),
            players: Vec::new(),
            files: Vec::new(),
            archive_player: Vec::new(),
        };
        for (i, entries) in tables.iter().enumerate() {
            let name = SECTION_NAMES[i];
            check_layout(&body, starts[i], expected).context(name)?;
            expected = starts[i] + 4 + entries.len() * Reference::SIZE;
            for (j, &at) in entries.iter().enumerate() {
                check_layout(&body, at, expected).context((name, j))?;
                let end = bounds
                    .iter()
                    .copied()
                    .find(|&b| b > at)
                    .unwrap_or(body.len());
                let mut er = body.sub(at, end - at).context((name, j))?;
                let er = &mut er;
                let res = match i {
                    0 => SoundInfo::read(er).map(|e| info.sounds.push(e)),
                    1 => SoundGroupInfo::read(er).map(|e| info.sound_groups.push(e)),
                    2 => BankInfo::read(er).map(|e| info.banks.push(e)),
                    3 => SimpleInfo::read(er).map(|e| info.wave_archives.push(e)),
                    4 => SimpleInfo::read(er).map(|e| info.groups.push(e)),
                    5 => SimpleInfo::read(er).map(|e| info.players.push(e)),
                    _ => FileInfo::read(er).map(|e| info.files.push(e)),
                };
                res.context((name, j))?;
                expected = end;
            }
        }
        check_layout(&body, starts[7], expected).context("SoundArchivePlayerInfo")?;
        let len = body.len().checked_sub(starts[7]).ok_or_else(|| {
            body.error_at(
                starts[7],
                ErrorKind::OutOfBounds {
                    start: starts[7],
                    len: 0,
                },
            )
        })?;
        info.archive_player = body.slice(starts[7], len)?.to_vec();
        Ok(info)
    }

    /// Writes the block in the standard layout.
    pub fn write(&self, w: &mut Writer) -> Result<()> {
        let start = w.pos();
        w.bytes(b"INFO");
        let size = w.reserve_u32();
        let body = w.pos();
        let mut section_slots = Vec::with_capacity(SECTIONS.len());
        for &t in &SECTIONS {
            w.u16(t);
            w.u16(0);
            section_slots.push(w.reserve_u32());
        }
        let counts = [
            self.sounds.len(),
            self.sound_groups.len(),
            self.banks.len(),
            self.wave_archives.len(),
            self.groups.len(),
            self.players.len(),
            self.files.len(),
        ];
        for (i, &count) in counts.iter().enumerate() {
            let table = w.pos();
            w.patch_u32(section_slots[i], to_u32(table - body)?)?;
            w.u32(to_u32(count)?);
            let mut slots = Vec::with_capacity(count);
            for _ in 0..count {
                w.u16(ENTRY_TYPES[i]);
                w.u16(0);
                slots.push(w.reserve_u32());
            }
            for (j, slot) in slots.into_iter().enumerate() {
                w.patch_u32(slot, to_u32(w.pos() - table)?)?;
                match i {
                    0 => self.sounds[j].write(w),
                    1 => self.sound_groups[j].write(w),
                    2 => self.banks[j].write(w),
                    3 => self.wave_archives[j].write(w),
                    4 => self.groups[j].write(w),
                    5 => self.players[j].write(w),
                    _ => self.files[j].write(w),
                }
                .context((SECTION_NAMES[i], j))?;
            }
        }
        w.patch_u32(section_slots[7], to_u32(w.pos() - body)?)?;
        w.bytes(&self.archive_player);
        w.patch_offset(size, start)
    }
}

const SECTION_NAMES: [&str; 7] = [
    "SoundInfo",
    "SoundGroupInfo",
    "BankInfo",
    "WaveArchiveInfo",
    "GroupInfo",
    "PlayerInfo",
    "FileInfo",
];

fn check_layout(body: &Reader<'_>, at: usize, expected: usize) -> Result<()> {
    if at != expected {
        return Err(body.error_at(
            at,
            ErrorKind::Invalid("structure is not in the standard layout"),
        ));
    }
    Ok(())
}

fn expect_at(r: &Reader<'_>, offset: usize) -> Result<()> {
    if offset != r.pos() {
        return Err(r.error_at(
            offset,
            ErrorKind::Invalid("structure is not in the standard layout"),
        ));
    }
    Ok(())
}

fn read_u32s(r: &mut Reader<'_>) -> Result<Vec<u32>> {
    let count = r.u32()? as usize;
    let count = r.check_count(count, 4)?;
    let mut v = Vec::with_capacity(count);
    for _ in 0..count {
        v.push(r.u32()?);
    }
    Ok(v)
}

fn write_u32s(v: &[u32], w: &mut Writer) {
    w.u32(v.len() as u32);
    for &x in v {
        w.u32(x);
    }
}

fn read_ids(r: &mut Reader<'_>) -> Result<Vec<ItemId>> {
    Ok(read_u32s(r)?.into_iter().map(ItemId).collect())
}

fn write_ids(ids: &[ItemId], w: &mut Writer) {
    w.u32(ids.len() as u32);
    for id in ids {
        id.write(w);
    }
}

fn opt_ref(type_id: u16, present: bool, offset: usize) -> Result<Reference> {
    Ok(if present {
        Reference::new(type_id, to_u32(offset)?)
    } else {
        Reference {
            offset: u32::MAX,
            ..Reference::new(type_id, 0)
        }
    })
}

fn to_u32(v: usize) -> Result<u32> {
    u32::try_from(v).map_err(|_| Error::new(ErrorKind::Invalid("value does not fit in u32"), 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::item_type;
    use crate::reader::Endian;
    use alloc::vec;

    fn opts(pairs: &[(u32, u32)]) -> OptionParams {
        let mut o = OptionParams::default();
        for &(b, v) in pairs {
            o.set(b, v);
        }
        o
    }

    fn sample() -> Info {
        Info {
            sounds: vec![
                SoundInfo {
                    file_id: 0,
                    player_id: ItemId::new(item_type::PLAYER, 0),
                    volume: 100,
                    remote_filter: 0,
                    reserved: 0,
                    detail_reserved: 0,
                    options: opts(&[(0, 0), (1, 0), (2, 0x40), (8, 0x30), (17, 1), (31, 0)]),
                    sound_3d: Some(Sound3dInfo {
                        flags: 0xf,
                        decay_ratio: 0.5f32.to_bits(),
                        decay_curve: 1,
                        doppler_factor: 0,
                        reserved: [0; 6],
                        extra: vec![1, 0, 0, 0],
                    }),
                    detail: SoundDetail::Sequence(SequenceSoundInfo {
                        bank_table_type: type_id::BYTE_TABLE,
                        banks: vec![ItemId::new(item_type::BANK, 0)],
                        alloc_track_flags: 0xffff,
                        options: opts(&[(0, 0x1e), (1, 0x40)]),
                    }),
                    tail: vec![],
                },
                SoundInfo {
                    file_id: 1,
                    player_id: ItemId::new(item_type::PLAYER, 0),
                    volume: 127,
                    remote_filter: 0,
                    reserved: 0,
                    detail_reserved: 0,
                    options: opts(&[(0, 1)]),
                    sound_3d: None,
                    detail: SoundDetail::Wave(WaveSoundInfo {
                        index: 3,
                        alloc_track_count: 1,
                        options: opts(&[(0, 0x40), (8, 0x14)]),
                    }),
                    tail: vec![0x7f, 2, 0, 0, 0, 0, 0, 0],
                },
                SoundInfo {
                    file_id: 2,
                    player_id: ItemId::new(item_type::PLAYER, 0),
                    volume: 127,
                    remote_filter: 0,
                    reserved: 0,
                    detail_reserved: 0,
                    options: opts(&[]),
                    sound_3d: None,
                    detail: SoundDetail::Stream(vec![1, 0, 2, 0, 0, 0, 0, 0]),
                    tail: vec![],
                },
            ],
            sound_groups: vec![SoundGroupInfo {
                start_id: ItemId::new(item_type::SOUND, 1),
                end_id: ItemId::new(item_type::SOUND, 1),
                file_table_type: type_id::BYTE_TABLE,
                file_ids: Some(vec![1]),
                options: opts(&[(0, 2)]),
                detail_type: type_id::WAVE_SOUND_GROUP_INFO,
                wave_sound_group: Some(WaveSoundGroupInfo {
                    table_type: type_id::BYTE_TABLE,
                    wave_archives: Some(vec![ItemId::new(item_type::WAVE_ARCHIVE, 0)]),
                    options: opts(&[]),
                }),
                tail: vec![],
            }],
            banks: vec![BankInfo {
                file_id: 3,
                table_type: type_id::BYTE_TABLE,
                wave_archives: Some(vec![ItemId::new(item_type::WAVE_ARCHIVE, 0)]),
                options: opts(&[(0, 3)]),
                tail: vec![],
            }],
            wave_archives: vec![SimpleInfo {
                fields: [4, 0],
                options: opts(&[(0, 4)]),
                tail: vec![],
            }],
            groups: vec![SimpleInfo {
                fields: [5],
                options: opts(&[]),
                tail: vec![],
            }],
            players: vec![SimpleInfo {
                fields: [1],
                options: opts(&[(0, 5), (1, 0)]),
                tail: vec![],
            }],
            files: vec![
                FileInfo {
                    location: FileLocation::Internal(SizedReference::new(
                        type_id::SAMPLE_DATA,
                        0x18,
                        0x100,
                    )),
                    location_reserved: 0,
                    options: opts(&[]),
                    tail: vec![],
                },
                FileInfo {
                    location: FileLocation::External(b"stream/a.bcstm\0\0".to_vec()),
                    location_reserved: 0,
                    options: opts(&[]),
                    tail: vec![],
                },
                FileInfo {
                    location: FileLocation::None { type_id: 0 },
                    location_reserved: 0,
                    options: opts(&[]),
                    tail: vec![],
                },
            ],
            archive_player: vec![0x20, 0, 0x40, 0, 0, 0, 0, 0],
        }
    }

    #[test]
    fn round_trip() {
        let info = sample();
        let mut w = Writer::new(Endian::Little);
        info.write(&mut w).unwrap();
        let bytes = w.into_inner();
        let back = Info::read(&Reader::new(&bytes, Endian::Little)).unwrap();
        assert_eq!(back, info);
        let mut w = Writer::new(Endian::Little);
        back.write(&mut w).unwrap();
        assert_eq!(w.as_slice(), bytes);
        assert_eq!(back.sounds[0].sequence().unwrap().start_offset(), 0x1e);
        assert_eq!(back.sounds[0].options.get(option_bit::SOUND_3D), Some(0x30));
        assert_eq!(
            back.files[1].location.external_path(),
            Some(&b"stream/a.bcstm"[..])
        );
    }

    #[test]
    fn big_endian_round_trip() {
        let info = sample();
        let mut w = Writer::new(Endian::Big);
        info.write(&mut w).unwrap();
        let bytes = w.into_inner();
        assert_eq!(Info::read(&Reader::new(&bytes, Endian::Big)).unwrap(), info);
    }

    #[test]
    fn option_params() {
        let mut o = OptionParams::default();
        o.set(8, 80);
        o.set(0, 1);
        o.set(31, 310);
        o.set(8, 81);
        o.set(40, 1);
        assert_eq!(o.flags, 0x8000_0101);
        assert_eq!(o.values, [1, 81, 310]);
        assert_eq!(o.get(8), Some(81));
        assert_eq!(o.get(2), None);
        assert_eq!(o.get(40), None);
        assert_eq!(o.size(), 16);
    }

    #[test]
    fn truncated_and_garbage_input_fails_cleanly() {
        let mut w = Writer::new(Endian::Little);
        sample().write(&mut w).unwrap();
        let bytes = w.into_inner();
        for len in 0..bytes.len() {
            let mut cut = bytes[..len].to_vec();
            if len >= 8 {
                cut[4..8].copy_from_slice(&(len as u32).to_le_bytes());
            }
            let _ = Info::read(&Reader::new(&cut, Endian::Little));
        }
        let mut seed = 0x1234_5678u32;
        for _ in 0..2000 {
            let mut bad = bytes.clone();
            for _ in 0..4 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let at = (seed >> 8) as usize % bad.len();
                bad[at] = (seed >> 24) as u8;
            }
            let _ = Info::read(&Reader::new(&bad, Endian::Little));
        }
    }
}
