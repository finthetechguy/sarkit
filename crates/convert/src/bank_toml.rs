//! Bank files as TOML text, with every field kept, so text made from a bank gives back the same
//! bytes.
//!
//! The text lists the wave table and the instruments. Each instrument names the programs that
//! use it, splits the keys into key regions, and each key region splits the velocities into
//! velocity regions that play one wave each.

use std::collections::BTreeMap;
use std::fmt;

use sarkit_format::Endian;
use sarkit_format::bnk::{self, Bank, Envelope, Layout, RegionTable, Shared, velocity_bit};
use sarkit_format::common::{FileHeader, ItemId, OptionParams, SizedReference, type_id};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Why a bank TOML text could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankTomlError(pub(crate) String);

impl BankTomlError {
    /// The message, which is also what [`Display`](fmt::Display) prints.
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BankTomlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BankTomlError {}

/// A number written as a hex string such as `"0x05000002"`; a plain number is read too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hex(u32);

impl Serialize for Hex {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("0x{:08x}", self.0))
    }
}

impl<'de> Deserialize<'de> for Hex {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Number(u32),
            Text(String),
        }
        match Raw::deserialize(d)? {
            Raw::Number(n) => Ok(Hex(n)),
            Raw::Text(t) => {
                let digits = t.strip_prefix("0x").unwrap_or(&t).replace('_', "");
                u32::from_str_radix(&digits, 16)
                    .map(Hex)
                    .map_err(|_| serde::de::Error::custom(format!("`{t}` is not a hex number")))
            }
        }
    }
}

/// A byte value written as a name when it has one.
macro_rules! named_byte {
    ($name:ident, $($value:literal => $text:literal),+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        struct $name(u8);

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                match self.0 {
                    $($value => s.serialize_str($text),)+
                    v => s.serialize_u8(v),
                }
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                #[derive(Deserialize)]
                #[serde(untagged)]
                enum Raw {
                    Number(u8),
                    Text(String),
                }
                match Raw::deserialize(d)? {
                    Raw::Number(n) => Ok($name(n)),
                    $(Raw::Text(t) if t == $text => Ok($name($value)),)+
                    Raw::Text(t) => Err(serde::de::Error::custom(format!("unknown value `{t}`"))),
                }
            }
        }
    };
}

named_byte!(NoteOff, 0 => "release", 1 => "ignore");
named_byte!(Interpolation, 0 => "polyphase", 1 => "linear");

fn is_zero<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// The whole text.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Doc {
    /// Number of programs, including ones with no instrument.
    programs: usize,
    file: FileInfo,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    waves: Vec<Wave>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    instruments: Vec<Instrument>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileInfo {
    magic: String,
    endian: String,
    version: Hex,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    header_size: Option<u16>,
    #[serde(default, skip_serializing_if = "is_zero")]
    reserved: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    padding: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    info_reserved: u16,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wave {
    archive: Hex,
    index: u32,
    /// A name for readers, not stored in the bank.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Instrument {
    programs: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key_ends: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key_index: Option<[u8; 2]>,
    #[serde(default, rename = "key_region", skip_serializing_if = "Vec::is_empty")]
    regions: Vec<KeyRegion>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyRegion {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    velocity_ends: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    velocity_index: Option<[u8; 2]>,
    #[serde(
        default,
        rename = "velocity_region",
        skip_serializing_if = "Vec::is_empty"
    )]
    regions: Vec<VelocityRegion>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct VelocityRegion {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    velocities: Vec<String>,
    wave: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original_key: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    volume: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pan: Option<u8>,
    #[serde(default, skip_serializing_if = "is_zero")]
    surround_pan: u8,
    #[serde(default, skip_serializing_if = "is_zero")]
    pan_high: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pitch: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note_off: Option<NoteOff>,
    #[serde(default, skip_serializing_if = "is_zero")]
    key_group: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    interpolation: Option<Interpolation>,
    #[serde(default, skip_serializing_if = "is_zero")]
    note_high: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    envelope: Option<EnvelopeText>,
    /// Values of other option bits, by bit number.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    extra: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvelopeText {
    attack: u8,
    decay: u8,
    sustain: u8,
    hold: u8,
    release: u8,
}

/// Bits that have their own fields.
const NAMED_BITS: u32 = 1 << velocity_bit::ORIGINAL_KEY
    | 1 << velocity_bit::VOLUME
    | 1 << velocity_bit::PAN
    | 1 << velocity_bit::PITCH
    | 1 << velocity_bit::NOTE
    | 1 << velocity_bit::ENVELOPE;

/// A range of keys or velocities as text: `"60"` or `"0-59"`.
fn range_text((lo, hi): (u8, u8)) -> String {
    if lo == hi {
        lo.to_string()
    } else {
        format!("{lo}-{hi}")
    }
}

fn parse_range(text: &str) -> Result<(u8, u8), BankTomlError> {
    let bad = || BankTomlError(format!("`{text}` is not a range such as `0-59` or `60`"));
    let (lo, hi) = text.split_once('-').unwrap_or((text, text));
    Ok((
        lo.trim().parse().map_err(|_| bad())?,
        hi.trim().parse().map_err(|_| bad())?,
    ))
}

fn layout_fields(layout: &Layout) -> (Option<Vec<u8>>, Option<[u8; 2]>) {
    match layout {
        Layout::Direct => (None, None),
        Layout::Range(ends) => (Some(ends.clone()), None),
        Layout::Index { first, last } => (None, Some([*first, *last])),
    }
}

fn layout_from(
    ends: &Option<Vec<u8>>,
    index: &Option<[u8; 2]>,
    what: &str,
) -> Result<Layout, BankTomlError> {
    match (ends, index) {
        (None, None) => Ok(Layout::Direct),
        (Some(ends), None) => Ok(Layout::Range(ends.clone())),
        (None, Some([first, last])) if first <= last => Ok(Layout::Index {
            first: *first,
            last: *last,
        }),
        (None, Some(_)) => Err(BankTomlError(format!("{what} index range is reversed"))),
        (Some(_), Some(_)) => Err(BankTomlError(format!(
            "give either {what} ends or a {what} index, not both"
        ))),
    }
}

/// The entries of a table that use each item, as ranges; a direct table needs none.
fn ranges_of<T>(table: &RegionTable<T>) -> Vec<Vec<String>> {
    let mut out = vec![Vec::new(); table.regions.items.len()];
    if table.layout == Layout::Direct {
        return out;
    }
    for (entry, item) in table.regions.entries.iter().enumerate() {
        if let (Some(item), Some(bounds)) = (item, table.layout.bounds(entry)) {
            out[*item].push(range_text(bounds));
        }
    }
    out
}

/// Entries for items given by ranges; with a direct layout the one item takes the one entry.
fn entries_from(
    layout: &Layout,
    ranges: &[&[String]],
    what: &str,
) -> Result<Vec<Option<usize>>, BankTomlError> {
    let count = match layout {
        Layout::Direct => 1,
        Layout::Range(ends) => ends.len(),
        Layout::Index { first, last } => usize::from(last - first) + 1,
    };
    let mut entries = vec![None; count];
    if *layout == Layout::Direct {
        return match ranges.len() {
            0 => Ok(entries),
            1 if ranges[0].is_empty() => Ok(vec![Some(0)]),
            1 => Err(BankTomlError(format!(
                "a {what} region of a direct table has no ranges"
            ))),
            _ => Err(BankTomlError(format!(
                "a direct table has one {what} region"
            ))),
        };
    }
    for (item, list) in ranges.iter().enumerate() {
        if list.is_empty() {
            return Err(BankTomlError(format!(
                "a {what} region has no {what} ranges"
            )));
        }
        for text in *list {
            let range = parse_range(text)?;
            let entry = (0..count)
                .find(|&e| entries[e].is_none() && layout.bounds(e) == Some(range))
                .ok_or_else(|| {
                    BankTomlError(format!(
                        "{what} range `{text}` is not a free part of the table"
                    ))
                })?;
            entries[entry] = Some(item);
        }
    }
    Ok(entries)
}

fn velocity_text(region: &bnk::VelocityRegion, velocities: Vec<String>) -> VelocityRegion {
    let get = |bit| region.options.get(bit);
    let pan = get(velocity_bit::PAN);
    let note = get(velocity_bit::NOTE);
    let extra = (0..32)
        .filter(|bit| NAMED_BITS & (1 << bit) == 0)
        .filter_map(|bit| Some((bit.to_string(), get(bit)?)))
        .collect();
    VelocityRegion {
        velocities,
        wave: region.wave,
        original_key: get(velocity_bit::ORIGINAL_KEY),
        volume: get(velocity_bit::VOLUME),
        pan: pan.map(|p| p as u8),
        surround_pan: pan.map_or(0, |p| (p >> 8) as u8),
        pan_high: pan.map_or(0, |p| (p >> 16) as u16),
        pitch: get(velocity_bit::PITCH).map(f32::from_bits),
        note_off: note.map(|n| NoteOff(n as u8)),
        key_group: note.map_or(0, |n| (n >> 8) as u8),
        interpolation: note
            .map(|n| Interpolation((n >> 16) as u8))
            .filter(|i| i.0 != 0),
        note_high: note.map_or(0, |n| (n >> 24) as u8),
        envelope: region.envelope.map(|e| EnvelopeText {
            attack: e.attack,
            decay: e.decay,
            sustain: e.sustain,
            hold: e.hold,
            release: e.release,
        }),
        extra,
    }
}

fn velocity_region(text: &VelocityRegion) -> Result<bnk::VelocityRegion, BankTomlError> {
    let mut options = OptionParams::default();
    for (bit, value) in &text.extra {
        let bit: u32 = bit
            .parse()
            .ok()
            .filter(|b: &u32| *b < 32 && NAMED_BITS & (1u32 << b) == 0)
            .ok_or_else(|| BankTomlError(format!("`{bit}` in `extra` is not a free bit number")))?;
        options.set(bit, *value);
    }
    if let Some(v) = text.original_key {
        options.set(velocity_bit::ORIGINAL_KEY, v);
    }
    if let Some(v) = text.volume {
        options.set(velocity_bit::VOLUME, v);
    }
    match text.pan {
        Some(p) => options.set(
            velocity_bit::PAN,
            u32::from(p) | u32::from(text.surround_pan) << 8 | u32::from(text.pan_high) << 16,
        ),
        None if text.surround_pan != 0 || text.pan_high != 0 => {
            return Err(BankTomlError("`surround_pan` needs `pan`".into()));
        }
        None => {}
    }
    if let Some(p) = text.pitch {
        options.set(velocity_bit::PITCH, p.to_bits());
    }
    let interpolation = text.interpolation.map_or(0, |i| i.0);
    match text.note_off {
        Some(n) => options.set(
            velocity_bit::NOTE,
            u32::from(n.0)
                | u32::from(text.key_group) << 8
                | u32::from(interpolation) << 16
                | u32::from(text.note_high) << 24,
        ),
        None if text.key_group != 0 || interpolation != 0 || text.note_high != 0 => {
            return Err(BankTomlError(
                "`key_group` and `interpolation` need `note_off`".into(),
            ));
        }
        None => {}
    }
    let envelope = text.envelope.map(|e| Envelope {
        attack: e.attack,
        decay: e.decay,
        sustain: e.sustain,
        hold: e.hold,
        release: e.release,
    });
    if envelope.is_some() {
        // The same value the bank writer stores: the offset of the envelope reference.
        options.set(velocity_bit::ENVELOPE, 0);
        options.set(velocity_bit::ENVELOPE, 4 + options.size() as u32);
    }
    Ok(bnk::VelocityRegion {
        wave: text.wave,
        options,
        envelope,
    })
}

/// A bank as TOML text.
pub fn to_toml(bank: &Bank) -> String {
    let h = &bank.header;
    let blocks = h.blocks.len();
    let standard_size =
        (FileHeader::FIXED_SIZE + blocks * SizedReference::SIZE + h.padding.len()) as u16;
    let mut programs: Vec<Vec<usize>> = vec![Vec::new(); bank.instruments.items.len()];
    for (program, item) in bank.instruments.entries.iter().enumerate() {
        if let Some(item) = item {
            programs[*item].push(program);
        }
    }
    let instruments = bank
        .instruments
        .items
        .iter()
        .zip(programs)
        .map(|(inst, programs)| {
            let (key_ends, key_index) = layout_fields(&inst.keys.layout);
            let regions = inst
                .keys
                .regions
                .items
                .iter()
                .zip(ranges_of(&inst.keys))
                .map(|(kr, keys)| {
                    let (velocity_ends, velocity_index) = layout_fields(&kr.velocities.layout);
                    KeyRegion {
                        keys,
                        velocity_ends,
                        velocity_index,
                        regions: kr
                            .velocities
                            .regions
                            .items
                            .iter()
                            .zip(ranges_of(&kr.velocities))
                            .map(|(vr, v)| velocity_text(vr, v))
                            .collect(),
                    }
                })
                .collect();
            Instrument {
                programs,
                key_ends,
                key_index,
                regions,
            }
        })
        .collect();
    let doc = Doc {
        programs: bank.instruments.entries.len(),
        file: FileInfo {
            magic: String::from_utf8_lossy(&h.magic).into_owned(),
            endian: match h.endian {
                Endian::Little => "little",
                Endian::Big => "big",
            }
            .into(),
            version: Hex(h.version),
            header_size: (h.header_size != standard_size).then_some(h.header_size),
            reserved: h.reserved,
            padding: h.padding.iter().map(|b| format!("{b:02x}")).collect(),
            info_reserved: h.blocks.first().map_or(0, |b| b.reference.reserved),
        },
        waves: bank
            .waves
            .iter()
            .map(|w| Wave {
                archive: Hex(w.archive.0),
                index: w.index,
                name: None,
            })
            .collect(),
        instruments,
    };
    toml::to_string(&doc).unwrap_or_default()
}

/// A bank from TOML text.
pub fn from_toml(text: &str) -> Result<Bank, BankTomlError> {
    let doc: Doc = toml::from_str(text).map_err(|e| BankTomlError(e.to_string()))?;
    let f = &doc.file;
    let magic: [u8; 4] = f
        .magic
        .as_bytes()
        .try_into()
        .map_err(|_| BankTomlError(format!("magic `{}` is not 4 bytes", f.magic)))?;
    let endian = match f.endian.as_str() {
        "little" => Endian::Little,
        "big" => Endian::Big,
        e => {
            return Err(BankTomlError(format!(
                "endian `{e}` is not `little` or `big`"
            )));
        }
    };
    let padding = (0..f.padding.len())
        .step_by(2)
        .map(|i| {
            f.padding
                .get(i..i + 2)
                .and_then(|b| u8::from_str_radix(b, 16).ok())
                .ok_or_else(|| BankTomlError("`padding` is not hex bytes".into()))
        })
        .collect::<Result<Vec<u8>, _>>()?;
    let mut block = SizedReference::new(type_id::BANK_INFO_BLOCK, 0, 0);
    block.reference.reserved = f.info_reserved;
    let standard_size = FileHeader::FIXED_SIZE + SizedReference::SIZE + padding.len();
    let header = FileHeader {
        magic,
        endian,
        header_size: f.header_size.unwrap_or(standard_size as u16),
        version: f.version.0,
        file_size: 0,
        reserved: f.reserved,
        blocks: vec![block],
        padding,
    };

    let mut entries = vec![None; doc.programs];
    let mut items = Vec::with_capacity(doc.instruments.len());
    for (i, inst) in doc.instruments.iter().enumerate() {
        for &p in &inst.programs {
            match entries.get_mut(p) {
                Some(e @ None) => *e = Some(i),
                Some(_) => return Err(BankTomlError(format!("program {p} has two instruments"))),
                None => {
                    return Err(BankTomlError(format!(
                        "program {p} is past the {} programs",
                        doc.programs
                    )));
                }
            }
        }
        let layout = layout_from(&inst.key_ends, &inst.key_index, "key")?;
        let ranges: Vec<&[String]> = inst.regions.iter().map(|r| r.keys.as_slice()).collect();
        let key_entries = entries_from(&layout, &ranges, "key")?;
        let mut key_items = Vec::with_capacity(inst.regions.len());
        for kr in &inst.regions {
            let vlayout = layout_from(&kr.velocity_ends, &kr.velocity_index, "velocity")?;
            let ranges: Vec<&[String]> =
                kr.regions.iter().map(|r| r.velocities.as_slice()).collect();
            let vel_entries = entries_from(&vlayout, &ranges, "velocity")?;
            let vel_items = kr
                .regions
                .iter()
                .map(velocity_region)
                .collect::<Result<Vec<_>, _>>()?;
            key_items.push(bnk::KeyRegion {
                velocities: RegionTable {
                    layout: vlayout,
                    regions: Shared {
                        entries: vel_entries,
                        items: vel_items,
                    },
                },
            });
        }
        items.push(bnk::Instrument {
            keys: RegionTable {
                layout,
                regions: Shared {
                    entries: key_entries,
                    items: key_items,
                },
            },
        });
    }
    Ok(Bank {
        header,
        instruments: Shared { entries, items },
        waves: doc
            .waves
            .iter()
            .map(|w| bnk::WaveRef {
                archive: ItemId(w.archive.0),
                index: w.index,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sarkit_format::bnk::{Instrument, KeyRegion, WaveRef};

    fn region(
        wave: u32,
        settings: &[(u32, u32)],
        envelope: Option<Envelope>,
    ) -> bnk::VelocityRegion {
        let mut options = OptionParams::default();
        for &(bit, value) in settings {
            options.set(bit, value);
        }
        let mut r = bnk::VelocityRegion {
            wave,
            options,
            envelope,
        };
        if envelope.is_some() {
            // Read banks hold the stored envelope offset, so do the same here.
            let bytes = one_region_bank(r).to_bytes().unwrap();
            r = Bank::from_bytes(&bytes)
                .unwrap()
                .region(0, 0, 0)
                .unwrap()
                .clone();
        }
        r
    }

    fn table<T>(layout: Layout, entries: Vec<Option<usize>>, items: Vec<T>) -> RegionTable<T> {
        RegionTable {
            layout,
            regions: Shared { entries, items },
        }
    }

    fn bank(instruments: Shared<Instrument>) -> Bank {
        Bank {
            header: FileHeader {
                magic: *b"CBNK",
                endian: Endian::Little,
                header_size: 0x20,
                version: 0x0100_0100,
                file_size: 0,
                reserved: 0,
                blocks: vec![SizedReference::new(type_id::BANK_INFO_BLOCK, 0, 0)],
                padding: Vec::new(),
            },
            instruments,
            waves: vec![
                WaveRef {
                    archive: ItemId(0x0500_0001),
                    index: 0,
                },
                WaveRef {
                    archive: ItemId(0x0500_0002),
                    index: 7,
                },
            ],
        }
    }

    fn one_region_bank(r: bnk::VelocityRegion) -> Bank {
        let key = KeyRegion {
            velocities: table(Layout::Direct, vec![Some(0)], vec![r]),
        };
        bank(Shared {
            entries: vec![Some(0)],
            items: vec![Instrument {
                keys: table(Layout::Direct, vec![Some(0)], vec![key]),
            }],
        })
    }

    /// A bank with shared, empty and out-of-order entries and every kind of layout.
    fn sample() -> Bank {
        let plain = region(
            0,
            &[(0, 60), (1, 127), (2, 64), (3, 1.0f32.to_bits()), (4, 0)],
            Some(Envelope {
                attack: 127,
                decay: 100,
                sustain: 90,
                hold: 0,
                release: 120,
            }),
        );
        let odd = region(
            1,
            &[
                (0, 72),
                (2, 0x0003_2010),
                (4, 0x0201_0501),
                (5, 9),
                (12, 0xdead),
            ],
            None,
        );
        let soft = KeyRegion {
            velocities: table(
                Layout::Range(vec![63, 127]),
                vec![Some(1), Some(0)],
                vec![plain.clone(), odd],
            ),
        };
        let drums = Instrument {
            keys: table(
                Layout::Index {
                    first: 36,
                    last: 38,
                },
                vec![Some(0), None, Some(0)],
                vec![KeyRegion {
                    velocities: table(Layout::Direct, vec![Some(0)], vec![plain]),
                }],
            ),
        };
        let lead = Instrument {
            keys: table(
                Layout::Range(vec![59, 127]),
                vec![None, Some(0)],
                vec![soft],
            ),
        };
        bank(Shared {
            entries: vec![Some(1), None, Some(0), Some(1)],
            items: vec![drums, lead],
        })
    }

    #[test]
    fn round_trip_keeps_every_field() {
        let b = sample();
        let text = to_toml(&b);
        let back = from_toml(&text).unwrap();
        assert_eq!(back.instruments, b.instruments);
        assert_eq!(back.waves, b.waves);
        assert_eq!(back.to_bytes().unwrap(), b.to_bytes().unwrap());
        for part in [
            "programs = 4\n",
            "archive = \"0x05000002\"\nindex = 7\n",
            "programs = [0, 3]\nkey_ends = [59, 127]\n",
            "programs = [2]\nkey_index = [36, 38]\n",
            "keys = [\"36\", \"38\"]\n",
            "velocities = [\"64-127\"]\n",
            "surround_pan = 32\npan_high = 3\n",
            "note_off = \"ignore\"\nkey_group = 5\ninterpolation = \"linear\"\nnote_high = 2\n",
            "[instruments.key_region.velocity_region.extra]\n12 = 57005\n5 = 9\n",
        ] {
            assert!(text.contains(part), "missing {part:?} in\n{text}");
        }
    }

    #[test]
    fn hand_written_text() {
        let text = r#"
programs = 1

[file]
magic = "CBNK"
endian = "little"
version = 16777472

[[waves]]
archive = "0x05000001"
index = 0
name = "piano"

[[instruments]]
programs = [0]

[[instruments.key_region]]

[[instruments.key_region.velocity_region]]
wave = 0
original_key = 60
note_off = 1
envelope = { attack = 127, decay = 127, sustain = 127, hold = 0, release = 100 }
"#;
        let b = from_toml(text).unwrap();
        let r = b.region(0, 60, 100).unwrap();
        assert_eq!(r.original_key(), Some(60));
        assert_eq!(r.ignores_note_off(), Some(true));
        assert_eq!(r.envelope.unwrap().release, 100);
        assert_eq!(b.waves[0].archive, ItemId(0x0500_0001));
        assert!(Bank::from_bytes(&b.to_bytes().unwrap()).is_ok());
    }

    #[test]
    fn mistakes_are_reported() {
        let good = to_toml(&sample());
        let bad = |from: &str, to: &str| {
            assert!(good.contains(from), "{from}");
            from_toml(&good.replacen(from, to, 1))
                .unwrap_err()
                .to_string()
        };
        assert!(bad("programs = [2]", "programs = [0]").contains("program 0 has two"));
        assert!(bad("programs = [2]", "programs = [9]").contains("past the 4 programs"));
        assert!(bad("keys = [\"36\", \"38\"]", "keys = [\"39\"]").contains("not a free part"));
        assert!(bad("keys = [\"36\", \"38\"]", "keys = [\"x\"]").contains("not a range"));
        assert!(bad("key_index = [36, 38]", "key_index = [38, 36]").contains("reversed"));
        assert!(bad("endian = \"little\"", "endian = \"middle\"").contains("middle"));
        assert!(bad("note_off = \"ignore\"", "note_off = \"maybe\"").contains("maybe"));
        assert!(bad("12 = 57005", "4 = 1").contains("not a free bit"));
        assert!(bad("magic = \"CBNK\"", "magic = \"CBNK\"\ncolour = 1").contains("colour"));
        assert!(bad("pan = 16\n", "").contains("`surround_pan` needs `pan`"));
    }
}
