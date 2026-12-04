//! Building an unpacked project again, on top of the tables of the archive it came from.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use sarkit_convert::{audio, bank_toml};
use sarkit_format::common::{ItemId, OptionParams, item_type};
use sarkit_format::sar::info::{SoundDetail, SoundInfo, option_bit};
use sarkit_format::sar::{ArchiveFile, ArchiveItems};
use sarkit_format::wav::WaveSpec;
use sarkit_format::{Flavor, SoundArchive, Wave, WaveArchive};
use serde::{Deserialize, Serialize};

use crate::cache::{Cache, fnv};
use crate::compile::{BuildError, Built, build_stream, compile_sequence, err, ext, read, sound_3d};
use crate::flavor::convert;
use crate::manifest::{self, PanCurve, PanMode, Project, Sound3d};
use crate::unpack::{LAYOUT_GROUPS, names};

/// What `unpack` writes next to the layout, so a build can tell what was edited.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// Hash of each WAV file that was written, by path.
    #[serde(default)]
    pub hashes: BTreeMap<String, String>,
    /// Files that no item owns, by file ID.
    #[serde(default)]
    pub files: BTreeMap<String, PathBuf>,
    /// The manifest as it was unpacked.
    pub original: Project,
}

/// The path of the record that goes with the layout at `layout`.
pub fn record_path(layout: &Path) -> PathBuf {
    layout.with_extension("toml")
}

/// The hash `unpack` records for a file's bytes.
pub fn hash(bytes: &[u8]) -> String {
    format!("{:016x}", fnv(&[bytes]))
}

fn path_key(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// True if the file at `path` is not the one `unpack` wrote.
fn edited(record: &Record, base: &Path, path: &Path) -> bool {
    match (
        record.hashes.get(&path_key(path)),
        std::fs::read(base.join(path)),
    ) {
        (Some(h), Ok(bytes)) => *h != hash(&bytes),
        _ => true,
    }
}

fn remove_option(o: &mut OptionParams, bit: u32) {
    if o.flags & (1 << bit) != 0 {
        let i = (o.flags & ((1 << bit) - 1)).count_ones() as usize;
        o.flags &= !(1 << bit);
        if i < o.values.len() {
            o.values.remove(i);
        }
    }
}

/// The settings every sound has.
#[derive(Debug, Clone, PartialEq)]
struct Common {
    player: Option<String>,
    volume: u8,
    player_priority: u8,
    actor_player: u8,
    remote_filter: u8,
    pan_mode: PanMode,
    pan_curve: PanCurve,
    front_bypass: bool,
    sound_3d: Option<Sound3d>,
}

macro_rules! common {
    ($s:expr) => {
        Common {
            player: $s.player.clone(),
            volume: $s.volume,
            player_priority: $s.player_priority,
            actor_player: $s.actor_player,
            remote_filter: $s.remote_filter,
            pan_mode: $s.pan_mode,
            pan_curve: $s.pan_curve,
            front_bypass: $s.front_bypass,
            sound_3d: $s.sound_3d.clone(),
        }
    };
}

/// Writes each setting of `new` that differs from `old` into `info`.
fn apply_common(info: &mut SoundInfo, new: &Common, old: &Common, players: &BTreeMap<String, u32>) {
    if new.player != old.player {
        if let Some(&p) = new.player.as_ref().and_then(|p| players.get(p)) {
            info.player_id = ItemId::new(item_type::PLAYER, p);
        }
    }
    if new.volume != old.volume {
        info.volume = new.volume;
    }
    if new.remote_filter != old.remote_filter {
        info.remote_filter = new.remote_filter;
    }
    if (new.player_priority, new.actor_player) != (old.player_priority, old.actor_player) {
        info.options.set(
            option_bit::SOUND_PRIORITY,
            u32::from(new.player_priority) | u32::from(new.actor_player) << 8,
        );
    }
    if (new.pan_mode, new.pan_curve) != (old.pan_mode, old.pan_curve) {
        let mode = match new.pan_mode {
            PanMode::Dual => 0,
            PanMode::Balance => 1,
        };
        info.options
            .set(option_bit::SOUND_PAN, mode | (new.pan_curve as u32) << 8);
    }
    if new.front_bypass != old.front_bypass {
        match new.front_bypass {
            true => info.options.set(option_bit::SOUND_FRONT_BYPASS, 1),
            false => remove_option(&mut info.options, option_bit::SOUND_FRONT_BYPASS),
        }
    }
    if new.sound_3d != old.sound_3d {
        let fresh = sound_3d(&new.sound_3d);
        info.sound_3d = match (fresh, info.sound_3d.take()) {
            (Some(mut f), Some(o)) => {
                f.reserved = o.reserved;
                f.extra = o.extra;
                Some(f)
            }
            (f, _) => f,
        };
        match info.sound_3d.is_some() {
            true => info.options.set(option_bit::SOUND_3D, 0),
            false => remove_option(&mut info.options, option_bit::SOUND_3D),
        }
    }
}

/// The names of each table of `project`, which must be those of `original`.
fn same_items(project: &Project, original: &Project) -> Result<(), BuildError> {
    let set = |p: &Project| -> BTreeSet<(String, manifest::ItemKind)> {
        p.names()
            .into_iter()
            .map(|(n, k)| (n.to_string(), k))
            .collect()
    };
    let (now, then) = (set(project), set(original));
    let added: Vec<&str> = now.difference(&then).map(|x| x.0.as_str()).collect();
    let removed: Vec<&str> = then.difference(&now).map(|x| x.0.as_str()).collect();
    if added.is_empty() && removed.is_empty() {
        return Ok(());
    }
    let mut message = String::from(
        "an unpacked project keeps the items it was unpacked with; to add, remove or rename items, remove `layout` and build the project anew",
    );
    if !added.is_empty() {
        message.push_str(&format!("\n  new: {}", added.join(", ")));
    }
    if !removed.is_empty() {
        message.push_str(&format!("\n  gone: {}", removed.join(", ")));
    }
    Err(err(message))
}

/// A wave archive's bytes: the unpacked file, with each edited wave encoded again.
fn wave_archive(
    blob: Vec<u8>,
    w: &manifest::WaveArchive,
    base: &Path,
    record: &Record,
    cache: &Cache,
) -> Result<Vec<u8>, BuildError> {
    let changed: Vec<usize> = (0..w.waves.len())
        .filter(|&k| edited(record, base, &w.waves[k]))
        .collect();
    if changed.is_empty() {
        return Ok(blob);
    }
    let what = format!("wave archive `{}`", w.name);
    let mut war = WaveArchive::from_bytes(&blob).map_err(|e| err(format!("{what}: {e}")))?;
    for k in changed {
        let path = base.join(&w.waves[k]);
        let old = war
            .wave(k)
            .ok_or_else(|| err(format!("{what}: there is no wave {k}")))?
            .map_err(|e| err(format!("{what}: wave {k}: {e}")))?;
        let codec = old
            .codec()
            .ok_or_else(|| err(format!("{what}: wave {k} has an unknown encoding")))?;
        let source = std::fs::read(&path).map_err(|e| err(format!("{}: {e}", path.display())))?;
        let flavor = war.header.flavor().unwrap_or(Flavor::Ctr);
        let key = match flavor {
            Flavor::Ctr => format!("wave {codec:?} unpacked"),
            _ => format!("wave {codec:?} {flavor:?} unpacked"),
        };
        let bytes = cache.get_or(&key, &[&source], || {
            let a = audio::read(&source).map_err(|e| err(format!("{}: {e}", path.display())))?;
            let channels: Vec<&[i16]> = a.channels.iter().map(Vec::as_slice).collect();
            let mut spec = WaveSpec::sound_maker(channels, codec, a.sample_rate);
            spec.loop_points = a.loop_points;
            let built = Wave::build(&spec)
                .and_then(|w| w.to_bytes())
                .map_err(|e| err(format!("{}: {e}", path.display())))?;
            convert(built, flavor).map_err(|e| err(format!("{}: {e}", path.display())))
        })?;
        war.waves[k] = Some(bytes);
    }
    war.to_bytes().map_err(|e| err(format!("{what}: {e}")))
}

fn bank_bytes(b: &manifest::Bank, base: &Path) -> Result<Vec<u8>, BuildError> {
    let what = b.source.display().to_string();
    match ext(&b.source).as_str() {
        "toml" => {
            let text = String::from_utf8(read(base, &b.source)?)
                .map_err(|_| err(format!("{what}: not UTF-8 text")))?;
            let bank = bank_toml::from_toml(&text).map_err(|e| err(format!("{what}: {e}")))?;
            bank.to_bytes().map_err(|e| err(format!("{what}: {e}")))
        }
        "bcbnk" | "bfbnk" => read(base, &b.source),
        _ => Err(err(format!(
            "bank `{}`: an unpacked project takes a bank TOML, `.bcbnk` or `.bfbnk` file",
            b.name
        ))),
    }
}

/// Builds `project`, whose `archive.layout` names the tables of the archive it was unpacked from.
pub fn build(project: &Project, base: &Path, cache: &Cache) -> Result<Built, BuildError> {
    let layout_path = base.join(project.archive.layout.as_ref().expect("a layout"));
    let layout =
        std::fs::read(&layout_path).map_err(|e| err(format!("{}: {e}", layout_path.display())))?;
    let mut layout = SoundArchive::from_bytes(&layout)
        .map_err(|e| err(format!("{}: {e}", layout_path.display())))?;
    let groups_dir = layout_path.with_file_name(LAYOUT_GROUPS);
    crate::groups::load_dir(&mut layout, &groups_dir)?;
    let mut items = ArchiveItems::from_archive(&layout)
        .map_err(|e| err(format!("{}: {e}", layout_path.display())))?;
    let record_file = record_path(&layout_path);
    let text = std::fs::read_to_string(&record_file)
        .map_err(|e| err(format!("{}: {e}", record_file.display())))?;
    let record: Record =
        toml::from_str(&text).map_err(|e| err(format!("{}: {e}", record_file.display())))?;
    let original = &record.original;
    same_items(project, original)?;
    let mut warnings = Vec::new();

    // Item indices by name, named as `unpack` names them.
    let n = names(&items, &mut Vec::new());
    let index = |list: &[String]| -> BTreeMap<String, u32> {
        list.iter()
            .enumerate()
            .map(|(i, s)| (s.clone(), i as u32))
            .collect()
    };
    let sound_index = index(&n.sounds);
    let set_index = index(&n.sets);
    let bank_index = index(&n.banks);
    let player_index = index(&n.players);
    let warcs: Vec<String> = n.warcs.iter().map(|w| w.0.clone()).collect();
    let warc_index = index(&warcs);

    // File data, by file ID.
    let mut data: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    for (id, path) in &record.files {
        let id: u32 = id.parse().map_err(|_| {
            err(format!(
                "{}: `{id}` is not a file ID",
                record_file.display()
            ))
        })?;
        data.insert(id, read(base, path)?);
    }
    for s in &project.wave_sound_sets {
        let Some(f) = &s.file else { continue };
        let set = &items.sound_groups[set_index[&s.name] as usize].item;
        if let Some(&id) = set.file_ids.as_ref().and_then(|f| f.first()) {
            data.insert(id, read(base, f)?);
        }
    }
    for w in &project.wave_archives {
        let i = warc_index[&w.name] as usize;
        let old = original.wave_archives.iter().find(|o| o.name == w.name);
        if let Some(f) = &w.file {
            let blob = read(base, f)?;
            data.insert(
                items.wave_archives[i].item.fields[0],
                wave_archive(blob, w, base, &record, cache)?,
            );
        }
        if old.is_some_and(|o| o.load_individually != w.load_individually) {
            items.wave_archives[i].item.fields[1] = u32::from(w.load_individually);
        }
    }
    for b in &project.banks {
        let i = bank_index[&b.name] as usize;
        data.insert(items.banks[i].item.file_id, bank_bytes(b, base)?);
        let old = original.banks.iter().find(|o| o.name == b.name);
        if old.is_some_and(|o| o.wave_archives != b.wave_archives) {
            items.banks[i].item.wave_archives = Some(
                b.wave_archives
                    .iter()
                    .map(|w| ItemId::new(item_type::WAVE_ARCHIVE, warc_index[w]))
                    .collect(),
            );
        }
    }

    // Sequences: the first sound of a file gives its data, and a sound whose source differs gets a file of its own.
    let mut seq_source: BTreeMap<u32, PathBuf> = BTreeMap::new();
    for s in &project.sequences {
        let i = sound_index[&s.name] as usize;
        let old = original
            .sequences
            .iter()
            .find(|o| o.name == s.name)
            .expect("same items");
        let compiled = compile_sequence(s, items.flavor, base, cache)?;
        let file_id = items.sounds[i].item.file_id;
        match seq_source.get(&file_id) {
            None => {
                seq_source.insert(file_id, s.source.clone());
                data.insert(file_id, compiled.bytes.clone());
            }
            Some(p) if *p == s.source => {}
            Some(_) => {
                let new_id = items.files.len() as u32;
                items
                    .files
                    .push(ArchiveFile::Internal(compiled.bytes.clone()));
                seq_source.insert(new_id, s.source.clone());
                items.sounds[i].item.file_id = new_id;
            }
        }
        let start = match (&s.label, s.start_offset) {
            (_, Some(o)) => o,
            (Some(l), None) => compiled
                .sequence
                .label(l)
                .map(|l| l.offset)
                .ok_or_else(|| err(format!("sequence `{}`: no label `{l}`", s.name)))?,
            (None, None) => compiled
                .default_label
                .as_deref()
                .and_then(|l| compiled.sequence.label(l))
                .map_or(0, |l| l.offset),
        };
        let info = &mut items.sounds[i].item;
        apply_common(info, &common!(s), &common!(old), &player_index);
        if s.tracks != old.tracks || s.user_param != old.user_param {
            let mask: u32 = s
                .tracks
                .iter()
                .flatten()
                .map(|&t| 0x8000u32 >> t)
                .fold(0, |a, b| a | b);
            info.options.set(31, mask << 16 | (s.user_param & 0xffff));
        }
        if let SoundDetail::Sequence(q) = &mut info.detail {
            if q.start_offset() != start {
                q.options.set(option_bit::SEQ_START_OFFSET, start);
            }
            if s.banks != old.banks {
                q.banks = s
                    .banks
                    .iter()
                    .map(|b| ItemId::new(item_type::BANK, bank_index[b]))
                    .collect();
            }
            if s.alloc_tracks != old.alloc_tracks {
                q.alloc_track_flags = s.alloc_tracks.unwrap_or(1);
            }
            if (s.channel_priority, s.release_priority_fixed)
                != (old.channel_priority, old.release_priority_fixed)
            {
                q.options.set(
                    option_bit::SEQ_PRIORITY,
                    u32::from(s.channel_priority) | u32::from(s.release_priority_fixed) << 8,
                );
            }
        }
        if s.set != old.set {
            warnings.push(format!(
                "sequence `{}`: a changed `set` is not applied to an unpacked project",
                s.name
            ));
        }
    }

    for s in &project.wave_sounds {
        let i = sound_index[&s.name] as usize;
        let old = original
            .wave_sounds
            .iter()
            .find(|o| o.name == s.name)
            .expect("same items");
        let info = &mut items.sounds[i].item;
        apply_common(info, &common!(s), &common!(old), &player_index);
        if s.user_param != old.user_param {
            info.options.set(31, s.user_param);
        }
        if let SoundDetail::Wave(w) = &mut info.detail {
            if (s.channel_priority, s.release_priority_fixed)
                != (old.channel_priority, old.release_priority_fixed)
            {
                w.options.set(
                    option_bit::WAVE_PRIORITY,
                    u32::from(s.channel_priority) | u32::from(s.release_priority_fixed) << 8,
                );
            }
        }
        let in_set_file = (
            &s.set,
            s.index,
            &s.source,
            s.pan,
            s.surround_pan,
            s.pitch,
            s.release,
            &s.filters,
            &s.sends,
        ) != (
            &old.set,
            old.index,
            &old.source,
            old.pan,
            old.surround_pan,
            old.pitch,
            old.release,
            &old.filters,
            &old.sends,
        );
        if in_set_file {
            warnings.push(format!(
                "wave sound `{}`: settings kept in the set file are not changed; edit the set file, or its wave in the wave archive",
                s.name
            ));
        }
    }

    // Streams: the unpacked file, unless a track was edited.
    let mut streams = Vec::new();
    for s in &project.streams {
        let i = sound_index[&s.name] as usize;
        let old = original
            .streams
            .iter()
            .find(|o| o.name == s.name)
            .expect("same items");
        let info = &mut items.sounds[i].item;
        apply_common(info, &common!(s), &common!(old), &player_index);
        if s.user_param != old.user_param {
            info.options.set(31, s.user_param);
        }
        let path = match &items.files[info.file_id as usize] {
            ArchiveFile::External(p) => p.clone(),
            _ => continue,
        };
        let changed = s.tracks.len() != old.tracks.len()
            || s.tracks.iter().any(|t| edited(&record, base, &t.source));
        if changed && !s.tracks.is_empty() {
            let mut fresh = s.clone();
            fresh.file = None;
            let (_, bytes, ..) = build_stream(project, &fresh, base, cache, &mut warnings)?;
            streams.push((path, bytes));
        } else if let Some(f) = &s.file {
            streams.push((path, read(base, f)?));
        }
    }

    // Players and the archive settings.
    for p in &project.players {
        let i = player_index[&p.name] as usize;
        let old = original
            .players
            .iter()
            .find(|o| o.name == p.name)
            .expect("same items");
        let info = &mut items.players[i].item;
        if p.max_sounds != old.max_sounds {
            info.fields[0] = p.max_sounds;
        }
        if p.heap_size != old.heap_size {
            match p.heap_size {
                Some(h) => info.options.set(option_bit::PLAYER_HEAP_SIZE, h),
                None => remove_option(&mut info.options, option_bit::PLAYER_HEAP_SIZE),
            }
        }
    }
    let (a, o) = (&project.archive, &original.archive);
    if a.limits != o.limits {
        let ps = &mut items.player_settings;
        ps.sequences = a.limits.sequences;
        ps.sequence_tracks = a.limits.sequence_tracks;
        ps.streams = a.limits.streams;
        ps.stream_tracks = a.limits.stream_tracks;
        ps.stream_channels = a.limits.stream_channels;
        ps.waves = a.limits.wave_sounds;
        ps.wave_tracks = a.limits.wave_sound_tracks;
        ps.stream_buffer_times = a.limits.stream_buffer_times;
    }
    if a.version != o.version {
        items.version = project.version().unwrap_or(items.version);
    }
    if a.string_table != o.string_table {
        items.string_table = a.string_table;
    }
    if project.groups != original.groups
        || project.sequence_sets != original.sequence_sets
        || project.wave_sound_sets != original.wave_sound_sets
    {
        warnings
            .push("changes to groups and sound sets are not applied to an unpacked project".into());
    }

    // Every file that holds data gets it from the project, in the archive's family.
    let flavor = items.flavor;
    for (id, f) in items.files.iter_mut().enumerate() {
        if let ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d) = f {
            if d.is_empty() {
                let given = data
                    .remove(&(id as u32))
                    .ok_or_else(|| err(format!("no item of the project gives file {id}")))?;
                *d = convert(given, flavor).map_err(|e| err(format!("file {id}: {e}")))?;
            }
        }
    }

    let built = items.build().map_err(|e| err(format!("archive: {e}")))?;
    let archive = built.to_bytes().map_err(|e| err(format!("archive: {e}")))?;
    let mut groups = Vec::new();
    for (&i, g) in built.added_groups() {
        let bytes = g.to_bytes().map_err(|e| err(format!("group {i}: {e}")))?;
        groups.push((crate::groups::file_name(&built, i), bytes));
    }
    Ok(Built {
        items,
        archive,
        streams,
        groups,
        warnings,
    })
}
