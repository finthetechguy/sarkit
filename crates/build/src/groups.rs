//! Group files kept outside an archive, found by the name of their group.

use std::path::{Path, PathBuf};

use sarkit_format::common::{ItemId, item_type};
use sarkit_format::sar::ArchiveItems;
use sarkit_format::{Flavor, SoundArchive};

use crate::compile::{BuildError, err};

/// The file name of group `index` of `archive` when it is kept outside the archive: the group's name, or
/// `GROUP_<index>` for a group with no name, with the extension of the archive's family.
pub fn file_name(archive: &SoundArchive, index: u32) -> String {
    let name = archive
        .name(ItemId::new(item_type::GROUP, index))
        .map_or_else(|| format!("GROUP_{index}"), crate::unpack::file_name);
    let ext = match archive.header().flavor() {
        Some(Flavor::Ctr) => "bcgrp",
        _ => "bfgrp",
    };
    format!("{name}.{ext}")
}

/// Adds each group kept outside `archive` that has a file in `dir` and was not added yet, and returns the paths read.
pub fn load_dir(archive: &mut SoundArchive, dir: &Path) -> Result<Vec<PathBuf>, BuildError> {
    let wanted: Vec<u32> = archive
        .outside_groups()
        .filter(|i| !archive.added_groups().contains_key(i))
        .collect();
    let mut read = Vec::new();
    for i in wanted {
        let path = dir.join(file_name(archive, i));
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(err(format!("{}: {e}", path.display()))),
        };
        archive
            .add_group(i, &bytes)
            .map_err(|e| err(format!("{}: {e}", path.display())))?;
        read.push(path);
    }
    Ok(read)
}

/// Adds the group file at `path` to the group of `archive` that has the file's name.
pub fn load_file(archive: &mut SoundArchive, path: &Path) -> Result<(), BuildError> {
    let what = path.display();
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| err(format!("{what}: the file name is not a group name")))?;
    let id = archive
        .find(name)
        .filter(|id| id.kind() == item_type::GROUP)
        .ok_or_else(|| err(format!("{what}: the archive has no group named `{name}`")))?;
    let bytes = std::fs::read(path).map_err(|e| err(format!("{what}: {e}")))?;
    archive
        .add_group(id.index(), &bytes)
        .map_err(|e| err(format!("{what}: {e}")))
}

/// Reads the archive at `path`, with the group files in `groups` and those kept outside it next to it.
pub fn open(path: &Path, groups: &[PathBuf]) -> Result<SoundArchive, BuildError> {
    let what = path.display();
    let bytes = std::fs::read(path).map_err(|e| err(format!("{what}: {e}")))?;
    let mut archive = SoundArchive::from_bytes(&bytes).map_err(|e| err(format!("{what}: {e}")))?;
    for g in groups {
        load_file(&mut archive, g)?;
    }
    load_dir(&mut archive, path.parent().unwrap_or(Path::new(".")))?;
    Ok(archive)
}

/// The file names of the groups kept outside `archive` that were not added to it.
pub fn missing(archive: &SoundArchive) -> Vec<String> {
    archive
        .outside_groups()
        .filter(|i| !archive.added_groups().contains_key(i))
        .map(|i| file_name(archive, i))
        .collect()
}

/// The items of `archive`, with an error that names the group files not found.
pub fn items(archive: &SoundArchive) -> Result<ArchiveItems, BuildError> {
    ArchiveItems::from_archive(archive).map_err(|e| {
        let missing = missing(archive);
        match missing.is_empty() {
            true => err(e.to_string()),
            false => err(format!(
                "{e} (group files not found: {})",
                missing.join(", ")
            )),
        }
    })
}
