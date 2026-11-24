//! Bank files (`CBNK` / `FBNK`): instruments and the waves they play.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::common::{FileHeader, ItemId, OptionParams, Reference, type_id};
use crate::error::{Context, Error, ErrorKind, Result};
use crate::reader::{Endian, Reader};
use crate::writer::{Slot, Writer};

/// Reference type of an instrument.
const INSTRUMENT: u16 = 0x5900;
/// Reference type of a key region.
const KEY_REGION: u16 = 0x5901;
/// Reference type of a velocity region.
const VELOCITY_REGION: u16 = 0x5902;
/// Reference type written for an empty table entry.
const EMPTY: u16 = 0x5903;
/// Reference type of a direct region table.
const DIRECT: u16 = 0x6000;
/// Reference type of a range region table.
const RANGE: u16 = 0x6001;
/// Reference type of an index region table.
const INDEX: u16 = 0x6002;

/// Option bits of a velocity region.
pub mod velocity_bit {
    /// Original key of the wave.
    pub const ORIGINAL_KEY: u32 = 0;
    /// Volume.
    pub const VOLUME: u32 = 1;
    /// Pan in the low byte and surround pan in the next byte.
    pub const PAN: u32 = 2;
    /// Pitch ratio stored as an `f32`.
    pub const PITCH: u32 = 3;
    /// Note-off mode in the low byte, key group in the next byte and interpolation in the third.
    pub const NOTE: u32 = 4;
    /// Offset of the envelope reference from the start of the region.
    pub const ENVELOPE: u32 = 9;
}

/// A table of entries where several entries may share one item.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Shared<T> {
    /// For each entry, the index of its item, or `None` if the entry is empty.
    pub entries: Vec<Option<usize>>,
    /// The distinct items, in stored order.
    pub items: Vec<T>,
}

impl<T> Default for Shared<T> {
    fn default() -> Self {
        Shared {
            entries: Vec::new(),
            items: Vec::new(),
        }
    }
}

impl<T> Shared<T> {
    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True if there are no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The item of an entry.
    pub fn get(&self, entry: usize) -> Option<&T> {
        self.items.get((*self.entries.get(entry)?)?)
    }

    /// Entries with an item, with their index.
    pub fn iter(&self) -> impl Iterator<Item = (usize, &T)> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| Some((i, self.items.get((*e)?)?)))
    }
}

/// How a region table splits its key or velocity range.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Layout {
    /// One region covers everything.
    Direct,
    /// Each region ends at the given value, starting after the previous one.
    Range(Vec<u8>),
    /// One region for each value from `first` to `last`.
    Index {
        /// First value.
        first: u8,
        /// Last value.
        last: u8,
    },
}

impl Layout {
    fn count(&self) -> usize {
        match self {
            Layout::Direct => 1,
            Layout::Range(ends) => ends.len(),
            Layout::Index { first, last } => usize::from(last.saturating_sub(*first)) + 1,
        }
    }

    fn type_id(&self) -> u16 {
        match self {
            Layout::Direct => DIRECT,
            Layout::Range(_) => RANGE,
            Layout::Index { .. } => INDEX,
        }
    }

    /// The entry covering a key or velocity.
    pub fn entry_for(&self, value: u8) -> Option<usize> {
        match self {
            Layout::Direct => Some(0),
            Layout::Range(ends) => ends.iter().position(|&end| value <= end),
            Layout::Index { first, last } => (*first..=*last)
                .contains(&value)
                .then(|| usize::from(value - first)),
        }
    }

    /// The inclusive range covered by an entry.
    pub fn bounds(&self, entry: usize) -> Option<(u8, u8)> {
        match self {
            Layout::Direct => (entry == 0).then_some((0, 127)),
            Layout::Range(ends) => {
                let hi = *ends.get(entry)?;
                let lo = match entry {
                    0 => 0,
                    _ => ends[entry - 1].saturating_add(1),
                };
                Some((lo, hi))
            }
            Layout::Index { first, last } => {
                let v = first.checked_add(u8::try_from(entry).ok()?)?;
                (v <= *last).then_some((v, v))
            }
        }
    }
}

/// A region table: a layout and the regions it points at.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RegionTable<T> {
    /// How the range is split.
    pub layout: Layout,
    /// One entry per part of the layout.
    pub regions: Shared<T>,
}

impl<T> RegionTable<T> {
    /// The region covering a key or velocity.
    pub fn find(&self, value: u8) -> Option<&T> {
        self.regions.get(self.layout.entry_for(value)?)
    }
}

/// An instrument: key regions, each split again by velocity.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Instrument {
    /// Key regions.
    pub keys: RegionTable<KeyRegion>,
}

/// A key region: velocity regions for a range of keys.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeyRegion {
    /// Velocity regions.
    pub velocities: RegionTable<VelocityRegion>,
}

/// Attack, decay, sustain, hold and release of a region.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Envelope {
    /// Attack.
    pub attack: u8,
    /// Decay.
    pub decay: u8,
    /// Sustain level.
    pub sustain: u8,
    /// Hold.
    pub hold: u8,
    /// Release.
    pub release: u8,
}

/// How a region plays one wave.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VelocityRegion {
    /// Index into the bank's wave table.
    pub wave: u32,
    /// Settings; the envelope offset is recomputed on write.
    pub options: OptionParams,
    /// The envelope, when the envelope bit is set.
    pub envelope: Option<Envelope>,
}

impl VelocityRegion {
    /// Original key of the wave.
    pub fn original_key(&self) -> Option<u8> {
        self.options
            .get(velocity_bit::ORIGINAL_KEY)
            .map(|v| v as u8)
    }

    /// Volume.
    pub fn volume(&self) -> Option<u8> {
        self.options.get(velocity_bit::VOLUME).map(|v| v as u8)
    }

    /// Pan, where 64 is the centre.
    pub fn pan(&self) -> Option<u8> {
        self.options.get(velocity_bit::PAN).map(|v| v as u8)
    }

    /// Surround pan.
    pub fn surround_pan(&self) -> Option<u8> {
        self.options.get(velocity_bit::PAN).map(|v| (v >> 8) as u8)
    }

    /// Pitch ratio.
    pub fn pitch(&self) -> Option<f32> {
        self.options.get(velocity_bit::PITCH).map(f32::from_bits)
    }

    /// True if the region ignores note-off.
    pub fn ignores_note_off(&self) -> Option<bool> {
        self.options.get(velocity_bit::NOTE).map(|v| v as u8 != 0)
    }

    /// Key group.
    pub fn key_group(&self) -> Option<u8> {
        self.options.get(velocity_bit::NOTE).map(|v| (v >> 8) as u8)
    }

    /// Interpolation type: 0 is polyphase, 1 is linear.
    pub fn interpolation(&self) -> Option<u8> {
        self.options
            .get(velocity_bit::NOTE)
            .map(|v| (v >> 16) as u8)
    }
}

/// A wave used by a bank.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WaveRef {
    /// The wave archive.
    pub archive: ItemId,
    /// Index of the wave in the archive.
    pub index: u32,
}

/// A bank file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Bank {
    /// The file header; block offsets and sizes are recomputed on write.
    pub header: FileHeader,
    /// Instruments by program number.
    pub instruments: Shared<Instrument>,
    /// The wave table.
    pub waves: Vec<WaveRef>,
}

trait Node: Sized {
    const TYPE: u16;
    fn read(r: &Reader<'_>, at: usize) -> Result<Self>;
    fn write(&self, w: &mut Writer) -> Result<()>;
}

impl Node for Instrument {
    const TYPE: u16 = INSTRUMENT;
    fn read(r: &Reader<'_>, at: usize) -> Result<Self> {
        Ok(Instrument {
            keys: read_region_table(r, at).context("keys")?,
        })
    }
    fn write(&self, w: &mut Writer) -> Result<()> {
        write_region_table(&self.keys, w)
    }
}

impl Node for KeyRegion {
    const TYPE: u16 = KEY_REGION;
    fn read(r: &Reader<'_>, at: usize) -> Result<Self> {
        Ok(KeyRegion {
            velocities: read_region_table(r, at).context("velocities")?,
        })
    }
    fn write(&self, w: &mut Writer) -> Result<()> {
        write_region_table(&self.velocities, w)
    }
}

impl Node for VelocityRegion {
    const TYPE: u16 = VELOCITY_REGION;
    fn read(r: &Reader<'_>, at: usize) -> Result<Self> {
        let mut c = r.at(at)?;
        let wave = c.u32()?;
        let options = OptionParams::read(&mut c)?;
        let envelope = match options.get(velocity_bit::ENVELOPE) {
            Some(off) => {
                let ref_at = at
                    .checked_add(off as usize)
                    .ok_or_else(|| c.error(ErrorKind::Invalid("bad offset")))?;
                let mut c = r.at(ref_at)?;
                let target = Reference::read(&mut c)?
                    .target(ref_at)
                    .ok_or_else(|| c.error(ErrorKind::Invalid("envelope reference is null")))?;
                let mut c = r.at(target)?;
                Some(Envelope {
                    attack: c.u8()?,
                    decay: c.u8()?,
                    sustain: c.u8()?,
                    hold: c.u8()?,
                    release: c.u8()?,
                })
            }
            None => None,
        };
        Ok(VelocityRegion {
            wave,
            options,
            envelope,
        })
    }
    fn write(&self, w: &mut Writer) -> Result<()> {
        let mut options = self.options.clone();
        if self.envelope.is_some() {
            options.set(velocity_bit::ENVELOPE, 0);
            options.set(velocity_bit::ENVELOPE, to_u32(4 + options.size())?);
        }
        w.u32(self.wave);
        options.write(w);
        if let Some(e) = self.envelope {
            Reference::new(0, Reference::SIZE as u32).write(w);
            w.bytes(&[e.attack, e.decay, e.sustain, e.hold, e.release, 0, 0, 0]);
        }
        Ok(())
    }
}

/// Reads a table of references, sharing items that several entries point at.
fn read_shared<T: Node>(r: &Reader<'_>, base: usize, at: usize, count: usize) -> Result<Shared<T>> {
    let mut c = r.at(at)?;
    c.check_count(count, Reference::SIZE)?;
    let mut targets = Vec::with_capacity(count);
    for _ in 0..count {
        let reference = Reference::read(&mut c)?;
        targets.push(match reference.target(base) {
            Some(t) if reference.type_id == T::TYPE => Some(t),
            None => None,
            Some(_) => return Err(c.error(ErrorKind::Invalid("unexpected reference type"))),
        });
    }
    let mut order: BTreeMap<usize, usize> = targets.iter().flatten().map(|&t| (t, 0)).collect();
    let mut items = Vec::with_capacity(order.len());
    for (i, (&t, slot)) in order.iter_mut().enumerate() {
        *slot = i;
        items.push(T::read(r, t).context(("region", i))?);
    }
    let entries = targets.iter().map(|t| t.map(|t| order[&t])).collect();
    Ok(Shared { entries, items })
}

/// Writes a table of references followed by its items; `base` is where offsets count from.
fn write_shared<T: Node>(shared: &Shared<T>, base: usize, w: &mut Writer) -> Result<()> {
    let mut slots: Vec<(Slot, usize)> = Vec::new();
    for entry in &shared.entries {
        match entry {
            Some(i) if *i < shared.items.len() => {
                w.u16(T::TYPE);
                w.u16(0);
                slots.push((w.reserve_u32(), *i));
            }
            Some(_) => {
                return Err(Error::new(
                    ErrorKind::Invalid("entry points past the items"),
                    w.pos(),
                ));
            }
            None => Reference::new(EMPTY, u32::MAX).write(w),
        }
    }
    let mut starts = Vec::with_capacity(shared.items.len());
    for item in &shared.items {
        starts.push(w.pos() - base);
        item.write(w)?;
    }
    for (slot, i) in slots {
        w.patch_u32(slot, to_u32(starts[i])?)?;
    }
    Ok(())
}

fn read_region_table<T: Node>(r: &Reader<'_>, at: usize) -> Result<RegionTable<T>> {
    let mut c = r.at(at)?;
    let head = Reference::read(&mut c)?;
    let table = head
        .target(at)
        .ok_or_else(|| c.error(ErrorKind::Invalid("region table reference is null")))?;
    let mut c = r.at(table)?;
    let (layout, refs) = match head.type_id {
        DIRECT => (Layout::Direct, table),
        RANGE => {
            let count = c.u32()? as usize;
            c.check_count(count, 1)?;
            let ends = c.bytes(count)?.to_vec();
            (Layout::Range(ends), table + 4 + count.next_multiple_of(4))
        }
        INDEX => {
            let first = c.u8()?;
            let last = c.u8()?;
            if last < first {
                return Err(c.error(ErrorKind::Invalid("index range is reversed")));
            }
            (Layout::Index { first, last }, table + 4)
        }
        _ => return Err(c.error(ErrorKind::Invalid("unknown region table type"))),
    };
    let count = layout.count();
    Ok(RegionTable {
        regions: read_shared(r, table, refs, count)?,
        layout,
    })
}

fn write_region_table<T: Node>(t: &RegionTable<T>, w: &mut Writer) -> Result<()> {
    if t.layout.count() != t.regions.len() {
        return Err(Error::new(
            ErrorKind::Invalid("entry count does not match the layout"),
            w.pos(),
        ));
    }
    Reference::new(t.layout.type_id(), Reference::SIZE as u32).write(w);
    let table = w.pos();
    match &t.layout {
        Layout::Direct => {}
        Layout::Range(ends) => {
            w.u32(to_u32(ends.len())?);
            w.bytes(ends);
            w.align(4, 0);
        }
        Layout::Index { first, last } => {
            w.u8(*first);
            w.u8(*last);
            w.u16(0);
        }
    }
    write_shared(&t.regions, table, w)
}

impl Bank {
    /// Parses a bank file; only files in the standard layout are accepted.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes, Endian::Little);
        let header = FileHeader::read(&mut r).context("header")?;
        if &header.magic[1..] != b"BNK" {
            return Err(Error::new(
                ErrorKind::BadMagic {
                    expected: *b"CBNK",
                    found: header.magic,
                },
                0,
            ));
        }
        let block = match header.blocks.as_slice() {
            [b] if b.reference.type_id == type_id::BANK_INFO_BLOCK => *b,
            _ => return Err(Error::new(ErrorKind::Invalid("expected one INFO block"), 0)),
        };
        let file = Reader::new(bytes, header.endian);
        let mut c = file
            .sub(block.reference.offset as usize, block.size as usize)
            .context("INFO")?;
        c.expect_magic(*b"INFO").context("INFO")?;
        c.u32()?;
        let body = c.pos();
        let waves_ref = Reference::read(&mut c).context("INFO")?;
        let insts_ref = Reference::read(&mut c).context("INFO")?;

        let mut waves = Vec::new();
        if let Some(at) = waves_ref.target(body) {
            let mut c = c.at(at)?;
            let count = c.u32()? as usize;
            c.check_count(count, 8)?;
            for _ in 0..count {
                waves.push(WaveRef {
                    archive: ItemId::read(&mut c)?,
                    index: c.u32()?,
                });
            }
        }
        let instruments = match insts_ref.target(body) {
            Some(at) => {
                let count = c.at(at)?.u32()? as usize;
                read_shared(&c, at, at + 4, count).context("instruments")?
            }
            None => Shared::default(),
        };
        let bank = Bank {
            header,
            instruments,
            waves,
        };
        if bank.to_bytes()? != bytes {
            return Err(Error::new(
                ErrorKind::Invalid("bank is not in the standard layout"),
                0,
            ));
        }
        Ok(bank)
    }

    /// Writes the file in the standard layout.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let endian = self.header.endian;
        let mut info = Writer::new(endian);
        info.bytes(b"INFO");
        let size = info.reserve_u32();
        let body = info.pos();
        info.u16(type_id::BYTE_TABLE);
        info.u16(0);
        let waves_at = info.reserve_u32();
        Reference::new(type_id::REFERENCE_TABLE, 16).write(&mut info);
        let table = info.pos();
        info.u32(to_u32(self.instruments.len())?);
        write_shared(&self.instruments, table, &mut info)?;
        info.patch_u32(waves_at, to_u32(info.pos() - body)?)?;
        info.u32(to_u32(self.waves.len())?);
        for w in &self.waves {
            w.archive.write(&mut info);
            info.u32(w.index);
        }
        info.patch_offset(size, 0)?;

        let mut header = self.header.clone();
        let at = u32::from(header.header_size);
        for b in &mut header.blocks {
            b.reference.offset = at;
            b.size = to_u32(info.pos())?;
        }
        header.file_size = to_u32(at as usize + info.pos())?;
        let mut w = Writer::new(endian);
        header.write(&mut w);
        w.bytes(info.as_slice());
        Ok(w.into_inner())
    }

    /// The instrument for a program number.
    pub fn instrument(&self, program: usize) -> Option<&Instrument> {
        self.instruments.get(program)
    }

    /// The velocity region that plays a key at a velocity.
    pub fn region(&self, program: usize, key: u8, velocity: u8) -> Option<&VelocityRegion> {
        self.instrument(program)?
            .keys
            .find(key)?
            .velocities
            .find(velocity)
    }
}

fn to_u32(v: usize) -> Result<u32> {
    u32::try_from(v).map_err(|_| Error::new(ErrorKind::Invalid("bank too large"), 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::item_type;
    use alloc::vec;

    fn velocity(wave: u32, key: u32) -> VelocityRegion {
        let mut options = OptionParams::default();
        options.set(velocity_bit::ORIGINAL_KEY, key);
        options.set(velocity_bit::VOLUME, 127);
        options.set(velocity_bit::PAN, 0x40);
        options.set(velocity_bit::PITCH, 1.0f32.to_bits());
        options.set(velocity_bit::NOTE, 0x0001_0201);
        options.set(velocity_bit::ENVELOPE, 0x20);
        VelocityRegion {
            wave,
            options,
            envelope: Some(Envelope {
                attack: 127,
                decay: 127,
                sustain: 100,
                hold: 0,
                release: 110,
            }),
        }
    }

    fn direct<T>(item: T) -> RegionTable<T> {
        RegionTable {
            layout: Layout::Direct,
            regions: Shared {
                entries: vec![Some(0)],
                items: vec![item],
            },
        }
    }

    fn sample(endian: Endian) -> Bank {
        let magic = if endian == Endian::Little {
            *b"CBNK"
        } else {
            *b"FBNK"
        };
        let piano = Instrument {
            keys: RegionTable {
                layout: Layout::Range(vec![59, 127]),
                regions: Shared {
                    entries: vec![Some(0), Some(1)],
                    items: vec![
                        KeyRegion {
                            velocities: direct(velocity(0, 48)),
                        },
                        KeyRegion {
                            velocities: RegionTable {
                                layout: Layout::Range(vec![63, 127]),
                                regions: Shared {
                                    entries: vec![Some(0), Some(1)],
                                    items: vec![velocity(1, 72), velocity(2, 72)],
                                },
                            },
                        },
                    ],
                },
            },
        };
        let shared_key = KeyRegion {
            velocities: direct(velocity(3, 36)),
        };
        let drums = Instrument {
            keys: RegionTable {
                layout: Layout::Index {
                    first: 35,
                    last: 38,
                },
                regions: Shared {
                    entries: vec![Some(0), None, Some(0), Some(1)],
                    items: vec![
                        shared_key,
                        KeyRegion {
                            velocities: direct(velocity(4, 38)),
                        },
                    ],
                },
            },
        };
        Bank {
            header: FileHeader {
                magic,
                endian,
                header_size: 0x20,
                version: 0x0100_0100,
                file_size: 0,
                reserved: 0,
                blocks: vec![crate::SizedReference::new(type_id::BANK_INFO_BLOCK, 0, 0)],
                padding: vec![],
            },
            instruments: Shared {
                entries: vec![Some(1), None, Some(0)],
                items: vec![drums, piano],
            },
            waves: (0..5)
                .map(|i| WaveRef {
                    archive: ItemId::new(item_type::WAVE_ARCHIVE, 0),
                    index: i,
                })
                .collect(),
        }
    }

    #[test]
    fn round_trip_and_lookup() {
        for endian in [Endian::Little, Endian::Big] {
            let bank = sample(endian);
            let bytes = bank.to_bytes().unwrap();
            let back = Bank::from_bytes(&bytes).unwrap();
            assert_eq!(back.instruments, bank.instruments);
            assert_eq!(back.waves, bank.waves);
            assert_eq!(back.to_bytes().unwrap(), bytes);
            assert_eq!(back.region(0, 60, 100).unwrap().wave, 2);
            assert_eq!(back.region(0, 60, 10).unwrap().wave, 1);
            assert_eq!(back.region(0, 10, 10).unwrap().wave, 0);
            assert_eq!(back.region(2, 37, 10).unwrap().wave, 3);
            assert!(back.region(2, 36, 10).is_none());
            assert!(back.region(1, 60, 10).is_none());
            let v = back.region(2, 38, 0).unwrap();
            assert_eq!(v.original_key(), Some(38));
            assert_eq!(v.pan(), Some(0x40));
            assert_eq!(v.surround_pan(), Some(0));
            assert_eq!(v.pitch(), Some(1.0));
            assert_eq!(v.ignores_note_off(), Some(true));
            assert_eq!(v.key_group(), Some(2));
            assert_eq!(v.interpolation(), Some(1));
            assert_eq!(v.envelope.unwrap().release, 110);
            assert_eq!(v.options.get(velocity_bit::ENVELOPE), Some(0x20));
        }
    }

    #[test]
    fn layout_bounds() {
        let range = Layout::Range(vec![10, 20]);
        assert_eq!(range.bounds(1), Some((11, 20)));
        assert_eq!(range.entry_for(21), None);
        let index = Layout::Index { first: 5, last: 6 };
        assert_eq!(index.bounds(1), Some((6, 6)));
        assert_eq!(index.bounds(2), None);
        assert_eq!(Layout::Direct.bounds(0), Some((0, 127)));
    }

    #[test]
    fn rejects_bad_input() {
        let bytes = sample(Endian::Little).to_bytes().unwrap();
        for len in 0..bytes.len() {
            assert!(Bank::from_bytes(&bytes[..len]).is_err());
        }
        let mut seed = 0x9e37_79b9u32;
        for _ in 0..2000 {
            let mut b = bytes.clone();
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let i = 0x20 + (seed >> 8) as usize % (b.len() - 0x20);
            b[i] ^= (seed >> 24) as u8 | 1;
            let _ = Bank::from_bytes(&b);
        }
        let mut bad = sample(Endian::Little);
        bad.instruments.entries.push(Some(9));
        assert!(bad.to_bytes().is_err());
    }
}
