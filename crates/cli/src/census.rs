//! `census`: how often each sequence command is used across a folder of archives.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

use sarkit_convert::mml::{code_name, command_code, disassemble};
use sarkit_format::seq::{ArgMode, TimeMode};
use sarkit_format::{Sequence, SoundArchive};
use serde_json::json;

/// Sound archive files under `dir`, in sorted order.
fn find_archives(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.path());
    for e in entries {
        let path = e.path();
        let kind = e.file_type()?;
        if kind.is_dir() {
            find_archives(&path, out)?;
        } else if path.is_file()
            && path
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("bcsar") || x.eq_ignore_ascii_case("bfsar"))
        {
            out.push(path);
        }
    }
    Ok(())
}

/// Keys for prefixes, counted next to the commands they modify.
const PREFIX_IF: u16 = 0xa2;

#[derive(Default)]
struct Counts {
    sites: BTreeSet<(usize, u32, u32)>,
    sequences: BTreeSet<(usize, u32, u32)>,
    archives: BTreeSet<usize>,
}

/// Runs `census` and returns the report.
pub(crate) fn run(dir: &Path, as_json: bool) -> Result<String, String> {
    let mut paths = Vec::new();
    find_archives(dir, &mut paths).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut table: BTreeMap<u16, Counts> = BTreeMap::new();
    let mut sequences = BTreeSet::new();
    let mut sites = BTreeSet::new();
    let mut skipped = Vec::new();
    let mut problems = 0;
    let mut unread = 0;
    for (a, path) in paths.iter().enumerate() {
        let archive = match std::fs::read(path)
            .map_err(|e| e.to_string())
            .and_then(|b| SoundArchive::from_bytes(&b).map_err(|e| e.to_string()))
        {
            Ok(x) => x,
            Err(e) => {
                skipped.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        let mut parsed: BTreeMap<u32, Option<Sequence>> = BTreeMap::new();
        for sound in &archive.info().sounds {
            let Some(info) = sound.sequence() else {
                continue;
            };
            let start = info.start_offset();
            if !sequences.insert((a, sound.file_id, start)) {
                continue;
            }
            let seq = parsed.entry(sound.file_id).or_insert_with(|| {
                archive
                    .file_data(sound.file_id)
                    .ok()
                    .and_then(|d| Sequence::from_bytes(d).ok())
            });
            let Some(seq) = seq else {
                sequences.remove(&(a, sound.file_id, start));
                unread += 1;
                continue;
            };
            let listing = disassemble(seq.data(), seq.data_endian(), start, "", &[]);
            problems += listing.problems.len();
            for (pc, ev) in &listing.commands {
                sites.insert((a, sound.file_id, *pc));
                let mut codes = vec![command_code(&ev.command)];
                if ev.conditional {
                    codes.push(PREFIX_IF);
                }
                codes.extend(ev.arg_mode.map(|m| match m {
                    ArgMode::Random => 0xa0,
                    ArgMode::Variable => 0xa1,
                }));
                codes.extend(ev.time_mode.map(|m| match m {
                    TimeMode::Time => 0xa3,
                    TimeMode::Random => 0xa4,
                    TimeMode::Variable => 0xa5,
                }));
                for code in codes {
                    let c = table.entry(code).or_default();
                    c.sites.insert((a, sound.file_id, *pc));
                    c.sequences.insert((a, sound.file_id, start));
                    c.archives.insert(a);
                }
            }
        }
    }
    for s in &skipped {
        eprintln!("warning: skipped {s}");
    }
    if unread > 0 {
        eprintln!("warning: {unread} sequence sounds could not be read");
    }
    if problems > 0 {
        eprintln!("warning: {problems} places could not be followed; see `sarkit disasm`");
    }
    let name = |code: u16| match code {
        0xa0 => "_r prefix".to_string(),
        0xa1 => "_v prefix".to_string(),
        PREFIX_IF => "_if prefix".to_string(),
        0xa3 => "_t prefix".to_string(),
        0xa4 => "_tr prefix".to_string(),
        0xa5 => "_tv prefix".to_string(),
        _ => code_name(code),
    };
    let code_text = |code: u16| {
        if code > 0xff {
            format!("0xf0 0x{:02x}", code & 0xff)
        } else {
            format!("0x{code:02x}")
        }
    };
    let archives = paths.len() - skipped.len();
    if as_json {
        let rows: Vec<_> = table
            .iter()
            .map(|(&code, c)| {
                json!({
                    "code": code_text(code),
                    "name": name(code),
                    "sites": c.sites.len(),
                    "sequences": c.sequences.len(),
                    "archives": c.archives.len(),
                })
            })
            .collect();
        let value = json!({
            "archives": archives,
            "sequences": sequences.len(),
            "sites": sites.len(),
            "skipped": skipped,
            "commands": rows,
        });
        let mut s = serde_json::to_string_pretty(&value).unwrap_or_default();
        s.push('\n');
        return Ok(s);
    }
    let mut s = String::new();
    let _ = writeln!(
        s,
        "{archives} archives, {} sequences, {} command sites",
        sequences.len(),
        sites.len()
    );
    let _ = writeln!(
        s,
        "{:<9}  {:<16}  {:>7}  {:>9}  {:>8}",
        "code", "name", "sites", "sequences", "archives"
    );
    for (&code, c) in &table {
        let _ = writeln!(
            s,
            "{:<9}  {:<16}  {:>7}  {:>9}  {:>8}",
            code_text(code),
            name(code),
            c.sites.len(),
            c.sequences.len(),
            c.archives.len()
        );
    }
    Ok(s)
}
