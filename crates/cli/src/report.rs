//! Text and JSON reports for `info`, `list` and `tree`.

use std::fmt::Write;

use sarkit_format::common::item_type;
use sarkit_format::sar::info::{FileLocation, SoundDetail, SoundInfo};
use sarkit_format::{ItemId, SoundArchive, SoundKind, WaveSoundSet};
use serde_json::{Value, json};

fn kind_name(kind: SoundKind) -> &'static str {
    match kind {
        SoundKind::Sequence => "sequence",
        SoundKind::Stream => "stream",
        SoundKind::Wave => "wave",
    }
}

fn pretty(value: &Value) -> String {
    let mut s = serde_json::to_string_pretty(value).unwrap_or_default();
    s.push('\n');
    s
}

fn name_of(archive: &SoundArchive, kind: u8, index: usize) -> Option<&str> {
    archive.name(ItemId::new(kind, index as u32))
}

fn file_json(archive: &SoundArchive, file_id: u32) -> Value {
    let (location, path) = match archive.file(file_id).map(|f| &f.location) {
        Some(FileLocation::Internal(_)) if archive.file_data(file_id).is_ok() => ("internal", None),
        Some(FileLocation::Internal(_) | FileLocation::None { .. })
            if archive.added_group_file(file_id).is_some() =>
        {
            let group = archive.added_group_file(file_id).map(|(g, _)| g);
            let name = group.and_then(|g| archive.name(ItemId::new(item_type::GROUP, g)));
            ("group", name.map(String::from))
        }
        Some(FileLocation::External(_)) => (
            "external",
            archive
                .file(file_id)
                .and_then(|f| f.location.external_path())
                .map(|p| String::from_utf8_lossy(p).into_owned()),
        ),
        Some(_) => ("empty", None),
        None => ("missing", None),
    };
    json!({ "id": file_id, "location": location, "path": path })
}

fn counts(archive: &SoundArchive) -> Value {
    let info = archive.info();
    json!({
        "files": info.files.len(),
        "sounds": info.sounds.len(),
        "banks": info.banks.len(),
        "wave_archives": info.wave_archives.len(),
    })
}

fn counts_line(archive: &SoundArchive, name: &str) -> String {
    let info = archive.info();
    format!(
        "{name}: {} files, {} sounds, {} banks, {} wave archives\n",
        info.files.len(),
        info.sounds.len(),
        info.banks.len(),
        info.wave_archives.len()
    )
}

/// The summary for `info`.
pub(crate) fn info(archive: &SoundArchive, name: &str, as_json: bool) -> String {
    let info = archive.info();
    let header = archive.header();
    let magic = String::from_utf8_lossy(&header.magic).into_owned();
    let version = header
        .version_parts()
        .map(|(a, b, c)| format!("{a}.{b}.{c}"))
        .unwrap_or_else(|| format!("0x{:08x}", header.version));
    let endian = match header.endian {
        sarkit_format::Endian::Little => "little",
        sarkit_format::Endian::Big => "big",
    };
    let mut by_kind = [0usize; 3];
    for s in &info.sounds {
        by_kind[s.kind() as usize] += 1;
    }
    let (mut internal, mut external, mut in_groups, mut empty) = (0, 0, 0, 0);
    for (i, f) in info.files.iter().enumerate() {
        match f.location {
            FileLocation::External(_) => external += 1,
            FileLocation::Internal(_) if archive.file_data(i as u32).is_ok() => internal += 1,
            _ if archive.added_group_file(i as u32).is_some() => in_groups += 1,
            _ => empty += 1,
        }
    }
    let names = archive.strg().map(|s| s.len());
    let value = json!({
        "archive": name,
        "format": magic,
        "version": version,
        "endian": endian,
        "names": names,
        "sounds": {
            "total": info.sounds.len(),
            "sequence": by_kind[SoundKind::Sequence as usize],
            "wave": by_kind[SoundKind::Wave as usize],
            "stream": by_kind[SoundKind::Stream as usize],
        },
        "sound_groups": info.sound_groups.len(),
        "banks": info.banks.len(),
        "wave_archives": info.wave_archives.len(),
        "groups": info.groups.len(),
        "players": info.players.len(),
        "files": {
            "total": info.files.len(),
            "internal": internal,
            "external": external,
            "group": in_groups,
            "empty": empty,
        },
    });
    if as_json {
        return pretty(&value);
    }
    let mut s = String::new();
    let _ = writeln!(s, "archive        {name}");
    let _ = writeln!(s, "format         {magic} {version}, {endian}-endian");
    let _ = writeln!(
        s,
        "names          {}",
        names.map_or("none".to_string(), |n| n.to_string())
    );
    let _ = writeln!(
        s,
        "sounds         {} ({} sequence, {} wave, {} stream)",
        info.sounds.len(),
        by_kind[SoundKind::Sequence as usize],
        by_kind[SoundKind::Wave as usize],
        by_kind[SoundKind::Stream as usize]
    );
    let _ = writeln!(s, "sound groups   {}", info.sound_groups.len());
    let _ = writeln!(s, "banks          {}", info.banks.len());
    let _ = writeln!(s, "wave archives  {}", info.wave_archives.len());
    let _ = writeln!(s, "groups         {}", info.groups.len());
    let _ = writeln!(s, "players        {}", info.players.len());
    let groups = match in_groups {
        0 => String::new(),
        n => format!("{n} in group files, "),
    };
    let _ = writeln!(
        s,
        "files          {} ({internal} internal, {external} external, {groups}{empty} empty)",
        info.files.len()
    );
    s
}

fn bank_indices(sound: &SoundInfo) -> Vec<u32> {
    sound.sequence().map_or_else(Vec::new, |seq| {
        seq.banks
            .iter()
            .filter(|b| b.kind() == item_type::BANK)
            .map(|b| b.index())
            .collect()
    })
}

/// The sound list for `list`.
pub(crate) fn list(archive: &SoundArchive, name: &str, as_json: bool) -> String {
    let sounds = &archive.info().sounds;
    let rows: Vec<Value> = sounds
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let seq = s.sequence();
            json!({
                "index": i,
                "id": ItemId::new(item_type::SOUND, i as u32).0,
                "kind": kind_name(s.kind()),
                "name": name_of(archive, item_type::SOUND, i),
                "file_id": s.file_id,
                "start_offset": seq.map(|q| q.start_offset()),
                "track_mask": seq.map(|_| s.track_mask()),
                "banks": seq.map(|_| bank_indices(s)),
            })
        })
        .collect();
    if as_json {
        return pretty(&json!({ "archive": name, "counts": counts(archive), "sounds": rows }));
    }
    let mut s = counts_line(archive, name);
    let width = rows
        .iter()
        .filter_map(|r| r["name"].as_str())
        .map(str::len)
        .max()
        .unwrap_or(4)
        .max(4);
    let _ = writeln!(
        s,
        "{:>5}  {:<8}  {:<width$}  {:>5}  {:>7}  {:>6}  banks",
        "index", "kind", "name", "file", "start", "mask"
    );
    for r in &rows {
        let hex = |v: &Value, digits: usize| {
            v.as_u64()
                .map_or("-".to_string(), |n| format!("0x{n:0digits$x}"))
        };
        let banks = r["banks"].as_array().map_or("-".to_string(), |b| {
            b.iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join(",")
        });
        let _ = writeln!(
            s,
            "{:>5}  {:<8}  {:<width$}  {:>5}  {:>7}  {:>6}  {}",
            r["index"].to_string(),
            r["kind"].as_str().unwrap_or("?"),
            r["name"].as_str().unwrap_or("-"),
            r["file_id"].to_string(),
            hex(&r["start_offset"], 1),
            hex(&r["track_mask"], 4),
            if banks.is_empty() { "-" } else { &banks },
        );
    }
    s
}

fn warc_json(archive: &SoundArchive, id: ItemId) -> Value {
    let index = id.index() as usize;
    json!({
        "index": index,
        "name": name_of(archive, item_type::WAVE_ARCHIVE, index),
        "file": archive.wave_archive_file(id).map(|f| file_json(archive, f)),
    })
}

/// The wave archives a wave sound's notes play from, in first-use order.
fn wave_sound_archives(archive: &SoundArchive, file_id: u32, index: u32) -> Vec<ItemId> {
    let Ok(set) = archive
        .stored_file(file_id)
        .map_err(|_| ())
        .and_then(|d| WaveSoundSet::from_bytes(d).map_err(|_| ()))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for note in set
        .sounds
        .get(index as usize)
        .map_or(&[][..], |s| &s.notes[..])
    {
        if let Some(w) = set.waves.get(note.wave as usize) {
            if !out.contains(&w.archive) {
                out.push(w.archive);
            }
        }
    }
    out
}

fn sound_tree(archive: &SoundArchive, index: usize, sound: &SoundInfo) -> Value {
    let mut node = json!({
        "index": index,
        "name": name_of(archive, item_type::SOUND, index),
        "kind": kind_name(sound.kind()),
        "file": file_json(archive, sound.file_id),
    });
    if let Some(seq) = sound.sequence() {
        let banks: Vec<Value> = seq
            .banks
            .iter()
            .map(|&id| {
                let bank = archive.bank(id);
                json!({
                    "index": id.index(),
                    "name": name_of(archive, item_type::BANK, id.index() as usize),
                    "file": bank.map(|b| file_json(archive, b.file_id)),
                    "wave_archives": bank
                        .and_then(|b| b.wave_archives.as_ref())
                        .map(|w| w.iter().map(|&w| warc_json(archive, w)).collect::<Vec<_>>()),
                })
            })
            .collect();
        node["banks"] = json!(banks);
    }
    if let SoundDetail::Wave(wave) = &sound.detail {
        node["wave_archives"] = json!(
            wave_sound_archives(archive, sound.file_id, wave.index)
                .into_iter()
                .map(|w| warc_json(archive, w))
                .collect::<Vec<_>>()
        );
    }
    node
}

fn push_file(s: &mut String, indent: usize, label: &str, file: &Value) {
    let text = match (file["id"].as_u64(), file["location"].as_str()) {
        (Some(id), Some("internal")) => format!("file {id}"),
        (Some(id), Some("external")) => {
            format!(
                "file {id} (external: {})",
                file["path"].as_str().unwrap_or("?")
            )
        }
        (Some(id), Some("group")) => {
            format!(
                "file {id} (in group {})",
                file["path"].as_str().unwrap_or("?")
            )
        }
        (Some(id), Some(other)) => format!("file {id} ({other})"),
        _ => "no file".to_string(),
    };
    let _ = writeln!(s, "{:indent$}{label}  {text}", "");
}

fn push_warcs(s: &mut String, indent: usize, warcs: &Value) {
    for w in warcs.as_array().into_iter().flatten() {
        let label = format!(
            "wave archive {} {}",
            w["index"],
            w["name"].as_str().unwrap_or("-")
        );
        push_file(s, indent, &label, &w["file"]);
    }
}

/// The sound → bank → wave archive → file view for `tree`.
pub(crate) fn tree(
    archive: &SoundArchive,
    only: Option<&str>,
    as_json: bool,
) -> Result<String, String> {
    let sounds = &archive.info().sounds;
    let selected: Vec<(usize, &SoundInfo)> = match only {
        Some(name) => {
            let (i, s) = archive
                .sound_by_name(name)
                .ok_or_else(|| format!("no sound named `{name}`"))?;
            vec![(i as usize, s)]
        }
        None => sounds.iter().enumerate().collect(),
    };
    let nodes: Vec<Value> = selected
        .iter()
        .map(|&(i, s)| sound_tree(archive, i, s))
        .collect();
    if as_json {
        return Ok(pretty(&json!(nodes)));
    }
    let mut s = String::new();
    for n in &nodes {
        let label = format!(
            "{} {}  {}",
            n["index"],
            n["name"].as_str().unwrap_or("-"),
            n["kind"].as_str().unwrap_or("?")
        );
        push_file(&mut s, 0, &label, &n["file"]);
        for b in n["banks"].as_array().into_iter().flatten() {
            let label = format!("bank {} {}", b["index"], b["name"].as_str().unwrap_or("-"));
            push_file(&mut s, 2, &label, &b["file"]);
            push_warcs(&mut s, 4, &b["wave_archives"]);
        }
        push_warcs(&mut s, 2, &n["wave_archives"]);
    }
    Ok(s)
}
