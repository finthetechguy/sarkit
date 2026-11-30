//! SoundFont 2 files to a bank and a wave archive.
//!
//! Each preset becomes program `bank × 128 + preset`. Its zones are flattened as players do:
//! instrument values, with the instrument's global zone as defaults, plus the values of the
//! preset zone. A program splits the keys at every zone edge and then the velocities, and each
//! part plays the first zone over it.
//!
//! Settings are converted with the same models the SoundFont writer uses, picking the nearest
//! bank value. Features a bank cannot hold are left out with a warning.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::LazyLock;

use sarkit_engine::envelope::EnvelopeParams;
use sarkit_format::bnk::{self, Bank, Envelope, Layout, RegionTable, Shared};
use sarkit_format::common::{Flavor, ItemId};
use sarkit_format::wav::{Codec, WaveSpec};
use sarkit_format::{Wave, WaveArchive};

use crate::bank_xml::{Settings, header, velocity_region};
use crate::plan::{DEFAULT_LFO_RANGE, DEFAULT_LFO_SPEED};
use crate::sf2::{attack_timecents, lfo_cents, range_seconds, timecents};

mod gen_op {
    pub(super) const START_OFFSET: u16 = 0;
    pub(super) const END_OFFSET: u16 = 1;
    pub(super) const LOOP_START_OFFSET: u16 = 2;
    pub(super) const LOOP_END_OFFSET: u16 = 3;
    pub(super) const START_COARSE: u16 = 4;
    pub(super) const MOD_LFO_TO_PITCH: u16 = 5;
    pub(super) const VIB_LFO_TO_PITCH: u16 = 6;
    pub(super) const MOD_ENV_TO_PITCH: u16 = 7;
    pub(super) const FILTER_FC: u16 = 8;
    pub(super) const FILTER_Q: u16 = 9;
    pub(super) const MOD_LFO_TO_FILTER: u16 = 10;
    pub(super) const MOD_ENV_TO_FILTER: u16 = 11;
    pub(super) const END_COARSE: u16 = 12;
    pub(super) const MOD_LFO_TO_VOLUME: u16 = 13;
    pub(super) const CHORUS: u16 = 15;
    pub(super) const REVERB: u16 = 16;
    pub(super) const PAN: u16 = 17;
    pub(super) const DELAY_MOD_LFO: u16 = 21;
    pub(super) const DELAY_VIB_LFO: u16 = 23;
    pub(super) const FREQ_VIB_LFO: u16 = 24;
    pub(super) const DELAY_MOD_ENV: u16 = 25;
    pub(super) const ATTACK_MOD_ENV: u16 = 26;
    pub(super) const HOLD_MOD_ENV: u16 = 27;
    pub(super) const DECAY_MOD_ENV: u16 = 28;
    pub(super) const RELEASE_MOD_ENV: u16 = 30;
    pub(super) const DELAY_VOL_ENV: u16 = 33;
    pub(super) const ATTACK: u16 = 34;
    pub(super) const HOLD: u16 = 35;
    pub(super) const DECAY: u16 = 36;
    pub(super) const SUSTAIN: u16 = 37;
    pub(super) const RELEASE: u16 = 38;
    pub(super) const KEY_TO_HOLD: u16 = 39;
    pub(super) const KEY_TO_DECAY: u16 = 40;
    pub(super) const INSTRUMENT: u16 = 41;
    pub(super) const KEY_RANGE: u16 = 43;
    pub(super) const VEL_RANGE: u16 = 44;
    pub(super) const LOOP_START_COARSE: u16 = 45;
    pub(super) const KEYNUM: u16 = 46;
    pub(super) const VELOCITY: u16 = 47;
    pub(super) const ATTENUATION: u16 = 48;
    pub(super) const LOOP_END_COARSE: u16 = 50;
    pub(super) const COARSE_TUNE: u16 = 51;
    pub(super) const FINE_TUNE: u16 = 52;
    pub(super) const SAMPLE_ID: u16 = 53;
    pub(super) const SAMPLE_MODES: u16 = 54;
    pub(super) const SCALE_TUNING: u16 = 56;
    pub(super) const EXCLUSIVE_CLASS: u16 = 57;
    pub(super) const ROOT_KEY: u16 = 58;
}
use gen_op as g;

/// Mod wheel, linear, unipolar, rising.
const SRC_CC1: u16 = 0x0081;

/// Generators that only an instrument zone sets; preset zones cannot change them.
const INSTRUMENT_ONLY: [u16; 13] = [
    g::START_OFFSET,
    g::END_OFFSET,
    g::LOOP_START_OFFSET,
    g::LOOP_END_OFFSET,
    g::START_COARSE,
    g::END_COARSE,
    g::LOOP_START_COARSE,
    g::LOOP_END_COARSE,
    g::KEYNUM,
    g::VELOCITY,
    g::SAMPLE_MODES,
    g::EXCLUSIVE_CLASS,
    g::ROOT_KEY,
];

/// Why a SoundFont could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sf2ImportError(pub(crate) String);

impl Sf2ImportError {
    /// The message, which is also what [`Display`](fmt::Display) prints.
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Sf2ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Sf2ImportError {}

fn err(message: impl Into<String>) -> Sf2ImportError {
    Sf2ImportError(message.into())
}

/// Settings of an import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ImportOptions {
    /// Item ID of the wave archive that the bank points at.
    pub archive: ItemId,
    /// Codec of the waves; PCM16 keeps the samples as they are.
    pub codec: Codec,
}

impl Default for ImportOptions {
    fn default() -> Self {
        ImportOptions {
            archive: ItemId(0x0500_0000),
            codec: Codec::Pcm16,
        }
    }
}

/// A SoundFont as a bank and its wave archive.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Imported {
    /// The SoundFont's name.
    pub name: String,
    /// The bank.
    pub bank: Bank,
    /// The waves the bank plays.
    pub waves: WaveArchive,
    /// Features that were left out or changed, each with the presets that use them.
    pub warnings: Vec<String>,
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// A 20-byte name, up to its first zero.
fn name(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).trim().to_string()
}

/// A RIFF chunk as (id, data).
type Chunk<'a> = ([u8; 4], &'a [u8]);

/// The chunks of a RIFF list body.
fn chunks(mut b: &[u8]) -> Result<Vec<Chunk<'_>>, Sf2ImportError> {
    let mut out = Vec::new();
    while b.len() >= 8 {
        let id = [b[0], b[1], b[2], b[3]];
        let len = u32_at(b, 4) as usize;
        let data = b.get(8..8 + len).ok_or_else(|| {
            err(format!(
                "chunk `{}` runs past the end of the file",
                String::from_utf8_lossy(&id)
            ))
        })?;
        out.push((id, data));
        b = b.get(8 + len + len % 2..).unwrap_or(&[]);
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mod {
    src: u16,
    dest: u16,
    amount: i16,
    amount_src: u16,
    transform: u16,
}

/// One zone: generators, and modulators.
#[derive(Debug, Clone, Default)]
struct Zone {
    gens: BTreeMap<u16, u16>,
    mods: Vec<Mod>,
}

impl Zone {
    /// Values of `self` over those of `global`.
    fn over(&self, global: &Zone) -> Zone {
        let mut gens = global.gens.clone();
        gens.extend(&self.gens);
        let mut mods = global.mods.clone();
        for m in &self.mods {
            let same = |o: &Mod| {
                (o.src, o.dest, o.amount_src, o.transform)
                    == (m.src, m.dest, m.amount_src, m.transform)
            };
            match mods.iter_mut().find(|o| same(o)) {
                Some(o) => *o = *m,
                None => mods.push(*m),
            }
        }
        Zone { gens, mods }
    }

    fn range(&self, op: u16) -> (u8, u8) {
        self.gens
            .get(&op)
            .map_or((0, 127), |&v| (v as u8, (v >> 8) as u8))
    }
}

/// The value a generator has when no zone sets it.
fn default_value(op: u16) -> i32 {
    match op {
        g::FILTER_FC => 13500,
        g::SCALE_TUNING => 100,
        g::KEYNUM | g::VELOCITY | g::ROOT_KEY => -1,
        g::DELAY_MOD_LFO
        | g::DELAY_VIB_LFO
        | g::DELAY_MOD_ENV
        | g::ATTACK_MOD_ENV
        | g::HOLD_MOD_ENV
        | g::DECAY_MOD_ENV
        | g::RELEASE_MOD_ENV
        | g::DELAY_VOL_ENV
        | g::ATTACK
        | g::HOLD
        | g::DECAY
        | g::RELEASE => -12000,
        _ => 0,
    }
}

/// The zones of each item: preset zones of presets, or instrument zones of instruments.
struct Items<'a> {
    headers: &'a [u8],
    size: usize,
    /// Where the first bag index is in a header.
    bag: usize,
    bags: &'a [u8],
    mods: &'a [u8],
    gens: &'a [u8],
    terminal: u16,
}

impl Items<'_> {
    fn count(&self) -> usize {
        (self.headers.len() / self.size).saturating_sub(1)
    }

    fn header(&self, i: usize) -> &[u8] {
        &self.headers[i * self.size..(i + 1) * self.size]
    }

    /// The global zone and the other zones of item `i`; zones without a target are left out.
    fn zones(&self, i: usize) -> (Zone, Vec<Zone>) {
        let bag_at = |h: &[u8]| usize::from(u16_at(h, self.bag));
        let (first, last) = (bag_at(self.header(i)), bag_at(self.header(i + 1)));
        let mut global = Zone::default();
        let mut zones = Vec::new();
        for b in first..last {
            let at = |bag: usize, k: usize| {
                self.bags
                    .get(bag * 4 + k..bag * 4 + k + 2)
                    .map_or(0, |x| usize::from(u16_at(x, 0)))
            };
            let mut zone = Zone::default();
            let mut has_target = false;
            for gi in at(b, 0)..at(b + 1, 0) {
                let Some(r) = self.gens.get(gi * 4..gi * 4 + 4) else {
                    break;
                };
                let (op, amount) = (u16_at(r, 0), u16_at(r, 2));
                zone.gens.insert(op, amount);
                if op == self.terminal {
                    has_target = true;
                    break;
                }
            }
            for mi in at(b, 2)..at(b + 1, 2) {
                let Some(r) = self.mods.get(mi * 10..mi * 10 + 10) else {
                    break;
                };
                zone.mods.push(Mod {
                    src: u16_at(r, 0),
                    dest: u16_at(r, 2),
                    amount: u16_at(r, 4) as i16,
                    amount_src: u16_at(r, 6),
                    transform: u16_at(r, 8),
                });
            }
            if has_target {
                zones.push(zone);
            } else if b == first {
                global = zone;
            }
        }
        (global, zones)
    }
}

/// Fitting the attack curves takes tens of milliseconds, so the tables are made once.
static TABLES: LazyLock<Tables> = LazyLock::new(Tables::new);

/// Values of every bank setting, from 0 to 127, as the SoundFont writer converts them.
struct Tables {
    attack: Vec<i32>,
    hold: Vec<i32>,
    decay: Vec<i32>,
    sustain: Vec<i32>,
    release: Vec<i32>,
    volume: Vec<i32>,
    pan: Vec<i32>,
}

impl Tables {
    fn new() -> Self {
        let params: Vec<EnvelopeParams> = (0..=127u8)
            .map(|v| EnvelopeParams::new(v, v, v, v, v))
            .collect();
        let each = |f: &dyn Fn(&EnvelopeParams) -> i32| params.iter().map(f).collect();
        Tables {
            attack: each(&|p| i32::from(attack_timecents(p.attack_mul))),
            hold: each(&|p| {
                if p.hold_ms > 0 {
                    i32::from(timecents(p.hold_ms as f64 / 1000.0))
                } else {
                    -12000
                }
            }),
            decay: each(&|p| i32::from(timecents(range_seconds(p.decay_per_frame)))),
            sustain: each(&|p| (-f64::from(p.sustain)).round().clamp(0.0, 1000.0) as i32),
            release: each(&|p| i32::from(timecents(range_seconds(p.release_per_frame)))),
            volume: (0..=127)
                .map(|v| match v {
                    127 => 0,
                    0 => 1440,
                    v => (-200.0 * (f64::from(v) / 127.0).log10())
                        .round()
                        .clamp(0.0, 1440.0) as i32,
                })
                .collect(),
            pan: (0..=127)
                .map(|p: i32| {
                    (f64::from(p - 64) * (500.0 / 64.0))
                        .round()
                        .clamp(-500.0, 500.0) as i32
                })
                .collect(),
        }
    }
}

/// The value from 0 to 127 whose converted value is closest to `target`; of equal ones, the middle one.
fn nearest(table: &[i32], target: i32) -> u8 {
    let best = table.iter().map(|t| (t - target).abs()).min().unwrap_or(0);
    let ties: Vec<usize> = (0..table.len())
        .filter(|&v| (table[v] - target).abs() == best)
        .collect();
    ties.get(ties.len() / 2).copied().unwrap_or(0) as u8
}

/// Warnings, each with the presets it applies to.
#[derive(Default)]
struct Warnings(BTreeMap<&'static str, BTreeSet<String>>);

impl Warnings {
    fn add(&mut self, message: &'static str, preset: &str) {
        self.0
            .entry(message)
            .or_default()
            .insert(preset.to_string());
    }

    fn list(self) -> Vec<String> {
        self.0
            .into_iter()
            .map(|(message, presets)| {
                let names: Vec<String> =
                    presets.iter().filter(|p| !p.is_empty()).cloned().collect();
                match names.len() {
                    0 => message.to_string(),
                    1..=3 => format!("{message} ({})", names.join(", ")),
                    n => format!("{message} ({} and {} more)", names[..3].join(", "), n - 3),
                }
            })
            .collect()
    }
}

/// Where a wave's samples come from in the SoundFont.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct WaveKey {
    start: usize,
    end: usize,
    rate: u32,
    loop_points: Option<(usize, usize)>,
}

/// A key and velocity part of a program and what it plays.
struct Part {
    keys: (u8, u8),
    vels: (u8, u8),
    wave: u32,
    settings: Settings,
}

/// Every edge of the given ranges, with 0 and 128.
fn cuts(ranges: impl Iterator<Item = (u8, u8)>) -> Vec<u16> {
    let mut set = BTreeSet::from([0u16, 128]);
    for (lo, hi) in ranges {
        set.insert(u16::from(lo));
        set.insert(u16::from(hi) + 1);
    }
    set.into_iter().filter(|&c| c <= 128).collect()
}

fn contains((lo, hi): (u8, u8), v: u8) -> bool {
    lo <= v && v <= hi
}

/// Parts of a range table as (last value, item), merging neighbours with the same item.
type Split<T> = Vec<(u8, T)>;

fn merge<T: PartialEq>(parts: Vec<(u8, T)>) -> Split<T> {
    let mut out: Split<T> = Vec::new();
    for (hi, item) in parts {
        match out.last_mut() {
            Some(last) if last.1 == item => last.0 = hi,
            _ => out.push((hi, item)),
        }
    }
    out
}

/// A table over a split, with equal items stored once.
fn table<T: PartialEq + Clone>(split: &Split<Option<T>>) -> RegionTable<T> {
    let mut items: Vec<T> = Vec::new();
    let entries = split
        .iter()
        .map(|(_, item)| {
            let item = item.as_ref()?;
            Some(items.iter().position(|i| i == item).unwrap_or_else(|| {
                items.push(item.clone());
                items.len() - 1
            }))
        })
        .collect();
    let layout = if split.len() == 1 {
        Layout::Direct
    } else {
        Layout::Range(split.iter().map(|p| p.0).collect())
    };
    RegionTable {
        layout,
        regions: Shared { entries, items },
    }
}

/// An instrument from parts in zone order; where parts overlap the first one plays.
fn instrument(parts: &[Part], layered: &mut bool) -> bnk::Instrument {
    let key_cuts = cuts(parts.iter().map(|p| p.keys));
    let mut keys = Vec::new();
    for w in key_cuts.windows(2) {
        let key = w[0] as u8;
        let over: Vec<&Part> = parts.iter().filter(|p| contains(p.keys, key)).collect();
        let vel_cuts = cuts(over.iter().map(|p| p.vels));
        let mut vels = Vec::new();
        for v in vel_cuts.windows(2) {
            let mut hits = over.iter().filter(|p| contains(p.vels, v[0] as u8));
            let first = hits.next().map(|p| velocity_region(p.wave, &p.settings));
            *layered |= hits.next().is_some();
            vels.push(((v[1] - 1) as u8, first));
        }
        let vels = merge(vels);
        let region = vels.iter().any(|v| v.1.is_some()).then(|| bnk::KeyRegion {
            velocities: table(&vels),
        });
        keys.push(((w[1] - 1) as u8, region));
    }
    bnk::Instrument {
        keys: table(&merge(keys)),
    }
}

/// Reads a SoundFont into a bank and a wave archive.
pub fn import(bytes: &[u8], options: &ImportOptions) -> Result<Imported, Sf2ImportError> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"sfbk" {
        return Err(err("not a SoundFont 2 file"));
    }
    // The RIFF size counts the `sfbk` form type, so a size under 4 is broken.
    let end = (8 + u32_at(bytes, 4) as usize).min(bytes.len());
    if end < 12 {
        return Err(err("the RIFF size is smaller than its header"));
    }
    let mut warnings = Warnings::default();
    let (mut title, mut smpl, mut pdta) = (String::new(), &[][..], BTreeMap::new());
    for (id, data) in chunks(&bytes[12..end])? {
        if &id != b"LIST" || data.len() < 4 {
            continue;
        }
        for (sub, body) in chunks(&data[4..])? {
            match (&data[..4], &sub) {
                (b"INFO", b"INAM") => title = name(body),
                (b"sdta", b"smpl") => smpl = body,
                (b"sdta", b"sm24") => warnings.add("24-bit samples are cut to 16 bits", ""),
                (b"pdta", _) => {
                    pdta.insert(sub, body);
                }
                _ => {}
            }
        }
    }
    let part = |id: &[u8; 4]| {
        pdta.get(id).copied().ok_or_else(|| {
            err(format!(
                "no `{}` chunk in the preset data",
                String::from_utf8_lossy(id)
            ))
        })
    };
    let presets = Items {
        headers: part(b"phdr")?,
        size: 38,
        bag: 24,
        bags: part(b"pbag")?,
        mods: part(b"pmod")?,
        gens: part(b"pgen")?,
        terminal: g::INSTRUMENT,
    };
    let instruments = Items {
        headers: part(b"inst")?,
        size: 22,
        bag: 20,
        bags: part(b"ibag")?,
        mods: part(b"imod")?,
        gens: part(b"igen")?,
        terminal: g::SAMPLE_ID,
    };
    let shdr = part(b"shdr")?;
    let sample_count = (shdr.len() / 46).saturating_sub(1);
    let samples: Vec<i16> = smpl
        .chunks_exact(2)
        .map(|s| i16::from_le_bytes([s[0], s[1]]))
        .collect();

    let tables = &*TABLES;
    let default_lfo = i32::from(lfo_cents(DEFAULT_LFO_SPEED));
    let mut waves: Vec<WaveKey> = Vec::new();
    let mut wave_index: HashMap<WaveKey, u32> = HashMap::new();
    let mut programs: BTreeMap<usize, bnk::Instrument> = BTreeMap::new();
    for p in 0..presets.count() {
        let h = presets.header(p);
        let preset_name = name(&h[..20]);
        let (preset, bank) = (usize::from(u16_at(h, 20)), usize::from(u16_at(h, 22)));
        if bank > 128 || preset > 127 {
            warnings.add("presets past bank 128 are left out", &preset_name);
            continue;
        }
        let program = bank * 128 + preset;
        if programs.contains_key(&program) {
            warnings.add(
                "presets with the same number as an earlier one are left out",
                &preset_name,
            );
            continue;
        }
        let (preset_global, preset_zones) = presets.zones(p);
        let mut parts = Vec::new();
        for pz in &preset_zones {
            let pz = pz.over(&preset_global);
            let inst = usize::from(pz.gens[&g::INSTRUMENT]);
            if inst >= instruments.count() {
                warnings.add(
                    "zones that point at missing instruments are left out",
                    &preset_name,
                );
                continue;
            }
            let (inst_global, inst_zones) = instruments.zones(inst);
            for iz in &inst_zones {
                let iz = iz.over(&inst_global);
                let (pk, ik) = (pz.range(g::KEY_RANGE), iz.range(g::KEY_RANGE));
                let (pv, iv) = (pz.range(g::VEL_RANGE), iz.range(g::VEL_RANGE));
                let keys = (pk.0.max(ik.0), pk.1.min(ik.1).min(127));
                let vels = (pv.0.max(iv.0), pv.1.min(iv.1).min(127));
                if keys.0 > keys.1 || vels.0 > vels.1 {
                    continue;
                }
                let value = |op: u16| {
                    let own = iz
                        .gens
                        .get(&op)
                        .map_or(default_value(op), |&v| i32::from(v as i16));
                    let add = match INSTRUMENT_ONLY.contains(&op) {
                        true => 0,
                        false => pz.gens.get(&op).map_or(0, |&v| i32::from(v as i16)),
                    };
                    own + add
                };
                let sample = usize::from(iz.gens[&g::SAMPLE_ID]);
                if sample >= sample_count {
                    warnings.add(
                        "zones that point at missing samples are left out",
                        &preset_name,
                    );
                    continue;
                }
                let sh = &shdr[sample * 46..sample * 46 + 46];
                let kind = u16_at(sh, 44);
                if kind & 0x8000 != 0 {
                    warnings.add("samples in ROM are left out", &preset_name);
                    continue;
                }
                if kind & 0x0e != 0 {
                    warnings.add(
                        "stereo samples are imported as separate mono waves",
                        &preset_name,
                    );
                }
                let offset = |base: usize, fine: u16, coarse: u16| {
                    base as i64 + i64::from(value(fine)) + i64::from(value(coarse)) * 32768
                };
                let start = offset(u32_at(sh, 20) as usize, g::START_OFFSET, g::START_COARSE);
                let end = offset(u32_at(sh, 24) as usize, g::END_OFFSET, g::END_COARSE);
                let loop_start = offset(
                    u32_at(sh, 28) as usize,
                    g::LOOP_START_OFFSET,
                    g::LOOP_START_COARSE,
                );
                let loop_end = offset(
                    u32_at(sh, 32) as usize,
                    g::LOOP_END_OFFSET,
                    g::LOOP_END_COARSE,
                );
                if start < 0 || start >= end || end > samples.len() as i64 {
                    warnings.add(
                        "zones whose sample is out of bounds are left out",
                        &preset_name,
                    );
                    continue;
                }
                let modes = value(g::SAMPLE_MODES) & 3;
                let mut loop_points = None;
                if modes & 1 == 1 {
                    if start <= loop_start && loop_start < loop_end && loop_end <= end {
                        loop_points = Some((loop_start as usize, loop_end as usize));
                    } else {
                        warnings.add("loops out of bounds play once", &preset_name);
                    }
                }
                if modes == 3 {
                    warnings.add(
                        "loops that play to the end after note-off keep looping",
                        &preset_name,
                    );
                }
                let key = WaveKey {
                    start: start as usize,
                    end: end as usize,
                    rate: u32_at(sh, 36),
                    loop_points,
                };
                let wave = *wave_index.entry(key).or_insert_with(|| {
                    waves.push(key);
                    (waves.len() - 1) as u32
                });

                let feature = |ops: &[u16]| ops.iter().any(|&op| value(op) != default_value(op));
                let mut left_out = |cond: bool, message: &'static str| {
                    if cond {
                        warnings.add(message, &preset_name);
                    }
                };
                left_out(
                    value(g::FILTER_FC) < 13500
                        || feature(&[g::FILTER_Q, g::MOD_LFO_TO_FILTER, g::MOD_ENV_TO_FILTER]),
                    "filters are left out",
                );
                left_out(
                    feature(&[
                        g::MOD_LFO_TO_PITCH,
                        g::VIB_LFO_TO_PITCH,
                        g::MOD_LFO_TO_VOLUME,
                    ]),
                    "LFOs in zones are left out; sequences set the LFO",
                );
                left_out(
                    feature(&[g::MOD_ENV_TO_PITCH]),
                    "the modulation envelope is left out",
                );
                left_out(
                    feature(&[g::CHORUS, g::REVERB]),
                    "chorus and reverb sends are left out",
                );
                left_out(feature(&[g::DELAY_VOL_ENV]), "envelope delays are left out");
                left_out(
                    feature(&[g::KEY_TO_HOLD, g::KEY_TO_DECAY]),
                    "envelope times that follow the key are left out",
                );
                left_out(
                    feature(&[g::KEYNUM, g::VELOCITY]),
                    "fixed keys and velocities are left out",
                );
                left_out(feature(&[g::SCALE_TUNING]), "scale tuning is left out");
                // The writer stores the default mod wheel LFO as a modulator, which a bank does not need.
                let default_wheel = |m: &Mod| {
                    m.src == SRC_CC1
                        && m.dest == g::VIB_LFO_TO_PITCH
                        && i32::from(m.amount) == 100 * DEFAULT_LFO_RANGE
                        && value(g::FREQ_VIB_LFO) == default_lfo
                };
                let mods = iz.mods.iter().chain(&pz.mods);
                left_out(
                    mods.filter(|m| m.amount != 0).any(|m| !default_wheel(m)),
                    "modulators are left out",
                );

                let root = match value(g::ROOT_KEY) {
                    r @ 0..=127 => r as u8,
                    _ if sh[40] <= 127 => sh[40],
                    _ => 60,
                };
                let cents =
                    value(g::COARSE_TUNE) * 100 + value(g::FINE_TUNE) + i32::from(sh[41] as i8);
                let release = value(g::RELEASE);
                parts.push(Part {
                    keys,
                    vels,
                    wave,
                    settings: Settings {
                        original_key: root,
                        volume: u32::from(nearest(&tables.volume, value(g::ATTENUATION).max(0))),
                        pan: nearest(&tables.pan, value(g::PAN)),
                        pitch: 2f64.powf(f64::from(cents) / 1200.0) as f32,
                        // The writer gives a note that plays on after note-off the longest release.
                        ignore_note_off: release >= 8000,
                        key_group: value(g::EXCLUSIVE_CLASS).clamp(0, 255) as u8,
                        envelope: Envelope {
                            attack: nearest(&tables.attack, value(g::ATTACK)),
                            decay: nearest(&tables.decay, value(g::DECAY)),
                            sustain: nearest(&tables.sustain, value(g::SUSTAIN)),
                            hold: nearest(&tables.hold, value(g::HOLD)),
                            release: nearest(&tables.release, release),
                        },
                    },
                });
            }
        }
        if parts.is_empty() {
            warnings.add("presets with nothing to play are left out", &preset_name);
            continue;
        }
        let mut layered = false;
        programs.insert(program, instrument(&parts, &mut layered));
        if layered {
            warnings.add(
                "where zones overlap, only the first one plays",
                &preset_name,
            );
        }
    }

    let count = programs.keys().next_back().map_or(0, |p| p + 1);
    let mut entries = vec![None; count];
    let mut items: Vec<bnk::Instrument> = Vec::new();
    for (program, inst) in programs {
        let i = items.iter().position(|i| *i == inst).unwrap_or_else(|| {
            items.push(inst);
            items.len() - 1
        });
        entries[program] = Some(i);
    }
    let mut built = Vec::with_capacity(waves.len());
    for w in &waves {
        let end = w.loop_points.map_or(w.end, |l| l.1);
        let data = &samples[w.start..end];
        let mut spec = WaveSpec::new(vec![data], options.codec, w.rate);
        spec.loop_points = w
            .loop_points
            .map(|(s, e)| ((s - w.start) as u32, (e - w.start) as u32));
        let wave = Wave::build(&spec)
            .and_then(|w| w.to_bytes())
            .map_err(|e| err(format!("wave {}: {e}", built.len())))?;
        built.push(wave);
    }
    Ok(Imported {
        name: title,
        bank: Bank {
            header: header(),
            instruments: Shared { entries, items },
            waves: (0..waves.len() as u32)
                .map(|index| bnk::WaveRef {
                    archive: options.archive,
                    index,
                })
                .collect(),
        },
        waves: WaveArchive::build(Flavor::Ctr, built),
        warnings: warnings.list(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sarkit_engine::bank::DecodedWave;

    #[derive(Default, Clone)]
    struct Z {
        gens: Vec<(u16, u16)>,
        mods: Vec<(u16, u16, i16)>,
    }

    fn z(gens: &[(u16, i32)]) -> Z {
        Z {
            gens: gens.iter().map(|&(op, v)| (op, v as i16 as u16)).collect(),
            mods: Vec::new(),
        }
    }

    fn range(lo: u8, hi: u8) -> i32 {
        i32::from(lo) | i32::from(hi) << 8
    }

    struct Sample {
        data: Vec<i16>,
        looped: Option<(u32, u32)>,
        root: u8,
        correction: i8,
        kind: u16,
    }

    #[derive(Default)]
    struct Font {
        presets: Vec<(&'static str, u16, u16, Vec<Z>)>,
        instruments: Vec<(&'static str, Vec<Z>)>,
        samples: Vec<Sample>,
        leave_out: Option<&'static [u8; 4]>,
    }

    fn chunk(id: &[u8], data: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        if data.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    fn name20(s: &str) -> Vec<u8> {
        let mut b = s.as_bytes().to_vec();
        b.resize(20, 0);
        b
    }

    /// Bags, generators and modulators of items, each list ending with its terminal record.
    fn zones(items: &[Vec<Z>]) -> (Vec<u16>, Vec<u8>, Vec<u8>, Vec<u8>) {
        let (mut firsts, mut bags, mut gens, mut mods) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (mut ng, mut nm, mut nb) = (0u16, 0u16, 0u16);
        for zones in items {
            firsts.push(nb);
            for zone in zones {
                bags.extend(ng.to_le_bytes());
                bags.extend(nm.to_le_bytes());
                nb += 1;
                for &(op, v) in &zone.gens {
                    gens.extend(op.to_le_bytes());
                    gens.extend(v.to_le_bytes());
                    ng += 1;
                }
                for &(src, dest, amount) in &zone.mods {
                    for v in [src, dest, amount as u16, 0, 0] {
                        mods.extend(v.to_le_bytes());
                    }
                    nm += 1;
                }
            }
        }
        firsts.push(nb);
        bags.extend(ng.to_le_bytes());
        bags.extend(nm.to_le_bytes());
        gens.extend([0; 4]);
        mods.extend([0; 10]);
        (firsts, bags, gens, mods)
    }

    impl Font {
        fn bytes(&self) -> Vec<u8> {
            let (mut smpl, mut shdr) = (Vec::new(), Vec::new());
            for s in &self.samples {
                let start = (smpl.len() / 2) as u32;
                smpl.extend(s.data.iter().flat_map(|v| v.to_le_bytes()));
                let end = start + s.data.len() as u32;
                smpl.extend([0; 92]);
                let (ls, le) = s
                    .looped
                    .map_or((start, end), |(a, b)| (start + a, start + b));
                shdr.extend(name20("sample"));
                for v in [start, end, ls, le, 22050] {
                    shdr.extend(v.to_le_bytes());
                }
                shdr.extend([s.root, s.correction as u8, 0, 0]);
                shdr.extend(s.kind.to_le_bytes());
            }
            shdr.extend(name20("EOS"));
            shdr.extend([0; 26]);

            let preset_zones: Vec<Vec<Z>> = self.presets.iter().map(|p| p.3.clone()).collect();
            let (firsts, pbag, pgen, pmod) = zones(&preset_zones);
            let mut phdr = Vec::new();
            for (i, first) in firsts.iter().enumerate() {
                let (name, preset, bank) = self
                    .presets
                    .get(i)
                    .map_or(("EOP", 0, 0), |p| (p.0, p.1, p.2));
                phdr.extend(name20(name));
                for v in [preset, bank, *first] {
                    phdr.extend(v.to_le_bytes());
                }
                phdr.extend([0; 12]);
            }
            let inst_zones: Vec<Vec<Z>> = self.instruments.iter().map(|i| i.1.clone()).collect();
            let (firsts, ibag, igen, imod) = zones(&inst_zones);
            let mut inst = Vec::new();
            for (i, first) in firsts.iter().enumerate() {
                inst.extend(name20(self.instruments.get(i).map_or("EOI", |x| x.0)));
                inst.extend(first.to_le_bytes());
            }

            let mut pdta = b"pdta".to_vec();
            for (id, data) in [
                (b"phdr", &phdr),
                (b"pbag", &pbag),
                (b"pmod", &pmod),
                (b"pgen", &pgen),
                (b"inst", &inst),
                (b"ibag", &ibag),
                (b"imod", &imod),
                (b"igen", &igen),
                (b"shdr", &shdr),
            ] {
                if self.leave_out != Some(id) {
                    pdta.extend(chunk(id, data));
                }
            }
            let mut info = b"INFO".to_vec();
            info.extend(chunk(b"INAM", b"Test font\0"));
            let mut sdta = b"sdta".to_vec();
            sdta.extend(chunk(b"smpl", &smpl));
            let mut body = b"sfbk".to_vec();
            for list in [info, sdta, pdta] {
                body.extend(chunk(b"LIST", &list));
            }
            chunk(b"RIFF", &body)
        }
    }

    fn sample(n: usize, looped: Option<(u32, u32)>, root: u8, correction: i8, kind: u16) -> Sample {
        Sample {
            data: (0..n).map(|i| i as i16 * 5 - 100).collect(),
            looped,
            root,
            correction,
            kind,
        }
    }

    fn font() -> Font {
        let mut kit_mod = z(&[(g::KEY_RANGE, range(36, 38)), (g::SAMPLE_ID, 1)]);
        kit_mod.mods.push((0x0087, g::ATTENUATION, 100));
        Font {
            presets: vec![
                (
                    "Lead",
                    0,
                    0,
                    vec![
                        z(&[(g::ATTENUATION, 0)]),
                        z(&[
                            (g::KEY_RANGE, range(0, 100)),
                            (g::COARSE_TUNE, 12),
                            (g::INSTRUMENT, 0),
                        ]),
                    ],
                ),
                ("Kit", 2, 128, vec![z(&[(g::INSTRUMENT, 1)])]),
                ("Empty", 5, 0, vec![z(&[(g::INSTRUMENT, 2)])]),
            ],
            instruments: vec![
                (
                    "lead",
                    vec![
                        z(&[(g::ATTENUATION, 60), (g::RELEASE, 8000)]),
                        z(&[
                            (g::KEY_RANGE, range(0, 59)),
                            (g::PAN, -500),
                            (g::SAMPLE_MODES, 1),
                            (g::SAMPLE_ID, 0),
                        ]),
                        z(&[
                            (g::KEY_RANGE, range(60, 127)),
                            (g::VEL_RANGE, range(0, 63)),
                            (g::FINE_TUNE, 50),
                            (g::EXCLUSIVE_CLASS, 3),
                            (g::ROOT_KEY, 72),
                            (g::RELEASE, 0),
                            (g::SAMPLE_ID, 1),
                        ]),
                    ],
                ),
                (
                    "kit",
                    vec![
                        z(&[
                            (g::KEY_RANGE, range(36, 38)),
                            (g::FILTER_FC, 5000),
                            (g::SAMPLE_ID, 1),
                        ]),
                        kit_mod,
                        z(&[
                            (g::KEY_RANGE, range(40, 40)),
                            (g::START_OFFSET, 10),
                            (g::SAMPLE_ID, 1),
                        ]),
                        z(&[(g::KEY_RANGE, range(41, 41)), (g::SAMPLE_ID, 2)]),
                    ],
                ),
                ("rom", vec![z(&[(g::SAMPLE_ID, 2)])]),
            ],
            samples: vec![
                sample(100, Some((20, 100)), 64, 10, 1),
                sample(50, None, 255, 0, 1),
                sample(10, None, 60, 0, 0x8001),
            ],
            leave_out: None,
        }
    }

    fn cents(pitch: Option<f32>) -> f64 {
        1200.0 * f64::from(pitch.unwrap()).log2()
    }

    #[test]
    fn zones_flatten_into_regions() {
        let out = import(&font().bytes(), &ImportOptions::default()).unwrap();
        assert_eq!(out.name, "Test font");
        let b = &out.bank;
        assert_eq!(b.instruments.len(), 128 * 128 + 3);
        assert!(b.region(5, 60, 60).is_none());

        let low = b.region(0, 40, 100).unwrap();
        assert_eq!(
            (low.wave, low.original_key(), low.pan()),
            (0, Some(64), Some(0))
        );
        // The preset's octave is added to the sample's 10 cents.
        assert!((cents(low.pitch()) - 1210.0).abs() < 0.01);
        assert_eq!(low.volume(), Some(64));
        assert_eq!(low.ignores_note_off(), Some(true));

        let high = b.region(0, 80, 10).unwrap();
        assert_eq!(
            (high.wave, high.original_key(), high.key_group()),
            (1, Some(72), Some(3))
        );
        assert!((cents(high.pitch()) - 1250.0).abs() < 0.01);
        assert_eq!(high.ignores_note_off(), Some(false));
        assert!(
            b.region(0, 80, 100).is_none(),
            "velocities 64 to 127 have no zone"
        );
        assert!(
            b.region(0, 101, 10).is_none(),
            "the preset zone ends at key 100"
        );

        let kit = 128 * 128 + 2;
        assert_eq!(b.region(kit, 37, 0).unwrap().original_key(), Some(60));
        assert!(b.region(kit, 39, 0).is_none());
        assert!(b.region(kit, 41, 0).is_none(), "the ROM sample is left out");

        let wave = |i: u32| DecodedWave::decode(out.waves.wave_data(i as usize).unwrap()).unwrap();
        let looped = wave(0);
        assert_eq!(
            (looped.looped, looped.loop_start, looped.loop_end),
            (true, 20, 100)
        );
        assert_eq!(looped.samples, font().samples[0].data);
        assert_eq!(looped.sample_rate, 22050);
        let cut = wave(b.region(kit, 40, 0).unwrap().wave);
        assert!(!cut.looped);
        assert_eq!(cut.samples, font().samples[1].data[10..]);
        assert_eq!(out.waves.waves.len(), 3);

        assert_eq!(
            out.warnings,
            [
                "filters are left out (Kit)",
                "modulators are left out (Kit)",
                "presets with nothing to play are left out (Empty)",
                "samples in ROM are left out (Empty, Kit)",
                "where zones overlap, only the first one plays (Kit)",
            ]
        );
        assert!(Bank::from_bytes(&b.to_bytes().unwrap()).is_ok());
    }

    #[test]
    fn tables_invert_the_writer() {
        let t = Tables::new();
        for v in [0u8, 1, 40, 64, 100, 127] {
            assert_eq!(nearest(&t.pan, t.pan[usize::from(v)]), v);
        }
        for v in [3u8, 40, 64, 100, 127] {
            assert_eq!(nearest(&t.release, t.release[usize::from(v)]), v);
        }
        // The three slowest releases all reach the longest time a SoundFont holds.
        assert_eq!(nearest(&t.release, 8000), 1);
        assert_eq!(nearest(&t.volume, 0), 127);
        assert_eq!(nearest(&t.sustain, 0), 127);
        assert_eq!(nearest(&t.attack, -12000), 127);
    }

    #[test]
    fn broken_files_are_errors() {
        assert_eq!(
            import(b"RIFF\0\0\0\0WAVE", &ImportOptions::default())
                .unwrap_err()
                .0,
            "not a SoundFont 2 file"
        );
        assert_eq!(
            import(b"RIFF\x01\0\0\0sfbk", &ImportOptions::default())
                .unwrap_err()
                .0,
            "the RIFF size is smaller than its header"
        );
        let font = Font {
            leave_out: Some(b"shdr"),
            ..font()
        };
        let e = import(&font.bytes(), &ImportOptions::default()).unwrap_err();
        assert_eq!(e.0, "no `shdr` chunk in the preset data");
    }
}
