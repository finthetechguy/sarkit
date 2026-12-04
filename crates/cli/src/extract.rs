//! `extract`: writes each file stored in an archive to its own file.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;
use std::path::Path;

use sarkit_format::common::item_type;
use sarkit_format::sar::info::FileLocation;
use sarkit_format::{FileKind, Group, ItemId, SoundArchive};

/// File extension for a file's magic, such as `bcbnk` or `bfseq`.
fn extension(data: &[u8]) -> String {
    let Some(magic) = data.get(..4).and_then(|m| <[u8; 4]>::try_from(m).ok()) else {
        return "bin".into();
    };
    if FileKind::from_magic(magic).is_none() {
        return "bin".into();
    }
    let family = match magic[0] {
        b'F' => 'f',
        _ => 'c',
    };
    let tail = String::from_utf8_lossy(&magic[1..]).to_ascii_lowercase();
    format!("b{family}{tail}")
}

/// Keeps letters, digits, `_`, `-` and `.`, so a name is a safe file name.
fn sanitize(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '-' | '.' => c,
            _ => '_',
        })
        .collect();
    match s.trim_start_matches('.') {
        "" => "_".into(),
        t => t.into(),
    }
}

/// Names of the items that use each file, best first.
fn file_names(archive: &SoundArchive) -> BTreeMap<u32, Vec<String>> {
    let info = archive.info();
    let mut names: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    let mut add = |file: u32, kind: u8, index: usize| {
        if let Some(n) = archive.name(ItemId::new(kind, index as u32)) {
            names.entry(file).or_default().push(n.to_string());
        }
    };
    for (i, b) in info.banks.iter().enumerate() {
        add(b.file_id, item_type::BANK, i);
    }
    for (i, w) in info.wave_archives.iter().enumerate() {
        add(w.fields[0], item_type::WAVE_ARCHIVE, i);
    }
    for (i, g) in info.groups.iter().enumerate() {
        add(g.fields[0], item_type::GROUP, i);
    }
    for (i, g) in info.sound_groups.iter().enumerate() {
        for &f in g.file_ids.iter().flatten() {
            add(f, item_type::SOUND_GROUP, i);
        }
    }
    for (i, s) in info.sounds.iter().enumerate() {
        add(s.file_id, item_type::SOUND, i);
    }
    names
}

/// Files of the item with this name.
fn item_files(archive: &SoundArchive, name: &str) -> Option<Vec<u32>> {
    let id = archive.find(name)?;
    let info = archive.info();
    let i = id.index() as usize;
    Some(match id.kind() {
        item_type::SOUND => vec![info.sounds.get(i)?.file_id],
        item_type::BANK => vec![info.banks.get(i)?.file_id],
        item_type::WAVE_ARCHIVE => vec![info.wave_archives.get(i)?.fields[0]],
        item_type::GROUP => vec![info.groups.get(i)?.fields[0]],
        item_type::SOUND_GROUP => info.sound_groups.get(i)?.file_ids.clone()?,
        _ => return None,
    })
}

/// Files that have no data of their own but are stored inside a group, with that group's file ID.
fn group_only(archive: &SoundArchive) -> BTreeMap<u32, u32> {
    let mut out = BTreeMap::new();
    for g in &archive.info().groups {
        let Some(group) = archive
            .file_data(g.fields[0])
            .ok()
            .and_then(|d| Group::from_bytes(d).ok())
        else {
            continue;
        };
        for e in &group.entries {
            if e.data.is_some() && archive.file_data(e.file_id).is_err() {
                out.insert(e.file_id, g.fields[0]);
            }
        }
    }
    out
}

/// Runs `extract` and returns the report.
pub(crate) fn run(
    archive: &SoundArchive,
    out: &Path,
    only: Option<&str>,
) -> Result<String, String> {
    let info = archive.info();
    let ids: Vec<u32> = match only {
        Some(name) => item_files(archive, name).ok_or_else(|| format!("no item named `{name}`"))?,
        None => (0..info.files.len() as u32).collect(),
    };
    let names = file_names(archive);
    let in_groups = group_only(archive);
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut used = HashSet::new();
    let (mut written, mut skipped) = (0, 0);
    let mut report = String::new();
    for id in ids {
        let Some(file) = archive.file(id) else {
            return Err(format!("file {id} is not in the file table"));
        };
        let mut from = None;
        let data = match (&file.location, archive.file_data(id)) {
            (_, Ok(data)) => data,
            (FileLocation::Internal(_) | FileLocation::None { .. }, Err(_))
                if archive.added_group_file(id).is_some() =>
            {
                let (group, data) = archive.added_group_file(id).unwrap_or_default();
                from = archive.name(ItemId::new(item_type::GROUP, group));
                data
            }
            (FileLocation::External(_), _) => {
                let path = file.location.external_path().unwrap_or_default();
                let path = String::from_utf8_lossy(path);
                let _ = writeln!(report, "file {id:>4}  external: {path} (not written)");
                skipped += 1;
                continue;
            }
            _ => {
                let note = match in_groups.get(&id) {
                    Some(group) => format!("stored only inside group file {group}"),
                    None => "no data".to_string(),
                };
                let _ = writeln!(report, "file {id:>4}  {note} (not written)");
                skipped += 1;
                continue;
            }
        };
        let base = names
            .get(&id)
            .and_then(|n| n.first())
            .map_or_else(|| format!("FILE_{id}"), |n| sanitize(n));
        let ext = extension(data);
        let mut name = format!("{base}.{ext}");
        if !used.insert(name.to_ascii_lowercase()) {
            name = format!("{base}_{id}.{ext}");
            used.insert(name.to_ascii_lowercase());
        }
        let path = out.join(&name);
        std::fs::write(&path, data).map_err(|e| format!("{}: {e}", path.display()))?;
        match from {
            Some(group) => {
                let _ = writeln!(report, "file {id:>4}  {name} (from group file {group})");
            }
            None => {
                let _ = writeln!(report, "file {id:>4}  {name}");
            }
        }
        written += 1;
    }
    let _ = writeln!(
        report,
        "wrote {written} files to {}, skipped {skipped}",
        out.display()
    );
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions() {
        assert_eq!(extension(b"CSEQ...."), "bcseq");
        assert_eq!(extension(b"FBNK...."), "bfbnk");
        assert_eq!(extension(b"CWSD"), "bcwsd");
        assert_eq!(extension(b"XXXX"), "bin");
        assert_eq!(extension(b"CS"), "bin");
    }

    #[test]
    fn sanitizing() {
        assert_eq!(sanitize("BGM_CTR_MSET"), "BGM_CTR_MSET");
        assert_eq!(sanitize("../a/b c"), "_a_b_c");
        assert_eq!(sanitize("..."), "_");
        assert_eq!(sanitize(""), "_");
    }
}
