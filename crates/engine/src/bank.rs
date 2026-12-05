//! Banks resolved for playback: programs map keys to regions, and each region points at a decoded wave.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use sarkit_codec::{ByteOrder, DspDecoder, DspHistory, ImaDecoder, ImaState, pcm};
use sarkit_format::bnk::{self, Layout};
use sarkit_format::common::item_type;
use sarkit_format::sar::info::SequenceSoundInfo;
use sarkit_format::seq::event::{Command, decode};
use sarkit_format::wav::{AdpcmInfo, Codec};
use sarkit_format::{Bank, Endian, ItemId, SoundArchive, Wave, WaveArchive};

use crate::source::{FileSource, LoadError, load_file, reborrow};

/// Wave index values at or above this mean "no wave".
const NO_WAVE: u32 = 0xF000;

/// Which of a sequence's banks to load.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BankSelection {
    /// Only the first bank.
    Primary,
    /// Every bank the sequence lists.
    All,
    /// Every bank the sequence lists if its code has a `bank_select` command, or else only the first.
    #[default]
    Used,
}

impl BankSelection {
    /// The selection for the sequence code `data` that starts at `start`: `Used` becomes `All` or `Primary`.
    pub fn for_sequence(self, data: &[u8], start: usize, endian: Endian) -> Self {
        match self {
            BankSelection::Used if selects_bank(data, start, endian) => BankSelection::All,
            BankSelection::Used => BankSelection::Primary,
            other => other,
        }
    }
}

/// True if the code that can run from `start` has a `bank_select` command.
pub fn selects_bank(data: &[u8], start: usize, endian: Endian) -> bool {
    let mut seen = BTreeSet::new();
    let mut pending = alloc::vec![start];
    while let Some(mut pc) = pending.pop() {
        while seen.insert(pc) {
            let Ok((ev, next)) = decode(data, pc, endian) else {
                break;
            };
            match ev.command {
                Command::Control { op: 0xb6, .. } => return true,
                Command::OpenTrack { offset, .. } | Command::Call(offset) => {
                    pending.push(offset as usize)
                }
                Command::Jump(offset) => {
                    pending.push(offset as usize);
                    if !ev.conditional {
                        break;
                    }
                }
                Command::Ret | Command::Fin if !ev.conditional => break,
                _ => {}
            }
            pc = next;
        }
    }
    false
}

/// The banks of a sequence sound to load, in lookup order. `Used` loads only the first bank here, since the
/// sequence code is not known; see [`BankSelection::for_sequence`].
pub fn sequence_banks(info: &SequenceSoundInfo, selection: BankSelection) -> Vec<ItemId> {
    let mut banks = info
        .banks
        .iter()
        .copied()
        .filter(|id| id.kind() == item_type::BANK);
    match selection {
        BankSelection::Primary | BankSelection::Used => banks.next().into_iter().collect(),
        BankSelection::All => banks.collect(),
    }
}

/// A decoded mono wave (channel 0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedWave {
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// True if the wave loops.
    pub looped: bool,
    /// First sample of the loop.
    pub loop_start: u32,
    /// End of the loop, which is also the sample count.
    pub loop_end: u32,
    /// Samples of channel 0.
    pub samples: Vec<i16>,
}

impl DecodedWave {
    /// Decodes channel 0 of a wave file, or returns `None` if it has no usable channel.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        Self::decode_channel(bytes, 0)
    }

    /// Decodes channel `channel` of a wave file, or `None` if it has no such channel or cannot be decoded.
    pub fn decode_channel(bytes: &[u8], channel: usize) -> Option<Self> {
        let wave = Wave::from_bytes(bytes).ok()?;
        let count = wave.loop_end as usize;
        let data = wave.samples(channel)?;
        let order = match wave.header.endian {
            Endian::Little => ByteOrder::Little,
            Endian::Big => ByteOrder::Big,
        };
        let samples = match (wave.codec()?, wave.channels.get(channel)?.adpcm) {
            (Codec::Pcm8, _) => pcm::decode_pcm8(data, count),
            (Codec::Pcm16, _) => pcm::decode_pcm16(data, order, count),
            (Codec::DspAdpcm, AdpcmInfo::Dsp(info)) => {
                let history = DspHistory {
                    history1: info.context.history1,
                    history2: info.context.history2,
                };
                DspDecoder::new(info.coefficients, history).decode(data, count)
            }
            (Codec::ImaAdpcm, AdpcmInfo::Ima(info)) => {
                let state = ImaState {
                    predictor: info.context.data,
                    step_index: info.context.index,
                };
                ImaDecoder::new(state).decode(data, count)
            }
            _ => return None,
        }
        .ok()?;
        Some(Self {
            sample_rate: wave.sample_rate,
            looped: wave.looped(),
            loop_start: wave.loop_start,
            loop_end: wave.loop_end,
            samples,
        })
    }

    /// Sample `i` as a float in `[-1, 1)`.
    pub fn sample(&self, i: usize) -> f32 {
        f32::from(self.samples[i]) / 32768.0
    }
}

/// Attack, decay, sustain, hold and release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

impl Default for Envelope {
    fn default() -> Self {
        Self {
            attack: 127,
            decay: 127,
            sustain: 127,
            hold: 127,
            release: 127,
        }
    }
}

/// One velocity layer of one key range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Region {
    /// Index into [`ResolvedBank::waves`], or `None` if the region is silent.
    pub wave: Option<usize>,
    /// Lowest key.
    pub key_lo: u8,
    /// Highest key.
    pub key_hi: u8,
    /// Lowest velocity.
    pub vel_lo: u8,
    /// Highest velocity.
    pub vel_hi: u8,
    /// Key at which the wave plays at its own rate.
    pub base_note: u8,
    /// Volume.
    pub volume: u8,
    /// Pan, where 64 is the centre.
    pub pan: u8,
    /// Surround pan.
    pub surround_pan: u8,
    /// Envelope.
    pub envelope: Envelope,
    /// Frequency ratio.
    pub pitch: f32,
    /// True if the note plays to the end of the wave and ignores note-off.
    pub ignore_note_off: bool,
    /// Exclusive key group, 0 for none.
    pub key_group: u8,
    /// Interpolation type: 0 is polyphase, 1 is linear.
    pub interpolation: u8,
}

impl Region {
    /// A region over `key_lo..=key_hi` with no wave and default settings.
    pub fn silent(key_lo: u8, key_hi: u8) -> Self {
        Self {
            wave: None,
            key_lo,
            key_hi,
            vel_lo: 0,
            vel_hi: 127,
            base_note: 60,
            volume: 127,
            pan: 64,
            surround_pan: 0,
            envelope: Envelope::default(),
            pitch: 1.0,
            ignore_note_off: false,
            key_group: 0,
            interpolation: 0,
        }
    }
}

/// A program: its regions, in key order and then velocity order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Program {
    /// Regions.
    pub regions: Vec<Region>,
}

impl Program {
    /// True if some region covers only part of the velocity range.
    pub fn has_layers(&self) -> bool {
        self.regions
            .iter()
            .any(|r| (r.vel_lo, r.vel_hi) != (0, 127))
    }
}

/// Programs and decoded waves from one or more banks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResolvedBank {
    /// Decoded waves: each bank's wave table in turn, starting at its entry in `bank_bases`.
    pub waves: Vec<Option<DecodedWave>>,
    /// Name of each wave: the wave archive name and the wave index.
    pub wave_names: Vec<Option<String>>,
    /// Index in `waves` of each bank's first wave.
    pub bank_bases: Vec<usize>,
    /// Programs by number, from the first bank that defines each one.
    pub programs: Vec<Option<Program>>,
    /// Programs of each bank after the first, for `bank_select`: entry 0 is the second bank.
    pub other_banks: Vec<Vec<Option<Program>>>,
}

/// A failure to resolve banks.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BankError {
    /// The bank ID is not in the archive.
    NoSuchBank(ItemId),
    /// The bank file could not be read.
    Format(ItemId, sarkit_format::Error),
    /// The bank is in a separate file that could not be read.
    External(ItemId, LoadError),
}

impl fmt::Display for BankError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BankError::NoSuchBank(id) => write!(f, "bank {} not found", id.index()),
            BankError::Format(id, e) => write!(f, "bank {}: {e}", id.index()),
            BankError::External(id, e) => write!(f, "bank {}: {e}", id.index()),
        }
    }
}

impl core::error::Error for BankError {}

impl ResolvedBank {
    /// Loads `banks` from `archive` and decodes every wave they use; bank IDs not in the archive are skipped.
    pub fn resolve(archive: &SoundArchive, banks: &[ItemId]) -> Result<Self, BankError> {
        Self::resolve_with(archive, banks, None)
    }

    /// Like [`ResolvedBank::resolve`], reading files stored outside the archive from `files`.
    pub fn resolve_with(
        archive: &SoundArchive,
        banks: &[ItemId],
        mut files: Option<&mut dyn FileSource>,
    ) -> Result<Self, BankError> {
        let mut parsed = Vec::new();
        for &id in banks {
            let Some(info) = archive.bank(id) else {
                continue;
            };
            let data = match load_file(archive, reborrow(&mut files), info.file_id) {
                Ok(data) => data,
                Err(LoadError::Format(e)) => return Err(BankError::Format(id, e)),
                Err(e) => return Err(BankError::External(id, e)),
            };
            parsed.push(Bank::from_bytes(&data).map_err(|e| BankError::Format(id, e))?);
        }
        Ok(Self::from_banks_with(archive, &parsed, files))
    }

    /// Builds from parsed banks, in lookup order.
    pub fn from_banks(archive: &SoundArchive, banks: &[Bank]) -> Self {
        Self::from_banks_with(archive, banks, None)
    }

    /// Like [`ResolvedBank::from_banks`], reading wave archives stored outside the archive from `files`.
    pub fn from_banks_with(
        archive: &SoundArchive,
        banks: &[Bank],
        mut files: Option<&mut dyn FileSource>,
    ) -> Self {
        let mut out = ResolvedBank::default();
        let mut archives: BTreeMap<u32, Option<WaveArchive>> = BTreeMap::new();
        let warc_count = archive.info().wave_archives.len() as u32;

        for bank in banks {
            out.bank_bases.push(out.waves.len());
            for wave in &bank.waves {
                let warc = wave.archive.index();
                if wave.index >= NO_WAVE || warc >= warc_count {
                    out.waves.push(None);
                    out.wave_names.push(None);
                    continue;
                }
                let name = archive
                    .name(ItemId::new(item_type::WAVE_ARCHIVE, warc))
                    .filter(|n| !n.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| format!("WARC_{warc}"));
                out.wave_names
                    .push(Some(format!("{name}_{:03}", wave.index)));
                let war = archives.entry(warc).or_insert_with(|| {
                    let file =
                        archive.wave_archive_file(ItemId::new(item_type::WAVE_ARCHIVE, warc))?;
                    let data = load_file(archive, reborrow(&mut files), file).ok()?;
                    WaveArchive::from_bytes(&data).ok()
                });
                let decoded = war
                    .as_ref()
                    .and_then(|w| w.waves.get(wave.index as usize))
                    .and_then(|w| w.as_deref())
                    .and_then(DecodedWave::decode);
                out.waves.push(decoded);
            }
        }

        let count = banks.iter().map(|b| b.instruments.len()).max().unwrap_or(0);
        out.programs = (0..count)
            .map(|p| {
                banks.iter().enumerate().find_map(|(bi, bank)| {
                    let inst = bank.instruments.get(p)?;
                    Some(out.program(bank, out.bank_bases[bi], inst))
                })
            })
            .collect();
        out.other_banks = banks
            .iter()
            .enumerate()
            .skip(1)
            .map(|(bi, bank)| {
                let base = out.bank_bases[bi];
                (0..bank.instruments.len())
                    .map(|p| {
                        let inst = bank.instruments.get(p)?;
                        Some(out.program(bank, base, inst))
                    })
                    .collect()
            })
            .collect();
        out
    }

    fn program(&self, bank: &Bank, base: usize, inst: &bnk::Instrument) -> Program {
        let mut regions = Vec::new();
        let keys = &inst.keys;
        for entry in 0..keys.regions.len() {
            let (lo, hi) = key_bounds(&keys.layout, entry);
            let Some(key) = keys.regions.get(entry) else {
                regions.push(Region::silent(lo, hi));
                continue;
            };
            let vels = &key.velocities;
            for v in 0..vels.regions.len() {
                let (vel_lo, vel_hi) = vels.layout.bounds(v).unwrap_or((0, 127));
                let mut r = Region {
                    vel_lo,
                    vel_hi,
                    ..Region::silent(lo, hi)
                };
                if let Some(vr) = vels.regions.get(v) {
                    self.fill(&mut r, bank, base, vr);
                }
                regions.push(r);
            }
        }
        Program { regions }
    }

    fn fill(&self, r: &mut Region, bank: &Bank, base: usize, vr: &bnk::VelocityRegion) {
        r.base_note = vr.original_key().unwrap_or(r.base_note);
        r.volume = vr.volume().unwrap_or(r.volume);
        r.pan = vr.pan().unwrap_or(r.pan);
        r.surround_pan = vr.surround_pan().unwrap_or(r.surround_pan);
        r.pitch = vr.pitch().unwrap_or(r.pitch);
        r.ignore_note_off = vr.ignores_note_off().unwrap_or(r.ignore_note_off);
        r.key_group = vr.key_group().unwrap_or(r.key_group);
        r.interpolation = vr.interpolation().unwrap_or(r.interpolation);
        if let Some(e) = vr.envelope {
            r.envelope = Envelope {
                attack: e.attack,
                decay: e.decay,
                sustain: e.sustain,
                hold: e.hold,
                release: e.release,
            };
        }
        let id = base + vr.wave as usize;
        if (vr.wave as usize) < bank.waves.len() && self.waves.get(id).is_some_and(Option::is_some)
        {
            r.wave = Some(id);
        }
    }

    /// The region that plays `key` on `program` at any velocity: the first one whose key range holds it and whose wave decoded.
    pub fn find(&self, program: usize, key: u8) -> Option<(&Region, &DecodedWave)> {
        self.find_where(program, |r| (r.key_lo..=r.key_hi).contains(&key))
    }

    /// The region that plays `key` at `velocity` on `program`: the first one whose key and velocity ranges hold them and whose wave decoded.
    pub fn find_layer(
        &self,
        program: usize,
        key: u8,
        velocity: u8,
    ) -> Option<(&Region, &DecodedWave)> {
        self.find_where(program, |r| {
            (r.key_lo..=r.key_hi).contains(&key) && (r.vel_lo..=r.vel_hi).contains(&velocity)
        })
    }

    /// Like [`ResolvedBank::find_layer`], reading `program` from the sound's bank number `bank` (`bank_select`).
    ///
    /// Bank 0, and any bank that is not loaded, uses the programs of every loaded bank, first one first.
    pub fn find_layer_in(
        &self,
        bank: usize,
        program: usize,
        key: u8,
        velocity: u8,
    ) -> Option<(&Region, &DecodedWave)> {
        let programs = match bank.checked_sub(1).and_then(|b| self.other_banks.get(b)) {
            Some(programs) => programs,
            None => &self.programs,
        };
        Self::find_in(programs, &self.waves, program, |r| {
            (r.key_lo..=r.key_hi).contains(&key) && (r.vel_lo..=r.vel_hi).contains(&velocity)
        })
    }

    fn find_where(
        &self,
        program: usize,
        matches: impl Fn(&Region) -> bool,
    ) -> Option<(&Region, &DecodedWave)> {
        Self::find_in(&self.programs, &self.waves, program, matches)
    }

    fn find_in<'a>(
        programs: &'a [Option<Program>],
        waves: &'a [Option<DecodedWave>],
        program: usize,
        matches: impl Fn(&Region) -> bool,
    ) -> Option<(&'a Region, &'a DecodedWave)> {
        let program = programs.get(program)?.as_ref()?;
        program.regions.iter().find_map(|r| {
            if !matches(r) {
                return None;
            }
            Some((r, waves[r.wave?].as_ref()?))
        })
    }

    /// A decoded wave.
    pub fn wave(&self, index: usize) -> Option<&DecodedWave> {
        self.waves.get(index)?.as_ref()
    }
}

/// Key range of an instrument's key region; an index table counts keys from 0, whatever its first key.
fn key_bounds(layout: &Layout, entry: usize) -> (u8, u8) {
    match layout {
        Layout::Index { .. } => (entry as u8, entry as u8),
        _ => layout.bounds(entry).unwrap_or((0, 127)),
    }
}

/// A text listing of programs, regions and waves, for checking how a bank resolved.
impl fmt::Display for ResolvedBank {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, w) in self.waves.iter().enumerate() {
            let name = self.wave_names[i].as_deref().unwrap_or("-");
            match w {
                Some(w) => writeln!(
                    f,
                    "wave {i} {name}: {} Hz, {} samples, loop {} [{}..{}]",
                    w.sample_rate,
                    w.samples.len(),
                    u8::from(w.looped),
                    w.loop_start,
                    w.loop_end
                )?,
                None => writeln!(f, "wave {i} {name}: none")?,
            }
        }
        for (p, prog) in self.programs.iter().enumerate() {
            let Some(prog) = prog else { continue };
            writeln!(f, "program {p}: {} regions", prog.regions.len())?;
            for r in &prog.regions {
                let wave = r.wave.map_or_else(|| String::from("-"), |w| format!("{w}"));
                let e = r.envelope;
                writeln!(
                    f,
                    "  key {}..{} vel {}..{} wave {wave} base {} vol {} pan {} adshr {} {} {} {} {} \
                     pitch {:08x} off {} group {} interp {}",
                    r.key_lo,
                    r.key_hi,
                    r.vel_lo,
                    r.vel_hi,
                    r.base_note,
                    r.volume,
                    r.pan,
                    e.attack,
                    e.decay,
                    e.sustain,
                    e.hold,
                    e.release,
                    r.pitch.to_bits(),
                    u8::from(r.ignore_note_off),
                    r.key_group,
                    r.interpolation
                )?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bank_select_is_found_in_code_that_runs() {
        let big = Endian::Big;
        assert!(selects_bank(&[0xb6, 1, 0xff], 0, big));
        assert!(!selects_bank(&[0x80, 0x10, 0xff], 0, big));
        // Only code that can run counts.
        let after_fin = [0xff, 0xb6, 1, 0xff];
        assert!(!selects_bank(&after_fin, 0, big));
        assert!(selects_bank(&after_fin, 1, big));
        // Code reached by a track, a call or a jump counts.
        for op in [0x88, 0x8a, 0x89] {
            let mut code = alloc::vec![op];
            if op == 0x88 {
                code.push(1);
            }
            let at = code.len() as u8 + 4;
            code.extend([0, 0, at, 0xff, 0xb6, 2, 0xfd]);
            assert!(selects_bank(&code, 0, big), "{op:#x}");
        }
        // Loops and bad code end the walk.
        assert!(!selects_bank(&[0x89, 0, 0, 0], 0, big));
        assert!(!selects_bank(&[0x88], 0, big));
    }

    #[test]
    fn used_loads_every_bank_only_for_bank_select() {
        let code = [0xb6, 1, 0xff];
        let e = Endian::Little;
        assert_eq!(
            BankSelection::Used.for_sequence(&code, 0, e),
            BankSelection::All
        );
        assert_eq!(
            BankSelection::Used.for_sequence(&code, 2, e),
            BankSelection::Primary
        );
        assert_eq!(
            BankSelection::Primary.for_sequence(&code, 0, e),
            BankSelection::Primary
        );
        assert_eq!(BankSelection::default(), BankSelection::Used);
    }
}
