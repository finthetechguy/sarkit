//! A parsed sound archive with lookups across its blocks.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::common::{FileHeader, Flavor, ItemId, OptionParams, item_type, type_id};
use crate::error::{Context, Error, ErrorKind, Result};
use crate::grp::Group;
use crate::reader::{Endian, Reader};
use crate::sar::file::{FILE_ALIGN, FileBlock};
use crate::sar::info::{
    BankInfo, FileInfo, FileLocation, Info, PlayerInfo, SequenceSoundInfo, SoundCounts,
    SoundDetail, SoundInfo, WaveArchiveInfo, option_bit,
};
use crate::sar::stream_settings::{StreamSettings, StreamSettingsForm};
use crate::sar::strg::Strg;
use crate::writer::Writer;

/// Kind of sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundKind {
    /// A sequence played through banks.
    Sequence,
    /// A streamed sound.
    Stream,
    /// A wave sound.
    Wave,
}

/// Option bit of a sound that holds user parameter 0.
const USER_PARAM_BIT: u32 = 31;

/// Size of the stream settings header that holds the prefetch file ID at 0x20.
const STREAM_SETTINGS_WITH_PREFETCH: u32 = 0x24;

impl SoundInfo {
    /// Kind of sound.
    pub fn kind(&self) -> SoundKind {
        match self.detail {
            SoundDetail::Sequence(_) => SoundKind::Sequence,
            SoundDetail::Stream(_) => SoundKind::Stream,
            SoundDetail::Wave(_) => SoundKind::Wave,
        }
    }

    /// User parameter 0, a value for the game that the runtime does not use itself; 0 when unset.
    pub fn user_param(&self) -> u32 {
        self.options.get(USER_PARAM_BIT).unwrap_or(0)
    }

    /// The track mask in a stream sound's settings, read in `endian`, the byte order of its archive: bit `n` set
    /// means track `n` plays. `None` if this is not a stream sound or its settings are cut short.
    pub fn stream_track_mask(&self, endian: Endian) -> Option<u16> {
        match &self.detail {
            SoundDetail::Stream(raw) => Reader::new(raw.get(..2)?, endian).u16().ok(),
            _ => None,
        }
    }

    /// The settings of a stream sound, read in `endian`, the byte order of its archive, with their form. `None` if
    /// this is not a stream sound or its settings are cut short.
    pub fn stream_settings(&self, endian: Endian) -> Option<(StreamSettings, StreamSettingsForm)> {
        match &self.detail {
            SoundDetail::Stream(raw) => StreamSettings::read(raw, endian).ok(),
            _ => None,
        }
    }

    /// The file ID of a stream sound's prefetch data, read in `endian`, the byte order of its archive. `None` if this
    /// is not a stream sound, it has no prefetch data, or its settings come from a version without the ID.
    pub fn stream_prefetch_file(&self, endian: Endian) -> Option<u32> {
        let SoundDetail::Stream(raw) = &self.detail else {
            return None;
        };
        // Older settings end at 0x0c, where the track table starts.
        let tracks = Reader::new(raw.get(8..12)?, endian).u32().ok()?;
        if tracks < STREAM_SETTINGS_WITH_PREFETCH {
            return None;
        }
        Reader::new(raw.get(0x20..0x24)?, endian)
            .u32()
            .ok()
            .filter(|&id| id != u32::MAX)
    }
}

/// A parsed sound archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundArchive {
    header: FileHeader,
    strg: Option<Strg>,
    info: Info,
    files: FileBlock,
    groups: BTreeMap<u32, Group>,
}

impl SoundArchive {
    /// Parses an archive.
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        let header = FileHeader::read(&mut Reader::new(data, Endian::Little)).context("header")?;
        if !header.magic.ends_with(b"SAR") {
            return Err(Error::new(
                ErrorKind::BadMagic {
                    expected: *b"CSAR",
                    found: header.magic,
                },
                0,
            ));
        }
        let file = Reader::new(data, header.endian);
        let mut pos = header.header_size as usize;
        let mut strg = None;
        let mut info = None;
        let mut file_block = None;
        for (i, b) in header.blocks.iter().enumerate() {
            let at = b.reference.offset as usize;
            if at != pos {
                return Err(Error::new(
                    ErrorKind::Invalid("blocks are not back to back"),
                    at,
                ))
                .context(("block", i));
            }
            let r = file.sub(at, b.size as usize).context(("block", i))?;
            match b.reference.type_id {
                type_id::STRG_BLOCK if strg.is_none() => strg = Some(Strg::read(&r)?),
                type_id::INFO_BLOCK if info.is_none() => info = Some((Info::read(&r)?, i)),
                type_id::FILE_BLOCK if file_block.is_none() => file_block = Some(r),
                _ => {
                    return Err(Error::new(ErrorKind::Invalid("unexpected block"), at))
                        .context(("block", i));
                }
            }
            pos = at + b.size as usize;
        }
        if pos != data.len() || header.file_size as usize != data.len() {
            return Err(Error::new(
                ErrorKind::Invalid("file size does not match"),
                pos,
            ));
        }
        let (info, _) =
            info.ok_or_else(|| Error::new(ErrorKind::Invalid("archive has no INFO block"), 0))?;
        let files = match file_block {
            Some(r) => {
                FileBlock::read_aligned(&r, &info.files, file_align(&header)).context("FILE")?
            }
            None => FileBlock {
                slots: alloc::vec![None; info.files.len()],
                ..Default::default()
            },
        };
        Ok(SoundArchive {
            header,
            strg,
            info,
            files,
            groups: BTreeMap::new(),
        })
    }

    /// Builds an archive from its parts; block offsets, sizes and file locations are set on write.
    pub fn from_parts(
        header: FileHeader,
        strg: Option<Strg>,
        info: Info,
        files: FileBlock,
    ) -> Result<Self> {
        if files.slots.len() != info.files.len() {
            return Err(Error::new(
                ErrorKind::Invalid("file data count does not match the file table"),
                0,
            ));
        }
        Ok(SoundArchive {
            header,
            strg,
            info,
            files,
            groups: BTreeMap::new(),
        })
    }

    /// Adds the file of group `index` when the group is kept in its own file outside the archive.
    pub fn add_group(&mut self, index: u32, bytes: &[u8]) -> Result<()> {
        let bad = |what| Err(Error::new(ErrorKind::Invalid(what), 0));
        if !self.outside_groups().any(|i| i == index) {
            return bad("the archive has no group kept outside with this index");
        }
        let group = Group::from_bytes(bytes)?;
        if group.header.flavor() != self.header.flavor() {
            return bad("group file is for another console family");
        }
        let count = self.info.files.len();
        if group.entries.iter().any(|e| e.file_id as usize >= count) {
            return bad("group file names a file that is not in the file table");
        }
        self.groups.insert(index, group);
        Ok(())
    }

    /// Indices of the groups whose file is not stored in the archive.
    pub fn outside_groups(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.info.groups.len() as u32).filter(|&i| {
            let file = self.info.groups[i as usize].fields[0];
            self.file_data(file).is_err()
        })
    }

    /// The group files added with [`SoundArchive::add_group`], by group index.
    pub fn added_groups(&self) -> &BTreeMap<u32, Group> {
        &self.groups
    }

    /// Writes the archive, placing every block and file in the standard layout.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let endian = self.header.endian;
        let mut strg = Writer::new(endian);
        if let Some(s) = &self.strg {
            s.write(&mut strg)?;
        }
        let mut info_size = Writer::new(endian);
        self.info.write(&mut info_size)?;

        let align = file_align(&self.header);
        let mut header = self.header.clone();
        let mut pos = header.header_size as usize;
        let mut file_start = None;
        for b in &mut header.blocks {
            let size = match b.reference.type_id {
                type_id::STRG_BLOCK => strg.pos(),
                type_id::INFO_BLOCK => info_size.pos(),
                _ => {
                    file_start = Some(pos);
                    let mut w = Writer::new(endian);
                    w.fill(pos % align, 0);
                    let skip = w.pos();
                    self.files.write_aligned(&mut w, align)?;
                    w.pos() - skip
                }
            };
            b.reference.offset = to_u32(pos)?;
            b.size = to_u32(size)?;
            pos += size;
        }
        header.file_size = to_u32(pos)?;

        let mut info = self.info.clone();
        let layout = self.files.layout_aligned(file_start.unwrap_or(0), align);
        for (f, slot) in info.files.iter_mut().zip(&self.files.slots) {
            if let (FileLocation::Internal(loc), Some(slot)) = (&mut f.location, slot) {
                loc.reference.offset = to_u32(layout[slot.chunk] + slot.offset)?;
                loc.size = to_u32(slot.size)?;
            }
        }

        let mut w = Writer::new(endian);
        header.write(&mut w);
        for b in &header.blocks {
            match b.reference.type_id {
                type_id::STRG_BLOCK => w.bytes(strg.as_slice()),
                type_id::INFO_BLOCK => info.write(&mut w)?,
                _ => self.files.write_aligned(&mut w, align)?,
            }
        }
        Ok(w.into_inner())
    }

    /// The file header.
    pub fn header(&self) -> &FileHeader {
        &self.header
    }

    /// The counts in the sound archive player settings, read in the archive's byte order, or `None` if they are
    /// cut short.
    pub fn sound_counts(&self) -> Option<SoundCounts> {
        self.info.sound_counts_in(self.header.endian)
    }

    /// The STRG block, if the archive has names.
    pub fn strg(&self) -> Option<&Strg> {
        self.strg.as_ref()
    }

    /// The INFO block.
    pub fn info(&self) -> &Info {
        &self.info
    }

    /// The FILE block.
    pub fn files(&self) -> &FileBlock {
        &self.files
    }

    /// Finds an item by name through the lookup tree.
    pub fn find(&self, name: &str) -> Option<ItemId> {
        self.strg.as_ref()?.find(name.as_bytes())
    }

    /// Name for a string table index.
    pub fn string(&self, index: u32) -> Option<&str> {
        core::str::from_utf8(self.strg.as_ref()?.name(index as usize)?).ok()
    }

    fn options(&self, id: ItemId) -> Option<&OptionParams> {
        let i = id.index() as usize;
        Some(match id.kind() {
            item_type::SOUND => &self.info.sounds.get(i)?.options,
            item_type::SOUND_GROUP => &self.info.sound_groups.get(i)?.options,
            item_type::BANK => &self.info.banks.get(i)?.options,
            item_type::PLAYER => &self.info.players.get(i)?.options,
            item_type::WAVE_ARCHIVE => &self.info.wave_archives.get(i)?.options,
            item_type::GROUP => &self.info.groups.get(i)?.options,
            _ => return None,
        })
    }

    /// Name of any item.
    pub fn name(&self, id: ItemId) -> Option<&str> {
        self.string(self.options(id)?.string_id()?)
    }

    /// Sound by index.
    pub fn sound(&self, index: u32) -> Option<&SoundInfo> {
        self.info.sounds.get(index as usize)
    }

    /// Sound by name.
    pub fn sound_by_name(&self, name: &str) -> Option<(u32, &SoundInfo)> {
        let id = self.find(name)?;
        if id.kind() != item_type::SOUND {
            return None;
        }
        Some((id.index(), self.sound(id.index())?))
    }

    /// Sound by item ID.
    pub fn sound_by_id(&self, id: ItemId) -> Option<&SoundInfo> {
        (id.kind() == item_type::SOUND).then(|| self.sound(id.index()))?
    }

    /// Sequence settings of a sound, if it is a sequence sound.
    pub fn sequence(&self, index: u32) -> Option<&SequenceSoundInfo> {
        self.sound(index)?.sequence()
    }

    /// Bank by item ID or plain index.
    pub fn bank(&self, id: ItemId) -> Option<&BankInfo> {
        if id.kind() != item_type::BANK && id.kind() != 0 {
            return None;
        }
        self.info.banks.get(id.index() as usize)
    }

    /// Wave archive by item ID or plain index.
    pub fn wave_archive(&self, id: ItemId) -> Option<&WaveArchiveInfo> {
        if id.kind() != item_type::WAVE_ARCHIVE && id.kind() != 0 {
            return None;
        }
        self.info.wave_archives.get(id.index() as usize)
    }

    /// File ID of a wave archive.
    pub fn wave_archive_file(&self, id: ItemId) -> Option<u32> {
        Some(self.wave_archive(id)?.fields[0])
    }

    /// Player by item ID or plain index.
    pub fn player(&self, id: ItemId) -> Option<&PlayerInfo> {
        if id.kind() != item_type::PLAYER && id.kind() != 0 {
            return None;
        }
        self.info.players.get(id.index() as usize)
    }

    /// Most sounds a player plays at once.
    pub fn player_sound_limit(&self, id: ItemId) -> Option<u32> {
        Some(self.player(id)?.fields[0])
    }

    /// Heap size of a player, if set.
    pub fn player_heap_size(&self, id: ItemId) -> Option<u32> {
        self.player(id)?.options.get(option_bit::PLAYER_HEAP_SIZE)
    }

    /// File table entry.
    pub fn file(&self, file_id: u32) -> Option<&FileInfo> {
        self.info.files.get(file_id as usize)
    }

    /// Bytes of a file stored inside the archive.
    pub fn file_data(&self, file_id: u32) -> Result<&[u8]> {
        let missing = |reason| Error::new(ErrorKind::MissingFile { file_id, reason }, 0);
        let file = self.file(file_id).ok_or_else(|| missing("no such file"))?;
        match &file.location {
            FileLocation::Internal(_) => {}
            FileLocation::External(_) => return Err(missing("stored in a separate file")),
            FileLocation::None { .. } => return Err(missing("no data")),
        }
        self.files
            .data(file_id as usize)
            .ok_or_else(|| missing("no data"))
    }

    /// Bytes of a file stored only inside one of the archive's groups, either one stored in the archive or one added
    /// with [`SoundArchive::add_group`].
    pub fn embedded_file(&self, file_id: u32) -> Option<&[u8]> {
        let inside = self.info.groups.iter().find_map(|g| {
            let bytes = self.file_data(g.fields[0]).ok()?;
            let files = crate::grp::embedded_files(bytes).ok()?;
            files
                .into_iter()
                .find(|(id, _)| *id == file_id)
                .map(|(_, d)| d)
        });
        inside.or_else(|| self.added_group_file(file_id).map(|(_, d)| d))
    }

    /// Bytes of a file held by a group added with [`SoundArchive::add_group`], with the group's index.
    pub fn added_group_file(&self, file_id: u32) -> Option<(u32, &[u8])> {
        self.groups
            .iter()
            .find_map(|(&i, g)| Some((i, g.file(file_id)?)))
    }

    /// Bytes of a file stored in the archive, or else inside one of its groups.
    pub fn stored_file(&self, file_id: u32) -> Result<&[u8]> {
        self.file_data(file_id)
            .or_else(|e| self.embedded_file(file_id).ok_or(e))
    }
}

fn file_align(header: &FileHeader) -> usize {
    header.flavor().map_or(FILE_ALIGN, Flavor::file_align)
}

fn to_u32(v: usize) -> Result<u32> {
    u32::try_from(v).map_err(|_| Error::new(ErrorKind::Invalid("archive too large"), 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sar::info::{Sound3dInfo, WaveSoundInfo};
    use alloc::vec;

    fn sound(options: OptionParams) -> SoundInfo {
        SoundInfo {
            file_id: 0,
            player_id: ItemId::new(item_type::PLAYER, 0),
            volume: 127,
            remote_filter: 0,
            reserved: 0,
            detail_reserved: 0,
            options,
            sound_3d: None::<Sound3dInfo>,
            detail: SoundDetail::Wave(WaveSoundInfo {
                index: 0,
                alloc_track_count: 1,
                options: OptionParams::default(),
            }),
            tail: vec![],
        }
    }

    #[test]
    fn user_param() {
        let mut o = OptionParams::default();
        o.set(31, 0xfe00_0000);
        assert_eq!(sound(o).user_param(), 0xfe00_0000);
        let unset = sound(OptionParams::default());
        assert_eq!(unset.user_param(), 0);
        assert_eq!(unset.kind(), SoundKind::Wave);
    }

    #[test]
    fn raw_settings_follow_the_byte_order() {
        let mut s = sound(OptionParams::default());
        s.detail = SoundDetail::Stream(vec![0x00, 0x03, 0xff, 0xff]);
        assert_eq!(s.stream_track_mask(Endian::Big), Some(0x0003));
        assert_eq!(s.stream_track_mask(Endian::Little), Some(0x0300));

        let info = Info {
            sounds: vec![],
            sound_groups: vec![],
            banks: vec![],
            wave_archives: vec![],
            groups: vec![],
            players: vec![],
            files: vec![],
            archive_player: vec![0, 4, 0, 16, 0, 2, 0, 4, 0, 8, 0, 6, 0, 1, 0, 0, 0, 0, 0, 0],
        };
        let big = info.sound_counts_in(Endian::Big).unwrap();
        assert_eq!(
            (big.sequences, big.sequence_tracks, big.streams),
            (4, 16, 2)
        );
        assert_eq!((big.stream_tracks, big.stream_channels), (4, 8));
        assert_eq!((big.waves, big.wave_tracks), (6, 1));
        assert_eq!(info.sound_counts().unwrap().sequences, 0x0400);
    }

    #[test]
    fn prefetch_file_needs_the_long_settings() {
        let mut s = sound(OptionParams::default());
        let mut short = vec![0, 1, 0, 2, 1, 1, 0, 0, 0, 0, 0, 0x0c];
        short.extend([
            0, 0, 0, 1, 0x22, 0x0e, 0, 0, 0, 0, 0, 0x0c, 0x7f, 0x40, 0, 0,
        ]);
        short.extend([1, 0, 0, 0, 0, 0, 0, 0x0c]);
        s.detail = SoundDetail::Stream(short);
        assert_eq!(s.stream_prefetch_file(Endian::Big), None);

        let mut long = vec![0; 0x24];
        long[..12].copy_from_slice(&[0, 1, 0, 2, 1, 1, 0, 0, 0, 0, 0, 0x24]);
        long[0x20..0x24].copy_from_slice(&[0, 0, 0, 5]);
        s.detail = SoundDetail::Stream(long.clone());
        assert_eq!(s.stream_prefetch_file(Endian::Big), Some(5));
        long[0x20..0x24].copy_from_slice(&[0xff; 4]);
        s.detail = SoundDetail::Stream(long);
        assert_eq!(s.stream_prefetch_file(Endian::Big), None);
    }

    #[test]
    fn rejects_non_archives() {
        assert!(SoundArchive::from_bytes(b"CWAV\xff\xfe\x14\x00").is_err());
        assert!(SoundArchive::from_bytes(&[]).is_err());
    }
}
