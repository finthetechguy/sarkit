//! The FILE block: the data of every file stored inside the archive.

use alloc::vec::Vec;

use crate::error::{ErrorKind, Result};
use crate::reader::Reader;
use crate::sar::info::{FileInfo, FileLocation};
use crate::writer::Writer;

/// Alignment of each file in 3DS and Wii U archives, from the start of the archive.
pub const FILE_ALIGN: usize = 0x20;

/// Where a file's data sits in the FILE block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileSlot {
    /// Index of the top-level chunk that holds the data.
    pub chunk: usize,
    /// Offset of the data inside the chunk; non-zero for files kept inside a group.
    pub offset: usize,
    /// Size of the data.
    pub size: usize,
}

/// The FILE block of a sound archive.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct FileBlock {
    /// Top-level file data, in file order; each chunk starts on a file boundary.
    pub chunks: Vec<Vec<u8>>,
    /// Bytes after the last chunk, kept as read.
    pub tail: Vec<u8>,
    /// Location of each file table entry, or `None` if the data is not in this block.
    pub slots: Vec<Option<FileSlot>>,
}

/// Size of the block magic and size fields.
const BLOCK_HEADER: usize = 8;

/// Padding needed after `pos` to reach the next file boundary, given the block's file offset.
fn pad_for(block_start: usize, pos: usize, align: usize) -> usize {
    let abs = block_start + BLOCK_HEADER + pos;
    abs.next_multiple_of(align) - abs
}

impl FileBlock {
    /// A block holding each file as its own chunk, for the file table entries in order.
    pub fn from_files(files: Vec<Option<Vec<u8>>>) -> Self {
        let mut out = FileBlock::default();
        for file in files {
            out.slots.push(file.map(|data| {
                out.chunks.push(data);
                FileSlot {
                    chunk: out.chunks.len() - 1,
                    offset: 0,
                    size: out.chunks[out.chunks.len() - 1].len(),
                }
            }));
        }
        out
    }

    /// Reads the block from a reader over exactly the block bytes, with files on [`FILE_ALIGN`] boundaries.
    pub fn read(block: &Reader<'_>, files: &[FileInfo]) -> Result<Self> {
        Self::read_aligned(block, files, FILE_ALIGN)
    }

    /// Reads the block from a reader over exactly the block bytes, with files on `align` boundaries.
    pub fn read_aligned(block: &Reader<'_>, files: &[FileInfo], align: usize) -> Result<Self> {
        let mut r = block.at(0)?;
        r.expect_magic(*b"FILE")?;
        let size = r.u32()? as usize;
        if size != block.len() {
            return Err(r.error_at(4, ErrorKind::Invalid("block size does not match")));
        }
        let body = block.sub(BLOCK_HEADER, size - BLOCK_HEADER)?;

        let mut regions: Vec<(usize, usize, usize)> = Vec::new();
        for (i, f) in files.iter().enumerate() {
            if let FileLocation::Internal(loc) = &f.location {
                if !loc.reference.is_null() {
                    regions.push((loc.reference.offset as usize, loc.size as usize, i));
                }
            }
        }
        regions.sort_by_key(|&(off, size, i)| (off, usize::MAX - size, i));

        let mut out = FileBlock {
            slots: alloc::vec![None; files.len()],
            ..Default::default()
        };
        let mut chunk_starts: Vec<usize> = Vec::new();
        let mut end = 0;
        for (off, len, i) in regions {
            if let Some(&start) = chunk_starts.last().filter(|_| off < end) {
                if off.checked_add(len).is_none_or(|e| e > end) {
                    return Err(
                        body.error_at(off, ErrorKind::Invalid("file overlaps another file"))
                    );
                }
                out.slots[i] = Some(FileSlot {
                    chunk: chunk_starts.len() - 1,
                    offset: off - start,
                    size: len,
                });
                continue;
            }
            let pad = pad_for(block.base(), end, align);
            if off != end + pad || body.slice(end, pad)?.iter().any(|&b| b != 0) {
                return Err(body.error_at(
                    off,
                    ErrorKind::Invalid("file is not in the standard layout"),
                ));
            }
            out.chunks.push(body.slice(off, len)?.to_vec());
            chunk_starts.push(off);
            out.slots[i] = Some(FileSlot {
                chunk: out.chunks.len() - 1,
                offset: 0,
                size: len,
            });
            end = off + len;
        }
        out.tail = body.slice(end, body.len().saturating_sub(end))?.to_vec();
        Ok(out)
    }

    /// The data of a file table entry.
    pub fn data(&self, file_id: usize) -> Option<&[u8]> {
        let slot = (*self.slots.get(file_id)?)?;
        self.chunks
            .get(slot.chunk)?
            .get(slot.offset..slot.offset + slot.size)
    }

    /// Offset of each chunk in the block body when the block starts at `block_start`, with [`FILE_ALIGN`].
    pub fn layout(&self, block_start: usize) -> Vec<usize> {
        self.layout_aligned(block_start, FILE_ALIGN)
    }

    /// Offset of each chunk in the block body when the block starts at `block_start`, with files on `align`
    /// boundaries.
    pub fn layout_aligned(&self, block_start: usize, align: usize) -> Vec<usize> {
        let mut pos = 0;
        self.chunks
            .iter()
            .map(|c| {
                pos += pad_for(block_start, pos, align);
                let at = pos;
                pos += c.len();
                at
            })
            .collect()
    }

    /// Writes the block, starting at the writer's current position, with [`FILE_ALIGN`].
    pub fn write(&self, w: &mut Writer) -> Result<()> {
        self.write_aligned(w, FILE_ALIGN)
    }

    /// Writes the block, starting at the writer's current position, with files on `align` boundaries.
    pub fn write_aligned(&self, w: &mut Writer, align: usize) -> Result<()> {
        let start = w.pos();
        w.bytes(b"FILE");
        let size = w.reserve_u32();
        let body = w.pos();
        for (chunk, at) in self.chunks.iter().zip(self.layout_aligned(start, align)) {
            w.pad_to(body + at, 0)?;
            w.bytes(chunk);
        }
        w.bytes(&self.tail);
        w.patch_offset(size, start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::OptionParams;
    use crate::common::{SizedReference, type_id};
    use crate::reader::Endian;
    use alloc::vec;

    fn internal(off: u32, size: u32) -> FileInfo {
        FileInfo {
            location: FileLocation::Internal(SizedReference::new(type_id::SAMPLE_DATA, off, size)),
            location_reserved: 0,
            options: OptionParams::default(),
            tail: vec![],
        }
    }

    #[test]
    fn nested_files_and_layout() {
        let block = FileBlock {
            chunks: vec![vec![1; 5], b"CGRP-group-data".to_vec()],
            tail: vec![],
            slots: vec![],
        };
        let mut w = Writer::new(Endian::Little);
        w.fill(0x20, 0);
        block.write(&mut w).unwrap();
        let bytes = w.into_inner();
        let layout = block.layout(0x20);
        assert_eq!(layout, [0x18, 0x38]);
        let files = vec![
            internal(0x18, 5),
            internal(0x38, 15),
            internal(0x38 + 5, 5),
            FileInfo {
                location: FileLocation::None { type_id: 0 },
                ..internal(0, 0)
            },
        ];
        let r = Reader::new(&bytes, Endian::Little)
            .sub(0x20, bytes.len() - 0x20)
            .unwrap();
        let back = FileBlock::read(&r, &files).unwrap();
        assert_eq!(back.chunks, block.chunks);
        assert_eq!(back.data(2), Some(&b"group"[..]));
        assert_eq!(back.data(3), None);
        assert_eq!(
            back.slots[2],
            Some(FileSlot {
                chunk: 1,
                offset: 5,
                size: 5
            })
        );
    }

    #[test]
    fn wider_alignment() {
        let block = FileBlock::from_files(vec![Some(vec![1; 5]), Some(vec![2; 3])]);
        let mut w = Writer::new(Endian::Little);
        w.fill(0x20, 0);
        block.write_aligned(&mut w, 0x40).unwrap();
        let bytes = w.into_inner();
        assert_eq!(block.layout_aligned(0x20, 0x40), [0x18, 0x58]);
        let r = Reader::new(&bytes, Endian::Little)
            .sub(0x20, bytes.len() - 0x20)
            .unwrap();
        let files = [internal(0x18, 5), internal(0x58, 3)];
        assert_eq!(FileBlock::read_aligned(&r, &files, 0x40).unwrap(), block);
        assert!(FileBlock::read(&r, &files).is_err());
    }

    #[test]
    fn from_files() {
        let block = FileBlock::from_files(vec![Some(vec![1; 3]), None, Some(vec![2; 4])]);
        assert_eq!(block.chunks.len(), 2);
        assert_eq!(block.data(2), Some(&[2u8; 4][..]));
        assert_eq!(block.data(1), None);
    }

    #[test]
    fn rejects_bad_layouts() {
        let mut w = Writer::new(Endian::Little);
        FileBlock {
            chunks: vec![vec![1; 0x30]],
            ..Default::default()
        }
        .write(&mut w)
        .unwrap();
        let bytes = w.into_inner();
        let r = Reader::new(&bytes, Endian::Little);
        assert!(FileBlock::read(&r, &[internal(0x18, 0x30)]).is_ok());
        assert!(FileBlock::read(&r, &[internal(0x10, 0x30)]).is_err());
        assert!(FileBlock::read(&r, &[internal(0x18, 0x31)]).is_err());
        assert!(FileBlock::read(&r, &[internal(0x18, 0x20), internal(0x30, 0x10)]).is_err());
        assert!(FileBlock::read(&r, &[internal(u32::MAX - 4, 0x30)]).is_err());
    }
}
