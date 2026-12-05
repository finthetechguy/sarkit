//! Changing some sounds of a finished archive, and keeping the rest of it as it is.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use sarkit_convert::{audio, bank_toml, sf2_import};
use sarkit_format::common::{ItemId, item_type};
use sarkit_format::grp::Dependency;
use sarkit_format::sar::info::{SoundDetail, SoundInfo, option_bit};
use sarkit_format::sar::{ArchiveFile, ArchiveItems, GroupFile, Named};
use sarkit_format::seq::event::{Command, decode};
use sarkit_format::stm::{PREFETCH_BLOCKS, StreamInfo, StreamPrefetch, StreamSpec, Track};
use sarkit_format::wav::{Codec, WaveSpec};
use sarkit_format::{
    Bank, FileKind, Flavor, Sequence, SoundArchive, Stream, Wave, WaveArchive, WaveSoundSet,
};

use crate::cache::Cache;
use crate::compile::{
    BuildError, alloc_tracks, compile_sequence_file, err, ext, read, resolve_toml_waves, stream_ext,
};

/// A new sound, made like an existing one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addition {
    /// Name of the new sound.
    pub name: String,
    /// The sound whose settings, banks and groups the new one copies.
    pub like: String,
    /// The file the new sound plays.
    pub source: PathBuf,
}

/// What to change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PatchOptions {
    /// Items to give a new source, by name.
    pub replace: Vec<(String, PathBuf)>,
    /// Sounds to add.
    pub add: Vec<Addition>,
    /// Folder that the archive's stream paths count from, to keep the settings of replaced streams.
    pub external_root: Option<PathBuf>,
    /// Refuse a patch that makes any file or group load larger.
    pub strict_size: bool,
}

/// A patched archive.
#[derive(Debug, Clone)]
pub struct Patched {
    /// The items before the patch.
    pub before: ArchiveItems,
    /// The items after the patch.
    pub after: ArchiveItems,
    /// The new archive.
    pub archive: Vec<u8>,
    /// New stream files, by the path the archive stores.
    pub streams: Vec<(String, Vec<u8>)>,
    /// Changed group files kept outside the archive, by file name.
    pub groups: Vec<(String, Vec<u8>)>,
    /// Things to know about the result.
    pub warnings: Vec<String>,
    /// How the sizes of files and group loads changed.
    pub report: SizeReport,
}

fn file_data(items: &ArchiveItems, id: u32) -> Option<&[u8]> {
    match items.files.get(id as usize)? {
        ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d) => Some(d),
        _ => None,
    }
}

fn set_file_data(items: &mut ArchiveItems, id: u32, bytes: Vec<u8>) {
    if let Some(ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d)) =
        items.files.get_mut(id as usize)
    {
        *d = bytes;
    }
}

fn sound_index(items: &ArchiveItems, name: &str) -> Option<usize> {
    items
        .sounds
        .iter()
        .position(|s| s.name.as_deref() == Some(name))
}

fn bank_index(items: &ArchiveItems, name: &str) -> Option<usize> {
    items
        .banks
        .iter()
        .position(|s| s.name.as_deref() == Some(name))
}

fn name_of(items: &ArchiveItems, i: usize) -> String {
    items.sounds[i]
        .name
        .clone()
        .unwrap_or_else(|| format!("sound {i}"))
}

/// Patches the archive `bytes`.
pub fn patch(bytes: &[u8], options: &PatchOptions, cache: &Cache) -> Result<Patched, BuildError> {
    let archive = SoundArchive::from_bytes(bytes).map_err(|e| err(format!("archive: {e}")))?;
    patch_archive(&archive, options, cache)
}

/// Patches a parsed archive, with the group files kept outside it added.
pub fn patch_archive(
    archive: &SoundArchive,
    options: &PatchOptions,
    cache: &Cache,
) -> Result<Patched, BuildError> {
    let before = crate::groups::items(archive).map_err(|e| err(format!("archive: {}", e.0)))?;
    let mut items = before.clone();
    let mut streams = Vec::new();
    let mut warnings = Vec::new();
    let here = Path::new("");

    let mut seen = BTreeSet::new();
    for (name, source) in &options.replace {
        if !seen.insert(name.as_str()) {
            return Err(err(format!("`{name}` is replaced twice")));
        }
        if let Some(i) = sound_index(&items, name) {
            match &items.sounds[i].item.detail {
                SoundDetail::Sequence(_) => {
                    replace_sequence(&mut items, i, source, cache, &mut warnings)?
                }
                SoundDetail::Wave(_) => replace_wave(&mut items, i, source, cache, &mut warnings)?,
                SoundDetail::Stream(_) => streams.push(replace_stream(
                    &mut items,
                    i,
                    source,
                    options,
                    &mut warnings,
                )?),
            }
        } else if let Some(b) = bank_index(&items, name) {
            replace_bank(&mut items, b, source, here, cache, &mut warnings)?;
        } else {
            return Err(err(format!("there is no sound or bank named `{name}`")));
        }
    }

    for a in &options.add {
        let taken = items
            .sounds
            .iter()
            .map(|x| &x.name)
            .chain(items.sound_groups.iter().map(|x| &x.name))
            .chain(items.banks.iter().map(|x| &x.name))
            .chain(items.wave_archives.iter().map(|x| &x.name))
            .chain(items.groups.iter().map(|x| &x.name))
            .chain(items.players.iter().map(|x| &x.name))
            .any(|n| n.as_deref() == Some(a.name.as_str()));
        if taken {
            return Err(err(format!("the name `{}` is already used", a.name)));
        }
        let like = sound_index(&items, &a.like)
            .ok_or_else(|| err(format!("there is no sound named `{}` to copy", a.like)))?;
        if let Some(s) = add_sound(&mut items, like, a, options, cache, &mut warnings)? {
            streams.push(s);
        }
    }
    if !options.add.is_empty() {
        if !items.string_table {
            warnings
                .push("the archive has no names, so the names of new sounds are not stored".into());
        }
        warnings.push(
            "game code knows sounds only by the IDs it was built with, so a game plays a new sound only if its code or data is changed to use the new ID"
                .into(),
        );
    }

    // New files are made as 3DS files, so a Wii U archive gets them in its own family.
    let flavor = items.flavor;
    for (id, f) in items.files.iter_mut().enumerate() {
        if let ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d) = f {
            *d = crate::flavor::convert(std::mem::take(d), flavor)
                .map_err(|e| err(format!("file {id}: {e}")))?;
        }
    }
    // A group's own copy of a replaced file would keep the old data.
    let changed: Vec<u32> = (0..items.files.len() as u32)
        .filter(|&id| before.files.get(id as usize) != items.files.get(id as usize))
        .collect();
    let specs = items.files.iter_mut().filter_map(|f| match f {
        ArchiveFile::Group(spec) => Some(spec),
        _ => None,
    });
    for spec in specs.chain(items.outside_groups.values_mut()) {
        for id in &changed {
            spec.copies.remove(id);
        }
    }
    let built = items.build().map_err(|e| err(format!("archive: {e}")))?;
    let bytes = archive
        .to_bytes()
        .map_err(|e| err(format!("archive: {e}")))?;
    let new_bytes = built.to_bytes().map_err(|e| err(format!("archive: {e}")))?;
    let mut groups = Vec::new();
    for (&gi, g) in built.added_groups() {
        let name = crate::groups::file_name(&built, gi);
        let new = g.to_bytes().map_err(|e| err(format!("{name}: {e}")))?;
        let old = archive.added_groups().get(&gi).map(|g| g.to_bytes());
        if !matches!(old, Some(Ok(old)) if old == new) {
            groups.push((name, new));
        }
    }
    let report = report(archive, &bytes, &built, &new_bytes)?;
    let archive = new_bytes;
    if options.strict_size {
        let grown: Vec<String> = report
            .files
            .iter()
            .filter(|f| f.after > f.before)
            .map(|f| f.name.clone())
            .chain(
                report
                    .groups
                    .iter()
                    .filter(|g| g.after > g.before)
                    .map(|g| format!("group {}", g.name)),
            )
            .collect();
        if !grown.is_empty() {
            return Err(err(format!(
                "these grow, and strict size checking refuses any growth: {}",
                grown.join(", ")
            )));
        }
    }
    warnings.extend(report.warnings.iter().cloned());
    Ok(Patched {
        before,
        after: items,
        archive,
        streams,
        groups,
        warnings,
        report,
    })
}

/// A group load that grows by more than this percentage of its old size gets a warning.
pub const GROWTH_PERCENT: usize = 2;
/// A group load that grows by more than this many bytes gets a warning.
pub const GROWTH_BYTES: usize = 4096;

/// Heap bytes that loading a file of `size` bytes on its own takes.
pub fn load_cost(size: usize) -> usize {
    size.next_multiple_of(32) + 32
}

/// The size of one file before and after a patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSize {
    /// File ID.
    pub id: u32,
    /// The item that uses the file, as text.
    pub name: String,
    /// Bytes before; 0 for a new file.
    pub before: usize,
    /// Bytes after.
    pub after: usize,
}

/// The heap bytes that loading one group takes, before and after a patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupSize {
    /// The group's name.
    pub name: String,
    /// Bytes before.
    pub before: usize,
    /// Bytes after.
    pub after: usize,
}

/// How a patch changed the sizes of an archive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SizeReport {
    /// Archive bytes before.
    pub archive_before: usize,
    /// Archive bytes after.
    pub archive_after: usize,
    /// Each file whose data changed.
    pub files: Vec<FileSize>,
    /// Each group.
    pub groups: Vec<GroupSize>,
    /// Group loads that grew past the limits.
    pub warnings: Vec<String>,
}

fn signed(before: usize, after: usize) -> String {
    match after >= before {
        true => format!("+{}", after - before),
        false => format!("-{}", before - after),
    }
}

impl std::fmt::Display for SizeReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(
            f,
            "archive  {} -> {} bytes ({})",
            self.archive_before,
            self.archive_after,
            signed(self.archive_before, self.archive_after)
        )?;
        for x in &self.files {
            writeln!(
                f,
                "file {:>4}  {:<32} {:>9} -> {:>9} ({})",
                x.id,
                x.name,
                x.before,
                x.after,
                signed(x.before, x.after)
            )?;
        }
        for g in &self.groups {
            writeln!(
                f,
                "group  {:<32} {:>9} -> {:>9} heap bytes ({})",
                g.name,
                g.before,
                g.after,
                signed(g.before, g.after)
            )?;
        }
        Ok(())
    }
}

/// The name of the first item that uses each file.
fn owners(items: &ArchiveItems) -> Vec<String> {
    let mut out: Vec<Option<String>> = vec![None; items.files.len()];
    let mut set = |id: u32, name: String| {
        if let Some(slot @ None) = out.get_mut(id as usize) {
            *slot = Some(name);
        }
    };
    let label = |kind: &str, name: &Option<String>, i: usize| match name {
        Some(n) => format!("{kind} {n}"),
        None => format!("{kind} {i}"),
    };
    for (i, s) in items.sounds.iter().enumerate() {
        set(s.item.file_id, label("sound", &s.name, i));
    }
    for (i, g) in items.sound_groups.iter().enumerate() {
        for &id in g.item.file_ids.iter().flatten() {
            set(id, label("set", &g.name, i));
        }
    }
    for (i, b) in items.banks.iter().enumerate() {
        set(b.item.file_id, label("bank", &b.name, i));
    }
    for (i, w) in items.wave_archives.iter().enumerate() {
        set(w.item.fields[0], label("wave archive", &w.name, i));
    }
    for (i, g) in items.groups.iter().enumerate() {
        set(g.item.fields[0], label("group", &g.name, i));
    }
    out.into_iter()
        .enumerate()
        .map(|(i, n)| n.unwrap_or_else(|| format!("file {i}")))
        .collect()
}

/// The heap bytes that loading each group of `archive` takes, by group.
fn group_loads(archive: &SoundArchive, items: &ArchiveItems) -> Vec<(String, usize)> {
    let size = |id: u32| archive.file_data(id).map_or(0, <[u8]>::len);
    items
        .groups
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let file = g.item.fields[0];
            let (own, spec) = match items.files.get(file as usize) {
                Some(ArchiveFile::Group(spec)) => (size(file), Some(spec)),
                _ => match archive.added_groups().get(&(i as u32)) {
                    Some(group) => (
                        group.to_bytes().map_or(0, |b| b.len()),
                        items.outside_groups.get(&(i as u32)),
                    ),
                    None => (size(file), None),
                },
            };
            let mut cost = load_cost(own);
            if let Some(spec) = spec {
                cost += spec
                    .files
                    .iter()
                    .filter(|e| !e.embedded)
                    .map(|e| load_cost(size(e.file_id)))
                    .sum::<usize>();
            }
            (g.name.clone().unwrap_or_else(|| format!("group {i}")), cost)
        })
        .collect()
}

/// Compares the archive `before` with the archive `after`, made from it by a patch.
pub fn size_report(before: &[u8], after: &[u8]) -> Result<SizeReport, BuildError> {
    let open = |b: &[u8]| SoundArchive::from_bytes(b).map_err(|e| err(format!("archive: {e}")));
    report(&open(before)?, before, &open(after)?, after)
}

/// Compares two parsed archives, with their group files added, and their bytes.
fn report(
    a0: &SoundArchive,
    before: &[u8],
    a1: &SoundArchive,
    after: &[u8],
) -> Result<SizeReport, BuildError> {
    let items = |a| crate::groups::items(a).map_err(|e| err(format!("archive: {}", e.0)));
    let (i0, i1) = (items(a0)?, items(a1)?);
    let names = owners(&i1);
    let mut files = Vec::new();
    for id in 0..i1.files.len() as u32 {
        let (old, new) = (file_data(&i0, id), file_data(&i1, id));
        if new.is_some() && old != new {
            files.push(FileSize {
                id,
                name: names[id as usize].clone(),
                before: old.map_or(0, <[u8]>::len),
                after: new.map_or(0, <[u8]>::len),
            });
        }
    }
    let old_loads = group_loads(a0, &i0);
    let mut groups = Vec::new();
    let mut warnings = Vec::new();
    for ((name, after), (_, before)) in group_loads(a1, &i1).into_iter().zip(old_loads) {
        let growth = after.saturating_sub(before);
        if growth > GROWTH_BYTES || growth * 100 > before * GROWTH_PERCENT {
            warnings.push(format!(
                "loading group {name} takes {growth} more heap bytes ({before} -> {after}); the games measured had under 3 % of their heap spare"
            ));
        }
        groups.push(GroupSize {
            name,
            before,
            after,
        });
    }
    Ok(SizeReport {
        archive_before: before.len(),
        archive_after: after.len(),
        files,
        groups,
        warnings,
    })
}

/// A `patch.toml` file: replacements and new sounds to apply together.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchFile {
    /// New sources, by item name.
    #[serde(default)]
    pub replace: std::collections::BTreeMap<String, PathBuf>,
    /// New sounds.
    #[serde(default)]
    pub add: Vec<AddEntry>,
    /// Folder that the archive's stream paths count from.
    pub external: Option<PathBuf>,
    /// Refuse any growth.
    #[serde(default)]
    pub strict_size: bool,
}

/// One new sound of a `patch.toml` file.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddEntry {
    /// Name of the new sound.
    pub name: String,
    /// The sound to copy.
    pub like: String,
    /// The file the new sound plays.
    pub source: PathBuf,
}

impl PatchFile {
    /// Reads a `patch.toml` text.
    pub fn from_toml(text: &str) -> Result<Self, BuildError> {
        toml::from_str(text).map_err(|e| err(e.to_string()))
    }

    /// Options for these changes, with paths counted from `base`.
    pub fn options(&self, base: &Path) -> PatchOptions {
        PatchOptions {
            replace: self
                .replace
                .iter()
                .map(|(n, p)| (n.clone(), base.join(p)))
                .collect(),
            add: self
                .add
                .iter()
                .map(|a| Addition {
                    name: a.name.clone(),
                    like: a.like.clone(),
                    source: base.join(&a.source),
                })
                .collect(),
            external_root: self.external.as_ref().map(|e| base.join(e)),
            strict_size: self.strict_size,
        }
    }

    /// Reads a `patch.toml` file; its paths count from its folder.
    pub fn load(path: &Path) -> Result<PatchOptions, BuildError> {
        let text =
            std::fs::read_to_string(path).map_err(|e| err(format!("{}: {e}", path.display())))?;
        let file =
            Self::from_toml(&text).map_err(|e| err(format!("{}: {}", path.display(), e.0)))?;
        Ok(file.options(path.parent().unwrap_or(Path::new(""))))
    }
}

/// The start of each sound that plays sequence file `file`, by sound index.
fn starts(items: &ArchiveItems, file: u32) -> Vec<(usize, u32)> {
    items
        .sounds
        .iter()
        .enumerate()
        .filter(|(_, s)| s.item.file_id == file)
        .filter_map(|(i, s)| match &s.item.detail {
            SoundDetail::Sequence(q) => Some((i, q.start_offset())),
            _ => None,
        })
        .collect()
}

/// The end of the `alloc_track` at `pc`, if one is there.
fn alloc_track_end(seq: &Sequence, pc: u32) -> Option<u32> {
    match decode(seq.data(), pc as usize, seq.data_endian()) {
        Ok((event, next)) if matches!(event.command, Command::AllocTrack(_)) => {
            u32::try_from(next).ok()
        }
        _ => None,
    }
}

/// Where a sound starts, as a label and whether the start skips that label's leading `alloc_track`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LabelStart {
    name: String,
    skips_alloc: bool,
}

fn label_at(seq: &Sequence, offset: u32) -> Option<LabelStart> {
    let named = |l: &sarkit_format::seq::Label, skips_alloc| {
        l.name_str().map(|n| LabelStart {
            name: n.to_string(),
            skips_alloc,
        })
    };
    let exact = seq.labels.iter().find(|l| l.offset == offset);
    exact.and_then(|l| named(l, false)).or_else(|| {
        seq.labels
            .iter()
            .find(|l| alloc_track_end(seq, l.offset) == Some(offset))
            .and_then(|l| named(l, true))
    })
}

/// The start in `seq` that matches `at`: the label, or just past its `alloc_track` when the old start skipped one.
fn start_in(seq: &Sequence, at: &LabelStart) -> Option<u32> {
    let offset = seq.label(&at.name)?.offset;
    match at.skips_alloc {
        true => Some(alloc_track_end(seq, offset).unwrap_or(offset)),
        false => Some(offset),
    }
}

fn set_start(info: &mut SoundInfo, seq: &Sequence, start: u32) {
    if let SoundDetail::Sequence(q) = &mut info.detail {
        q.options.set(option_bit::SEQ_START_OFFSET, start);
        q.alloc_track_flags = alloc_tracks(seq, start);
    }
}

fn replace_sequence(
    items: &mut ArchiveItems,
    i: usize,
    source: &Path,
    cache: &Cache,
    warnings: &mut Vec<String>,
) -> Result<(), BuildError> {
    let name = name_of(items, i);
    let file = items.sounds[i].item.file_id;
    let old = file_data(items, file)
        .and_then(|d| Sequence::from_bytes(d).ok())
        .ok_or_else(|| err(format!("sequence `{name}`: its file cannot be read")))?;
    let new = compile_sequence_file(source, 96, items.flavor, Path::new(""), cache)?;
    let own_start = starts(items, file)
        .into_iter()
        .find(|&(j, _)| j == i)
        .map_or(0, |x| x.1);
    let own_label = label_at(&old, own_start);

    // Each sound that plays the file starts at the label of the same name in the new file.
    let mut moved = Vec::new();
    for (j, start) in starts(items, file) {
        let label = label_at(&old, start);
        let found = label.as_ref().and_then(|l| start_in(&new.sequence, l));
        let new_start = match (found, &new.default_label) {
            (Some(o), _) => o,
            (None, Some(d)) if start == own_start => new.sequence.label(d).map_or(0, |l| l.offset),
            (None, None) if start == own_start && own_label.is_none() => 0,
            _ => {
                return Err(err(format!(
                    "sequence `{}` plays the same file as `{name}` from {}, which the new file has no label for",
                    name_of(items, j),
                    label.map_or_else(
                        || format!("offset {start:#x}"),
                        |l| format!("label `{}`", l.name)
                    ),
                )));
            }
        };
        set_start(&mut items.sounds[j].item, &new.sequence, new_start);
        if j != i {
            moved.push(name_of(items, j));
        }
    }
    if !moved.is_empty() {
        warnings.push(format!(
            "`{name}` shares its file with {}, which now play the new file",
            moved.join(", ")
        ));
    }
    set_file_data(items, file, new.bytes);
    Ok(())
}

/// The codec of wave `k` of a wave archive, or DSP ADPCM if it cannot be read.
fn wave_codec(war: &WaveArchive, k: usize) -> Codec {
    war.wave(k)
        .and_then(Result::ok)
        .and_then(|w| w.codec())
        .unwrap_or(Codec::DspAdpcm)
}

fn encode_wave(source: &Path, codec: Codec, cache: &Cache) -> Result<Vec<u8>, BuildError> {
    let what = source.display().to_string();
    let bytes = std::fs::read(source).map_err(|e| err(format!("{what}: {e}")))?;
    cache.get_or(&format!("wave {codec:?} patch"), &[&bytes], || {
        let a = audio::read(&bytes).map_err(|e| err(format!("{what}: {e}")))?;
        let channels: Vec<&[i16]> = a.channels.iter().map(Vec::as_slice).collect();
        let mut spec = WaveSpec::sound_maker(channels, codec, a.sample_rate);
        spec.loop_points = a.loop_points;
        Wave::build(&spec)
            .and_then(|w| w.to_bytes())
            .map_err(|e| err(format!("{what}: {e}")))
    })
}

fn replace_wave(
    items: &mut ArchiveItems,
    i: usize,
    source: &Path,
    cache: &Cache,
    warnings: &mut Vec<String>,
) -> Result<(), BuildError> {
    let name = name_of(items, i);
    let SoundDetail::Wave(w) = &items.sounds[i].item.detail else {
        unreachable!()
    };
    let index = w.index;
    let set = file_data(items, items.sounds[i].item.file_id)
        .and_then(|d| WaveSoundSet::from_bytes(d).ok())
        .ok_or_else(|| err(format!("wave sound `{name}`: its set file cannot be read")))?;
    let r = *set
        .sound_wave(index as usize)
        .ok_or_else(|| err(format!("wave sound `{name}` plays no wave")))?;
    let warc = items
        .wave_archives
        .get(r.archive.index() as usize)
        .map(|w| w.item.fields[0])
        .ok_or_else(|| err(format!("wave sound `{name}` names a missing wave archive")))?;
    let mut war = file_data(items, warc)
        .and_then(|d| WaveArchive::from_bytes(d).ok())
        .ok_or_else(|| {
            err(format!(
                "wave sound `{name}`: its wave archive cannot be read"
            ))
        })?;
    let k = r.index as usize;
    if k >= war.waves.len() {
        return Err(err(format!("wave sound `{name}` names a missing wave")));
    }
    let others = set
        .sounds
        .iter()
        .enumerate()
        .filter(|&(n, _)| n != index as usize)
        .filter(|&(n, _)| set.sound_wave(n) == Some(&r))
        .count();
    if others > 0 {
        warnings.push(format!(
            "the wave of `{name}` is also played by {others} other sounds of its set"
        ));
    }
    // The last pass skips waves inside a Wii U wave archive, so the new wave is converted here.
    let wave = encode_wave(source, wave_codec(&war, k), cache)?;
    let wave = crate::flavor::convert(wave, items.flavor)
        .map_err(|e| err(format!("wave sound `{name}`: {e}")))?;
    war.waves[k] = Some(wave);
    let bytes = war
        .to_bytes()
        .map_err(|e| err(format!("wave sound `{name}`: {e}")))?;
    set_file_data(items, warc, bytes);
    Ok(())
}

/// Encodes `source` as a stream, with the encoding and settings of the stream at `path` when it is found.
fn encode_stream(
    flavor: Flavor,
    name: &str,
    path: &str,
    source: &Path,
    options: &PatchOptions,
    warnings: &mut Vec<String>,
) -> Result<(Vec<u8>, u16), BuildError> {
    let what = source.display().to_string();
    let bytes = std::fs::read(source).map_err(|e| err(format!("{what}: {e}")))?;
    let a = audio::read(&bytes).map_err(|e| err(format!("{what}: {e}")))?;
    let old = options
        .external_root
        .as_ref()
        .and_then(|r| std::fs::read(r.join(path)).ok())
        .and_then(|b| Stream::from_bytes(&b).ok());
    let (codec, version, volume, pan) = match &old {
        Some(s) => {
            let track = s.tracks.as_ref().and_then(|t| t.first());
            if s.tracks.as_ref().is_some_and(|t| t.len() > 1) {
                warnings.push(format!(
                    "stream `{name}` had {} tracks, and now has one",
                    s.tracks.as_ref().map_or(1, Vec::len)
                ));
            }
            (
                Codec::from_u8(s.info.encoding).unwrap_or(Codec::DspAdpcm),
                s.header.version,
                track.map_or(127, |t| t.volume),
                track.map_or(64, |t| t.pan),
            )
        }
        None => {
            let version =
                crate::flavor::file_version(flavor, FileKind::Stream).unwrap_or(0x0202_0000);
            let (x, y, z) = flavor.version_parts(version);
            warnings.push(format!(
                "stream `{name}`: `{path}` was not found, so it is encoded as DSP ADPCM version {x}.{y}.{z} with one track"
            ));
            (Codec::DspAdpcm, version, 127, 64)
        }
    };
    let channels: Vec<&[i16]> = a.channels.iter().map(Vec::as_slice).collect();
    let count = channels.len() as u16;
    let mut spec = StreamSpec::sound_maker(channels, codec, a.sample_rate);
    spec.loop_points = a.loop_points;
    spec.flavor = flavor;
    spec.version = version;
    spec.tracks = Some(vec![Track {
        volume,
        pan,
        reserved: 0,
        channels: (0..count as u8).collect(),
    }]);
    let stream = Stream::build(&spec)
        .and_then(|s| s.to_bytes())
        .map_err(|e| err(format!("stream `{name}`: {e}")))?;
    Ok((stream, count))
}

/// Writes one track of `channels` channels into a stream sound's settings.
fn set_stream_detail(info: &mut SoundInfo, channels: u16, flavor: Flavor) {
    if let SoundDetail::Stream(d) = &mut info.detail {
        if d.len() < 4 {
            d.resize(4, 0);
        }
        let mut w = sarkit_format::Writer::new(flavor.endian());
        w.u16(1);
        w.u16(channels);
        d[0..4].copy_from_slice(&w.into_inner());
    }
}

fn replace_stream(
    items: &mut ArchiveItems,
    i: usize,
    source: &Path,
    options: &PatchOptions,
    warnings: &mut Vec<String>,
) -> Result<(String, Vec<u8>), BuildError> {
    let name = name_of(items, i);
    let path = match items.files.get(items.sounds[i].item.file_id as usize) {
        Some(ArchiveFile::External(p)) => p.clone(),
        _ => return Err(err(format!("stream `{name}` has no stream file path"))),
    };
    let (bytes, channels) = encode_stream(items.flavor, &name, &path, source, options, warnings)?;
    let prefetch = match items.flavor {
        Flavor::Ctr => None,
        _ => items.sounds[i]
            .item
            .stream_prefetch_file(items.flavor.endian())
            .filter(|&f| file_data(items, f).is_some_and(|d| d.get(1..4) == Some(b"STP"))),
    };
    if let Some(f) = prefetch {
        if let Err(e) = rebuild_prefetch(items, f, &bytes) {
            warnings.push(format!(
                "stream `{name}`: prefetch data (file {f}) still holds the start of the old stream: {e}"
            ));
        }
    }
    set_stream_detail(&mut items.sounds[i].item, channels, items.flavor);
    Ok((path, bytes))
}

/// Makes prefetch file `file` again from the new stream `stream`, with the version and block count of the old one.
fn rebuild_prefetch(items: &mut ArchiveItems, file: u32, stream: &[u8]) -> Result<(), String> {
    let old = file_data(items, file).ok_or("the file has no data")?;
    let old = StreamPrefetch::from_bytes(old).map_err(|e| e.to_string())?;
    let stream = Stream::from_bytes(stream).map_err(|e| e.to_string())?;
    let shape = |i: &StreamInfo| {
        (
            i.region.is_some(),
            i.original_loop.is_some(),
            i.extra.is_some(),
        )
    };
    if shape(&old.info) != shape(&stream.info) {
        return Err("the new stream's version has other settings".into());
    }
    let block = old.info.block_size as usize * usize::from(old.info.channel_count);
    let held = old.prefetch.iter().map(|p| p.data.len()).sum::<usize>();
    let mut blocks = u32::try_from(held.div_ceil(block.max(1))).unwrap_or(u32::MAX);
    // A prefetch file that held a whole short stream says nothing about how many blocks to keep.
    if blocks >= old.info.block_count {
        blocks = blocks.max(PREFETCH_BLOCKS);
    }
    let new = StreamPrefetch::from_stream(&stream, old.header.version, blocks)
        .and_then(|p| p.to_bytes())
        .map_err(|e| e.to_string())?;
    set_file_data(items, file, new);
    Ok(())
}

/// The wave archives of bank `b`: the ones its info lists, or else the ones its waves point at.
fn bank_warcs(items: &ArchiveItems, b: usize) -> Vec<u32> {
    let mut found: Vec<u32> = items.banks[b]
        .item
        .wave_archives
        .iter()
        .flatten()
        .map(|w| w.index())
        .collect();
    if found.is_empty() {
        let bank =
            file_data(items, items.banks[b].item.file_id).and_then(|d| Bank::from_bytes(d).ok());
        for w in bank.iter().flat_map(|k| &k.waves) {
            if w.archive.kind() == item_type::WAVE_ARCHIVE && !found.contains(&w.archive.index()) {
                found.push(w.archive.index());
            }
        }
    }
    found
}

fn replace_bank(
    items: &mut ArchiveItems,
    b: usize,
    source: &Path,
    base: &Path,
    cache: &Cache,
    warnings: &mut Vec<String>,
) -> Result<(), BuildError> {
    let name = items.banks[b].name.clone().unwrap_or_default();
    let what = source.display().to_string();
    let file = items.banks[b].item.file_id;
    let warcs = bank_warcs(items, b);
    let bytes = match ext(source).as_str() {
        "toml" => {
            let text = String::from_utf8(read(base, source)?)
                .map_err(|_| err(format!("{what}: not UTF-8 text")))?;
            let dir = base.join(source);
            let dir = dir.parent().unwrap_or(base);
            let warc = warcs.first().copied();
            let warc_file = warc
                .and_then(|w| items.wave_archives.get(w as usize))
                .map(|w| w.item.fields[0]);
            let mut war = warc_file
                .and_then(|f| file_data(items, f))
                .and_then(|d| WaveArchive::from_bytes(d).ok());
            let default = war.as_ref().map_or(Codec::DspAdpcm, |w| wave_codec(w, 0));
            let flavor = items.flavor;
            let mut added: Vec<(PathBuf, Codec)> = Vec::new();
            let text = resolve_toml_waves(&text, dir, warc, default, |_, path, codec| {
                let war = war
                    .as_mut()
                    .ok_or("the wave archive of the bank cannot be read")?;
                let old = war.waves.len() - added.len();
                if let Some(k) = added.iter().position(|a| *a == (path.clone(), codec)) {
                    return Ok((old + k) as u32);
                }
                // The last pass skips waves inside a Wii U wave archive, so the new wave is converted here.
                let wave = encode_wave(&path, codec, cache).map_err(|e| e.message().to_string())?;
                let wave = crate::flavor::convert(wave, flavor)?;
                war.waves.push(Some(wave));
                added.push((path, codec));
                Ok(war.waves.len() as u32 - 1)
            })
            .map_err(|e| err(format!("{what}: {e}")))?;
            if let (Some(f), Some(war), false) = (warc_file, war, added.is_empty()) {
                let bytes = war
                    .to_bytes()
                    .map_err(|e| err(format!("bank `{name}`: {e}")))?;
                set_file_data(items, f, bytes);
            }
            let bank = bank_toml::from_toml(&text).map_err(|e| err(format!("{what}: {e}")))?;
            bank.to_bytes().map_err(|e| err(format!("{what}: {e}")))?
        }
        "bcbnk" | "bfbnk" => read(base, source)?,
        "sf2" => {
            let &[warc] = warcs.as_slice() else {
                return Err(err(format!(
                    "bank `{name}`: a SoundFont needs the bank to have one wave archive, not {}",
                    warcs.len()
                )));
            };
            let shared =
                (0..items.banks.len()).any(|o| o != b && bank_warcs(items, o).contains(&warc));
            if shared {
                return Err(err(format!(
                    "bank `{name}`: its wave archive is used by other banks too, so a SoundFont cannot replace it"
                )));
            }
            let in_set = (0..items.files.len() as u32)
                .filter_map(|f| file_data(items, f))
                .filter_map(|d| WaveSoundSet::from_bytes(d).ok())
                .any(|s| s.waves.iter().any(|w| w.archive.index() == warc));
            if in_set {
                return Err(err(format!(
                    "bank `{name}`: its wave archive is used by wave sounds too, so a SoundFont cannot replace it"
                )));
            }
            let warc_file = items.wave_archives[warc as usize].item.fields[0];
            let codec = file_data(items, warc_file)
                .and_then(|d| WaveArchive::from_bytes(d).ok())
                .map_or(Codec::DspAdpcm, |w| wave_codec(&w, 0));
            let source_bytes = read(base, source)?;
            let mut options = sf2_import::ImportOptions::default();
            options.archive = ItemId::new(item_type::WAVE_ARCHIVE, warc);
            options.codec = codec;
            let imported = sf2_import::import(&source_bytes, &options)
                .map_err(|e| err(format!("{what}: {e}")))?;
            for w in imported.warnings {
                warnings.push(format!("bank `{name}`: {w}"));
            }
            let war = imported
                .waves
                .to_bytes()
                .map_err(|e| err(format!("{what}: {e}")))?;
            set_file_data(items, warc_file, war);
            imported
                .bank
                .to_bytes()
                .map_err(|e| err(format!("{what}: {e}")))?
        }
        _ => {
            return Err(err(format!(
                "bank `{name}`: give a bank TOML, `.bcbnk` or `.sf2` file"
            )));
        }
    };
    set_file_data(items, file, bytes);
    Ok(())
}

/// Adds the new file `bytes` to every group that holds the file `like`.
fn add_to_groups(items: &mut ArchiveItems, like_file: u32, like_sound: u32, file: u32, sound: u32) {
    for f in &mut items.files {
        if let ArchiveFile::Group(spec) = f {
            if let Some(e) = spec.files.iter().find(|e| e.file_id == like_file).copied() {
                spec.files.push(GroupFile {
                    file_id: file,
                    embedded: e.embedded,
                });
            }
            if let Some(deps) = &mut spec.dependencies {
                let like = ItemId::new(item_type::SOUND, like_sound);
                if let Some(d) = deps.iter().find(|d| d.item == like).copied() {
                    deps.push(Dependency {
                        item: ItemId::new(item_type::SOUND, sound),
                        load_flags: d.load_flags,
                    });
                }
            }
        }
    }
}

fn add_sound(
    items: &mut ArchiveItems,
    like: usize,
    a: &Addition,
    options: &PatchOptions,
    cache: &Cache,
    warnings: &mut Vec<String>,
) -> Result<Option<(String, Vec<u8>)>, BuildError> {
    let mut info = items.sounds[like].item.clone();
    let like_file = info.file_id;
    let sound = items.sounds.len() as u32;
    let file = items.files.len() as u32;
    let mut stream = None;
    match &info.detail {
        SoundDetail::Sequence(_) => {
            let new = compile_sequence_file(&a.source, 96, items.flavor, Path::new(""), cache)?;
            let start = new
                .default_label
                .as_deref()
                .and_then(|l| new.sequence.label(l))
                .map_or(0, |l| l.offset);
            set_start(&mut info, &new.sequence, start);
            items.files.push(ArchiveFile::Internal(new.bytes));
        }
        SoundDetail::Stream(_) => {
            let dir = match items.files.get(like_file as usize) {
                Some(ArchiveFile::External(p)) => Path::new(p)
                    .parent()
                    .map(|d| d.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                _ => String::new(),
            };
            let path = match dir.is_empty() {
                true => format!("{}.{}", a.name, stream_ext(items.flavor)),
                false => format!("{dir}/{}.{}", a.name, stream_ext(items.flavor)),
            };
            let (bytes, channels) =
                encode_stream(items.flavor, &a.name, &path, &a.source, options, warnings)?;
            set_stream_detail(&mut info, channels, items.flavor);
            items.files.push(ArchiveFile::External(path.clone()));
            stream = Some((path, bytes));
        }
        SoundDetail::Wave(_) => {
            return Err(err(format!(
                "`{}` is a wave sound; new wave sounds cannot be added, only new sequences and streams",
                a.like
            )));
        }
    }
    info.file_id = file;
    items.sounds.push(Named {
        name: Some(a.name.clone()),
        item: info,
    });
    add_to_groups(items, like_file, like as u32, file, sound);
    Ok(stream)
}
