//! A parsed sound archive with lookups across its blocks.

use alloc::vec::Vec;

use crate::common::{FileHeader, ItemId, item_type, type_id};
use crate::error::{Context, Error, ErrorKind, Result};
use crate::reader::{Endian, Reader};
use crate::sar::info::{
    BankInfo, FileInfo, FileLocation, Info, OptionParams, PlayerInfo, SequenceSoundInfo,
    SoundDetail, SoundInfo, WaveArchiveInfo, option_bit,
};
use crate::sar::strg::Strg;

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

/// Option bit of a sound that holds the user parameter whose high 16 bits are the track mask.
const TRACK_MASK_BIT: u32 = 31;

impl SoundInfo {
    /// Kind of sound.
    pub fn kind(&self) -> SoundKind {
        match self.detail {
            SoundDetail::Sequence(_) => SoundKind::Sequence,
            SoundDetail::Stream(_) => SoundKind::Stream,
            SoundDetail::Wave(_) => SoundKind::Wave,
        }
    }

    /// Track mask: bit `15 - n` set means track `n` plays, and 0 means every track plays.
    pub fn track_mask(&self) -> u16 {
        self.options
            .get(TRACK_MASK_BIT)
            .map_or(0, |v| (v >> 16) as u16)
    }

    /// True if track `n` (0 to 15) plays under the track mask.
    pub fn plays_track(&self, n: u8) -> bool {
        let mask = self.track_mask();
        n < 16 && (mask == 0 || mask & (0x8000 >> n) != 0)
    }
}

/// A sound archive that owns its bytes.
#[derive(Debug, Clone)]
pub struct SoundArchive {
    data: Vec<u8>,
    header: FileHeader,
    strg: Option<Strg>,
    info: Info,
    file_body: Option<(usize, usize)>,
}

impl SoundArchive {
    /// Parses an archive.
    pub fn from_bytes(data: impl Into<Vec<u8>>) -> Result<Self> {
        let data = data.into();
        let header = FileHeader::read(&mut Reader::new(&data, Endian::Little)).context("header")?;
        if !header.magic.ends_with(b"SAR") {
            return Err(Error::new(
                ErrorKind::BadMagic {
                    expected: *b"CSAR",
                    found: header.magic,
                },
                0,
            ));
        }
        let file = Reader::new(&data, header.endian);
        let block = |t: u16| -> Result<Option<Reader<'_>>> {
            match header.block(t) {
                Some(b) => Ok(Some(
                    file.sub(b.reference.offset as usize, b.size as usize)?,
                )),
                None => Ok(None),
            }
        };
        let strg = block(type_id::STRG_BLOCK)?
            .map(|b| Strg::read(&b))
            .transpose()?;
        let info = match block(type_id::INFO_BLOCK)? {
            Some(b) => Info::read(&b)?,
            None => {
                return Err(Error::new(
                    ErrorKind::Invalid("archive has no INFO block"),
                    0,
                ));
            }
        };
        let file_body = header.block(type_id::FILE_BLOCK).map(|b| {
            (
                b.reference.offset as usize + 8,
                (b.size as usize).saturating_sub(8),
            )
        });
        Ok(SoundArchive {
            data,
            header,
            strg,
            info,
            file_body,
        })
    }

    /// The file header.
    pub fn header(&self) -> &FileHeader {
        &self.header
    }

    /// The STRG block, if the archive has names.
    pub fn strg(&self) -> Option<&Strg> {
        self.strg.as_ref()
    }

    /// The INFO block.
    pub fn info(&self) -> &Info {
        &self.info
    }

    /// The whole archive.
    pub fn bytes(&self) -> &[u8] {
        &self.data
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
        let loc = match &file.location {
            FileLocation::Internal(loc) => loc,
            FileLocation::External(_) => return Err(missing("stored in a separate file")),
            FileLocation::None { .. } => return Err(missing("no data")),
        };
        if loc.reference.is_null() {
            return Err(missing("no data"));
        }
        let (body, body_len) = self
            .file_body
            .ok_or_else(|| missing("archive has no FILE block"))?;
        let start = loc.reference.offset as usize;
        let len = loc.size as usize;
        let end = start
            .checked_add(len)
            .filter(|&e| e <= body_len)
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::OutOfBounds {
                        start: body + start,
                        len,
                    },
                    body + start,
                )
            })?;
        Ok(&self.data[body + start..body + end])
    }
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
    fn track_mask() {
        let mut o = OptionParams::default();
        o.set(31, 0xfe00_0000);
        let s = sound(o);
        assert_eq!(s.track_mask(), 0xfe00);
        assert!((0..7).all(|n| s.plays_track(n)));
        assert!((7..16).all(|n| !s.plays_track(n)));
        assert!(!s.plays_track(16));
        let all = sound(OptionParams::default());
        assert_eq!(all.track_mask(), 0);
        assert!((0..16).all(|n| all.plays_track(n)));
        assert_eq!(all.kind(), SoundKind::Wave);
    }

    #[test]
    fn rejects_non_archives() {
        assert!(SoundArchive::from_bytes(&b"CWAV\xff\xfe\x14\x00"[..]).is_err());
        assert!(SoundArchive::from_bytes(&[][..]).is_err());
    }
}
