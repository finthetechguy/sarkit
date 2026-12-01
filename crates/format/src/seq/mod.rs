//! Sequence files (`CSEQ` / `FSEQ`): the bytecode and its labels.

pub mod event;

pub use event::{Arg, ArgMode, Command, Event, TimeMode, decode, encode};

use alloc::vec::Vec;

use crate::common::{FileHeader, Flavor, Reference, type_id};
use crate::error::{Context, Error, ErrorKind, Result};
use crate::reader::{Endian, Reader};
use crate::writer::Writer;

/// Type ID of a label reference in the LABL table.
const LABEL_REF: u16 = 0x5100;

/// A named entry point in the sequence data.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Label {
    /// Type of the data reference, kept as read.
    pub type_id: u16,
    /// Padding of the data reference, kept as read.
    pub reserved: u16,
    /// Offset into the sequence data.
    pub offset: u32,
    /// The name without the NUL.
    pub name: Vec<u8>,
}

impl Label {
    /// The name as text.
    pub fn name_str(&self) -> Option<&str> {
        core::str::from_utf8(&self.name).ok()
    }

    fn size(&self) -> usize {
        (12 + self.name.len() + 1).next_multiple_of(4)
    }
}

/// A sequence file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Sequence {
    /// The file header; block offsets and sizes are recomputed on write.
    pub header: FileHeader,
    /// The DATA block body: bytecode followed by its padding.
    pub data: Vec<u8>,
    /// Labels, in table order.
    pub labels: Vec<Label>,
    /// Bytes after the last label, kept as read.
    pub label_padding: Vec<u8>,
}

impl Sequence {
    /// Parses a sequence file.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes, Endian::Little);
        let header = FileHeader::read(&mut r).context("header")?;
        if &header.magic[1..] != b"SEQ" {
            return Err(Error::new(
                ErrorKind::BadMagic {
                    expected: *b"CSEQ",
                    found: header.magic,
                },
                0,
            ));
        }
        // 3DS sequences are always 1.x. Wii U and Switch archives also hold 2.0.0 sequences with the same blocks.
        let supported = match header.flavor() {
            Some(Flavor::Cafe | Flavor::Nx) => matches!(header.version_major(), Some(1 | 2)),
            _ => header.version_major() == Some(1),
        };
        if !supported {
            return Err(Error::new(
                ErrorKind::Invalid("unsupported sequence version"),
                8,
            ));
        }
        let file = Reader::new(bytes, header.endian);
        let mut pos = header.header_size as usize;
        let mut data = None;
        let mut labels = None;
        for (i, b) in header.blocks.iter().enumerate() {
            let at = b.reference.offset as usize;
            if at != pos {
                return Err(Error::new(
                    ErrorKind::Invalid("blocks are not back to back"),
                    at,
                ))
                .context(("block", i));
            }
            let block = file.sub(at, b.size as usize).context(("block", i))?;
            match b.reference.type_id {
                type_id::SEQ_DATA_BLOCK if data.is_none() => {
                    data = Some(read_block(&block, *b"DATA")?.data().to_vec());
                }
                type_id::SEQ_LABEL_BLOCK if labels.is_none() => {
                    labels = Some(read_labels(&read_block(&block, *b"LABL")?).context("LABL")?);
                }
                _ => {
                    return Err(Error::new(ErrorKind::Invalid("unexpected block"), at))
                        .context(("block", i));
                }
            }
            pos = at + b.size as usize;
        }
        if pos != bytes.len() || header.file_size as usize != bytes.len() {
            return Err(Error::new(
                ErrorKind::Invalid("file size does not match"),
                pos,
            ));
        }
        let data = data.ok_or_else(|| Error::new(ErrorKind::Invalid("no DATA block"), 0))?;
        let (labels, label_padding) = labels.unwrap_or_default();
        Ok(Sequence {
            header,
            data,
            labels,
            label_padding,
        })
    }

    /// Writes the file, recomputing block offsets and sizes.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let endian = self.header.endian;
        let mut data = Writer::new(endian);
        data.bytes(b"DATA");
        data.u32(to_u32(8 + self.data.len())?);
        data.bytes(&self.data);
        let mut labl = Writer::new(endian);
        self.write_labels(&mut labl)?;

        let mut header = self.header.clone();
        let mut pos = header.header_size as usize;
        for b in &mut header.blocks {
            let size = match b.reference.type_id {
                type_id::SEQ_DATA_BLOCK => data.pos(),
                _ => labl.pos(),
            };
            b.reference.offset = to_u32(pos)?;
            b.size = to_u32(size)?;
            pos += size;
        }
        header.file_size = to_u32(pos)?;

        let mut w = Writer::new(endian);
        header.write(&mut w);
        for b in &header.blocks {
            match b.reference.type_id {
                type_id::SEQ_DATA_BLOCK => w.bytes(data.as_slice()),
                _ => w.bytes(labl.as_slice()),
            }
        }
        Ok(w.into_inner())
    }

    fn write_labels(&self, w: &mut Writer) -> Result<()> {
        let start = w.pos();
        w.bytes(b"LABL");
        let size = w.reserve_u32();
        w.u32(to_u32(self.labels.len())?);
        let mut at = 4 + self.labels.len() * Reference::SIZE;
        for l in &self.labels {
            Reference::new(LABEL_REF, to_u32(at)?).write(w);
            at += l.size();
        }
        for l in &self.labels {
            let begin = w.pos();
            Reference {
                type_id: l.type_id,
                reserved: l.reserved,
                offset: l.offset,
            }
            .write(w);
            w.u32(to_u32(l.name.len())?);
            w.bytes(&l.name);
            w.u8(0);
            w.pad_to(begin + l.size(), 0)?;
        }
        w.bytes(&self.label_padding);
        w.patch_offset(size, start)
    }

    /// The bytecode and its padding.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Byte order of the bytecode.
    pub fn data_endian(&self) -> Endian {
        match self.header.flavor() {
            Some(Flavor::Nx) => Endian::Little,
            _ => Endian::Big,
        }
    }

    /// Finds a label by name.
    pub fn label(&self, name: &str) -> Option<&Label> {
        self.labels.iter().find(|l| l.name == name.as_bytes())
    }
}

fn read_block<'a>(block: &Reader<'a>, magic: [u8; 4]) -> Result<Reader<'a>> {
    let mut r = block.at(0)?;
    r.expect_magic(magic)?;
    let size = r.u32()? as usize;
    if size != block.len() {
        return Err(r.error_at(4, ErrorKind::Invalid("block size does not match")));
    }
    block.sub(8, size - 8)
}

fn read_labels(body: &Reader<'_>) -> Result<(Vec<Label>, Vec<u8>)> {
    let mut r = body.clone();
    let count = r.u32()? as usize;
    let count = r.check_count(count, Reference::SIZE)?;
    let mut refs = Vec::with_capacity(count);
    for i in 0..count {
        let rf = Reference::read(&mut r).context(("label", i))?;
        if rf.type_id != LABEL_REF || rf.reserved != 0 {
            return Err(r.error(ErrorKind::Invalid("unexpected label reference")))
                .context(("label", i));
        }
        refs.push(rf.offset as usize);
    }
    let mut labels = Vec::with_capacity(count);
    for (i, at) in refs.into_iter().enumerate() {
        if at != r.pos() {
            return Err(body.error_at(
                at,
                ErrorKind::Invalid("label is not in the standard layout"),
            ))
            .context(("label", i));
        }
        let begin = r.pos();
        let rf = Reference::read(&mut r).context(("label", i))?;
        let len = r.u32().context(("label", i))? as usize;
        let name = r.bytes(len).context(("label", i))?.to_vec();
        let label = Label {
            type_id: rf.type_id,
            reserved: rf.reserved,
            offset: rf.offset,
            name,
        };
        let pad = r
            .bytes(begin + label.size() - r.pos())
            .context(("label", i))?;
        if pad.iter().any(|&b| b != 0) {
            return Err(r.error(ErrorKind::Invalid("label padding is not zero")))
                .context(("label", i));
        }
        labels.push(label);
    }
    let padding = r.bytes(r.remaining())?.to_vec();
    Ok((labels, padding))
}

fn to_u32(v: usize) -> Result<u32> {
    u32::try_from(v).map_err(|_| Error::new(ErrorKind::Invalid("sequence too large"), 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{FileKind, SizedReference};
    use alloc::vec;

    fn sample(flavor: Flavor) -> Sequence {
        Sequence {
            header: FileHeader {
                magic: FileKind::Sequence.magic(flavor),
                endian: flavor.endian(),
                header_size: 0x40,
                version: if flavor == Flavor::Ctr {
                    0x0100_0000
                } else {
                    0x0001_0000
                },
                file_size: 0,
                reserved: 0,
                blocks: vec![
                    SizedReference::new(type_id::SEQ_DATA_BLOCK, 0, 0),
                    SizedReference::new(type_id::SEQ_LABEL_BLOCK, 0, 0),
                ],
                padding: vec![0; 0x40 - 0x14 - 24],
            },
            data: vec![0xfe, 0x00, 0x01, 0xff, 0, 0, 0, 0],
            labels: vec![
                Label {
                    type_id: type_id::SAMPLE_DATA,
                    reserved: 0,
                    offset: 3,
                    name: b"X_End".to_vec(),
                },
                Label {
                    type_id: type_id::SAMPLE_DATA,
                    reserved: 0,
                    offset: 0,
                    name: b"X_Start".to_vec(),
                },
            ],
            label_padding: vec![0; 4],
        }
    }

    #[test]
    fn round_trip_both_flavors() {
        for flavor in [Flavor::Ctr, Flavor::Cafe, Flavor::Nx] {
            let seq = sample(flavor);
            let bytes = seq.to_bytes().unwrap();
            let back = Sequence::from_bytes(&bytes).unwrap();
            assert_eq!(back.to_bytes().unwrap(), bytes);
            assert_eq!(back.labels, seq.labels);
            assert_eq!(back.data, seq.data);
            assert_eq!(back.label("X_Start").unwrap().offset, 0);
            assert_eq!(
                back.data_endian(),
                if flavor == Flavor::Nx {
                    Endian::Little
                } else {
                    Endian::Big
                }
            );
        }
    }

    #[test]
    fn rejects_bad_input() {
        let bytes = sample(Flavor::Ctr).to_bytes().unwrap();
        for len in 0..bytes.len() {
            assert!(Sequence::from_bytes(&bytes[..len]).is_err());
        }
        let mut wrong_version = bytes.clone();
        wrong_version[11] = 2;
        assert!(Sequence::from_bytes(&wrong_version).is_err());
        let mut seed = 0x1234_5678u32;
        for _ in 0..2000 {
            let mut bad = bytes.clone();
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let at = (seed >> 8) as usize % bad.len();
            bad[at] = (seed >> 24) as u8;
            let _ = Sequence::from_bytes(&bad);
        }
    }

    #[test]
    fn cafe_and_nx_accept_version_2() {
        for flavor in [Flavor::Cafe, Flavor::Nx] {
            let mut seq = sample(flavor);
            seq.header.version = 0x0002_0000;
            let bytes = seq.to_bytes().unwrap();
            assert_eq!(
                Sequence::from_bytes(&bytes).unwrap().to_bytes().unwrap(),
                bytes
            );
            seq.header.version = 0x0003_0000;
            assert!(Sequence::from_bytes(&seq.to_bytes().unwrap()).is_err());
        }
    }
}
