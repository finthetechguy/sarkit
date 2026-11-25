//! Structural checks of SoundFont 2 files.

use std::collections::BTreeSet;

/// What a valid SoundFont holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sf2Summary {
    /// Presets, not counting the terminal record.
    pub presets: usize,
    /// Instruments, not counting the terminal record.
    pub instruments: usize,
    /// Samples, not counting the terminal record.
    pub samples: usize,
    /// Sample points in the `smpl` chunk.
    pub points: usize,
}

const KEY_RANGE: u16 = 43;
const VEL_RANGE: u16 = 44;
const INSTRUMENT: u16 = 41;
const SAMPLE_ID: u16 = 53;

/// Allowed amounts of the generators that have a fixed range, from the SoundFont 2.04 tables.
fn range(op: u16) -> Option<(i32, i32)> {
    Some(match op {
        5 | 6 | 7 | 11 => (-12000, 12000),
        8 => (1500, 13500),
        9 => (0, 960),
        10 | 12 | 13 => (-960, 960),
        15 | 16 => (0, 1000),
        17 => (-500, 500),
        21 | 23 | 25 | 33 => (-12000, 5000),
        22 | 24 => (-16000, 4500),
        26 | 28 | 30 | 34 | 36 | 38 => (-12000, 8000),
        27 | 35 => (-12000, 5000),
        29 => (0, 1000),
        37 => (0, 1440),
        48 => (0, 1440),
        51 => (-120, 120),
        52 => (-99, 99),
        54 => (0, 3),
        56 => (0, 1200),
        57 => (0, 127),
        58 => (-1, 127),
        _ => return None,
    })
}

/// Chunks of a RIFF list body as (id, offset of the data, length).
fn chunks(d: &[u8], mut p: usize, end: usize) -> Vec<([u8; 4], usize, usize)> {
    let mut out = Vec::new();
    while p + 8 <= end {
        let id = d[p..p + 4].try_into().unwrap();
        let n = u32::from_le_bytes(d[p + 4..p + 8].try_into().unwrap()) as usize;
        out.push((id, p + 8, n));
        p += 8 + n + (n & 1);
    }
    out
}

fn u16_at(d: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([d[i], d[i + 1]])
}

fn u32_at(d: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(d[i..i + 4].try_into().unwrap())
}

fn name(d: &[u8]) -> &[u8] {
    let n = d[..20].iter().position(|&b| b == 0).unwrap_or(20);
    &d[..n]
}

/// Checks the zones of bag range `first..last`: index ranges, generator order and ranges, and that every zone but a leading global one ends with `terminal`; returns the terminal amounts.
fn zones(
    bags: &[u8],
    gens: &[u8],
    mods: usize,
    (first, last): (usize, usize),
    terminal: u16,
    what: &str,
    problems: &mut Vec<String>,
) -> Vec<u16> {
    let n_gens = gens.len() / 4;
    let mut targets = Vec::new();
    for b in first..last {
        let (g0, m0) = (
            u16_at(bags, b * 4) as usize,
            u16_at(bags, b * 4 + 2) as usize,
        );
        let (g1, m1) = (
            u16_at(bags, b * 4 + 4) as usize,
            u16_at(bags, b * 4 + 6) as usize,
        );
        if g1 < g0 || g1 > n_gens || m1 < m0 || m1 > mods {
            problems.push(format!(
                "{what}: bag {b} has bad generator or modulator indices"
            ));
            continue;
        }
        let ops: Vec<(u16, u16)> = (g0..g1)
            .map(|g| (u16_at(gens, g * 4), u16_at(gens, g * 4 + 2)))
            .collect();
        let pos = |op| ops.iter().position(|g| g.0 == op);
        if pos(KEY_RANGE).is_some_and(|i| i != 0) {
            problems.push(format!("{what}: key range is not the first generator"));
        }
        let vel_slot = usize::from(pos(KEY_RANGE).is_some());
        if pos(VEL_RANGE).is_some_and(|i| i != vel_slot) {
            problems.push(format!(
                "{what}: velocity range does not follow the key range"
            ));
        }
        for &(op, amount) in &ops {
            if op == KEY_RANGE || op == VEL_RANGE {
                let (lo, hi) = (amount & 0xFF, amount >> 8);
                if lo > hi || hi > 127 {
                    problems.push(format!("{what}: range {lo}..{hi} of generator {op}"));
                }
            } else if let Some((lo, hi)) = range(op) {
                let v = i32::from(amount as i16);
                if v < lo || v > hi {
                    problems.push(format!("{what}: generator {op} is {v}, outside {lo}..{hi}"));
                }
            }
        }
        match pos(terminal) {
            Some(i) if i + 1 == ops.len() => targets.push(ops[i].1),
            Some(_) => problems.push(format!("{what}: generator {terminal} is not the last")),
            None if b == first => {}
            None => problems.push(format!(
                "{what}: zone {} has no generator {terminal}",
                b - first
            )),
        }
    }
    targets
}

/// Checks the RIFF layout, record sizes, terminal records, bag indices, generator order and ranges, sample bounds, loop points and the zero guard after each sample.
pub fn validate(d: &[u8]) -> Result<Sf2Summary, Vec<String>> {
    let mut problems = Vec::new();
    if d.len() < 12 || &d[..4] != b"RIFF" || &d[8..12] != b"sfbk" {
        return Err(vec!["not a RIFF sfbk file".into()]);
    }
    if u32_at(d, 4) as usize + 8 != d.len() {
        problems.push(format!(
            "RIFF size {} does not match the file size {}",
            u32_at(d, 4) + 8,
            d.len()
        ));
    }
    let mut lists = std::collections::BTreeMap::new();
    for (id, p, n) in chunks(d, 12, d.len()) {
        if &id != b"LIST" || n < 4 || p + n > d.len() {
            problems.push(format!(
                "unexpected top-level chunk {}",
                String::from_utf8_lossy(&id)
            ));
            continue;
        }
        let kind: [u8; 4] = d[p..p + 4].try_into().unwrap();
        lists.insert(kind, (p + 4, p + n));
    }
    for need in [b"INFO", b"sdta", b"pdta"] {
        if !lists.contains_key(need) {
            problems.push(format!("no {} list", String::from_utf8_lossy(need)));
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    let info: Vec<[u8; 4]> = chunks(d, lists[b"INFO"].0, lists[b"INFO"].1)
        .iter()
        .map(|c| c.0)
        .collect();
    for need in [b"ifil", b"isng", b"INAM"] {
        if !info.contains(need) {
            problems.push(format!("INFO has no {}", String::from_utf8_lossy(need)));
        }
    }
    let smpl = chunks(d, lists[b"sdta"].0, lists[b"sdta"].1)
        .into_iter()
        .find(|c| &c.0 == b"smpl")
        .map(|(_, p, n)| &d[p..p + n])
        .unwrap_or(&[]);
    let points = smpl.len() / 2;
    let point = |i: usize| i16::from_le_bytes([smpl[i * 2], smpl[i * 2 + 1]]);

    let pdta: std::collections::BTreeMap<[u8; 4], &[u8]> =
        chunks(d, lists[b"pdta"].0, lists[b"pdta"].1)
            .into_iter()
            .map(|(id, p, n)| (id, &d[p..p + n]))
            .collect();
    let sizes: [(&[u8; 4], usize, usize); 9] = [
        (b"phdr", 38, 2),
        (b"pbag", 4, 2),
        (b"pmod", 10, 1),
        (b"pgen", 4, 1),
        (b"inst", 22, 2),
        (b"ibag", 4, 2),
        (b"imod", 10, 1),
        (b"igen", 4, 1),
        (b"shdr", 46, 2),
    ];
    for (id, size, min) in sizes {
        match pdta.get(id) {
            None => problems.push(format!("pdta has no {}", String::from_utf8_lossy(id))),
            Some(c) if c.len() % size != 0 || c.len() < size * min => problems.push(format!(
                "{} is {} bytes, not whole {size}-byte records with a terminal",
                String::from_utf8_lossy(id),
                c.len()
            )),
            Some(_) => {}
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    let (phdr, pbag, pgen, pmod) = (pdta[b"phdr"], pdta[b"pbag"], pdta[b"pgen"], pdta[b"pmod"]);
    let (inst, ibag, igen, imod) = (pdta[b"inst"], pdta[b"ibag"], pdta[b"igen"], pdta[b"imod"]);
    let shdr = pdta[b"shdr"];
    let (n_presets, n_insts, n_samples) = (
        phdr.len() / 38 - 1,
        inst.len() / 22 - 1,
        shdr.len() / 46 - 1,
    );
    if name(&phdr[n_presets * 38..]) != b"EOP" {
        problems.push("last preset is not EOP".into());
    }
    if name(&inst[n_insts * 22..]) != b"EOI" {
        problems.push("last instrument is not EOI".into());
    }
    if name(&shdr[n_samples * 46..]) != b"EOS" {
        problems.push("last sample is not EOS".into());
    }
    if pgen[pgen.len() - 4..] != [0; 4] || igen[igen.len() - 4..] != [0; 4] {
        problems.push("terminal generator is not zero".into());
    }
    if pmod[pmod.len() - 10..] != [0; 10] || imod[imod.len() - 10..] != [0; 10] {
        problems.push("terminal modulator is not zero".into());
    }

    for i in 0..n_samples {
        let r = &shdr[i * 46..];
        let [s, e, ls, le, rate] = [20, 24, 28, 32, 36].map(|o| u32_at(r, o) as usize);
        let label = String::from_utf8_lossy(name(r)).to_string();
        if !(s < e && e <= points) {
            problems.push(format!(
                "sample {i} {label}: {s}..{e} is outside the {points} points"
            ));
        } else if e + 46 > points || (e..e + 46).any(|k| point(k) != 0) {
            problems.push(format!(
                "sample {i} {label}: fewer than 46 zero points after the end"
            ));
        }
        if !(s <= ls && ls < le && le <= e) {
            problems.push(format!(
                "sample {i} {label}: loop {ls}..{le} is not inside {s}..{e}"
            ));
        }
        if rate == 0 {
            problems.push(format!("sample {i} {label}: sample rate is 0"));
        }
        if r[44] != 1 || u16_at(r, 42) != 0 {
            problems.push(format!("sample {i} {label}: not a mono sample"));
        }
    }

    let bag_index = |rec: &[u8], at: usize| u16_at(rec, at) as usize;
    for i in 0..n_insts {
        let span = (
            bag_index(inst, i * 22 + 20),
            bag_index(inst, (i + 1) * 22 + 20),
        );
        if span.1 < span.0 || span.1 >= ibag.len() / 4 {
            problems.push(format!("instrument {i}: bad bag indices"));
            continue;
        }
        for id in zones(
            ibag,
            igen,
            imod.len() / 10,
            span,
            SAMPLE_ID,
            &format!("instrument {i}"),
            &mut problems,
        ) {
            if usize::from(id) >= n_samples {
                problems.push(format!("instrument {i}: sample {id} does not exist"));
            }
        }
    }
    let mut seen = BTreeSet::new();
    for i in 0..n_presets {
        let r = &phdr[i * 38..];
        let key = (u16_at(r, 22), u16_at(r, 20));
        if !seen.insert(key) {
            problems.push(format!(
                "preset {i}: bank {} preset {} appears twice",
                key.0, key.1
            ));
        }
        let span = (
            bag_index(phdr, i * 38 + 24),
            bag_index(phdr, (i + 1) * 38 + 24),
        );
        if span.1 < span.0 || span.1 >= pbag.len() / 4 {
            problems.push(format!("preset {i}: bad bag indices"));
            continue;
        }
        for id in zones(
            pbag,
            pgen,
            pmod.len() / 10,
            span,
            INSTRUMENT,
            &format!("preset {i}"),
            &mut problems,
        ) {
            if usize::from(id) >= n_insts {
                problems.push(format!("preset {i}: instrument {id} does not exist"));
            }
        }
    }
    if problems.is_empty() {
        Ok(Sf2Summary {
            presets: n_presets,
            instruments: n_insts,
            samples: n_samples,
            points,
        })
    } else {
        Err(problems)
    }
}
