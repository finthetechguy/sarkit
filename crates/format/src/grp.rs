//! Group files (`CGRP` / `FGRP`): a list of archive files to load together, some stored inline.

use alloc::vec::Vec;

use crate::common::{FileHeader, Flavor, ItemId, Reference, SizedReference, block_body, type_id};
use crate::error::{Context, Error, ErrorKind, Result};
use crate::reader::{Endian, Reader};
use crate::writer::Writer;

/// Reference type of a file entry.
const FILE_ENTRY: u16 = 0x7900;
/// Reference type of a dependency entry.
const DEPENDENCY: u16 = 0x7901;
/// Alignment of blocks, from the start of the group.
const ALIGN: usize = 0x20;

/// A file the group loads.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GroupEntry {
    /// File ID in the archive.
    pub file_id: u32,
    /// The file's bytes when stored in the group, or `None` when the file is only linked.
    pub data: Option<Vec<u8>>,
}

/// An archive item whose files the group loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Dependency {
    /// The item.
    pub item: ItemId,
    /// Which kinds of file to load: bit 0 sequence, 1 wave sound set, 2 bank, 3 wave archive.
    pub load_flags: u32,
}

/// A group file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Group {
    /// The file header; block offsets and sizes are recomputed on write.
    pub header: FileHeader,
    /// The files, in table order.
    pub entries: Vec<GroupEntry>,
    /// The INFX block entries, or `None` if the file has no INFX block.
    pub dependencies: Option<Vec<Dependency>>,
    /// True if the padding after the last block's content is stored; archives usually leave it out.
    pub trailing_padding: bool,
    /// True if the last block's size and the file size count only its content, as in some Wii U groups.
    pub unpadded_end: bool,
}

/// One written block: its bytes up to the padded end, and the length of its content.
struct Block {
    bytes: Vec<u8>,
    content: usize,
}

impl Group {
    /// Parses a group; only files in the standard layout are accepted.
    ///
    /// The padding after the last block may be missing, as it is when the group is stored in an archive.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let header = FileHeader::read(&mut Reader::new(bytes, Endian::Little)).context("header")?;
        if &header.magic[1..] != b"GRP" {
            return Err(Error::new(
                ErrorKind::BadMagic {
                    expected: *b"CGRP",
                    found: header.magic,
                },
                0,
            ));
        }
        let full_len = header.file_size as usize;
        let file_align = header.flavor().map_or(ALIGN, Flavor::file_align);
        if bytes.len() > full_len || full_len - bytes.len() >= file_align {
            return Err(Error::new(
                ErrorKind::Invalid("file size does not match"),
                0,
            ));
        }
        let mut full = bytes.to_vec();
        full.resize(full_len, 0);
        let file = Reader::new(&full, header.endian);

        let mut pos = usize::from(header.header_size);
        let mut info = None;
        let mut files = None;
        let mut infx = None;
        for (i, b) in header.blocks.iter().enumerate() {
            let at = b.reference.offset as usize;
            if at != pos {
                return Err(file.error_at(at, ErrorKind::Invalid("blocks are not back to back")))
                    .context(("block", i));
            }
            let r = file.sub(at, b.size as usize).context(("block", i))?;
            match b.reference.type_id {
                type_id::GROUP_INFO_BLOCK if info.is_none() => info = Some(r),
                type_id::GROUP_FILE_BLOCK if files.is_none() => files = Some(r),
                type_id::GROUP_INFX_BLOCK if infx.is_none() => infx = Some(r),
                _ => {
                    return Err(file.error_at(at, ErrorKind::Invalid("unexpected block")))
                        .context(("block", i));
                }
            }
            pos = at + b.size as usize;
        }
        if pos != full_len {
            return Err(file.error_at(pos, ErrorKind::Invalid("file size does not match")));
        }
        let (Some(info), Some(files)) = (info, files) else {
            return Err(Error::new(
                ErrorKind::Invalid("expected INFO and FILE blocks"),
                0,
            ));
        };
        let info = block_body(&info, *b"INFO").context("INFO")?;
        let files = block_body(&files, *b"FILE").context("FILE")?;

        let mut entries = Vec::new();
        for (i, at) in read_table(&info, FILE_ENTRY)
            .context("INFO")?
            .into_iter()
            .enumerate()
        {
            let mut c = info.at(at)?;
            let file_id = c.u32()?;
            let loc = SizedReference::read(&mut c).context(("entry", i))?;
            let data = match loc.reference.is_null() {
                true => None,
                false => Some(
                    files
                        .slice(loc.reference.offset as usize, loc.size as usize)
                        .context(("entry", i))
                        .context("FILE")?
                        .to_vec(),
                ),
            };
            entries.push(GroupEntry { file_id, data });
        }
        let dependencies = match infx {
            Some(b) => {
                let body = block_body(&b, *b"INFX").context("INFX")?;
                let mut deps = Vec::new();
                for at in read_table(&body, DEPENDENCY).context("INFX")? {
                    let mut c = body.at(at)?;
                    deps.push(Dependency {
                        item: ItemId::read(&mut c)?,
                        load_flags: c.u32()?,
                    });
                }
                Some(deps)
            }
            None => None,
        };
        let unpadded_end = header.file_size as usize % file_align != 0;
        let group = Group {
            header,
            entries,
            dependencies,
            trailing_padding: bytes.len() == full_len,
            unpadded_end,
        };
        let written = group.to_bytes()?;
        if written != bytes {
            let at = written
                .iter()
                .zip(bytes)
                .position(|(a, b)| a != b)
                .unwrap_or(written.len().min(bytes.len()));
            return Err(Error::new(
                ErrorKind::Invalid("group is not in the standard layout"),
                at,
            ));
        }
        Ok(group)
    }

    /// Writes the file in the standard layout.
    ///
    /// With [`Group::unpadded_end`], the last block's size and the file size count only its content, and no
    /// padding follows it. Otherwise the last block is padded and [`Group::trailing_padding`] decides whether that
    /// padding is written.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let endian = self.header.endian;
        let unpadded_end = self.unpadded_end;
        let mut header = self.header.clone();
        let mut pos = usize::from(header.header_size);
        let mut blocks = Vec::with_capacity(header.blocks.len());
        let count = header.blocks.len();
        for (i, b) in header.blocks.iter_mut().enumerate() {
            let mut block = match b.reference.type_id {
                type_id::GROUP_INFO_BLOCK => self.write_info(endian, pos)?,
                type_id::GROUP_FILE_BLOCK => self.write_files(endian, pos)?,
                type_id::GROUP_INFX_BLOCK => self.write_infx(endian, pos)?,
                _ => return Err(Error::new(ErrorKind::Invalid("unexpected block"), 0)),
            };
            let size = match (i + 1 == count, unpadded_end) {
                (false, _) => block.bytes.len(),
                // The block's own size field also counts only its content.
                (true, true) => block.content,
                // The group ends on a file boundary, which is wider than a block boundary on Switch.
                (true, false) => {
                    let end = block.content + pad_to(pos + block.content, self.file_align());
                    block.bytes.resize(end, 0);
                    end
                }
            };
            if i + 1 == count {
                let mut w = Writer::new(endian);
                w.u32(to_u32(size)?);
                block.bytes[4..8].copy_from_slice(w.as_slice());
            }
            b.reference.offset = to_u32(pos)?;
            b.size = to_u32(size)?;
            pos += size;
            blocks.push(block);
        }
        header.file_size = to_u32(pos)?;
        let mut w = Writer::new(endian);
        header.write(&mut w);
        for (i, b) in blocks.iter().enumerate() {
            let end = match i + 1 == count && (unpadded_end || !self.trailing_padding) {
                true => b.content,
                false => b.bytes.len(),
            };
            w.bytes(&b.bytes[..end]);
        }
        Ok(w.into_inner())
    }

    fn write_info(&self, endian: Endian, start: usize) -> Result<Block> {
        let mut w = Writer::new(endian);
        w.bytes(b"INFO");
        let size = w.reserve_u32();
        let n = self.entries.len();
        w.u32(to_u32(n)?);
        for i in 0..n {
            Reference::new(FILE_ENTRY, to_u32(4 + n * Reference::SIZE + i * 16)?).write(&mut w);
        }
        let files_body = start + self.info_len()? + 8;
        let align = self.file_align();
        let mut pos = 0;
        for e in &self.entries {
            w.u32(e.file_id);
            match &e.data {
                Some(d) => {
                    pos += pad_to(files_body + pos, align);
                    SizedReference::new(type_id::SAMPLE_DATA, to_u32(pos)?, to_u32(d.len())?)
                        .write(&mut w);
                    pos += d.len();
                }
                None => SizedReference {
                    reference: Reference::new(0, u32::MAX),
                    size: u32::MAX,
                }
                .write(&mut w),
            }
        }
        finish(w, size, start)
    }

    fn info_len(&self) -> Result<usize> {
        let n = self.entries.len();
        Ok((8 + 4 + n * (Reference::SIZE + 16)).next_multiple_of(ALIGN))
    }

    fn write_files(&self, endian: Endian, start: usize) -> Result<Block> {
        let mut w = Writer::new(endian);
        w.bytes(b"FILE");
        let size = w.reserve_u32();
        let align = self.file_align();
        w.fill(pad_to(start + w.pos(), align), 0);
        for d in self.entries.iter().filter_map(|e| e.data.as_deref()) {
            w.fill(pad_to(start + w.pos(), align), 0);
            w.bytes(d);
        }
        finish(w, size, start)
    }

    fn write_infx(&self, endian: Endian, start: usize) -> Result<Block> {
        let deps = self.dependencies.as_deref().unwrap_or(&[]);
        let mut w = Writer::new(endian);
        w.bytes(b"INFX");
        let size = w.reserve_u32();
        let n = deps.len();
        w.u32(to_u32(n)?);
        for i in 0..n {
            Reference::new(DEPENDENCY, to_u32(4 + n * Reference::SIZE + i * 8)?).write(&mut w);
        }
        for d in deps {
            d.item.write(&mut w);
            w.u32(d.load_flags);
        }
        finish(w, size, start)
    }

    /// Where each embedded file starts, from the start of the group, with its file ID.
    pub fn file_offsets(&self) -> Result<Vec<(u32, usize)>> {
        let start = usize::from(self.header.header_size);
        let files_body = start + self.info_len()? + 8;
        let align = self.file_align();
        let mut pos = 0;
        let mut out = Vec::new();
        for e in &self.entries {
            if let Some(d) = &e.data {
                pos += pad_to(files_body + pos, align);
                out.push((e.file_id, files_body + pos));
                pos += d.len();
            }
        }
        Ok(out)
    }

    fn file_align(&self) -> usize {
        self.header.flavor().map_or(ALIGN, Flavor::file_align)
    }

    /// The bytes of an embedded file, by archive file ID.
    pub fn file(&self, file_id: u32) -> Option<&[u8]> {
        self.entries
            .iter()
            .find(|e| e.file_id == file_id)?
            .data
            .as_deref()
    }
}

/// Pads a block to the alignment and patches its size.
fn finish(mut w: Writer, size: crate::writer::Slot, start: usize) -> Result<Block> {
    let content = w.pos();
    w.fill(pad_to(start + content, ALIGN), 0);
    w.patch_offset(size, 0)?;
    Ok(Block {
        bytes: w.into_inner(),
        content,
    })
}

fn pad_to(pos: usize, align: usize) -> usize {
    pos.next_multiple_of(align) - pos
}

/// Reads the reference table at the start of a block body and returns the target of each entry.
/// The files embedded in group `bytes`, by archive file ID, without copying them or checking the rest of the layout.
///
/// The padding after the last block may be missing, as it is when the group is stored in an archive.
pub fn embedded_files(bytes: &[u8]) -> Result<Vec<(u32, &[u8])>> {
    let header = FileHeader::read(&mut Reader::new(bytes, Endian::Little)).context("header")?;
    if &header.magic[1..] != b"GRP" {
        return Err(Error::new(
            ErrorKind::BadMagic {
                expected: *b"CGRP",
                found: header.magic,
            },
            0,
        ));
    }
    let file = Reader::new(bytes, header.endian);
    let find = |kind: u16| {
        header
            .blocks
            .iter()
            .find(|b| b.reference.type_id == kind)
            .map(|b| (b.reference.offset as usize, b.size as usize))
    };
    let (Some((info_at, info_len)), Some((files_at, _))) = (
        find(type_id::GROUP_INFO_BLOCK),
        find(type_id::GROUP_FILE_BLOCK),
    ) else {
        return Err(Error::new(
            ErrorKind::Invalid("expected INFO and FILE blocks"),
            0,
        ));
    };
    let info =
        block_body(&file.sub(info_at, info_len).context("INFO")?, *b"INFO").context("INFO")?;
    // The FILE block may end before its stated size, so only its magic is checked.
    file.at(files_at)?.expect_magic(*b"FILE").context("FILE")?;
    let body_at = files_at.checked_add(8).filter(|&at| at <= bytes.len());
    let body_at = body_at
        .ok_or_else(|| file.error_at(files_at, ErrorKind::Invalid("FILE block cut short")))?;
    let files = file.sub(body_at, bytes.len() - body_at)?;
    let mut out = Vec::new();
    for (i, at) in read_table(&info, FILE_ENTRY)
        .context("INFO")?
        .into_iter()
        .enumerate()
    {
        let mut c = info.at(at)?;
        let file_id = c.u32()?;
        let loc = SizedReference::read(&mut c).context(("entry", i))?;
        if !loc.reference.is_null() {
            let data = files
                .slice(loc.reference.offset as usize, loc.size as usize)
                .context(("entry", i))
                .context("FILE")?;
            out.push((file_id, data));
        }
    }
    Ok(out)
}

fn read_table(body: &Reader<'_>, expected: u16) -> Result<Vec<usize>> {
    let mut c = body.at(0)?;
    let count = c.u32()? as usize;
    c.check_count(count, Reference::SIZE)?;
    (0..count)
        .map(|_| {
            let reference = Reference::read(&mut c)?;
            match reference.target(0) {
                Some(t) if reference.type_id == expected => Ok(t),
                _ => Err(c.error(ErrorKind::Invalid("bad table reference"))),
            }
        })
        .collect()
}

fn to_u32(v: usize) -> Result<u32> {
    u32::try_from(v).map_err(|_| Error::new(ErrorKind::Invalid("group too large"), 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::item_type;
    use alloc::vec;

    fn sample(endian: Endian, infx: bool, trailing_padding: bool) -> Group {
        let magic = if endian == Endian::Little {
            *b"CGRP"
        } else {
            *b"FGRP"
        };
        let mut blocks = vec![
            SizedReference::new(type_id::GROUP_INFO_BLOCK, 0, 0),
            SizedReference::new(type_id::GROUP_FILE_BLOCK, 0, 0),
        ];
        if infx {
            blocks.push(SizedReference::new(type_id::GROUP_INFX_BLOCK, 0, 0));
        }
        let padding = vec![0; 0x40 - 0x14 - blocks.len() * 12];
        Group {
            header: FileHeader {
                magic,
                endian,
                header_size: 0x40,
                version: if infx { 0x0101_0000 } else { 0x0100_0000 },
                file_size: 0,
                reserved: 0,
                blocks,
                padding,
            },
            entries: vec![
                GroupEntry {
                    file_id: 4,
                    data: Some(vec![1; 0x23]),
                },
                GroupEntry {
                    file_id: 9,
                    data: None,
                },
                GroupEntry {
                    file_id: 5,
                    data: Some(vec![2; 0x10]),
                },
            ],
            dependencies: infx.then(|| {
                vec![Dependency {
                    item: ItemId::new(item_type::SOUND, 3),
                    load_flags: u32::MAX,
                }]
            }),
            trailing_padding,
            unpadded_end: false,
        }
    }

    #[test]
    fn embedded_files_borrow_the_stored_bytes() {
        for endian in [Endian::Little, Endian::Big] {
            for (infx, trailing) in [(false, false), (false, true), (true, false), (true, true)] {
                let bytes = sample(endian, infx, trailing).to_bytes().unwrap();
                let files = embedded_files(&bytes).unwrap();
                let want: [(u32, &[u8]); 2] = [(4, &[1; 0x23]), (5, &[2; 0x10])];
                assert_eq!(files, want, "{endian:?} infx {infx} trailing {trailing}");
            }
        }
    }

    #[test]
    fn round_trip() {
        for endian in [Endian::Little, Endian::Big] {
            for infx in [true, false] {
                for trailing in [true, false] {
                    let group = sample(endian, infx, trailing);
                    let bytes = group.to_bytes().unwrap();
                    assert_eq!(bytes.len() % ALIGN == 0, trailing);
                    let back = Group::from_bytes(&bytes).unwrap();
                    assert_eq!(back.entries, group.entries);
                    assert_eq!(back.dependencies, group.dependencies);
                    assert_eq!(back.trailing_padding, trailing);
                    assert_eq!(back.to_bytes().unwrap(), bytes);
                    assert_eq!(back.file(5), Some(&[2u8; 0x10][..]));
                    for (id, at) in back.file_offsets().unwrap() {
                        let data = back.file(id).unwrap();
                        assert_eq!(&bytes[at..at + data.len()], data);
                    }
                    assert_eq!(back.file(9), None);
                }
            }
        }
    }

    #[test]
    fn unpadded_end_round_trips() {
        // Some Wii U groups end with an INFX block whose size, and the file size, leave out the padding.
        let mut group = sample(Endian::Big, true, true);
        let padded = group.to_bytes().unwrap();
        group.unpadded_end = true;
        let bytes = group.to_bytes().unwrap();
        let infx = 12 + 16;
        assert_eq!(bytes.len(), padded.len() - (ALIGN - infx));
        assert_eq!(&bytes[0x0c..0x10], &(bytes.len() as u32).to_be_bytes());
        let at = bytes.len() - infx;
        assert_eq!(&bytes[at..at + 4], b"INFX");
        assert_eq!(&bytes[at + 4..at + 8], &(infx as u32).to_be_bytes());
        let back = Group::from_bytes(&bytes).unwrap();
        assert_eq!(back.dependencies, group.dependencies);
        assert_eq!(back.to_bytes().unwrap(), bytes);
    }

    #[test]
    fn nx_files_and_end_sit_on_0x40() {
        for trailing in [true, false] {
            let mut group = sample(Endian::Little, true, trailing);
            group.header.magic = *b"FGRP";
            group.header.version = 0x0001_0000;
            let bytes = group.to_bytes().unwrap();
            let back = Group::from_bytes(&bytes).unwrap();
            assert_eq!(back.to_bytes().unwrap(), bytes);
            for (_, at) in back.file_offsets().unwrap() {
                assert_eq!(at % 0x40, 0);
            }
            let file_size = u32::from_le_bytes(bytes[0x0c..0x10].try_into().unwrap()) as usize;
            assert_eq!(file_size % 0x40, 0);
            assert_eq!(bytes.len() == file_size, trailing);
        }
    }

    #[test]
    fn empty_file_block_keeps_lead_in() {
        let mut group = sample(Endian::Little, false, false);
        group.entries.retain(|e| e.data.is_none());
        let bytes = group.to_bytes().unwrap();
        assert_eq!(bytes.len() % ALIGN, 0);
        assert!(Group::from_bytes(&bytes).unwrap().trailing_padding);
    }

    #[test]
    fn rejects_bad_input() {
        let bytes = sample(Endian::Little, true, true).to_bytes().unwrap();
        for len in 0..bytes.len() - ALIGN {
            assert!(Group::from_bytes(&bytes[..len]).is_err());
        }
        let mut seed = 0x51ed_270bu32;
        for _ in 0..3000 {
            let mut b = bytes.clone();
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let i = (seed >> 8) as usize % b.len();
            b[i] ^= (seed >> 24) as u8 | 1;
            let _ = Group::from_bytes(&b);
        }
    }
}
