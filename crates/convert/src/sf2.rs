//! SoundFont 2 writer for a resolved bank, with the variant presets and drum aliases of an export plan.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use sarkit_engine::bank::{Region, ResolvedBank};
use sarkit_engine::envelope::{EnvelopeParams, FLOOR};

use crate::plan::{DEFAULT_LFO_RANGE, DEFAULT_LFO_SPEED, DEFAULT_LFO_TYPE, ExportPlan};

const GEN_VIB_LFO_TO_PITCH: u16 = 6;
const GEN_INITIAL_FILTER_FC: u16 = 8;
const GEN_MOD_LFO_TO_VOLUME: u16 = 13;
const GEN_PAN: u16 = 17;
const GEN_FREQ_MOD_LFO: u16 = 22;
const GEN_FREQ_VIB_LFO: u16 = 24;
const GEN_ATTACK_VOL_ENV: u16 = 34;
const GEN_HOLD_VOL_ENV: u16 = 35;
const GEN_DECAY_VOL_ENV: u16 = 36;
const GEN_SUSTAIN_VOL_ENV: u16 = 37;
const GEN_RELEASE_VOL_ENV: u16 = 38;
const GEN_INSTRUMENT: u16 = 41;
const GEN_KEY_RANGE: u16 = 43;
const GEN_VEL_RANGE: u16 = 44;
const GEN_INITIAL_ATTENUATION: u16 = 48;
const GEN_COARSE_TUNE: u16 = 51;
const GEN_FINE_TUNE: u16 = 52;
const GEN_SAMPLE_ID: u16 = 53;
const GEN_SAMPLE_MODES: u16 = 54;
const GEN_EXCLUSIVE_CLASS: u16 = 57;
const GEN_OVERRIDING_ROOT_KEY: u16 = 58;

/// Mod wheel, linear, unipolar, rising.
const SRC_CC1: u16 = 0x0081;
/// Velocity, linear, unipolar, falling.
const SRC_VEL_LIN_NEG: u16 = 0x0102;
/// Velocity, concave, unipolar, falling.
const SRC_VEL_CONCAVE_NEG: u16 = 0x0502;
/// Velocity as a switch, used as an amount source.
const SRC_VEL_SWITCH: u16 = 0x0C02;

/// Zero samples after each sample, as the format requires.
const GUARD: usize = 46;

/// Text written into the file's INFO list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sf2Meta {
    /// Bank name (INAM).
    pub name: String,
    /// Program that wrote the file (ISFT).
    pub software: String,
    /// Comment (ICMT), left out when empty.
    pub comment: String,
}

/// A finished SoundFont.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sf2 {
    /// The `.sf2` file.
    pub bytes: Vec<u8>,
    /// Presets written.
    pub presets: usize,
    /// Instruments written.
    pub instruments: usize,
    /// Samples written.
    pub samples: usize,
    /// Variant presets written.
    pub variants: usize,
    /// Drum aliases written.
    pub aliases: usize,
    /// Regions left out for lack of a sample.
    pub dropped_regions: usize,
}

/// Why a SoundFont could not be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Sf2Error {
    /// No program has a region with a sample.
    NoInstruments,
}

impl fmt::Display for Sf2Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Sf2Error::NoInstruments => write!(f, "bank has no usable instruments"),
        }
    }
}

impl std::error::Error for Sf2Error {}

fn put_u16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}

fn put_u32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}

/// A 20-byte name, cut to 19 bytes and padded with zeros.
fn put_name(b: &mut Vec<u8>, s: &str) {
    let mut buf = [0u8; 20];
    let bytes = s.as_bytes();
    let n = bytes.len().min(19);
    buf[..n].copy_from_slice(&bytes[..n]);
    b.extend_from_slice(&buf);
}

/// A zero-terminated string padded to an even length.
fn zstr(s: &str) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.push(0);
    if v.len() % 2 == 1 {
        v.push(0);
    }
    v
}

fn chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    put_u32(&mut out, data.len() as u32);
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn list(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut d = kind.to_vec();
    d.extend_from_slice(body);
    chunk(b"LIST", &d)
}

fn round(x: f64) -> i64 {
    x.round() as i64
}

/// Seconds to timecents, from about 1 ms to about 100 s.
pub(crate) fn timecents(s: f64) -> i16 {
    if s <= 0.000_976_562_5 {
        return -12000;
    }
    round((1200.0 * s.log2()).clamp(-12000.0, 8000.0)) as i16
}

/// Seconds for a full 100 dB fall at `per_frame` tenths of a decibel per 5 ms frame.
pub(crate) fn range_seconds(per_frame: f32) -> f64 {
    if per_frame <= 0.0 {
        return 100.0;
    }
    1000.0 / f64::from(per_frame * 200.0)
}

/// The linear attack time, in timecents, closest in least squares to the engine's decibel-geometric attack.
pub(crate) fn attack_timecents(attack_mul: f32) -> i16 {
    if attack_mul <= 0.0 {
        return -12000;
    }
    let mut curve = Vec::new();
    let mut v = f64::from(FLOOR);
    while v < -0.031_25 && curve.len() < 40000 {
        curve.push(10f64.powf(v / 200.0));
        v *= f64::from(attack_mul);
    }
    curve.push(1.0);
    let n_curve = curve.len();
    let (mut best, mut best_err) = (-12000, f64::MAX);
    for tc in (-12000..=8000).step_by(5) {
        let t = 2f64.powf(f64::from(tc) / 1200.0);
        let n = n_curve.max((t / 0.005) as usize + 2);
        let mut err = 0.0;
        for i in 0..n {
            let a = curve.get(i).copied().unwrap_or(1.0);
            let r = (1.0f64).min((i as f64 * 0.005) / t);
            err += (a - r) * (a - r);
            if err >= best_err {
                break;
            }
        }
        if err < best_err {
            best_err = err;
            best = tc;
        }
    }
    best as i16
}

/// LFO frequency in absolute cents above 8.176 Hz.
pub(crate) fn lfo_cents(hz: f32) -> i16 {
    if hz <= 0.0 {
        return -16000;
    }
    round(1200.0 * (f64::from(hz) / 8.176).log2()).clamp(-16000, 4500) as i16
}

#[derive(Debug, Clone, Copy)]
struct Mod {
    src: u16,
    dest: u16,
    amount: i16,
    amount_src: u16,
}

#[derive(Debug, Clone, Default)]
struct Instrument {
    name: String,
    global: Vec<(u16, u16)>,
    mods: Vec<Mod>,
    zones: Vec<Vec<(u16, u16)>>,
}

/// Track settings a variant bakes into its instrument.
#[derive(Debug, Clone, Copy)]
struct Overrides {
    envelope: [i64; 4],
    lfo_speed: f32,
    lfo_type: i32,
    lfo_range: i32,
}

impl Default for Overrides {
    fn default() -> Self {
        Self {
            envelope: [-1; 4],
            lfo_speed: DEFAULT_LFO_SPEED,
            lfo_type: DEFAULT_LFO_TYPE,
            lfo_range: DEFAULT_LFO_RANGE,
        }
    }
}

struct Builder<'a> {
    bank: &'a ResolvedBank,
    sample_index: HashMap<usize, u16>,
    attack_cache: HashMap<u32, i16>,
}

impl Builder<'_> {
    fn attack(&mut self, mul: f32) -> i16 {
        *self
            .attack_cache
            .entry(mul.to_bits())
            .or_insert_with(|| attack_timecents(mul))
    }

    fn zone(&mut self, r: &Region, sample: u16, ov: &Overrides) -> Vec<(u16, u16)> {
        let mut z = vec![(
            GEN_KEY_RANGE,
            u16::from(r.key_lo) | u16::from(r.key_hi) << 8,
        )];
        if r.vel_lo != 0 || r.vel_hi != 127 {
            z.push((
                GEN_VEL_RANGE,
                u16::from(r.vel_lo) | u16::from(r.vel_hi) << 8,
            ));
        }
        let pan = round(f64::from(i32::from(r.pan) - 64) * (500.0 / 64.0)).clamp(-500, 500);
        if pan != 0 {
            z.push((GEN_PAN, pan as i16 as u16));
        }
        // Region volume is a linear factor, written as attenuation in centibels.
        let atten = match r.volume {
            127.. => 0,
            0 => 1440,
            v => round(-200.0 * (f64::from(v) / 127.0).log10()).clamp(0, 1440),
        };
        if atten != 0 {
            z.push((GEN_INITIAL_ATTENUATION, atten as u16));
        }
        let e = r.envelope;
        let pick = |ov: i64, own: u8| if ov >= 0 { ov.min(127) as u8 } else { own };
        let p = EnvelopeParams::new(
            pick(ov.envelope[0], e.attack),
            pick(ov.envelope[1], e.decay),
            pick(ov.envelope[2], e.sustain),
            pick(ov.envelope[3], e.release),
            e.hold,
        );
        z.push((GEN_ATTACK_VOL_ENV, self.attack(p.attack_mul) as u16));
        let hold = if p.hold_ms > 0 {
            timecents(p.hold_ms as f64 / 1000.0)
        } else {
            -12000
        };
        z.push((GEN_HOLD_VOL_ENV, hold as u16));
        z.push((
            GEN_DECAY_VOL_ENV,
            timecents(range_seconds(p.decay_per_frame)) as u16,
        ));
        let sustain = round(-f64::from(p.sustain)).clamp(0, 1000);
        z.push((GEN_SUSTAIN_VOL_ENV, sustain as u16));
        // A note that ignores note-off plays out to the end of its sample.
        let release = if r.ignore_note_off {
            8000
        } else {
            timecents(range_seconds(p.release_per_frame))
        };
        z.push((GEN_RELEASE_VOL_ENV, release as u16));
        if r.pitch > 0.0 && (r.pitch - 1.0).abs() > 1e-6 {
            let cents = round(1200.0 * f64::from(r.pitch.log2())) as i32;
            let coarse = cents / 100;
            let fine = cents - coarse * 100;
            if coarse != 0 {
                z.push((GEN_COARSE_TUNE, coarse as i16 as u16));
            }
            if fine != 0 {
                z.push((GEN_FINE_TUNE, fine as i16 as u16));
            }
        }
        if r.key_group != 0 {
            z.push((GEN_EXCLUSIVE_CLASS, u16::from(r.key_group)));
        }
        z.push((GEN_OVERRIDING_ROOT_KEY, u16::from(r.base_note)));
        let looped = r
            .wave
            .and_then(|w| self.bank.wave(w))
            .is_some_and(|w| w.looped);
        z.push((GEN_SAMPLE_MODES, u16::from(looped)));
        z.push((GEN_SAMPLE_ID, sample));
        z
    }

    /// The instrument of `program` with `ov` applied, and the number of regions without a sample.
    fn instrument(&mut self, program: usize, ov: &Overrides, name: &str) -> (Instrument, usize) {
        let mut inst = Instrument {
            name: name.to_string(),
            ..Instrument::default()
        };
        let mut dropped = 0;
        let regions = self.bank.programs[program]
            .as_ref()
            .map_or(&[][..], |p| &p.regions[..]);
        for r in regions {
            let sample = r.wave.and_then(|w| self.sample_index.get(&w).copied());
            let Some(sample) = sample else {
                dropped += 1;
                continue;
            };
            let z = self.zone(r, sample, ov);
            inst.zones.push(z);
        }
        if inst.zones.is_empty() {
            return (inst, dropped);
        }
        // Envelope settings shared by every zone move to the global zone.
        for g in [
            GEN_ATTACK_VOL_ENV,
            GEN_HOLD_VOL_ENV,
            GEN_DECAY_VOL_ENV,
            GEN_SUSTAIN_VOL_ENV,
            GEN_RELEASE_VOL_ENV,
        ] {
            let find = |z: &[(u16, u16)]| z.iter().find(|x| x.0 == g).map(|x| x.1);
            let Some(v) = find(&inst.zones[0]) else {
                continue;
            };
            if inst.zones.iter().any(|z| find(z) != Some(v)) {
                continue;
            }
            for z in &mut inst.zones {
                z.retain(|x| x.0 != g);
            }
            inst.global.push((g, v));
        }
        // The mod wheel drives an LFO of `range` semitones, or `range` × 6 dB on volume.
        let (lfo_type, range) = (ov.lfo_type, ov.lfo_range);
        inst.global
            .push((GEN_FREQ_VIB_LFO, lfo_cents(ov.lfo_speed) as u16));
        let pitch_depth = if lfo_type == 0 {
            100i64.saturating_mul(i64::from(range)).clamp(-12000, 12000)
        } else {
            0
        };
        inst.mods.push(Mod {
            src: SRC_CC1,
            dest: GEN_VIB_LFO_TO_PITCH,
            amount: pitch_depth as i16,
            amount_src: 0,
        });
        if lfo_type == 1 {
            inst.global
                .push((GEN_FREQ_MOD_LFO, lfo_cents(ov.lfo_speed) as u16));
            inst.mods.push(Mod {
                src: SRC_CC1,
                dest: GEN_MOD_LFO_TO_VOLUME,
                amount: (60i64.saturating_mul(i64::from(range))).clamp(-960, 960) as i16,
                amount_src: 0,
            });
        }
        // Velocity never moves the filter, so both common forms of the default modulator are cancelled.
        inst.mods.push(Mod {
            src: SRC_VEL_LIN_NEG,
            dest: GEN_INITIAL_FILTER_FC,
            amount: 0,
            amount_src: SRC_VEL_SWITCH,
        });
        inst.mods.push(Mod {
            src: SRC_VEL_CONCAVE_NEG,
            dest: GEN_INITIAL_FILTER_FC,
            amount: 0,
            amount_src: 0,
        });
        (inst, dropped)
    }
}

struct Preset {
    name: String,
    bank: i64,
    preset: i64,
    inst: usize,
}

/// Writes `bank` as a SoundFont, adding the variants and aliases of `plan` when given.
pub fn write(
    bank: &ResolvedBank,
    meta: &Sf2Meta,
    plan: Option<&ExportPlan>,
) -> Result<Sf2, Sf2Error> {
    // A sample's root key is that of its regions when they all agree.
    let mut root: HashMap<usize, Option<u8>> = HashMap::new();
    for program in bank.programs.iter().flatten() {
        for r in &program.regions {
            if let Some(w) = r.wave {
                root.entry(w)
                    .and_modify(|k| {
                        if *k != Some(r.base_note) {
                            *k = None;
                        }
                    })
                    .or_insert(Some(r.base_note));
            }
        }
    }

    let mut smpl = Vec::new();
    let mut shdr = Vec::new();
    let mut sample_index = HashMap::new();
    for (wi, wave) in bank.waves.iter().enumerate() {
        let Some(w) = wave.as_ref().filter(|w| !w.samples.is_empty()) else {
            continue;
        };
        let loop_start = w.loop_start;
        let loop_end = if w.loop_end != 0 {
            w.loop_end
        } else {
            w.samples.len() as u32
        };
        let start = (smpl.len() / 2) as u32;
        for &s in &w.samples {
            smpl.extend_from_slice(&s.to_le_bytes());
        }
        let mut n = w.samples.len() as u32;
        if w.looped && loop_end >= n && loop_end > loop_start {
            // Players read up to 8 points past the loop end, so the loop start follows it.
            for i in 0..8 {
                let s = w.samples[(loop_start + i % (loop_end - loop_start)) as usize];
                smpl.extend_from_slice(&s.to_le_bytes());
            }
            n += 8;
        }
        let end = start + n;
        smpl.resize(smpl.len() + GUARD * 2, 0);
        let (mut ls, mut le) = (start + loop_start, start + loop_end);
        if !w.looped || le > end || ls >= le {
            (ls, le) = (start, end);
        }
        let name = bank
            .wave_names
            .get(wi)
            .and_then(Option::as_deref)
            .filter(|s| !s.is_empty())
            .map_or_else(|| format!("wave_{wi}"), str::to_string);
        put_name(&mut shdr, &name);
        for v in [start, end, ls, le, w.sample_rate] {
            put_u32(&mut shdr, v);
        }
        shdr.push(root.get(&wi).copied().flatten().unwrap_or(60));
        shdr.push(0);
        put_u16(&mut shdr, 0);
        put_u16(&mut shdr, 1);
        sample_index.insert(wi, sample_index.len() as u16);
    }
    put_name(&mut shdr, "EOS");
    shdr.extend_from_slice(&[0; 26]);
    let samples = sample_index.len();

    let mut builder = Builder {
        bank,
        sample_index,
        attack_cache: HashMap::new(),
    };
    let mut insts: Vec<Instrument> = Vec::new();
    let mut presets: Vec<Preset> = Vec::new();
    let mut preset_at: BTreeMap<(i64, i64), usize> = BTreeMap::new();
    let mut dropped_regions = 0;
    for (p, program) in bank.programs.iter().enumerate() {
        if program.is_none() {
            continue;
        }
        let name = format!("INST_{p:03}");
        let (inst, dropped) = builder.instrument(p, &Overrides::default(), &name);
        dropped_regions += dropped;
        if inst.zones.is_empty() {
            continue;
        }
        insts.push(inst);
        let key = ((p >> 7) as i64, (p & 127) as i64);
        presets.push(Preset {
            name,
            bank: key.0,
            preset: key.1,
            inst: insts.len() - 1,
        });
        preset_at.insert(key, insts.len() - 1);
    }
    let (mut variants, mut aliases) = (0, 0);
    if let Some(plan) = plan {
        for v in &plan.variants {
            let Some(p) = usize::try_from(v.program)
                .ok()
                .filter(|&p| bank.programs.get(p).is_some_and(Option::is_some))
            else {
                continue;
            };
            if preset_at.contains_key(&(v.bank, v.preset)) {
                continue;
            }
            let ov = Overrides {
                envelope: v.envelope,
                lfo_speed: v.lfo_speed,
                lfo_type: v.lfo_type,
                lfo_range: v.lfo_range,
            };
            let (inst, _) = builder.instrument(p, &ov, &v.name);
            if inst.zones.is_empty() {
                continue;
            }
            insts.push(inst);
            presets.push(Preset {
                name: v.name.clone(),
                bank: v.bank,
                preset: v.preset,
                inst: insts.len() - 1,
            });
            preset_at.insert((v.bank, v.preset), insts.len() - 1);
            variants += 1;
        }
        for a in &plan.aliases {
            let Some(&src) = preset_at.get(&(a.src_bank, a.src_preset)) else {
                continue;
            };
            if preset_at.contains_key(&(a.dst_bank, a.dst_preset)) {
                continue;
            }
            presets.push(Preset {
                name: insts[src].name.clone(),
                bank: a.dst_bank,
                preset: a.dst_preset,
                inst: src,
            });
            preset_at.insert((a.dst_bank, a.dst_preset), src);
            aliases += 1;
        }
    }
    if presets.is_empty() {
        return Err(Sf2Error::NoInstruments);
    }
    presets.sort_by_key(|p| (p.bank, p.preset));

    let (mut phdr, mut inst, mut igen, mut pgen, mut imod) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut pbag: Vec<(u16, u16)> = Vec::new();
    let mut ibag: Vec<(u16, u16)> = Vec::new();
    let (mut n_igen, mut n_imod) = (0u16, 0u16);
    for ib in &insts {
        put_name(&mut inst, &ib.name);
        put_u16(&mut inst, ibag.len() as u16);
        if !ib.global.is_empty() || !ib.mods.is_empty() {
            ibag.push((n_igen, n_imod));
            for &(op, amount) in &ib.global {
                put_u16(&mut igen, op);
                put_u16(&mut igen, amount);
                n_igen = n_igen.wrapping_add(1);
            }
            for m in &ib.mods {
                put_u16(&mut imod, m.src);
                put_u16(&mut imod, m.dest);
                put_u16(&mut imod, m.amount as u16);
                put_u16(&mut imod, m.amount_src);
                put_u16(&mut imod, 0);
                n_imod = n_imod.wrapping_add(1);
            }
        }
        for z in &ib.zones {
            ibag.push((n_igen, n_imod));
            for &(op, amount) in z {
                put_u16(&mut igen, op);
                put_u16(&mut igen, amount);
                n_igen = n_igen.wrapping_add(1);
            }
        }
    }
    for p in &presets {
        put_name(&mut phdr, &p.name);
        put_u16(&mut phdr, p.preset as u16);
        put_u16(&mut phdr, p.bank as u16);
        put_u16(&mut phdr, pbag.len() as u16);
        pbag.push(((pgen.len() / 4) as u16, 0));
        put_u16(&mut pgen, GEN_INSTRUMENT);
        put_u16(&mut pgen, p.inst as u16);
        phdr.extend_from_slice(&[0; 12]);
    }
    put_name(&mut phdr, "EOP");
    put_u16(&mut phdr, 0);
    put_u16(&mut phdr, 0);
    put_u16(&mut phdr, pbag.len() as u16);
    phdr.extend_from_slice(&[0; 12]);
    pbag.push(((pgen.len() / 4) as u16, 0));
    put_name(&mut inst, "EOI");
    put_u16(&mut inst, ibag.len() as u16);
    ibag.push((n_igen, n_imod));
    pgen.extend_from_slice(&[0; 4]);
    igen.extend_from_slice(&[0; 4]);
    imod.extend_from_slice(&[0; 10]);
    let bags = |bags: &[(u16, u16)]| {
        let mut b = Vec::new();
        for &(g, m) in bags {
            put_u16(&mut b, g);
            put_u16(&mut b, m);
        }
        b
    };

    let mut info = Vec::new();
    info.extend(chunk(b"ifil", &[2, 0, 1, 0]));
    info.extend(chunk(b"isng", &zstr("EMU8000")));
    info.extend(chunk(b"INAM", &zstr(&meta.name)));
    info.extend(chunk(b"ISFT", &zstr(&meta.software)));
    if !meta.comment.is_empty() {
        info.extend(chunk(b"ICMT", &zstr(&meta.comment)));
    }
    let sdta = chunk(b"smpl", &smpl);
    let mut pdta = Vec::new();
    pdta.extend(chunk(b"phdr", &phdr));
    pdta.extend(chunk(b"pbag", &bags(&pbag)));
    pdta.extend(chunk(b"pmod", &[0; 10]));
    pdta.extend(chunk(b"pgen", &pgen));
    pdta.extend(chunk(b"inst", &inst));
    pdta.extend(chunk(b"ibag", &bags(&ibag)));
    pdta.extend(chunk(b"imod", &imod));
    pdta.extend(chunk(b"igen", &igen));
    pdta.extend(chunk(b"shdr", &shdr));
    let mut body = b"sfbk".to_vec();
    body.extend(list(b"INFO", &info));
    body.extend(list(b"sdta", &sdta));
    body.extend(list(b"pdta", &pdta));
    Ok(Sf2 {
        bytes: chunk(b"RIFF", &body),
        presets: presets.len(),
        instruments: insts.len(),
        samples,
        variants,
        aliases,
        dropped_regions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{PresetAlias, PresetVariant};
    use sarkit_engine::bank::{DecodedWave, Program};

    fn wave(n: usize, looped: Option<u32>) -> Option<DecodedWave> {
        Some(DecodedWave {
            sample_rate: 32000,
            looped: looped.is_some(),
            loop_start: looped.unwrap_or(0),
            loop_end: n as u32,
            samples: (0..n).map(|i| i as i16 * 3 - 7).collect(),
        })
    }

    fn region(wave: usize, keys: (u8, u8)) -> Region {
        let mut r = Region::silent(keys.0, keys.1);
        r.wave = Some(wave);
        r
    }

    fn bank() -> ResolvedBank {
        let mut a = region(0, (0, 59));
        a.envelope.attack = 120;
        a.envelope.release = 100;
        a.pan = 0;
        a.volume = 64;
        let mut b = region(1, (60, 127));
        b.envelope.attack = 120;
        b.envelope.release = 90;
        b.vel_lo = 10;
        b.pitch = 2.0f32.powf(150.0 / 1200.0);
        b.key_group = 3;
        b.ignore_note_off = true;
        b.base_note = 72;
        let lost = Region::silent(0, 127);
        ResolvedBank {
            waves: vec![wave(100, Some(20)), wave(50, None), None],
            wave_names: vec![Some("WARC_A_000".into()), None, None],
            bank_bases: vec![0],
            other_banks: Vec::new(),
            programs: vec![
                Some(Program {
                    regions: vec![a, b],
                }),
                None,
                Some(Program {
                    regions: vec![lost],
                }),
            ],
        }
    }

    /// The chunks of a RIFF list body, by id.
    fn chunks(mut b: &[u8]) -> Vec<(String, &[u8])> {
        let mut out = Vec::new();
        while b.len() >= 8 {
            let id = String::from_utf8_lossy(&b[..4]).to_string();
            let len = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
            out.push((id, &b[8..8 + len]));
            b = &b[8 + len + len % 2..];
        }
        out
    }

    fn pdta(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"sfbk");
        let lists = chunks(&bytes[12..]);
        let kinds: Vec<&[u8]> = lists.iter().map(|(_, d)| &d[..4]).collect();
        assert_eq!(kinds, [&b"INFO"[..], b"sdta", b"pdta"]);
        let names: Vec<String> = chunks(&lists[2].1[4..]).into_iter().map(|c| c.0).collect();
        assert_eq!(
            names,
            [
                "phdr", "pbag", "pmod", "pgen", "inst", "ibag", "imod", "igen", "shdr"
            ]
        );
        let mut map: BTreeMap<String, Vec<u8>> = chunks(&lists[2].1[4..])
            .into_iter()
            .map(|(k, v)| (k, v.to_vec()))
            .collect();
        let info = chunks(&lists[0].1[4..]);
        map.insert(
            "INFO".into(),
            info.iter().flat_map(|(k, _)| k.bytes()).collect(),
        );
        map.insert("smpl".into(), chunks(&lists[1].1[4..])[0].1.to_vec());
        map
    }

    fn u16_at(b: &[u8], i: usize) -> u16 {
        u16::from_le_bytes([b[i], b[i + 1]])
    }

    fn u32_at(b: &[u8], i: usize) -> u32 {
        u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
    }

    /// Generators of instrument bag `bag` as (operator, amount) pairs.
    fn bag_gens(p: &BTreeMap<String, Vec<u8>>, bag: usize) -> Vec<(u16, u16)> {
        let (start, end) = (u16_at(&p["ibag"], bag * 4), u16_at(&p["ibag"], bag * 4 + 4));
        (start..end)
            .map(|g| {
                let i = g as usize * 4;
                (u16_at(&p["igen"], i), u16_at(&p["igen"], i + 2))
            })
            .collect()
    }

    #[test]
    fn samples_keep_their_data_and_loops() {
        let s = write(&bank(), &Sf2Meta::default(), None).unwrap();
        assert_eq!((s.samples, s.instruments, s.presets), (2, 1, 1));
        assert_eq!(s.dropped_regions, 1);
        let p = pdta(&s.bytes);
        let smpl = &p["smpl"];
        // 100 samples, 8 copied from the loop start, the guard, then 50 samples and the guard.
        assert_eq!(smpl.len(), (100 + 8 + GUARD + 50 + GUARD) * 2);
        let at = |i: usize| i16::from_le_bytes([smpl[i * 2], smpl[i * 2 + 1]]);
        assert_eq!(at(5), 5 * 3 - 7);
        assert_eq!(at(100), 20 * 3 - 7);
        assert_eq!(at(107), 27 * 3 - 7);
        assert_eq!(at(108), 0);
        let shdr = &p["shdr"];
        assert_eq!(shdr.len(), 46 * 3);
        assert_eq!(&shdr[..11], b"WARC_A_000\0");
        let header: Vec<u32> = (0..5).map(|k| u32_at(shdr, 20 + k * 4)).collect();
        assert_eq!(header, [0, 108, 20, 100, 32000]);
        assert_eq!(shdr[40], 60, "regions of wave 0 agree on key 60");
        assert_eq!(&shdr[46..53], b"wave_1\0");
        let second: Vec<u32> = (0..4).map(|k| u32_at(shdr, 46 + 20 + k * 4)).collect();
        assert_eq!(
            second,
            [154, 204, 154, 204],
            "a one-shot wave has its whole range as the loop"
        );
        assert_eq!(shdr[46 + 40], 72);
        assert_eq!(&shdr[92..96], b"EOS\0");
    }

    #[test]
    fn zones_global_envelope_and_modulators() {
        let s = write(&bank(), &Sf2Meta::default(), None).unwrap();
        let p = pdta(&s.bytes);
        assert_eq!(&p["inst"][..9], b"INST_000\0");
        assert_eq!(
            p["ibag"].len(),
            4 * 4,
            "global zone, two zones and the terminal bag"
        );
        let global = bag_gens(&p, 0);
        let attack = global.iter().find(|g| g.0 == GEN_ATTACK_VOL_ENV);
        assert!(attack.is_some(), "a shared attack moves to the global zone");
        assert!(!global.iter().any(|g| g.0 == GEN_RELEASE_VOL_ENV));
        assert!(global.contains(&(GEN_FREQ_VIB_LFO, lfo_cents(DEFAULT_LFO_SPEED) as u16)));
        let low = bag_gens(&p, 1);
        assert_eq!(low[0], (GEN_KEY_RANGE, 59 << 8));
        assert!(low.contains(&(GEN_PAN, -500i16 as u16)));
        assert!(low.contains(&(GEN_INITIAL_ATTENUATION, 60)));
        assert!(low.contains(&(GEN_SAMPLE_MODES, 1)));
        assert_eq!(*low.last().unwrap(), (GEN_SAMPLE_ID, 0));
        let high = bag_gens(&p, 2);
        assert_eq!(high[1], (GEN_VEL_RANGE, 10 | 127 << 8));
        assert!(high.contains(&(GEN_COARSE_TUNE, 1)));
        assert!(high.contains(&(GEN_FINE_TUNE, 50)));
        assert!(high.contains(&(GEN_EXCLUSIVE_CLASS, 3)));
        assert!(high.contains(&(GEN_RELEASE_VOL_ENV, 8000)));
        assert!(high.contains(&(GEN_OVERRIDING_ROOT_KEY, 72)));
        assert_eq!(*high.last().unwrap(), (GEN_SAMPLE_ID, 1));
        let imod = &p["imod"];
        assert_eq!(imod.len(), 10 * 4);
        assert_eq!(
            [u16_at(imod, 0), u16_at(imod, 2), u16_at(imod, 4)],
            [SRC_CC1, GEN_VIB_LFO_TO_PITCH, 100]
        );
        assert_eq!(
            [u16_at(imod, 10), u16_at(imod, 16)],
            [SRC_VEL_LIN_NEG, SRC_VEL_SWITCH]
        );
        assert_eq!(&imod[30..], &[0; 10]);
    }

    #[test]
    fn variants_and_aliases_become_presets_in_bank_order() {
        let plan = ExportPlan {
            variants: vec![PresetVariant {
                program: 0,
                bank: 1,
                preset: 0,
                envelope: [10, -1, -1, 50],
                lfo_speed: 3.0,
                lfo_type: 1,
                lfo_range: 2,
                name: "INST_000 A10 R50 L3.0/1/2 and more".into(),
            }],
            aliases: vec![
                PresetAlias {
                    src_bank: 1,
                    src_preset: 0,
                    dst_bank: 128,
                    dst_preset: 0,
                },
                PresetAlias {
                    src_bank: 5,
                    src_preset: 5,
                    dst_bank: 128,
                    dst_preset: 5,
                },
            ],
        };
        let s = write(&bank(), &Sf2Meta::default(), Some(&plan)).unwrap();
        assert_eq!(
            (s.presets, s.instruments, s.variants, s.aliases),
            (3, 2, 1, 1)
        );
        let p = pdta(&s.bytes);
        let phdr = &p["phdr"];
        let preset = |i: usize| {
            let r = &phdr[i * 38..];
            (u16_at(r, 22), u16_at(r, 20), &r[..19])
        };
        assert_eq!(preset(0), (0, 0, &b"INST_000\0\0\0\0\0\0\0\0\0\0\0"[..]));
        assert_eq!((preset(1).0, preset(1).1), (1, 0));
        assert_eq!(preset(1).2, b"INST_000 A10 R50 L3");
        assert_eq!((preset(2).0, preset(2).1), (128, 0));
        assert_eq!(
            preset(2).2,
            b"INST_000 A10 R50 L3",
            "an alias takes the name of its source"
        );
        let inst_of = |i: usize| u16_at(&p["pgen"], i * 4 + 2);
        assert_eq!([inst_of(0), inst_of(1), inst_of(2)], [0, 1, 1]);
        // The variant's volume LFO adds a modulation LFO and its modulator.
        let global = bag_gens(&p, 3);
        assert!(global.contains(&(GEN_FREQ_MOD_LFO, lfo_cents(3.0) as u16)));
        let mods: Vec<u16> = p["imod"].chunks(10).map(|m| u16_at(m, 2)).collect();
        assert!(mods.contains(&GEN_MOD_LFO_TO_VOLUME));
    }

    #[test]
    fn info_and_errors() {
        let meta = Sf2Meta {
            name: "BANK".into(),
            software: "test".into(),
            comment: String::new(),
        };
        let s = write(&bank(), &meta, None).unwrap();
        assert_eq!(pdta(&s.bytes)["INFO"], b"ifilisngINAMISFT");
        let empty = ResolvedBank {
            other_banks: Vec::new(),
            programs: vec![Some(Program::default()), None],
            ..ResolvedBank::default()
        };
        assert_eq!(write(&empty, &meta, None), Err(Sf2Error::NoInstruments));
    }

    #[test]
    fn unit_conversions() {
        assert_eq!(timecents(0.0), -12000);
        assert_eq!(timecents(1.0), 0);
        assert_eq!(timecents(2.0), 1200);
        assert_eq!(timecents(1e9), 8000);
        assert_eq!(range_seconds(0.0), 100.0);
        assert_eq!(attack_timecents(0.0), -12000);
        assert!(attack_timecents(0.9) < attack_timecents(0.99));
        assert_eq!(lfo_cents(8.176), 0);
        assert_eq!(lfo_cents(0.0), -16000);
    }
}
