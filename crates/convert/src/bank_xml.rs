//! SoundMaker's XML bank files (`.cbnk` sources) to bank files, and their AIFF files to a wave
//! archive.
//!
//! Each enabled `Instrument` becomes the instrument of its `ProgramNo`. Its key regions split
//! the keys, and their velocity regions split the velocities. One region over the whole range
//! gives a table with one part; otherwise the parts end at each region's `KeyMax` or
//! `VelocityMax`, with empty parts for gaps.
//!
//! A velocity region keeps `OriginalKey`, `Volume`, `Pan`, `KeyGroup` and
//! `InstrumentNoteOffMode`. Its pitch is `PitchSemitones` and `PitchCents` of the instrument
//! and region added together. With `InstrumentEnvelopeMode` set to `Instrument`, the envelope of
//! the instrument is used, otherwise the envelope of the region.
//!
//! Waves are collected in a [`WaveTable`], which several banks can share as they share a wave
//! archive.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use quick_xml::events::Event;
use quick_xml::reader::Reader;
use sarkit_format::bnk::{self, Bank, Envelope, Layout, RegionTable, Shared, velocity_bit};
use sarkit_format::common::{FileHeader, Flavor, ItemId, OptionParams, SizedReference, type_id};
use sarkit_format::wav::{Codec, WaveSpec};
use sarkit_format::{Wave, WaveArchive};

use crate::audio;

/// Version of the bank files SoundMaker writes.
pub const VERSION: u32 = 0x0100_0100;

/// Why an XML bank could not be read or its waves built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankXmlError(pub String);

impl fmt::Display for BankXmlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BankXmlError {}

fn err(message: impl Into<String>) -> BankXmlError {
    BankXmlError(message.into())
}

/// A sound file and the codec it is stored with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaveSource {
    /// The AIFF or WAV file.
    pub path: PathBuf,
    /// The codec.
    pub codec: Codec,
}

/// The waves of one wave archive, which one or more banks point into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaveTable {
    /// Item ID of the wave archive in the sound archive.
    pub archive: ItemId,
    /// The waves, in archive order.
    pub sources: Vec<WaveSource>,
}

impl WaveTable {
    /// An empty table for the wave archive with this item ID.
    pub fn new(archive: ItemId) -> Self {
        WaveTable {
            archive,
            sources: Vec::new(),
        }
    }

    /// The index of a wave, adding it if it is new.
    fn index(&mut self, source: WaveSource) -> u32 {
        let i = match self.sources.iter().position(|s| *s == source) {
            Some(i) => i,
            None => {
                self.sources.push(source);
                self.sources.len() - 1
            }
        };
        i as u32
    }

    /// Encodes every wave as SoundMaker does and stores them in a wave archive.
    pub fn build(&self) -> Result<WaveArchive, BankXmlError> {
        let mut waves = Vec::with_capacity(self.sources.len());
        for source in &self.sources {
            let name = source.path.display();
            let bytes = std::fs::read(&source.path).map_err(|e| err(format!("{name}: {e}")))?;
            let a = audio::read(&bytes).map_err(|e| err(format!("{name}: {e}")))?;
            let channels: Vec<&[i16]> = a.channels.iter().map(Vec::as_slice).collect();
            let mut spec = WaveSpec::sound_maker(channels, source.codec, a.sample_rate);
            spec.loop_points = a.loop_points;
            let wave = Wave::build(&spec)
                .and_then(|w| w.to_bytes())
                .map_err(|e| err(format!("{name}: {e}")))?;
            waves.push(wave);
        }
        Ok(WaveArchive::build(Flavor::Ctr, waves))
    }
}

/// An XML element with its text and children.
#[derive(Debug, Default)]
struct Node {
    name: String,
    text: String,
    children: Vec<Node>,
}

impl Node {
    fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// The text of a parameter of this item.
    fn param(&self, name: &str) -> Option<&str> {
        Some(self.child("Parameters")?.child(name)?.text.trim())
    }

    fn number<T: std::str::FromStr>(&self, name: &str, default: T) -> Result<T, BankXmlError> {
        match self.param(name) {
            None => Ok(default),
            Some(t) => t
                .parse()
                .map_err(|_| err(format!("`{name}` is `{t}`, which is not a number in range"))),
        }
    }

    fn enabled(&self) -> bool {
        self.param("IsEnabled") != Some("False")
    }

    /// Items of this node with the given element name.
    fn items<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.child("Items")
            .into_iter()
            .flat_map(move |i| i.all(name))
            .filter(|n| n.enabled())
    }

    fn envelope(&self) -> Result<Option<Envelope>, BankXmlError> {
        let Some(p) = self
            .child("Parameters")
            .and_then(|p| p.child("Envelope"))
            .and_then(|e| e.child("Parameters"))
        else {
            return Ok(None);
        };
        let get = |name: &str| -> Result<u8, BankXmlError> {
            let t = p.child(name).map_or("", |n| n.text.trim());
            t.parse()
                .map_err(|_| err(format!("envelope `{name}` is `{t}`, which is not 0 to 255")))
        };
        Ok(Some(Envelope {
            attack: get("Attack")?,
            decay: get("Decay")?,
            sustain: get("Sustain")?,
            hold: get("Hold")?,
            release: get("Release")?,
        }))
    }
}

fn parse(text: &str) -> Result<Node, BankXmlError> {
    let mut reader = Reader::from_str(text);
    let mut stack = vec![Node::default()];
    loop {
        let event = reader
            .read_event()
            .map_err(|e| err(format!("XML at byte {}: {e}", reader.buffer_position())))?;
        match event {
            Event::Start(e) => stack.push(Node {
                name: String::from_utf8_lossy(e.local_name().as_ref()).into_owned(),
                ..Node::default()
            }),
            Event::Empty(e) => {
                let node = Node {
                    name: String::from_utf8_lossy(e.local_name().as_ref()).into_owned(),
                    ..Node::default()
                };
                if let Some(top) = stack.last_mut() {
                    top.children.push(node);
                }
            }
            Event::Text(t) => {
                let s = t.decode().map_err(|e| err(format!("XML text: {e}")))?;
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&s);
                }
            }
            Event::GeneralRef(r) => {
                let name = r.decode().map_err(|e| err(format!("XML text: {e}")))?;
                let c = match name.as_ref() {
                    "lt" => "<",
                    "gt" => ">",
                    "amp" => "&",
                    "apos" => "'",
                    "quot" => "\"",
                    other => return Err(err(format!("unknown XML entity `&{other};`"))),
                };
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(c);
                }
            }
            Event::End(_) => {
                let node = stack
                    .pop()
                    .ok_or_else(|| err("XML closes more than it opens"))?;
                match stack.last_mut() {
                    Some(top) => top.children.push(node),
                    None => return Err(err("XML closes more than it opens")),
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    match stack.pop() {
        Some(root) if stack.is_empty() => Ok(root),
        _ => Err(err("XML ends inside an element")),
    }
}

/// A table over 0 to 127 from regions with their inclusive ranges, in any order.
fn region_table<T>(
    mut regions: Vec<((u8, u8), T)>,
    what: &str,
) -> Result<RegionTable<T>, BankXmlError> {
    regions.sort_by_key(|r| r.0);
    for pair in regions.windows(2) {
        if pair[1].0.0 <= pair[0].0.1 {
            return Err(err(format!(
                "{what} regions {}-{} and {}-{} overlap",
                pair[0].0.0, pair[0].0.1, pair[1].0.0, pair[1].0.1
            )));
        }
    }
    if let [((0, 127), _)] = regions.as_slice() {
        let item = regions.into_iter().map(|r| r.1).collect();
        return Ok(RegionTable {
            layout: Layout::Direct,
            regions: Shared {
                entries: vec![Some(0)],
                items: item,
            },
        });
    }
    let (mut ends, mut entries, mut items) = (Vec::new(), Vec::new(), Vec::new());
    let mut next = 0u16;
    for ((lo, hi), item) in regions {
        if lo > 127 || hi > 127 || lo > hi {
            return Err(err(format!(
                "{what} region {lo}-{hi} is not within 0 to 127"
            )));
        }
        if u16::from(lo) > next {
            ends.push(lo - 1);
            entries.push(None);
        }
        ends.push(hi);
        entries.push(Some(items.len()));
        items.push(item);
        next = u16::from(hi) + 1;
    }
    if next <= 127 {
        ends.push(127);
        entries.push(None);
    }
    Ok(RegionTable {
        layout: Layout::Range(ends),
        regions: Shared { entries, items },
    })
}

fn range(node: &Node, min: &str, max: &str) -> Result<(u8, u8), BankXmlError> {
    Ok((node.number(min, 0)?, node.number(max, 127)?))
}

fn codec(name: Option<&str>) -> Result<Codec, BankXmlError> {
    match name.unwrap_or("Adpcm") {
        "Adpcm" => Ok(Codec::DspAdpcm),
        "Pcm16" => Ok(Codec::Pcm16),
        "Pcm8" => Ok(Codec::Pcm8),
        other => Err(err(format!("unknown `WaveEncoding` `{other}`"))),
    }
}

/// The header of a bank file as SoundMaker writes it.
pub(crate) fn header() -> FileHeader {
    FileHeader {
        magic: *b"CBNK",
        endian: Flavor::Ctr.endian(),
        header_size: (FileHeader::FIXED_SIZE + SizedReference::SIZE) as u16,
        version: VERSION,
        file_size: 0,
        reserved: 0,
        blocks: vec![SizedReference::new(type_id::BANK_INFO_BLOCK, 0, 0)],
        padding: Vec::new(),
    }
}

/// The settings SoundMaker stores in every velocity region.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Settings {
    pub(crate) original_key: u8,
    pub(crate) volume: u32,
    pub(crate) pan: u8,
    pub(crate) pitch: f32,
    pub(crate) ignore_note_off: bool,
    pub(crate) key_group: u8,
    pub(crate) envelope: Envelope,
}

/// A velocity region with every setting stored, in the order SoundMaker writes them.
pub(crate) fn velocity_region(wave: u32, s: &Settings) -> bnk::VelocityRegion {
    let mut options = OptionParams::default();
    options.set(velocity_bit::ORIGINAL_KEY, s.original_key.into());
    options.set(velocity_bit::VOLUME, s.volume);
    options.set(velocity_bit::PAN, s.pan.into());
    options.set(velocity_bit::PITCH, s.pitch.to_bits());
    options.set(
        velocity_bit::NOTE,
        u32::from(s.ignore_note_off) | u32::from(s.key_group) << 8,
    );
    options.set(velocity_bit::ENVELOPE, 0);
    options.set(velocity_bit::ENVELOPE, 4 + options.size() as u32);
    bnk::VelocityRegion {
        wave,
        options,
        envelope: Some(s.envelope),
    }
}

/// Reads an XML bank, adding its waves to `waves`; file paths count from `dir`.
pub fn read_bank(text: &str, dir: &Path, waves: &mut WaveTable) -> Result<Bank, BankXmlError> {
    let root = parse(text)?;
    let bank = root
        .child("Bank")
        .and_then(|b| b.child("Body"))
        .and_then(|b| b.child("Bank"))
        .ok_or_else(|| err("no `Bank` element in the `Body`"))?;
    let mut programs: BTreeMap<usize, bnk::Instrument> = BTreeMap::new();
    // Archive indices of the waves this bank uses, in order of first use.
    let mut used: Vec<u32> = Vec::new();
    for inst in bank.items("Instrument") {
        let program: usize = inst.number("ProgramNo", 0)?;
        let inst_semis: f64 = inst.number("PitchSemitones", 0.0)?;
        let inst_cents: f64 = inst.number("PitchCents", 0.0)?;
        let inst_volume: u32 = inst.number("Volume", 127)?;
        let shared_envelope = match inst.param("InstrumentEnvelopeMode") {
            Some("Instrument") => Some(inst.envelope()?),
            _ => None,
        };
        let mut keys = Vec::new();
        for key in inst.items("KeyRegion") {
            let mut velocities = Vec::new();
            for vel in key.items("VelocityRegion") {
                let path = vel
                    .param("FilePath")
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| {
                        err(format!("program {program} has a region with no `FilePath`"))
                    })?;
                let source = WaveSource {
                    path: dir.join(path.replace('\\', "/")),
                    codec: codec(vel.param("WaveEncoding"))?,
                };
                let semis = inst_semis + vel.number("PitchSemitones", 0.0)?;
                let cents = inst_cents + vel.number("PitchCents", 0.0)?;
                let pitch = (2f64.powf((semis + cents / 100.0) / 12.0)) as f32;
                let volume: u32 = vel.number("Volume", 127)?;
                let note_off = match vel.param("InstrumentNoteOffMode") {
                    None | Some("Release") => 0,
                    Some("Ignore") => 1u8,
                    Some(other) => {
                        return Err(err(format!("unknown `InstrumentNoteOffMode` `{other}`")));
                    }
                };
                let key_group: u8 = vel.number("KeyGroup", 0u8)?;
                let envelope = match &shared_envelope {
                    Some(e) => *e,
                    None => vel.envelope()?,
                }
                .unwrap_or(Envelope {
                    attack: 127,
                    decay: 127,
                    sustain: 127,
                    hold: 0,
                    release: 127,
                });
                let settings = Settings {
                    original_key: vel.number("OriginalKey", 60u8)?,
                    volume: volume * inst_volume / 127,
                    pan: vel.number("Pan", 64u8)?,
                    pitch,
                    ignore_note_off: note_off == 1,
                    key_group,
                    envelope,
                };
                velocities.push((
                    range(vel, "VelocityMin", "VelocityMax")?,
                    velocity_region(
                        {
                            let index = waves.index(source);
                            let local =
                                used.iter().position(|&u| u == index).unwrap_or_else(|| {
                                    used.push(index);
                                    used.len() - 1
                                });
                            local as u32
                        },
                        &settings,
                    ),
                ));
            }
            keys.push((
                range(key, "KeyMin", "KeyMax")?,
                bnk::KeyRegion {
                    velocities: region_table(velocities, "velocity")?,
                },
            ));
        }
        let instrument = bnk::Instrument {
            keys: region_table(keys, "key")?,
        };
        if programs.insert(program, instrument).is_some() {
            return Err(err(format!("program {program} is used twice")));
        }
    }
    let count = programs.keys().next_back().map_or(0, |p| p + 1);
    let mut entries = vec![None; count];
    let mut items = Vec::with_capacity(programs.len());
    for (program, instrument) in programs {
        entries[program] = Some(items.len());
        items.push(instrument);
    }
    Ok(Bank {
        header: header(),
        instruments: Shared { entries, items },
        waves: used
            .into_iter()
            .map(|index| bnk::WaveRef {
                archive: waves.archive,
                index,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An XML bank around the given instruments.
    fn xml(instruments: &str) -> String {
        format!(
            r#"<?xml version="1.0"?>
<Bank xmlns="NintendoWare.SoundFoundation.FileFormats.NintendoWare">
  <Body><Bank><Items>{instruments}</Items></Bank></Body>
</Bank>"#
        )
    }

    fn envelope(release: u8) -> String {
        format!(
            "<Envelope><Parameters><Attack>127</Attack><Decay>100</Decay><Sustain>90</Sustain><Hold>0</Hold><Release>{release}</Release></Parameters></Envelope>"
        )
    }

    fn velocity(file: &str, range: (u8, u8), extra: &str) -> String {
        format!(
            "<VelocityRegion><Parameters><FilePath>{file}</FilePath><OriginalKey>60</OriginalKey>{}<VelocityMin>{}</VelocityMin><VelocityMax>{}</VelocityMax>{extra}</Parameters></VelocityRegion>",
            envelope(50),
            range.0,
            range.1
        )
    }

    fn key(range: (u8, u8), velocities: &str) -> String {
        format!(
            "<KeyRegion><Parameters><KeyMin>{}</KeyMin><KeyMax>{}</KeyMax></Parameters><Items>{velocities}</Items></KeyRegion>",
            range.0, range.1
        )
    }

    fn instrument(program: usize, params: &str, keys: &str) -> String {
        format!(
            "<Instrument><Parameters><ProgramNo>{program}</ProgramNo>{params}</Parameters><Items>{keys}</Items></Instrument>"
        )
    }

    fn read(text: &str) -> Result<(Bank, WaveTable), BankXmlError> {
        let mut table = WaveTable::new(ItemId(0x0500_0003));
        let bank = read_bank(text, Path::new("/project/bnk"), &mut table)?;
        Ok((bank, table))
    }

    #[test]
    fn regions_settings_and_waves() {
        let lead = instrument(
            2,
            &format!(
                "<PitchSemitones>12</PitchSemitones><InstrumentEnvelopeMode>Instrument</InstrumentEnvelopeMode>{}",
                envelope(120)
            ),
            &(key(
                (0, 59),
                &velocity("../aif/a.aiff", (0, 127), "<Pan>20</Pan>"),
            ) + &key(
                (64, 127),
                &(velocity("../aif/b.aiff", (0, 63), "<KeyGroup>3</KeyGroup>")
                    + &velocity(
                        "../aif/a.aiff",
                        (64, 127),
                        "<InstrumentNoteOffMode>Ignore</InstrumentNoteOffMode><PitchCents>-50</PitchCents>",
                    )),
            )),
        );
        let pad = instrument(
            0,
            "",
            &key(
                (0, 127),
                &velocity(
                    "../aif/c.aiff",
                    (0, 127),
                    "<WaveEncoding>Pcm16</WaveEncoding><Volume>100</Volume>",
                ),
            ),
        );
        let off = instrument(1, "", "")
            .replace("<Parameters>", "<Parameters><IsEnabled>False</IsEnabled>");
        let (bank, table) = read(&xml(&(lead + &pad + &off))).unwrap();

        assert_eq!(bank.instruments.entries, [Some(0), None, Some(1)]);
        let lead = &bank.instruments.items[1];
        // Keys 60 to 63 are a gap between the two key regions.
        assert_eq!(lead.keys.layout, Layout::Range(vec![59, 63, 127]));
        assert_eq!(lead.keys.regions.entries, [Some(0), None, Some(1)]);
        assert!(bank.region(2, 61, 100).is_none());

        let low = bank.region(2, 40, 100).unwrap();
        assert_eq!(low.pan(), Some(20));
        assert_eq!(low.pitch(), Some(2.0));
        // The instrument's envelope is used, not the region's.
        assert_eq!(low.envelope.unwrap().release, 120);
        let soft = bank.region(2, 70, 10).unwrap();
        assert_eq!(
            (soft.key_group(), soft.ignores_note_off()),
            (Some(3), Some(false))
        );
        let loud = bank.region(2, 70, 100).unwrap();
        assert_eq!(loud.ignores_note_off(), Some(true));
        assert!((loud.pitch().unwrap() - 2f32.powf(11.5 / 12.0)).abs() < 1e-6);
        // Both regions playing `a.aiff` share one wave.
        assert_eq!((low.wave, soft.wave, loud.wave), (0, 1, 0));

        let pad = bank.region(0, 60, 60).unwrap();
        assert_eq!(bank.instruments.items[0].keys.layout, Layout::Direct);
        assert_eq!(pad.volume(), Some(100));
        assert_eq!(pad.envelope.unwrap().release, 50);

        assert_eq!(bank.waves.len(), 3);
        assert!(bank.waves.iter().all(|w| w.archive == ItemId(0x0500_0003)));
        assert_eq!(
            table.sources[2].path,
            Path::new("/project/bnk/../aif/c.aiff")
        );
        assert_eq!(table.sources[2].codec, Codec::Pcm16);
        assert!(Bank::from_bytes(&bank.to_bytes().unwrap()).is_ok());
    }

    #[test]
    fn banks_share_a_wave_table() {
        let one = xml(&instrument(
            0,
            "",
            &key((0, 127), &velocity("x.aiff", (0, 127), "")),
        ));
        let two = xml(&instrument(
            0,
            "",
            &key((0, 127), &velocity("y.aiff", (0, 127), "")),
        ));
        let mut table = WaveTable::new(ItemId(0x0500_0000));
        let dir = Path::new("d");
        read_bank(&one, dir, &mut table).unwrap();
        let second = read_bank(&two, dir, &mut table).unwrap();
        // The second bank lists only its own wave, which is the archive's second.
        assert_eq!(second.waves.len(), 1);
        assert_eq!(second.waves[0].index, 1);
        assert_eq!(second.region(0, 60, 60).unwrap().wave, 0);
        assert_eq!(table.sources.len(), 2);
    }

    #[test]
    fn mistakes_are_reported() {
        let message = |text: &str| read(text).unwrap_err().to_string();
        let plain = |extra: &str| {
            xml(&instrument(
                0,
                "",
                &key((0, 127), &velocity("a.aiff", (0, 127), extra)),
            ))
        };
        assert!(message("<Bank>").contains("XML"));
        assert!(message("<Other/>").contains("no `Bank`"));
        assert!(message(&plain("<WaveEncoding>Mp3</WaveEncoding>")).contains("Mp3"));
        assert!(
            message(&plain(
                "<InstrumentNoteOffMode>Hold</InstrumentNoteOffMode>"
            ))
            .contains("Hold")
        );
        assert!(message(&plain("<Pan>300</Pan>")).contains("`Pan` is `300`"));
        assert!(message(&plain("").replace("a.aiff", "")).contains("no `FilePath`"));
        let overlap = xml(&instrument(
            0,
            "",
            &(key((0, 60), &velocity("a.aiff", (0, 127), ""))
                + &key((60, 127), &velocity("a.aiff", (0, 127), ""))),
        ));
        assert!(message(&overlap).contains("overlap"));
        let twice = xml(&(instrument(4, "", "") + &instrument(4, "", "")));
        assert!(message(&twice).contains("program 4 is used twice"));
    }
}
