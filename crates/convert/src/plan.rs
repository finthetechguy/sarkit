//! What a MIDI export learned that the matching SoundFont must mirror, so the two files play alike.

use std::collections::BTreeMap;

use sarkit_engine::bank::ResolvedBank;
use sarkit_engine::seq::NoteContext;

/// LFO speed a track starts with, in Hz.
pub const DEFAULT_LFO_SPEED: f32 = 6.25;

/// LFO target a track starts with, which is pitch.
pub const DEFAULT_LFO_TYPE: i32 = 0;

/// LFO range a track starts with.
pub const DEFAULT_LFO_RANGE: i32 = 1;

/// A program with per-track envelope or LFO settings baked in, stored as an extra preset.
#[derive(Debug, Clone, PartialEq)]
pub struct PresetVariant {
    /// Source program in the bank.
    pub program: i64,
    /// SoundFont bank of the variant.
    pub bank: i64,
    /// SoundFont preset of the variant.
    pub preset: i64,
    /// Attack, decay, sustain and release overrides, or −1 to keep each region's own.
    pub envelope: [i64; 4],
    /// LFO speed in Hz.
    pub lfo_speed: f32,
    /// LFO target.
    pub lfo_type: i32,
    /// LFO range.
    pub lfo_range: i32,
    /// Preset name, such as `INST_002 A120 R124`.
    pub name: String,
}

/// An extra bank and preset that must answer with an existing preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PresetAlias {
    /// Bank of the existing preset.
    pub src_bank: i64,
    /// Existing preset.
    pub src_preset: i64,
    /// Bank of the extra slot.
    pub dst_bank: i64,
    /// Preset of the extra slot.
    pub dst_preset: i64,
}

/// Variant presets and aliases an export needs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExportPlan {
    /// Variant presets in the order notes first needed them.
    pub variants: Vec<PresetVariant>,
    /// Aliases, one per preset that channel 10 plays.
    pub aliases: Vec<PresetAlias>,
}

/// Variant lookup key: program, envelope overrides, LFO speed in mHz, LFO type and range.
type VariantKey = (i64, [i64; 4], i64, i32, i32);

/// Builds the plan while notes are written.
#[derive(Debug)]
pub(crate) struct Planner<'a> {
    bank: &'a ResolvedBank,
    enabled: bool,
    base_banks: i64,
    index: BTreeMap<VariantKey, usize>,
    per_program: BTreeMap<i64, i64>,
    pub(crate) plan: ExportPlan,
    pub(crate) overflow: bool,
    drums: BTreeMap<i64, BTreeMap<(i64, i64), u32>>,
}

/// LFO speed in mHz, rounded as the variant key uses it.
fn milli(speed: f32) -> i64 {
    (speed * 1000.0).round() as i64
}

impl<'a> Planner<'a> {
    /// A planner for `bank`; when `enabled` is false every note uses its plain program.
    pub(crate) fn new(bank: &'a ResolvedBank, enabled: bool) -> Self {
        Self {
            bank,
            enabled,
            base_banks: ((bank.programs.len() as i64 + 127) / 128).max(1),
            index: BTreeMap::new(),
            per_program: BTreeMap::new(),
            plan: ExportPlan::default(),
            overflow: false,
            drums: BTreeMap::new(),
        }
    }

    /// Drops overrides that equal what every region of the program already has.
    fn normalize(&self, mut ctx: NoteContext) -> NoteContext {
        let program = usize::try_from(ctx.program)
            .ok()
            .and_then(|p| self.bank.programs.get(p))
            .and_then(Option::as_ref);
        let Some(program) = program else {
            return ctx;
        };
        let regions = &program.regions;
        for (slot, ov) in ctx.envelope.iter_mut().enumerate() {
            if *ov < 0 || regions.is_empty() {
                continue;
            }
            let all_same = regions.iter().all(|r| {
                let e = r.envelope;
                let v = [e.attack, e.decay, e.sustain, e.release][slot];
                i64::from(v) == *ov
            });
            if all_same {
                *ov = -1;
            }
        }
        ctx
    }

    /// The bank and preset a note with `raw` track state plays from, adding a variant if needed.
    pub(crate) fn preset(&mut self, raw: &NoteContext) -> (i64, i64) {
        let base = (raw.program >> 7, raw.program & 127);
        if !self.enabled {
            return base;
        }
        let c = self.normalize(*raw);
        let speed = milli(c.mod_speed);
        let lfo_default = speed == milli(DEFAULT_LFO_SPEED)
            && c.mod_type == DEFAULT_LFO_TYPE
            && c.mod_range == DEFAULT_LFO_RANGE;
        if c.envelope.iter().all(|&v| v < 0) && lfo_default {
            return base;
        }
        let key = (c.program, c.envelope, speed, c.mod_type, c.mod_range);
        let ix = match self.index.get(&key) {
            Some(&ix) => ix,
            None => {
                let j = self.per_program.get(&c.program).copied().unwrap_or(0);
                let bank = self.base_banks * (1 + j) + base.0;
                if bank >= 128 {
                    self.overflow = true;
                    return base;
                }
                *self.per_program.entry(c.program).or_insert(0) += 1;
                let mut name = format!("INST_{:03}", c.program);
                for (letter, v) in ['A', 'D', 'S', 'R'].iter().zip(c.envelope) {
                    if v >= 0 {
                        name += &format!(" {letter}{v}");
                    }
                }
                if !lfo_default {
                    name += &format!(
                        " L{:.1}/{}/{}",
                        f64::from(c.mod_speed),
                        c.mod_type,
                        c.mod_range
                    );
                }
                self.plan.variants.push(PresetVariant {
                    program: c.program,
                    bank,
                    preset: base.1,
                    envelope: c.envelope,
                    lfo_speed: c.mod_speed,
                    lfo_type: c.mod_type,
                    lfo_range: c.mod_range,
                    name,
                });
                self.index.insert(key, self.plan.variants.len() - 1);
                self.plan.variants.len() - 1
            }
        };
        let v = &self.plan.variants[ix];
        (v.bank, v.preset)
    }

    /// Counts a note that channel 10 plays from `preset`.
    pub(crate) fn drum(&mut self, preset: (i64, i64)) {
        *self
            .drums
            .entry(preset.1)
            .or_default()
            .entry(preset)
            .or_insert(0) += 1;
    }

    /// Finishes the aliases, which put the most used source of each channel-10 preset at bank 128, and returns the presets played in more than one version.
    pub(crate) fn finish(&mut self) -> Vec<(i64, usize)> {
        let mut conflicts = Vec::new();
        self.plan.aliases.clear();
        for (&preset, uses) in &self.drums {
            let mut best = ((0, 0), 0);
            let mut found = false;
            for (&src, &n) in uses {
                if !found || n > best.1 {
                    best = (src, n);
                    found = true;
                }
            }
            if uses.len() > 1 {
                conflicts.push((preset, uses.len()));
            }
            self.plan.aliases.push(PresetAlias {
                src_bank: best.0.0,
                src_preset: best.0.1,
                dst_bank: 128,
                dst_preset: preset,
            });
        }
        conflicts
    }
}
