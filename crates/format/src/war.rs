//! Wave archive files (`CWAR` / `FWAR`): a list of wave files.

use alloc::vec::Vec;

use crate::common::{
    FileHeader, Flavor, Reference, SizedReference, block_body, open_file, type_id, write_file,
};
use crate::error::{Context, Error, ErrorKind, Result};
use crate::wav::Wave;
use crate::writer::Writer;

/// The wave archive version retail files use.
pub const VERSION: u32 = 0x0100_0000;
/// Alignment of blocks, from the start of the archive.
const ALIGN: usize = 0x20;

/// A wave archive.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WaveArchive {
    /// The file header; block offsets and sizes are recomputed on write.
    pub header: FileHeader,
    /// The bytes of each wave file, or `None` for an empty entry.
    pub waves: Vec<Option<Vec<u8>>>,
}

impl WaveArchive {
    /// Parses a wave archive; only files in the standard layout are accepted.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let (header, blocks) = open_file(bytes, b"WAR", *b"CWAR")?;
        let [
            (type_id::WAVE_ARCHIVE_INFO_BLOCK, info),
            (type_id::WAVE_ARCHIVE_FILE_BLOCK, file),
        ] = blocks.as_slice()
        else {
            return Err(Error::new(
                ErrorKind::Invalid("expected INFO and FILE blocks"),
                0,
            ));
        };
        let mut r = block_body(info, *b"INFO").context("INFO")?;
        let files = block_body(file, *b"FILE").context("FILE")?;
        let count = r.u32()? as usize;
        r.check_count(count, 12)?;
        let mut waves = Vec::with_capacity(count);
        for i in 0..count {
            let entry = SizedReference::read(&mut r).context(("wave", i))?;
            waves.push(if entry.reference.is_null() {
                None
            } else {
                Some(
                    files
                        .slice(entry.reference.offset as usize, entry.size as usize)
                        .context(("wave", i))?
                        .to_vec(),
                )
            });
        }
        let archive = WaveArchive { header, waves };
        if archive.to_bytes()? != bytes {
            return Err(Error::new(
                ErrorKind::Invalid("wave archive is not in the standard layout"),
                0,
            ));
        }
        Ok(archive)
    }

    /// Writes the archive in the standard layout.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let endian = self.header.endian;
        let start = usize::from(self.header.header_size);
        let file_align = self.header.flavor().map_or(ALIGN, Flavor::file_align);
        let mut info = Writer::new(endian);
        info.bytes(b"INFO");
        let size = info.reserve_u32();
        info.u32(to_u32(self.waves.len())?);
        let info_len = (start + info.pos() + self.waves.len() * 12).next_multiple_of(ALIGN) - start;
        let body = start + info_len + 8;
        let mut pos = 0;
        for wave in &self.waves {
            match wave {
                Some(bytes) => {
                    pos += (body + pos).next_multiple_of(file_align) - (body + pos);
                    SizedReference::new(type_id::SAMPLE_DATA, to_u32(pos)?, to_u32(bytes.len())?)
                        .write(&mut info);
                    pos += bytes.len();
                }
                None => SizedReference {
                    reference: Reference::NULL,
                    size: 0,
                }
                .write(&mut info),
            }
        }
        info.pad_to(info_len, 0)?;
        info.patch_offset(size, 0)?;

        let mut file = Writer::new(endian);
        file.bytes(b"FILE");
        let size = file.reserve_u32();
        let aligned = |pos: usize| (body + pos - 8).next_multiple_of(file_align) - body + 8;
        file.pad_to(aligned(file.pos()), 0)?;
        for bytes in self.waves.iter().flatten() {
            file.pad_to(aligned(file.pos()), 0)?;
            file.bytes(bytes);
        }
        file.patch_offset(size, 0)?;
        write_file(&self.header, &[info.as_slice(), file.as_slice()])
    }

    /// An archive of wave files in the given family.
    pub fn build(flavor: Flavor, waves: Vec<Vec<u8>>) -> Self {
        WaveArchive {
            header: crate::wav::header(
                flavor,
                *b"WAR",
                VERSION,
                &[
                    type_id::WAVE_ARCHIVE_INFO_BLOCK,
                    type_id::WAVE_ARCHIVE_FILE_BLOCK,
                ],
            ),
            waves: waves.into_iter().map(Some).collect(),
        }
    }

    /// The bytes of a wave.
    pub fn wave_data(&self, index: usize) -> Option<&[u8]> {
        self.waves.get(index)?.as_deref()
    }

    /// Parses a wave.
    pub fn wave(&self, index: usize) -> Option<Result<Wave>> {
        self.wave_data(index).map(Wave::from_bytes)
    }
}

fn to_u32(v: usize) -> Result<u32> {
    u32::try_from(v).map_err(|_| Error::new(ErrorKind::Invalid("wave archive too large"), 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::Endian;
    use alloc::vec;

    fn sample(endian: Endian) -> WaveArchive {
        let magic = if endian == Endian::Little {
            *b"CWAR"
        } else {
            *b"FWAR"
        };
        WaveArchive {
            header: FileHeader {
                magic,
                endian,
                header_size: 0x40,
                version: 0x0100_0000,
                file_size: 0,
                reserved: 0,
                blocks: vec![
                    SizedReference::new(type_id::WAVE_ARCHIVE_INFO_BLOCK, 0, 0),
                    SizedReference::new(type_id::WAVE_ARCHIVE_FILE_BLOCK, 0, 0),
                ],
                padding: vec![0; 0x14],
            },
            waves: vec![Some(vec![1; 0x21]), None, Some(vec![2; 0x20])],
        }
    }

    #[test]
    fn round_trip() {
        for endian in [Endian::Little, Endian::Big] {
            let war = sample(endian);
            let bytes = war.to_bytes().unwrap();
            let back = WaveArchive::from_bytes(&bytes).unwrap();
            assert_eq!(back.waves, war.waves);
            assert_eq!(back.wave_data(2), Some(&[2u8; 0x20][..]));
            assert_eq!(back.wave_data(1), None);
            assert!(back.wave(0).unwrap().is_err());
            assert!(bytes.ends_with(&[2u8; 0x20]));
        }
    }

    #[test]
    fn build_matches_hand_made_header() {
        let waves = vec![vec![1; 0x21], vec![2; 0x20]];
        let built = WaveArchive::build(Flavor::Ctr, waves.clone());
        let mut hand = sample(Endian::Little);
        hand.waves = waves.into_iter().map(Some).collect();
        assert_eq!(built.to_bytes().unwrap(), hand.to_bytes().unwrap());
    }

    #[test]
    fn nx_waves_sit_on_0x40() {
        let war = WaveArchive::build(Flavor::Nx, vec![vec![1; 0x21], vec![2; 0x20]]);
        let bytes = war.to_bytes().unwrap();
        let read = WaveArchive::from_bytes(&bytes).unwrap();
        assert_eq!(read.waves, war.waves);
        assert_eq!(read.to_bytes().unwrap(), bytes);
        let first = bytes.windows(0x21).position(|w| w == [1; 0x21]).unwrap();
        assert_eq!(first % 0x40, 0);
        assert_eq!((bytes.len() - 0x20) % 0x40, 0);
    }

    #[test]
    fn rejects_bad_input() {
        let bytes = sample(Endian::Little).to_bytes().unwrap();
        for len in 0..bytes.len() {
            assert!(WaveArchive::from_bytes(&bytes[..len]).is_err());
        }
        let mut seed = 0x1357_9bdfu32;
        for _ in 0..2000 {
            let mut b = bytes.clone();
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let i = (seed >> 8) as usize % 0x80;
            b[i] ^= (seed >> 24) as u8 | 1;
            let _ = WaveArchive::from_bytes(&b);
        }
    }
}
