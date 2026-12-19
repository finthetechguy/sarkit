//! Sound archives built from their items, with names, item IDs, the file table and the FILE
//! block all worked out here rather than copied.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

use crate::common::{
    FileHeader, FileKind, Flavor, ItemId, OptionParams, SizedReference, item_type, type_id,
};
use crate::error::{Error, ErrorKind, Result};
use crate::grp::{Dependency, Group, GroupEntry};
use crate::sar::archive::SoundArchive;
use crate::sar::file::{FileBlock, FileSlot};
use crate::sar::info::{
    BankInfo, FileInfo, FileLocation, GroupInfo, Info, PlayerInfo, SoundDetail, SoundGroupInfo,
    SoundInfo, WaveArchiveInfo, option_bit,
};
use crate::sar::strg::Strg;

/// Size of the archive header with its padding.
const HEADER_SIZE: u16 = 0x40;
/// Blocks are padded to this size.
const BLOCK_ALIGN: usize = 0x20;
/// Size of the sound archive player settings.
const PLAYER_SETTINGS_SIZE: usize = 0x14;
/// Reference type of the table of groups that load a file, at the end of a Wii U file entry.
const FILE_GROUPS: u16 = 0x0100;
/// Offset of that table from the start of the file's location.
const FILE_GROUPS_OFFSET: u32 = 0x14;
/// Load flags of a group dependency.
const LOAD_SEQUENCE: u32 = 1;
const LOAD_WAVE_SOUND_SET: u32 = 2;
const LOAD_BANK: u32 = 4;

/// Version of the group files SoundMaker writes with a dependency table.
pub const GROUP_VERSION: u32 = 0x0101_0000;

/// An item with its name; the item's options never hold the name's string index.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Named<T> {
    /// Name, or `None` for an item with no name.
    pub name: Option<String>,
    /// The item.
    pub item: T,
}

impl<T> Named<T> {
    /// An item with a name.
    pub fn new(name: &str, item: T) -> Self {
        Named {
            name: Some(name.into()),
            item,
        }
    }
}

/// A file the group loads, by file ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GroupFile {
    /// File ID in the archive.
    pub file_id: u32,
    /// True if the group holds a copy of the file.
    pub embedded: bool,
}

/// A group file, made from the archive's other files when the archive is built.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GroupSpec {
    /// Group file version; `0x0101_0000` and later have a dependency table.
    pub version: u32,
    /// The files, in table order.
    pub files: Vec<GroupFile>,
    /// Items whose files the group loads, or `None` for no dependency table.
    pub dependencies: Option<Vec<Dependency>>,
    /// True to end the group file without its last padding, as some Wii U groups are stored.
    pub unpadded_end: bool,
    /// True to write the padding after the last block; only groups kept outside the archive store it.
    pub trailing_padding: bool,
    /// The group's own copies of embedded files that differ from the archive's file, by file ID.
    pub copies: BTreeMap<u32, Vec<u8>>,
}

/// One entry of the file table, with its data.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ArchiveFile {
    /// Stored in the archive, or inside the first group that embeds it.
    Internal(Vec<u8>),
    /// Stored only inside the groups that embed it; the file table has no data for it.
    GroupOnly(Vec<u8>),
    /// On Wii U and Switch, an entry with no offset or size whose data is in none of the groups.
    Empty,
    /// A group file.
    Group(GroupSpec),
    /// A separate file next to the archive, by path.
    External(String),
    /// No data.
    None,
}

/// The sound archive player settings: how many sounds and tracks can play at once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PlayerSettings {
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
    /// Stream buffer length, in units of the default; 0 when unset.
    pub stream_buffer_times: u16,
    /// The value after the counts, kept as read; 0 except on some Switch archives.
    pub extra: u32,
}

impl PlayerSettings {
    fn to_bytes(self, endian: crate::Endian) -> Vec<u8> {
        let mut w = crate::Writer::new(endian);
        for v in [
            self.sequences,
            self.sequence_tracks,
            self.streams,
            self.stream_tracks,
            self.stream_channels,
            self.waves,
            self.wave_tracks,
            self.stream_buffer_times,
        ] {
            w.u16(v);
        }
        w.u32(self.extra);
        w.into_inner()
    }

    fn from_bytes(b: &[u8], endian: crate::Endian) -> Option<Self> {
        let r = crate::Reader::new(b.get(..PLAYER_SETTINGS_SIZE)?, endian);
        let mut r = r.at(0).ok()?;
        let mut v = [0u16; 8];
        for x in &mut v {
            *x = r.u16().ok()?;
        }
        Some(PlayerSettings {
            sequences: v[0],
            sequence_tracks: v[1],
            streams: v[2],
            stream_tracks: v[3],
            stream_channels: v[4],
            waves: v[5],
            wave_tracks: v[6],
            stream_buffer_times: v[7],
            extra: r.u32().ok()?,
        })
    }
}

/// Every item of a sound archive, ready to be laid out as a new archive.
///
/// Each table's order gives its item IDs. Items point at each other by item ID and at files by
/// file ID, as in the archive itself.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ArchiveItems {
    /// Console family.
    pub flavor: Flavor,
    /// Archive version.
    pub version: u32,
    /// True to store the names in a STRG block.
    pub string_table: bool,
    /// Sounds.
    pub sounds: Vec<Named<SoundInfo>>,
    /// Sound groups: sequence sets and wave sound sets.
    pub sound_groups: Vec<Named<SoundGroupInfo>>,
    /// Banks.
    pub banks: Vec<Named<BankInfo>>,
    /// Wave archives.
    pub wave_archives: Vec<Named<WaveArchiveInfo>>,
    /// Groups.
    pub groups: Vec<Named<GroupInfo>>,
    /// Players.
    pub players: Vec<Named<PlayerInfo>>,
    /// Files, by file ID.
    pub files: Vec<ArchiveFile>,
    /// Groups kept in their own files outside the archive, by group index.
    pub outside_groups: BTreeMap<u32, GroupSpec>,
    /// Player settings.
    pub player_settings: PlayerSettings,
}

fn take_name<T: Clone>(
    item: &T,
    options: impl Fn(&mut T) -> &mut OptionParams,
    archive: &SoundArchive,
) -> Named<T> {
    let mut item = item.clone();
    let o = options(&mut item);
    let name = o
        .string_id()
        .and_then(|i| archive.string(i))
        .map(String::from);
    remove_option(o, option_bit::STRING_ID);
    Named { name, item }
}

fn remove_option(o: &mut OptionParams, bit: u32) {
    if o.flags & (1 << bit) != 0 {
        let i = (o.flags & ((1 << bit) - 1)).count_ones() as usize;
        o.flags &= !(1 << bit);
        if i < o.values.len() {
            o.values.remove(i);
        }
    }
}

fn invalid(what: &'static str) -> Error {
    Error::new(ErrorKind::Invalid(what), 0)
}

impl ArchiveItems {
    /// An archive with no items.
    pub fn new(flavor: Flavor, version: u32) -> Self {
        ArchiveItems {
            flavor,
            version,
            string_table: true,
            sounds: Vec::new(),
            sound_groups: Vec::new(),
            banks: Vec::new(),
            wave_archives: Vec::new(),
            groups: Vec::new(),
            players: Vec::new(),
            files: Vec::new(),
            outside_groups: BTreeMap::new(),
            player_settings: PlayerSettings::default(),
        }
    }

    /// The items of a parsed archive.
    pub fn from_archive(a: &SoundArchive) -> Result<Self> {
        let header = a.header();
        let flavor = header
            .flavor()
            .ok_or_else(|| invalid("unknown archive family"))?;
        let info = a.info();
        let player_settings = PlayerSettings::from_bytes(&info.archive_player, header.endian)
            .ok_or_else(|| invalid("sound archive player settings are not in the standard form"))?;

        let f_family = flavor != Flavor::Ctr;
        let mut files = Vec::with_capacity(info.files.len());
        for (i, f) in info.files.iter().enumerate() {
            // Wii U and Switch entries end with the groups that load the file, which are checked once the items are known.
            let tail_ok =
                f.tail.is_empty() || (f_family && !matches!(f.location, FileLocation::External(_)));
            if !tail_ok || f.options.flags != 0 || f.location_reserved != 0 {
                return Err(invalid("file entry has extra data"));
            }
            files.push(match &f.location {
                FileLocation::None { type_id: 0 } => ArchiveFile::None,
                // A Wii U or Switch file kept only in groups has an internal location with no offset or size.
                FileLocation::Internal(s) if f_family && s.reference.offset == u32::MAX => {
                    ArchiveFile::None
                }
                FileLocation::None { .. } => return Err(invalid("file entry has an unusual type")),
                FileLocation::External(_) => ArchiveFile::External(
                    String::from_utf8_lossy(f.location.external_path().unwrap_or(&[])).into(),
                ),
                FileLocation::Internal(_) => {
                    let data = a.file_data(i as u32)?;
                    let magic = data.get(..4).and_then(|m| m.try_into().ok());
                    match magic.and_then(FileKind::from_magic) {
                        Some(FileKind::Group) => ArchiveFile::Group(GroupSpec::from_bytes(data)?),
                        _ => ArchiveFile::Internal(data.to_vec()),
                    }
                }
            });
        }
        // Files with no data of their own may still have a copy inside a group.
        for gi in 0..info.files.len() {
            if !matches!(files[gi], ArchiveFile::Group(_)) {
                continue;
            }
            let group = Group::from_bytes(a.file_data(gi as u32)?)?;
            let copies = take_group_files(&group, &mut files);
            if let ArchiveFile::Group(spec) = &mut files[gi] {
                spec.copies = copies;
            }
        }
        let mut outside_groups = BTreeMap::new();
        for (&gi, group) in a.added_groups() {
            let mut spec = GroupSpec::from_group(group);
            spec.trailing_padding = group.trailing_padding;
            spec.copies = take_group_files(group, &mut files);
            outside_groups.insert(gi, spec);
        }
        for (slot, f) in files.iter_mut().zip(&info.files) {
            if matches!(slot, ArchiveFile::None) && matches!(f.location, FileLocation::Internal(_))
            {
                *slot = ArchiveFile::Empty;
            }
        }

        let items = ArchiveItems {
            flavor,
            version: header.version,
            string_table: a.strg().is_some(),
            sounds: info
                .sounds
                .iter()
                .map(|x| take_name(x, |x| &mut x.options, a))
                .collect(),
            sound_groups: info
                .sound_groups
                .iter()
                .map(|x| take_name(x, |x| &mut x.options, a))
                .collect(),
            banks: info
                .banks
                .iter()
                .map(|x| take_name(x, |x| &mut x.options, a))
                .collect(),
            wave_archives: info
                .wave_archives
                .iter()
                .map(|x| take_name(x, |x| &mut x.options, a))
                .collect(),
            groups: info
                .groups
                .iter()
                .map(|x| take_name(x, |x| &mut x.options, a))
                .collect(),
            players: info
                .players
                .iter()
                .map(|x| take_name(x, |x| &mut x.options, a))
                .collect(),
            files,
            outside_groups,
            player_settings,
        };
        if f_family {
            let groups = items.file_groups();
            for (i, f) in info.files.iter().enumerate() {
                if f.tail != items.file_entry_tail(&f.location, &groups[i]) {
                    return Err(invalid(
                        "file entry's group table does not match the groups",
                    ));
                }
            }
        }
        Ok(items)
    }

    /// Wii U and Switch count sequences per sound and wave archives once per group that embeds or explicitly links them.
    fn file_groups(&self) -> Vec<Vec<u32>> {
        let mut uses: Vec<(u32, u32, u32)> = Vec::new();
        let mut seen = BTreeSet::new();
        for (gi, g) in self.groups.iter().enumerate() {
            let gi = gi as u32;
            let spec = match self.files.get(g.item.fields[0] as usize) {
                Some(ArchiveFile::Group(spec)) => spec,
                _ => match self.outside_groups.get(&gi) {
                    Some(spec) => spec,
                    None => continue,
                },
            };
            // Each use is the item that orders it, the file and whether it counts once.
            let mut found: Vec<(u32, u32, bool)> = Vec::new();
            let deps = spec.dependencies.as_deref().unwrap_or(&[]);
            for (k, d) in deps.iter().enumerate() {
                // A repeated dependency adds no more uses.
                if deps[..k].contains(d) {
                    continue;
                }
                let (kind, index) = (d.item.kind(), d.item.index());
                match kind {
                    item_type::SOUND => self.sound_uses(index, d.load_flags, &mut found),
                    item_type::SOUND_GROUP => {
                        let Some(sg) = self.sound_groups.get(index as usize) else {
                            continue;
                        };
                        let sg = &sg.item;
                        if sg.wave_sound_group.is_some() && d.load_flags & LOAD_WAVE_SOUND_SET != 0
                        {
                            for &f in sg.file_ids.iter().flatten() {
                                found.push((d.item.0, f, true));
                            }
                        }
                        if !sg.start_id.is_none() && !sg.end_id.is_none() {
                            for si in sg.start_id.index()..=sg.end_id.index() {
                                self.sound_uses(si, d.load_flags, &mut found);
                            }
                        }
                    }
                    item_type::BANK => self.bank_uses(d.item, d.load_flags, &mut found),
                    item_type::WAVE_ARCHIVE => {
                        if let Some(w) = self.wave_archives.get(index as usize) {
                            found.push((d.item.0, w.item.fields[0], true));
                        }
                    }
                    _ => {}
                }
            }
            let embedded = |file: u32| spec.files.iter().any(|f| f.file_id == file && f.embedded);
            for (wi, w) in self.wave_archives.iter().enumerate() {
                if embedded(w.item.fields[0]) {
                    let id = ItemId::new(item_type::WAVE_ARCHIVE, wi as u32);
                    found.push((id.0, w.item.fields[0], true));
                }
            }
            for (key, file, once) in found {
                if spec.files.iter().any(|f| f.file_id == file)
                    && (!once || seen.insert((gi, file)))
                {
                    uses.push((key, gi, file));
                }
            }
        }
        uses.sort_by_key(|&(key, gi, _)| (key, gi));
        let mut out = alloc::vec![Vec::new(); self.files.len()];
        for (_, gi, file) in uses {
            if let Some(list) = out.get_mut(file as usize) {
                list.push(gi);
            }
        }
        out
    }

    fn sound_uses(&self, index: u32, flags: u32, out: &mut Vec<(u32, u32, bool)>) {
        let Some(s) = self.sounds.get(index as usize) else {
            return;
        };
        let key = ItemId::new(item_type::SOUND, index).0;
        match &s.item.detail {
            SoundDetail::Sequence(q) => {
                if flags & LOAD_SEQUENCE != 0 {
                    out.push((key, s.item.file_id, false));
                }
                for &b in q.banks.iter().filter(|b| !b.is_none()) {
                    self.bank_uses(b, flags, out);
                }
            }
            SoundDetail::Wave(_) => {
                if flags & LOAD_WAVE_SOUND_SET != 0 {
                    out.push((key, s.item.file_id, true));
                }
            }
            SoundDetail::Stream(_) => {
                out.push((key, s.item.file_id, false));
                if let Some(f) = s.item.stream_prefetch_file(self.flavor.endian()) {
                    out.push((key, f, false));
                }
            }
        }
    }

    fn bank_uses(&self, bank: ItemId, flags: u32, out: &mut Vec<(u32, u32, bool)>) {
        if flags & LOAD_BANK != 0 {
            if let Some(b) = self.banks.get(bank.index() as usize) {
                out.push((bank.0, b.item.file_id, true));
            }
        }
    }

    /// The bytes after a file entry's location: on Wii U and Switch, the table of `groups` for a file with an internal
    /// location.
    fn file_entry_tail(&self, location: &FileLocation, groups: &[u32]) -> Vec<u8> {
        if self.flavor == Flavor::Ctr || !matches!(location, FileLocation::Internal(_)) {
            return Vec::new();
        }
        let mut w = crate::Writer::new(self.flavor.endian());
        w.u16(FILE_GROUPS);
        w.u16(0);
        w.u32(FILE_GROUPS_OFFSET);
        w.u32(groups.len() as u32);
        for &g in groups {
            ItemId::new(item_type::GROUP, g).write(&mut w);
        }
        w.into_inner()
    }

    /// Names in string index order, with their item IDs: sounds, sound groups, banks, wave
    /// archives, groups, then players.
    fn names(&self) -> Vec<(&[u8], ItemId)> {
        fn add<'a, T>(out: &mut Vec<(&'a [u8], ItemId)>, kind: u8, items: &'a [Named<T>]) {
            for (i, x) in items.iter().enumerate() {
                if let Some(n) = &x.name {
                    out.push((n.as_bytes(), ItemId::new(kind, i as u32)));
                }
            }
        }
        let mut out = Vec::new();
        add(&mut out, item_type::SOUND, &self.sounds);
        add(&mut out, item_type::SOUND_GROUP, &self.sound_groups);
        add(&mut out, item_type::BANK, &self.banks);
        add(&mut out, item_type::WAVE_ARCHIVE, &self.wave_archives);
        add(&mut out, item_type::GROUP, &self.groups);
        add(&mut out, item_type::PLAYER, &self.players);
        out
    }

    /// The group file of a group spec, with the copies of its embedded files.
    fn group(&self, spec: &GroupSpec) -> Result<Group> {
        let flavor = self.flavor;
        let mut blocks = alloc::vec![
            SizedReference::new(type_id::GROUP_INFO_BLOCK, 0, 0),
            SizedReference::new(type_id::GROUP_FILE_BLOCK, 0, 0),
        ];
        if spec.dependencies.is_some() {
            blocks.push(SizedReference::new(type_id::GROUP_INFX_BLOCK, 0, 0));
        }
        let mut entries = Vec::with_capacity(spec.files.len());
        for f in &spec.files {
            let data = match (f.embedded, self.files.get(f.file_id as usize)) {
                (false, _) => None,
                (true, _) if spec.copies.contains_key(&f.file_id) => {
                    spec.copies.get(&f.file_id).cloned()
                }
                (true, Some(ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d))) => {
                    Some(d.clone())
                }
                (true, _) => return Err(invalid("group embeds a file that has no data")),
            };
            entries.push(GroupEntry {
                file_id: f.file_id,
                data,
            });
        }
        Ok(Group {
            header: FileHeader {
                magic: FileKind::Group.magic(flavor),
                endian: flavor.endian(),
                header_size: HEADER_SIZE,
                version: spec.version,
                file_size: 0,
                reserved: 0,
                padding: alloc::vec![0; usize::from(HEADER_SIZE) - 0x14 - blocks.len() * 12],
                blocks,
            },
            entries,
            dependencies: spec.dependencies.clone(),
            trailing_padding: spec.trailing_padding,
            unpadded_end: spec.unpadded_end,
        })
    }

    /// Lays out the archive.
    ///
    /// Names get string indices in table order. Each file with data gets its own place in the
    /// FILE block, in file ID order, except a file embedded in a group, which points into the
    /// first group that holds it.
    pub fn build(&self) -> Result<SoundArchive> {
        let endian = self.flavor.endian();
        let names = self.names();
        let strg = match self.string_table {
            true => Some(Strg::new(&names)?),
            false => None,
        };

        // String indices follow the order of `names`.
        let mut next = 0u32;
        let mut named = |n: &Option<String>, o: &OptionParams| -> OptionParams {
            let mut o = o.clone();
            remove_option(&mut o, option_bit::STRING_ID);
            if n.is_some() && self.string_table {
                o.set(option_bit::STRING_ID, next);
            }
            if n.is_some() {
                next += 1;
            }
            o
        };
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
        for x in &self.sounds {
            let mut item = x.item.clone();
            item.options = named(&x.name, &item.options);
            info.sounds.push(item);
        }
        for x in &self.sound_groups {
            let mut item = x.item.clone();
            item.options = named(&x.name, &item.options);
            info.sound_groups.push(item);
        }
        for x in &self.banks {
            let mut item = x.item.clone();
            item.options = named(&x.name, &item.options);
            info.banks.push(item);
        }
        for x in &self.wave_archives {
            let mut item = x.item.clone();
            item.options = named(&x.name, &item.options);
            info.wave_archives.push(item);
        }
        for x in &self.groups {
            let mut item = x.item.clone();
            item.options = named(&x.name, &item.options);
            info.groups.push(item);
        }
        for x in &self.players {
            let mut item = x.item.clone();
            item.options = named(&x.name, &item.options);
            info.players.push(item);
        }

        // The first group that embeds each file, with no copy of its own, holds the archive's copy.
        let mut holder: Vec<Option<usize>> = alloc::vec![None; self.files.len()];
        let mut groups: Vec<Option<(Group, Vec<u8>)>> = Vec::with_capacity(self.files.len());
        for (i, f) in self.files.iter().enumerate() {
            let ArchiveFile::Group(spec) = f else {
                groups.push(None);
                continue;
            };
            let shared = spec
                .files
                .iter()
                .filter(|g| g.embedded && !spec.copies.contains_key(&g.file_id));
            for g in shared {
                let slot = holder
                    .get_mut(g.file_id as usize)
                    .ok_or_else(|| invalid("group names a file that does not exist"))?;
                if slot.is_none() {
                    *slot = Some(i);
                }
            }
            let group = self.group(spec)?;
            let bytes = group.to_bytes()?;
            groups.push(Some((group, bytes)));
        }

        let mut block = FileBlock {
            slots: alloc::vec![None; self.files.len()],
            ..Default::default()
        };
        let mut chunk_of: Vec<Option<usize>> = alloc::vec![None; self.files.len()];
        for (i, f) in self.files.iter().enumerate() {
            let data = match f {
                ArchiveFile::Internal(d) if holder[i].is_none() => d.clone(),
                ArchiveFile::Group(_) => {
                    groups[i].as_ref().map(|g| g.1.clone()).unwrap_or_default()
                }
                _ => continue,
            };
            chunk_of[i] = Some(block.chunks.len());
            block.slots[i] = Some(FileSlot {
                chunk: block.chunks.len(),
                offset: 0,
                size: data.len(),
            });
            block.chunks.push(data);
        }
        for (i, f) in self.files.iter().enumerate() {
            if let (ArchiveFile::Internal(d), Some(g)) = (f, holder[i]) {
                let (group, _) = groups[g].as_ref().ok_or_else(|| invalid("missing group"))?;
                let offset = group
                    .file_offsets()?
                    .into_iter()
                    .find(|&(id, _)| id as usize == i)
                    .map(|(_, at)| at)
                    .ok_or_else(|| invalid("group does not hold the file"))?;
                block.slots[i] = Some(FileSlot {
                    chunk: chunk_of[g].ok_or_else(|| invalid("missing group"))?,
                    offset,
                    size: d.len(),
                });
            }
        }

        let f_family = self.flavor != Flavor::Ctr;
        let file_groups = if f_family {
            self.file_groups()
        } else {
            Vec::new()
        };
        for (i, f) in self.files.iter().enumerate() {
            let location = match f {
                ArchiveFile::Internal(_) => {
                    FileLocation::Internal(SizedReference::new(type_id::SAMPLE_DATA, 0, 0))
                }
                ArchiveFile::Group(_) => FileLocation::Internal(SizedReference::new(0, 0, 0)),
                ArchiveFile::External(path) => {
                    let mut raw = path.as_bytes().to_vec();
                    raw.push(0);
                    raw.resize(raw.len().next_multiple_of(4), 0);
                    FileLocation::External(raw)
                }
                ArchiveFile::GroupOnly(_) | ArchiveFile::Empty if f_family => {
                    FileLocation::Internal(SizedReference::new(0, u32::MAX, u32::MAX))
                }
                ArchiveFile::GroupOnly(_) | ArchiveFile::Empty | ArchiveFile::None => {
                    FileLocation::None { type_id: 0 }
                }
            };
            let groups = file_groups.get(i).map_or(&[][..], Vec::as_slice);
            let tail = self.file_entry_tail(&location, groups);
            info.files.push(FileInfo {
                location,
                location_reserved: 0,
                options: OptionParams::default(),
                tail,
            });
        }

        // The player settings are padded so the INFO block ends on a block boundary.
        info.archive_player = self.player_settings.to_bytes(endian);
        let mut w = crate::Writer::new(endian);
        info.write(&mut w)?;
        let pad = w.pos().next_multiple_of(BLOCK_ALIGN) - w.pos();
        info.archive_player.resize(PLAYER_SETTINGS_SIZE + pad, 0);

        // An empty FILE block is padded up to where the first file would start.
        if block.chunks.is_empty() {
            let mut s = crate::Writer::new(endian);
            if let Some(strg) = &strg {
                strg.write(&mut s)?;
            }
            let body = usize::from(HEADER_SIZE) + s.pos() + w.pos() + pad + 8;
            block.tail = alloc::vec![0; body.next_multiple_of(self.flavor.file_align()) - body];
        }

        let mut blocks = Vec::with_capacity(3);
        if strg.is_some() {
            blocks.push(SizedReference::new(type_id::STRG_BLOCK, 0, 0));
        }
        blocks.push(SizedReference::new(type_id::INFO_BLOCK, 0, 0));
        blocks.push(SizedReference::new(type_id::FILE_BLOCK, 0, 0));
        let header = FileHeader {
            magic: FileKind::SoundArchive.magic(self.flavor),
            endian,
            header_size: HEADER_SIZE,
            version: self.version,
            file_size: 0,
            reserved: 0,
            padding: alloc::vec![0; usize::from(HEADER_SIZE) - 0x14 - blocks.len() * 12],
            blocks,
        };
        let mut archive = SoundArchive::from_parts(header, strg, info, block)?;
        for (&gi, spec) in &self.outside_groups {
            let bytes = self.group(spec)?.to_bytes()?;
            archive.add_group(gi, &bytes)?;
        }
        Ok(archive)
    }
}

/// Gives each file with no data of its own the copy in `group`, and returns the group's copies that differ from the
/// file's data.
fn take_group_files(group: &Group, files: &mut [ArchiveFile]) -> BTreeMap<u32, Vec<u8>> {
    let mut copies = BTreeMap::new();
    for e in &group.entries {
        let (Some(data), Some(slot)) = (&e.data, files.get_mut(e.file_id as usize)) else {
            continue;
        };
        match slot {
            ArchiveFile::None => *slot = ArchiveFile::GroupOnly(data.clone()),
            ArchiveFile::GroupOnly(d) | ArchiveFile::Internal(d) if d != data => {
                copies.insert(e.file_id, data.clone());
            }
            _ => {}
        }
    }
    copies
}

impl GroupSpec {
    /// The spec of a group file, without the copies of its files.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Ok(Self::from_group(&Group::from_bytes(bytes)?))
    }

    /// The spec of a parsed group file, without the copies of its files.
    pub fn from_group(g: &Group) -> Self {
        GroupSpec {
            version: g.header.version,
            files: g
                .entries
                .iter()
                .map(|e| GroupFile {
                    file_id: e.file_id,
                    embedded: e.data.is_some(),
                })
                .collect(),
            dependencies: g.dependencies.clone(),
            unpadded_end: g.unpadded_end,
            trailing_padding: false,
            copies: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sar::info::{SequenceSoundInfo, SoundDetail};
    use alloc::vec;

    fn sound(file_id: u32, bank: u32) -> SoundInfo {
        let mut options = OptionParams::default();
        options.set(option_bit::SOUND_PRIORITY, 64);
        SoundInfo {
            file_id,
            player_id: ItemId::new(item_type::PLAYER, 0),
            volume: 96,
            remote_filter: 0,
            reserved: 0,
            detail_reserved: 0,
            options,
            sound_3d: None,
            detail: SoundDetail::Sequence(SequenceSoundInfo {
                bank_table_type: type_id::BYTE_TABLE,
                banks: vec![ItemId::new(item_type::BANK, bank)],
                alloc_track_flags: 1,
                options: OptionParams::default(),
            }),
            tail: vec![],
        }
    }

    fn sample(string_table: bool) -> ArchiveItems {
        let mut a = ArchiveItems::new(Flavor::Ctr, 0x0200_0000);
        a.string_table = string_table;
        a.sounds = vec![
            Named::new("SEQ_A", sound(0, 0)),
            Named::new("SEQ_B", sound(1, 0)),
        ];
        a.banks = vec![Named::new(
            "BANK_A",
            BankInfo {
                file_id: 2,
                table_type: type_id::BYTE_TABLE,
                wave_archives: Some(vec![ItemId::new(item_type::WAVE_ARCHIVE, 0)]),
                options: OptionParams::default(),
                tail: vec![],
            },
        )];
        a.wave_archives = vec![Named {
            name: None,
            item: WaveArchiveInfo {
                fields: [3, 0],
                options: OptionParams::default(),
                tail: vec![],
            },
        }];
        a.groups = vec![Named::new(
            "GROUP_A",
            GroupInfo {
                fields: [4],
                options: OptionParams::default(),
                tail: vec![],
            },
        )];
        let mut heap = OptionParams::default();
        heap.set(option_bit::PLAYER_HEAP_SIZE, 0);
        a.players = vec![Named::new(
            "PLAYER_A",
            PlayerInfo {
                fields: [2],
                options: heap,
                tail: vec![],
            },
        )];
        a.files = vec![
            ArchiveFile::Internal(b"CSEQ-first".to_vec()),
            ArchiveFile::Internal(b"CSEQ-second-file".to_vec()),
            ArchiveFile::GroupOnly(b"CBNK-only-in-group".to_vec()),
            ArchiveFile::Internal(b"CWAR".to_vec()),
            ArchiveFile::Group(GroupSpec {
                version: GROUP_VERSION,
                files: vec![
                    GroupFile {
                        file_id: 1,
                        embedded: true,
                    },
                    GroupFile {
                        file_id: 2,
                        embedded: true,
                    },
                    GroupFile {
                        file_id: 3,
                        embedded: false,
                    },
                ],
                dependencies: Some(vec![Dependency {
                    item: ItemId::new(item_type::SOUND, 1),
                    load_flags: u32::MAX,
                }]),
                unpadded_end: false,
                trailing_padding: false,
                copies: BTreeMap::new(),
            }),
            ArchiveFile::External("stream/STRM_A.bcstm".into()),
            ArchiveFile::None,
        ];
        a.player_settings.sequences = 4;
        a
    }

    #[test]
    fn linked_wave_archives_must_be_listed_and_named() {
        let mut items = sample(true);
        items.flavor = Flavor::Nx;
        fn group(items: &mut ArchiveItems) -> &mut GroupSpec {
            match &mut items.files[4] {
                ArchiveFile::Group(g) => g,
                _ => unreachable!(),
            }
        }
        assert!(items.file_groups()[3].is_empty());
        group(&mut items)
            .dependencies
            .as_mut()
            .unwrap()
            .push(Dependency {
                item: ItemId::new(item_type::WAVE_ARCHIVE, 0),
                load_flags: u32::MAX,
            });
        assert_eq!(items.file_groups()[3], [0]);
        group(&mut items).files[2].embedded = true;
        assert_eq!(items.file_groups()[3], [0]);
        group(&mut items).files.pop();
        assert!(items.file_groups()[3].is_empty());
    }

    #[test]
    fn builds_and_reads_back() {
        let items = sample(true);
        let archive = items.build().unwrap();
        let bytes = archive.to_bytes().unwrap();
        let back = SoundArchive::from_bytes(&bytes).unwrap();
        assert_eq!(ArchiveItems::from_archive(&back).unwrap(), items);
        assert_eq!(back.find("SEQ_B"), Some(ItemId::new(item_type::SOUND, 1)));
        assert_eq!(
            back.find("PLAYER_A"),
            Some(ItemId::new(item_type::PLAYER, 0))
        );
        assert_eq!(back.name(ItemId::new(item_type::GROUP, 0)), Some("GROUP_A"));
        assert_eq!(back.file_data(1).unwrap(), b"CSEQ-second-file");
        assert!(back.file_data(2).is_err());

        // The second sequence lives inside the group, so the group holds its only bytes.
        let group = Group::from_bytes(back.file_data(4).unwrap()).unwrap();
        assert_eq!(group.file(1), Some(&b"CSEQ-second-file"[..]));
        assert_eq!(group.file(2), Some(&b"CBNK-only-in-group"[..]));
        assert_eq!(group.file(3), None);
        assert_eq!(back.files().chunks.len(), 3);
        assert_eq!(back.info().sound_counts().unwrap().sequences, 4);
        assert_eq!(back.files().data(5), None);
    }

    #[test]
    fn without_names() {
        let items = sample(false);
        let bytes = items.build().unwrap().to_bytes().unwrap();
        let back = SoundArchive::from_bytes(&bytes).unwrap();
        assert!(back.strg().is_none());
        assert_eq!(back.header().blocks.len(), 2);
        let back = ArchiveItems::from_archive(&back).unwrap();
        assert!(back.sounds.iter().all(|s| s.name.is_none()));
        assert_eq!(back.files, items.files);
    }

    #[test]
    fn a_group_keeps_its_own_copy() {
        let mut items = sample(true);
        if let ArchiveFile::Group(g) = &mut items.files[4] {
            g.copies.insert(1, b"CSEQ-group-copy".to_vec());
        }
        let bytes = items.build().unwrap().to_bytes().unwrap();
        let back = SoundArchive::from_bytes(&bytes).unwrap();
        assert_eq!(back.file_data(1).unwrap(), b"CSEQ-second-file");
        let group = Group::from_bytes(back.file_data(4).unwrap()).unwrap();
        assert_eq!(group.file(1), Some(&b"CSEQ-group-copy"[..]));
        let again = ArchiveItems::from_archive(&back).unwrap();
        assert_eq!(again.files, items.files);
        assert_eq!(again.build().unwrap().to_bytes().unwrap(), bytes);
    }

    #[test]
    fn groups_kept_outside() {
        for flavor in [Flavor::Ctr, Flavor::Nx] {
            let mut items = sample(true);
            items.flavor = flavor;
            let ArchiveFile::Group(mut spec) =
                core::mem::replace(&mut items.files[4], ArchiveFile::None)
            else {
                unreachable!()
            };
            spec.trailing_padding = true;
            items.groups[0].item.fields[0] = u32::MAX;
            items.outside_groups.insert(0, spec);
            let built = items.build().unwrap();
            let group = built.added_groups()[&0].to_bytes().unwrap();
            let mut back = SoundArchive::from_bytes(&built.to_bytes().unwrap()).unwrap();
            assert!(back.stored_file(2).is_err());
            assert_ne!(
                ArchiveItems::from_archive(&back).ok().as_ref(),
                Some(&items)
            );
            assert_eq!(back.outside_groups().collect::<Vec<_>>(), [0]);
            back.add_group(0, &group).unwrap();
            assert_eq!(back.stored_file(2).unwrap(), b"CBNK-only-in-group");
            assert_eq!(back.added_group_file(2).map(|x| x.0), Some(0));
            assert_eq!(ArchiveItems::from_archive(&back).unwrap(), items);
            assert!(back.add_group(1, &group).is_err());
        }
    }

    #[test]
    fn rejects_bad_groups() {
        let mut items = sample(true);
        items.files[6] = ArchiveFile::Group(GroupSpec {
            version: GROUP_VERSION,
            files: vec![GroupFile {
                file_id: 5,
                embedded: true,
            }],
            dependencies: None,
            unpadded_end: false,
            trailing_padding: false,
            copies: BTreeMap::new(),
        });
        assert!(items.build().is_err());
        if let ArchiveFile::Group(g) = &mut items.files[6] {
            g.files[0].file_id = 99;
        }
        assert!(items.build().is_err());
    }
}
