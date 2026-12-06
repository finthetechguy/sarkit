//! Structures shared by every file: the file header, references and item IDs.

use alloc::vec::Vec;

use crate::error::{Context, ErrorKind, Result};
use crate::reader::{Endian, Reader};
use crate::writer::Writer;

/// Console family a file belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Flavor {
    /// 3DS files (`C` magic, little-endian containers).
    Ctr,
    /// Wii U files (`F` magic, big-endian).
    Cafe,
    /// Switch files (`F` magic, little-endian).
    Nx,
}

impl Flavor {
    /// Detects the family from the first magic byte and the byte order.
    pub fn detect(magic: [u8; 4], endian: Endian) -> Option<Self> {
        match (magic[0], endian) {
            (b'C', Endian::Little) => Some(Flavor::Ctr),
            (b'F', Endian::Big) => Some(Flavor::Cafe),
            (b'F', Endian::Little) => Some(Flavor::Nx),
            _ => None,
        }
    }

    /// The first magic byte for this family.
    pub fn prefix(self) -> u8 {
        match self {
            Flavor::Ctr => b'C',
            Flavor::Cafe | Flavor::Nx => b'F',
        }
    }

    /// The byte order of the file containers.
    pub fn endian(self) -> Endian {
        match self {
            Flavor::Ctr | Flavor::Nx => Endian::Little,
            Flavor::Cafe => Endian::Big,
        }
    }

    /// The byte order of operands in sequence bytecode.
    pub fn sequence_data_endian(self) -> Endian {
        match self {
            Flavor::Nx => Endian::Little,
            Flavor::Ctr | Flavor::Cafe => Endian::Big,
        }
    }

    /// Packs a version number the way this family stores it.
    pub fn pack_version(self, major: u8, minor: u8, revision: u8) -> u32 {
        let v = u32::from_be_bytes([major, minor, revision, 0]);
        match self {
            Flavor::Ctr => v,
            Flavor::Cafe | Flavor::Nx => v >> 8,
        }
    }

    /// Alignment of files stored in archives, wave archives and groups, from the start of the outer file.
    pub fn file_align(self) -> usize {
        match self {
            Flavor::Ctr | Flavor::Cafe => 0x20,
            Flavor::Nx => 0x40,
        }
    }

    /// Major, minor and revision numbers of a version stored by this family.
    pub fn version_parts(self, version: u32) -> (u8, u8, u8) {
        let b = version.to_be_bytes();
        match self {
            Flavor::Ctr => (b[0], b[1], b[2]),
            Flavor::Cafe | Flavor::Nx => (b[1], b[2], b[3]),
        }
    }
}

/// Kind of file, from the last three magic bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FileKind {
    /// Sound archive (`SAR`).
    SoundArchive,
    /// Sequence (`SEQ`).
    Sequence,
    /// Instrument bank (`BNK`).
    Bank,
    /// Wave archive (`WAR`).
    WaveArchive,
    /// Single wave (`WAV`).
    Wave,
    /// Stream (`STM`).
    Stream,
    /// Stream prefetch data (`STP`).
    StreamPrefetch,
    /// Wave sound set (`WSD`).
    WaveSound,
    /// Group (`GRP`).
    Group,
}

impl FileKind {
    const ALL: [(FileKind, &'static [u8; 3]); 9] = [
        (FileKind::SoundArchive, b"SAR"),
        (FileKind::Sequence, b"SEQ"),
        (FileKind::Bank, b"BNK"),
        (FileKind::WaveArchive, b"WAR"),
        (FileKind::Wave, b"WAV"),
        (FileKind::Stream, b"STM"),
        (FileKind::StreamPrefetch, b"STP"),
        (FileKind::WaveSound, b"WSD"),
        (FileKind::Group, b"GRP"),
    ];

    /// Detects the kind from a magic, ignoring the family prefix.
    pub fn from_magic(magic: [u8; 4]) -> Option<Self> {
        let tail = [magic[1], magic[2], magic[3]];
        Self::ALL.iter().find(|(_, m)| **m == tail).map(|(k, _)| *k)
    }

    /// The full magic for this kind in a family.
    pub fn magic(self, flavor: Flavor) -> [u8; 4] {
        let tail = Self::ALL
            .iter()
            .find(|(k, _)| *k == self)
            .map_or(b"???", |(_, m)| *m);
        [flavor.prefix(), tail[0], tail[1], tail[2]]
    }
}

/// Type IDs found in references.
pub mod type_id {
    /// Table of bytes.
    pub const BYTE_TABLE: u16 = 0x0100;
    /// Table of references.
    pub const REFERENCE_TABLE: u16 = 0x0101;
    /// DSP-ADPCM codec info.
    pub const DSP_ADPCM_INFO: u16 = 0x0300;
    /// IMA-ADPCM codec info.
    pub const IMA_ADPCM_INFO: u16 = 0x0301;
    /// Sample data.
    pub const SAMPLE_DATA: u16 = 0x1f00;
    /// String entry.
    pub const STRING: u16 = 0x1f01;

    /// Sound archive STRG block.
    pub const STRG_BLOCK: u16 = 0x2000;
    /// Sound archive INFO block.
    pub const INFO_BLOCK: u16 = 0x2001;
    /// Sound archive FILE block.
    pub const FILE_BLOCK: u16 = 0x2002;

    /// Sound info table.
    pub const SOUND_INFO_SECTION: u16 = 0x2100;
    /// Bank info table.
    pub const BANK_INFO_SECTION: u16 = 0x2101;
    /// Player info table.
    pub const PLAYER_INFO_SECTION: u16 = 0x2102;
    /// Wave archive info table.
    pub const WAVE_ARCHIVE_INFO_SECTION: u16 = 0x2103;
    /// Sound group info table.
    pub const SOUND_GROUP_INFO_SECTION: u16 = 0x2104;
    /// Group info table.
    pub const GROUP_INFO_SECTION: u16 = 0x2105;
    /// File info table.
    pub const FILE_INFO_SECTION: u16 = 0x2106;

    /// Sound info entry.
    pub const SOUND_INFO: u16 = 0x2200;
    /// Stream sound info.
    pub const STREAM_SOUND_INFO: u16 = 0x2201;
    /// Wave sound info.
    pub const WAVE_SOUND_INFO: u16 = 0x2202;
    /// Sequence sound info.
    pub const SEQUENCE_SOUND_INFO: u16 = 0x2203;
    /// Sound group info entry.
    pub const SOUND_GROUP_INFO: u16 = 0x2204;
    /// Wave sound group extra info.
    pub const WAVE_SOUND_GROUP_INFO: u16 = 0x2205;
    /// Bank info entry.
    pub const BANK_INFO: u16 = 0x2206;
    /// Wave archive info entry.
    pub const WAVE_ARCHIVE_INFO: u16 = 0x2207;
    /// Group info entry.
    pub const GROUP_INFO: u16 = 0x2208;
    /// Player info entry.
    pub const PLAYER_INFO: u16 = 0x2209;
    /// File info entry.
    pub const FILE_INFO: u16 = 0x220a;
    /// Sound archive player info.
    pub const SOUND_ARCHIVE_PLAYER_INFO: u16 = 0x220b;
    /// File stored inside the archive.
    pub const INTERNAL_FILE_INFO: u16 = 0x220c;
    /// File stored outside the archive.
    pub const EXTERNAL_FILE_INFO: u16 = 0x220d;
    /// Track of a stream sound's settings.
    pub const STREAM_TRACK_INFO: u16 = 0x220e;
    /// Send levels.
    pub const SEND_INFO: u16 = 0x220f;
    /// Extra settings of a stream sound.
    pub const STREAM_SOUND_EXTENSION: u16 = 0x2210;

    /// String table.
    pub const STRING_TABLE: u16 = 0x2400;
    /// Name lookup tree.
    pub const PATRICIA_TREE: u16 = 0x2401;

    /// Stream INFO block.
    pub const STREAM_INFO_BLOCK: u16 = 0x4000;
    /// Stream SEEK block.
    pub const STREAM_SEEK_BLOCK: u16 = 0x4001;
    /// Stream DATA block.
    pub const STREAM_DATA_BLOCK: u16 = 0x4002;
    /// Stream REGN block.
    pub const STREAM_REGION_BLOCK: u16 = 0x4003;
    /// Stream prefetch PDAT block.
    pub const STREAM_PREFETCH_DATA_BLOCK: u16 = 0x4004;

    /// Sequence DATA block.
    pub const SEQ_DATA_BLOCK: u16 = 0x5000;
    /// Sequence LABL block.
    pub const SEQ_LABEL_BLOCK: u16 = 0x5001;

    /// Bank INFO block.
    pub const BANK_INFO_BLOCK: u16 = 0x5800;

    /// Wave archive or wave sound INFO block.
    pub const WAVE_ARCHIVE_INFO_BLOCK: u16 = 0x6800;
    /// Wave archive FILE block.
    pub const WAVE_ARCHIVE_FILE_BLOCK: u16 = 0x6801;

    /// Wave INFO block.
    pub const WAVE_INFO_BLOCK: u16 = 0x7000;
    /// Wave DATA block.
    pub const WAVE_DATA_BLOCK: u16 = 0x7001;

    /// Group INFO block.
    pub const GROUP_INFO_BLOCK: u16 = 0x7800;
    /// Group FILE block.
    pub const GROUP_FILE_BLOCK: u16 = 0x7801;
    /// Group INFX block.
    pub const GROUP_INFX_BLOCK: u16 = 0x7802;
}

/// A typed offset to another structure; the base of the offset depends on where it is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Reference {
    /// Type of the target.
    pub type_id: u16,
    /// Padding after the type, kept as read.
    pub reserved: u16,
    /// Offset of the target, or `u32::MAX` for none.
    pub offset: u32,
}

impl Reference {
    /// Size in bytes.
    pub const SIZE: usize = 8;

    /// A reference that points at nothing.
    pub const NULL: Reference = Reference {
        type_id: 0,
        reserved: 0,
        offset: u32::MAX,
    };

    /// Creates a reference.
    pub fn new(type_id: u16, offset: u32) -> Self {
        Reference {
            type_id,
            reserved: 0,
            offset,
        }
    }

    /// True if the reference points at nothing.
    pub fn is_null(&self) -> bool {
        self.offset == u32::MAX
    }

    /// The offset added to `base`, or `None` for a null reference.
    pub fn target(&self, base: usize) -> Option<usize> {
        if self.is_null() {
            None
        } else {
            base.checked_add(self.offset as usize)
        }
    }

    /// Reads a reference.
    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Reference {
            type_id: r.u16()?,
            reserved: r.u16()?,
            offset: r.u32()?,
        })
    }

    /// Writes a reference.
    pub fn write(&self, w: &mut Writer) {
        w.u16(self.type_id);
        w.u16(self.reserved);
        w.u32(self.offset);
    }
}

/// A reference with the size of its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SizedReference {
    /// The reference.
    pub reference: Reference,
    /// Size of the target in bytes.
    pub size: u32,
}

impl SizedReference {
    /// Size in bytes.
    pub const SIZE: usize = 12;

    /// Creates a sized reference.
    pub fn new(type_id: u16, offset: u32, size: u32) -> Self {
        SizedReference {
            reference: Reference::new(type_id, offset),
            size,
        }
    }

    /// Reads a sized reference.
    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(SizedReference {
            reference: Reference::read(r)?,
            size: r.u32()?,
        })
    }

    /// Writes a sized reference.
    pub fn write(&self, w: &mut Writer) {
        self.reference.write(w);
        w.u32(self.size);
    }
}

/// A `u32` count followed by that many references.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct ReferenceTable {
    /// The references, in file order.
    pub refs: Vec<Reference>,
}

impl ReferenceTable {
    /// Reads a reference table.
    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        let count = r.u32()? as usize;
        let count = r.check_count(count, Reference::SIZE)?;
        let mut refs = Vec::with_capacity(count);
        for i in 0..count {
            refs.push(Reference::read(r).context(("ref", i))?);
        }
        Ok(ReferenceTable { refs })
    }

    /// Writes a reference table.
    pub fn write(&self, w: &mut Writer) {
        w.u32(self.refs.len() as u32);
        for r in &self.refs {
            r.write(w);
        }
    }

    /// Size in bytes when written.
    pub fn size(&self) -> usize {
        4 + self.refs.len() * Reference::SIZE
    }
}

/// Kind of item an [`ItemId`] points at.
pub mod item_type {
    /// Sound.
    pub const SOUND: u8 = 0x01;
    /// Sound group.
    pub const SOUND_GROUP: u8 = 0x02;
    /// Bank.
    pub const BANK: u8 = 0x03;
    /// Player.
    pub const PLAYER: u8 = 0x04;
    /// Wave archive.
    pub const WAVE_ARCHIVE: u8 = 0x05;
    /// Group.
    pub const GROUP: u8 = 0x06;
}

/// An archive item ID: the item type in the high byte and the index in the low 24 bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemId(pub u32);

impl ItemId {
    /// The ID used for "no item".
    pub const NONE: ItemId = ItemId(u32::MAX);

    /// Creates an ID from a type and an index; the index is cut to 24 bits.
    pub fn new(kind: u8, index: u32) -> Self {
        ItemId((u32::from(kind) << 24) | (index & 0x00ff_ffff))
    }

    /// The item type.
    pub fn kind(self) -> u8 {
        (self.0 >> 24) as u8
    }

    /// The index within the item type.
    pub fn index(self) -> u32 {
        self.0 & 0x00ff_ffff
    }

    /// True for the "no item" ID.
    pub fn is_none(self) -> bool {
        self == Self::NONE
    }

    /// Reads an item ID.
    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(ItemId(r.u32()?))
    }

    /// Writes an item ID.
    pub fn write(self, w: &mut Writer) {
        w.u32(self.0);
    }
}

/// A flag word followed by one `u32` for each set bit, in bit order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct OptionParams {
    /// The flag word.
    pub flags: u32,
    /// One value per set flag bit, lowest bit first.
    pub values: Vec<u32>,
}

impl OptionParams {
    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self> {
        let flags = r.u32().context("flags")?;
        let count = flags.count_ones() as usize;
        let mut values = Vec::with_capacity(count);
        for _ in 0..count {
            values.push(r.u32().context("values")?);
        }
        Ok(OptionParams { flags, values })
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.flags);
        for &v in &self.values {
            w.u32(v);
        }
    }

    /// Size in bytes when written.
    pub fn size(&self) -> usize {
        4 + 4 * self.values.len()
    }

    fn slot(&self, bit: u32) -> Option<usize> {
        (bit < 32 && self.flags & (1 << bit) != 0)
            .then(|| (self.flags & ((1 << bit) - 1)).count_ones() as usize)
    }

    /// The value for a bit, if the bit is set.
    pub fn get(&self, bit: u32) -> Option<u32> {
        self.values.get(self.slot(bit)?).copied()
    }

    /// Sets the value for a bit, adding the bit if needed.
    pub fn set(&mut self, bit: u32, value: u32) {
        if bit >= 32 {
            return;
        }
        match self.slot(bit) {
            Some(i) if i < self.values.len() => self.values[i] = value,
            _ => {
                self.flags |= 1 << bit;
                let i = (self.flags & ((1 << bit) - 1)).count_ones() as usize;
                self.values.insert(i.min(self.values.len()), value);
            }
        }
    }

    /// The string table index of an archive item name.
    pub fn string_id(&self) -> Option<u32> {
        self.get(0)
    }
}

/// The header at the start of every file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FileHeader {
    /// The four magic bytes.
    pub magic: [u8; 4],
    /// Byte order from the byte order mark.
    pub endian: Endian,
    /// Header size in bytes, including the block table and padding.
    pub header_size: u16,
    /// Format version.
    pub version: u32,
    /// Size of the whole file in bytes.
    pub file_size: u32,
    /// Field after the block count, kept as read.
    pub reserved: u16,
    /// One entry per block.
    pub blocks: Vec<SizedReference>,
    /// Bytes between the block table and `header_size`, kept as read.
    pub padding: Vec<u8>,
}

impl FileHeader {
    /// Size of the fixed part before the block table.
    pub const FIXED_SIZE: usize = 0x14;

    /// Reads a header and sets the reader to the file byte order.
    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        let start = r.pos();
        let magic = r.array::<4>().context("magic")?;
        let bom = r.array::<2>().context("bom")?;
        let endian = Endian::from_bom(bom)
            .ok_or_else(|| r.error_at(start + 4, ErrorKind::Invalid("bad byte order mark")))?;
        r.set_endian(endian);
        let header_size = r.u16().context("header_size")?;
        let version = r.u32().context("version")?;
        let file_size = r.u32().context("file_size")?;
        let count = r.u16().context("block_count")? as usize;
        let reserved = r.u16()?;
        let count = r
            .check_count(count, SizedReference::SIZE)
            .context("blocks")?;
        let mut blocks = Vec::with_capacity(count);
        for i in 0..count {
            blocks.push(SizedReference::read(r).context(("block", i))?);
        }
        let used = r.pos() - start;
        let pad = (header_size as usize).checked_sub(used).ok_or_else(|| {
            r.error_at(
                start + 6,
                ErrorKind::Invalid("header size smaller than block table"),
            )
        })?;
        let padding = r.bytes(pad).context("padding")?.to_vec();
        Ok(FileHeader {
            magic,
            endian,
            header_size,
            version,
            file_size,
            reserved,
            blocks,
            padding,
        })
    }

    /// Writes the header and sets the writer to the file byte order.
    pub fn write(&self, w: &mut Writer) {
        w.bytes(&self.magic);
        w.bytes(&self.endian.bom());
        w.set_endian(self.endian);
        w.u16(self.header_size);
        w.u32(self.version);
        w.u32(self.file_size);
        w.u16(self.blocks.len() as u16);
        w.u16(self.reserved);
        for b in &self.blocks {
            b.write(w);
        }
        w.bytes(&self.padding);
    }

    /// Console family, if the magic and byte order match one.
    pub fn flavor(&self) -> Option<Flavor> {
        Flavor::detect(self.magic, self.endian)
    }

    /// Major, minor and revision version numbers, which are packed differently per family.
    pub fn version_parts(&self) -> Option<(u8, u8, u8)> {
        Some(self.flavor()?.version_parts(self.version))
    }

    /// Major version number.
    pub fn version_major(&self) -> Option<u8> {
        self.version_parts().map(|v| v.0)
    }

    /// Kind of file, if the magic is known.
    pub fn kind(&self) -> Option<FileKind> {
        FileKind::from_magic(self.magic)
    }

    /// The first block with a type ID.
    pub fn block(&self, type_id: u16) -> Option<&SizedReference> {
        self.blocks.iter().find(|b| b.reference.type_id == type_id)
    }
}

/// Reads the header of a file whose magic ends in `tail`, and a reader over each block in order.
pub(crate) fn open_file<'a>(
    bytes: &'a [u8],
    tail: &[u8; 3],
    expected: [u8; 4],
) -> Result<(FileHeader, Vec<(u16, Reader<'a>)>)> {
    let header = FileHeader::read(&mut Reader::new(bytes, Endian::Little)).context("header")?;
    if &header.magic[1..] != tail {
        return Err(crate::error::Error::new(
            ErrorKind::BadMagic {
                expected,
                found: header.magic,
            },
            0,
        ));
    }
    let file = Reader::new(bytes, header.endian);
    let mut pos = usize::from(header.header_size);
    let mut blocks = Vec::with_capacity(header.blocks.len());
    for (i, b) in header.blocks.iter().enumerate() {
        let at = b.reference.offset as usize;
        if at != pos {
            return Err(file.error_at(at, ErrorKind::Invalid("blocks are not back to back")))
                .context(("block", i));
        }
        blocks.push((
            b.reference.type_id,
            file.sub(at, b.size as usize).context(("block", i))?,
        ));
        pos = at + b.size as usize;
    }
    if pos != bytes.len() || header.file_size as usize != bytes.len() {
        return Err(file.error_at(pos, ErrorKind::Invalid("file size does not match")));
    }
    Ok((header, blocks))
}

/// Writes a header and its blocks back to back, recomputing offsets and sizes.
pub(crate) fn write_file(header: &FileHeader, blocks: &[&[u8]]) -> Result<Vec<u8>> {
    let too_large = || crate::error::Error::new(ErrorKind::Invalid("file too large"), 0);
    let mut header = header.clone();
    if header.blocks.len() != blocks.len() {
        return Err(crate::error::Error::new(
            ErrorKind::Invalid("block count does not match the header"),
            0,
        ));
    }
    let mut pos = usize::from(header.header_size);
    for (b, data) in header.blocks.iter_mut().zip(blocks) {
        b.reference.offset = u32::try_from(pos).map_err(|_| too_large())?;
        b.size = u32::try_from(data.len()).map_err(|_| too_large())?;
        pos += data.len();
    }
    header.file_size = u32::try_from(pos).map_err(|_| too_large())?;
    let mut w = Writer::new(header.endian);
    header.write(&mut w);
    for data in blocks {
        w.bytes(data);
    }
    Ok(w.into_inner())
}

/// Checks a block's magic and size field, and returns a reader over its body.
pub(crate) fn block_body<'a>(block: &Reader<'a>, magic: [u8; 4]) -> Result<Reader<'a>> {
    let mut r = block.at(0)?;
    r.expect_magic(magic)?;
    if r.u32()? as usize != block.len() {
        return Err(r.error_at(4, ErrorKind::Invalid("block size does not match")));
    }
    block.sub(8, block.len() - 8)
}

/// CRC-32 lookup table for the reflected polynomial 0xEDB88320.
const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// The CRC-32 of `bytes`, as zlib computes it.
pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |c, &b| {
        CRC32_TABLE[usize::from((c as u8) ^ b)] ^ (c >> 8)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn header(flavor: Flavor, kind: FileKind, version: u32) -> FileHeader {
        FileHeader {
            magic: kind.magic(flavor),
            endian: flavor.endian(),
            header_size: 0x40,
            version,
            file_size: 0x1234,
            reserved: 0,
            blocks: vec![
                SizedReference::new(type_id::STRG_BLOCK, 0x40, 0x100),
                SizedReference::new(type_id::INFO_BLOCK, 0x140, 0x200),
                SizedReference::new(type_id::FILE_BLOCK, 0x340, 0xef4),
            ],
            padding: vec![0; 8],
        }
    }

    fn round_trip(h: &FileHeader) -> Vec<u8> {
        let mut w = Writer::new(Endian::Little);
        h.write(&mut w);
        let bytes = w.into_inner();
        assert_eq!(bytes.len(), h.header_size as usize);
        let mut r = Reader::new(&bytes, Endian::Little);
        let back = FileHeader::read(&mut r).unwrap();
        assert_eq!(&back, h);
        assert_eq!(r.remaining(), 0);
        let mut w = Writer::new(Endian::Little);
        back.write(&mut w);
        assert_eq!(w.as_slice(), bytes);
        bytes
    }

    #[test]
    fn ctr_header_round_trip() {
        let h = header(Flavor::Ctr, FileKind::SoundArchive, 0x0203_0000);
        let bytes = round_trip(&h);
        assert_eq!(&bytes[..8], b"CSAR\xff\xfe\x40\x00");
        assert_eq!(&bytes[8..12], [0x00, 0x00, 0x03, 0x02]);
        assert_eq!(&bytes[0x14..0x18], [0x00, 0x20, 0x00, 0x00]);
        assert_eq!(h.flavor(), Some(Flavor::Ctr));
        assert_eq!(h.version_parts(), Some((2, 3, 0)));
        assert_eq!(h.kind(), Some(FileKind::SoundArchive));
        assert_eq!(h.block(type_id::INFO_BLOCK).unwrap().size, 0x200);
    }

    #[test]
    fn cafe_header_round_trip() {
        let h = header(Flavor::Cafe, FileKind::SoundArchive, 0x0002_0400);
        let bytes = round_trip(&h);
        assert_eq!(&bytes[..8], b"FSAR\xfe\xff\x00\x40");
        assert_eq!(&bytes[8..12], [0x00, 0x02, 0x04, 0x00]);
        assert_eq!(&bytes[0x14..0x18], [0x20, 0x00, 0x00, 0x00]);
        assert_eq!(h.flavor(), Some(Flavor::Cafe));
        assert_eq!(h.version_parts(), Some((2, 4, 0)));
    }

    #[test]
    fn nx_and_odd_padding_round_trip() {
        let mut h = header(Flavor::Nx, FileKind::Sequence, 0x0001_0000);
        h.blocks.truncate(1);
        h.header_size = 0x24;
        h.reserved = 0xbeef;
        h.padding = vec![0xaa; 4];
        round_trip(&h);
        assert_eq!(h.flavor(), Some(Flavor::Nx));
        assert_eq!(h.kind(), Some(FileKind::Sequence));
    }

    #[test]
    fn flavor_detection() {
        assert_eq!(Flavor::detect(*b"CWAV", Endian::Little), Some(Flavor::Ctr));
        assert_eq!(Flavor::detect(*b"CWAV", Endian::Big), None);
        assert_eq!(Flavor::detect(*b"FWAV", Endian::Big), Some(Flavor::Cafe));
        assert_eq!(Flavor::detect(*b"FWAV", Endian::Little), Some(Flavor::Nx));
        assert_eq!(Flavor::detect(*b"RSAR", Endian::Big), None);
        assert_eq!(FileKind::from_magic(*b"CGRP"), Some(FileKind::Group));
        assert_eq!(
            FileKind::from_magic(*b"FSTP"),
            Some(FileKind::StreamPrefetch)
        );
        assert_eq!(FileKind::from_magic(*b"CFNT"), None);
        assert_eq!(FileKind::WaveSound.magic(Flavor::Cafe), *b"FWSD");
    }

    #[test]
    fn bad_headers_fail() {
        assert!(FileHeader::read(&mut Reader::new(b"CSAR\x00\x00", Endian::Little)).is_err());
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"CSAR\xff\xfe\x10\x00");
        bytes.extend_from_slice(&[0; 8]);
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        let err = FileHeader::read(&mut Reader::new(&bytes, Endian::Little)).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::Invalid(_)));
        bytes[0x10] = 0xff;
        bytes[0x11] = 0xff;
        let err = FileHeader::read(&mut Reader::new(&bytes, Endian::Little)).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::TooLarge { .. }));
        for len in 0..0x40 {
            let h = header(Flavor::Ctr, FileKind::SoundArchive, 0);
            let mut w = Writer::new(Endian::Little);
            h.write(&mut w);
            let bytes = w.into_inner();
            assert!(FileHeader::read(&mut Reader::new(&bytes[..len], Endian::Little)).is_err());
        }
    }

    #[test]
    fn references() {
        let r = Reference::new(type_id::REFERENCE_TABLE, 0x10);
        assert_eq!(r.target(0x20), Some(0x30));
        assert!(Reference::NULL.is_null());
        assert_eq!(Reference::NULL.target(0), None);
        let t = ReferenceTable {
            refs: vec![r, Reference::NULL],
        };
        for endian in [Endian::Little, Endian::Big] {
            let mut w = Writer::new(endian);
            t.write(&mut w);
            let bytes = w.into_inner();
            assert_eq!(bytes.len(), t.size());
            assert_eq!(
                ReferenceTable::read(&mut Reader::new(&bytes, endian)).unwrap(),
                t
            );
        }
        let hostile = [0xff, 0xff, 0xff, 0x7f, 0, 0, 0, 0];
        assert!(ReferenceTable::read(&mut Reader::new(&hostile, Endian::Little)).is_err());
    }

    #[test]
    fn crc32_values() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn item_ids() {
        let id = ItemId::new(item_type::BANK, 0x0123_4567);
        assert_eq!(id.0, 0x0323_4567);
        assert_eq!(id.kind(), item_type::BANK);
        assert_eq!(id.index(), 0x23_4567);
        assert!(ItemId::NONE.is_none());
        let mut w = Writer::new(Endian::Big);
        id.write(&mut w);
        assert_eq!(
            ItemId::read(&mut Reader::new(w.as_slice(), Endian::Big)).unwrap(),
            id
        );
    }
}
