//! Turning an archive into a project: a manifest, the archive's layout and editable sources.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use sarkit_convert::audio::wav_bytes;
use sarkit_convert::bank_toml;
use sarkit_convert::midi::{self, MidiOptions};
use sarkit_convert::mml::listing;
use sarkit_convert::plan::ExportPlan;
use sarkit_convert::sf2::{self, Sf2Meta};
use sarkit_engine::bank::{BankSelection, ResolvedBank, sequence_banks};
use sarkit_format::common::{ItemId, item_type, type_id};
use sarkit_format::grp::Dependency;
use sarkit_format::sar::info::{SoundDetail, SoundInfo, option_bit};
use sarkit_format::sar::{ArchiveFile, ArchiveItems, GroupSpec, StreamTrackSettings};
use sarkit_format::stm::PREFETCH_BLOCKS;
use sarkit_format::wav::Codec;
use sarkit_format::{
    Bank, Flavor, Sequence, SoundArchive, Stream, StreamPrefetch, WaveArchive, WaveSoundSet, wsd,
};
use toml::{Table, Value};

use crate::compile::BuildError;
use crate::decode::{decode_stream, decode_wave};
use crate::manifest::{DEFAULT_PREFETCH_VERSION, LoadFlags, Platform, Project};

/// Name of the layout file in an unpacked 3DS project.
pub const LAYOUT: &str = "layout.bcsar";
/// Name of the layout file in an unpacked Wii U or Switch project.
pub const LAYOUT_CAFE: &str = "layout.bfsar";

/// Folder of an unpacked project that holds the layout of each group kept outside the archive.
pub const LAYOUT_GROUPS: &str = "layout-groups";

/// Name of the layout file in an unpacked project of `flavor`.
pub fn layout_name(flavor: Flavor) -> &'static str {
    match flavor {
        Flavor::Ctr => LAYOUT,
        _ => LAYOUT_CAFE,
    }
}

/// Settings of an unpack.
#[derive(Debug, Clone, Default)]
pub struct UnpackOptions {
    /// Also write each sequence sound as a MIDI file and a SoundFont.
    pub daw: bool,
    /// Folder that external file paths count from, usually the archive's folder.
    pub external_root: Option<PathBuf>,
}

/// An unpacked archive.
#[derive(Debug, Clone)]
pub struct Unpacked {
    /// The `project.toml` text.
    pub manifest: String,
    /// The other files, by path in the project folder.
    pub files: Vec<(PathBuf, Vec<u8>)>,
    /// Things that could not be written, and other notes.
    pub warnings: Vec<String>,
}

/// Names of the items, by table, with a flag for names made up for the project.
pub(crate) struct Names {
    pub(crate) sounds: Vec<String>,
    pub(crate) sets: Vec<String>,
    pub(crate) banks: Vec<String>,
    pub(crate) warcs: Vec<(String, bool)>,
    pub(crate) groups: Vec<String>,
    pub(crate) players: Vec<String>,
}

pub(crate) fn names(items: &ArchiveItems, warnings: &mut Vec<String>) -> Names {
    let mut used: BTreeSet<String> = BTreeSet::new();
    for n in items
        .sounds
        .iter()
        .map(|x| &x.name)
        .chain(items.sound_groups.iter().map(|x| &x.name))
        .chain(items.banks.iter().map(|x| &x.name))
        .chain(items.wave_archives.iter().map(|x| &x.name))
        .chain(items.groups.iter().map(|x| &x.name))
        .chain(items.players.iter().map(|x| &x.name))
        .flatten()
    {
        used.insert(n.clone());
    }
    let mut table = |list: Vec<&Option<String>>, prefix: &str| -> Vec<(String, bool)> {
        list.into_iter()
            .enumerate()
            .map(|(i, n)| match n {
                Some(n) => (n.clone(), false),
                None => {
                    let mut name = format!("{prefix}_{i}");
                    while used.contains(&name) {
                        name.push('_');
                    }
                    used.insert(name.clone());
                    (name, true)
                }
            })
            .collect()
    };
    let sounds = table(items.sounds.iter().map(|x| &x.name).collect(), "SOUND");
    let sets = table(items.sound_groups.iter().map(|x| &x.name).collect(), "SET");
    let banks = table(items.banks.iter().map(|x| &x.name).collect(), "BANK");
    let warcs = table(
        items.wave_archives.iter().map(|x| &x.name).collect(),
        "WARC",
    );
    let groups = table(items.groups.iter().map(|x| &x.name).collect(), "GROUP");
    let players = table(items.players.iter().map(|x| &x.name).collect(), "PLAYER");
    let unnamed_other = sounds
        .iter()
        .chain(&sets)
        .chain(&banks)
        .chain(&groups)
        .chain(&players)
        .any(|x| x.1);
    if items.string_table && unnamed_other {
        warnings.push(
            "some sounds, sets, banks, groups or players have no name; they were given one, which a build stores"
                .into(),
        );
    }
    let plain = |v: Vec<(String, bool)>| v.into_iter().map(|x| x.0).collect();
    Names {
        sounds: plain(sounds),
        sets: plain(sets),
        banks: plain(banks),
        warcs,
        groups: plain(groups),
        players: plain(players),
    }
}

/// A name made safe to use as a file name.
pub(crate) fn file_name(name: &str) -> String {
    name.chars()
        .map(|c| match c.is_ascii_alphanumeric() || "_-.".contains(c) {
            true => c,
            false => '_',
        })
        .collect()
}

fn path_text(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn data(items: &ArchiveItems, file_id: u32) -> Option<&[u8]> {
    match items.files.get(file_id as usize)? {
        ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d) => Some(d),
        _ => None,
    }
}

fn int(v: impl Into<i64>) -> Value {
    Value::Integer(v.into())
}

const PAN_CURVES: [&str; 9] = [
    "sqrt",
    "sqrt0-db",
    "sqrt0-db-clamp",
    "sincos",
    "sincos0-db",
    "sincos0-db-clamp",
    "linear",
    "linear0-db",
    "linear0-db-clamp",
];

/// The settings every sound has, leaving out the defaults.
fn sound_common(t: &mut Table, name: &str, s: &SoundInfo, n: &Names, user_param: u32) {
    t.insert("name".into(), name.into());
    if let Some(p) = n.players.get(s.player_id.index() as usize) {
        t.insert("player".into(), p.as_str().into());
    }
    if s.volume != 96 {
        t.insert("volume".into(), int(s.volume));
    }
    if s.player_priority() != 64 {
        t.insert("player_priority".into(), int(s.player_priority().min(127)));
    }
    if s.actor_player() != 0 {
        t.insert("actor_player".into(), int(s.actor_player()));
    }
    if user_param != 0 {
        t.insert("user_param".into(), int(user_param));
    }
    if s.remote_filter != 0 {
        t.insert("remote_filter".into(), int(s.remote_filter));
    }
    if s.pan_mode() == 1 {
        t.insert("pan_mode".into(), "balance".into());
    }
    if let Some(&c) = PAN_CURVES
        .get(usize::from(s.pan_curve()))
        .filter(|_| s.pan_curve() != 0)
    {
        t.insert("pan_curve".into(), c.into());
    }
    if s.front_bypass() {
        t.insert("front_bypass".into(), true.into());
    }
    if let Some(d) = &s.sound_3d {
        let mut d3 = Table::new();
        for (bit, key, default) in [
            (0, "volume", true),
            (1, "priority", true),
            (2, "pan", true),
            (3, "surround_pan", true),
            (4, "filter", false),
        ] {
            let on = d.flags & (1 << bit) != 0;
            if on != default {
                d3.insert(key.into(), on.into());
            }
        }
        let ratio = f32::from_bits(d.decay_ratio);
        if ratio != 0.5 && ratio.is_finite() {
            d3.insert("decay_ratio".into(), Value::Float(f64::from(ratio)));
        }
        if d.decay_curve == 2 {
            d3.insert("decay_curve".into(), "linear".into());
        }
        if d.doppler_factor != 0 {
            d3.insert("doppler_factor".into(), int(d.doppler_factor));
        }
        t.insert("3d".into(), d3.into());
    }
}

fn user_param(s: &SoundInfo) -> u32 {
    s.options.get(31).unwrap_or(0)
}

fn encoding(codec: Option<Codec>) -> Option<&'static str> {
    match codec {
        Some(Codec::Pcm16) => Some("pcm16"),
        Some(Codec::Pcm8) => Some("pcm8"),
        _ => None,
    }
}

fn wav_of(d: &crate::decode::Decoded) -> Vec<u8> {
    wav_bytes(&d.split(), d.sample_rate, d.loop_points)
}

/// Unpacks the archive `bytes` into a project.
pub fn unpack(bytes: &[u8], options: &UnpackOptions) -> Result<Unpacked, BuildError> {
    let archive = SoundArchive::from_bytes(bytes).map_err(|e| BuildError(e.to_string()))?;
    unpack_archive(&archive, options)
}

/// Unpacks a parsed archive into a project, with the group files added to it.
pub fn unpack_archive(
    archive: &SoundArchive,
    options: &UnpackOptions,
) -> Result<Unpacked, BuildError> {
    unpack_text(archive, options).map_err(BuildError)
}

fn unpack_text(archive: &SoundArchive, options: &UnpackOptions) -> Result<Unpacked, String> {
    let missing = crate::groups::missing(archive);
    let items = crate::groups::items(archive).map_err(|e| e.0)?;
    let mut warnings: Vec<String> = missing
        .iter()
        .map(|file| format!("group file `{file}` was not found, so a build does not write it"))
        .collect();
    let mut files: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    let n = names(&items, &mut warnings);
    let mut doc = Table::new();
    let flavor = items.flavor;
    let layout_file = layout_name(flavor);
    // File extensions start `bc` on 3DS and `bf` on Wii U and Switch.
    let x = match flavor {
        Flavor::Ctr => "bc",
        _ => "bf",
    };

    // The layout: every table as it is, with no file data.
    let mut layout = items.clone();
    for f in &mut layout.files {
        if let ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d) = f {
            d.clear();
        }
    }
    let layout = layout.build().map_err(|e| format!("layout: {e}"))?;
    for (&i, g) in layout.added_groups() {
        let bytes = g
            .to_bytes()
            .map_err(|e| format!("layout: group {i}: {e}"))?;
        let name = crate::groups::file_name(&layout, i);
        files.push((Path::new(LAYOUT_GROUPS).join(name), bytes));
    }
    let layout = layout.to_bytes().map_err(|e| format!("layout: {e}"))?;
    files.push((layout_file.into(), layout));

    // Which items own each file, for groups.
    let mut owner: BTreeMap<u32, String> = BTreeMap::new();

    // Sounds and the files they play.
    let mut streams = Vec::new();
    let mut waves = Vec::new();
    let mut sequences = Vec::new();
    let mut seq_files: BTreeMap<u32, (PathBuf, Sequence)> = BTreeMap::new();
    let mut stream_dir: Option<String> = None;
    let mut stream_version: Option<u32> = None;
    let set_of = |i: usize| -> Option<&String> {
        items
            .sound_groups
            .iter()
            .zip(&n.sets)
            .find_map(|(g, name)| {
                let (s, e) = (
                    g.item.start_id.index() as usize,
                    g.item.end_id.index() as usize,
                );
                (s <= i && i <= e).then_some(name)
            })
    };
    let mut wsd_cache: BTreeMap<u32, Option<WaveSoundSet>> = BTreeMap::new();
    for (i, s) in items.sounds.iter().enumerate() {
        let info = &s.item;
        let name = &n.sounds[i];
        let mut t = Table::new();
        match &info.detail {
            SoundDetail::Stream(_) => {
                sound_common(&mut t, name, info, &n, user_param(info));
                // The archive's tracks win over the stream file's, which Wii U and Switch files don't have.
                let settings = info
                    .stream_settings(items.flavor)
                    .filter(|(s, _)| !s.tracks.is_empty())
                    .map(|(s, _)| s);
                if let Some(s) = &settings {
                    if s.pitch != 1.0 && s.pitch.is_finite() {
                        t.insert("pitch".into(), Value::Float(f64::from(s.pitch)));
                    }
                    if let Some(sends) = sends_table(&s.sends) {
                        t.insert("sends".into(), sends.into());
                    }
                }
                let track_settings = settings.as_ref().map(|s| s.tracks.as_slice());
                if let Some(p) = prefetch(&items, info) {
                    t.insert("prefetch".into(), p);
                }
                let path = match items.files.get(info.file_id as usize) {
                    Some(ArchiveFile::External(p)) => Some(p.clone()),
                    _ => None,
                };
                let Some(path) = path else {
                    warnings.push(format!("stream `{name}` has no external file path"));
                    continue;
                };
                if stream_dir.is_none() {
                    stream_dir = Path::new(&path)
                        .parent()
                        .map(path_text)
                        .filter(|d| !d.is_empty());
                }
                t.insert("path".into(), path.as_str().into());
                let found = options
                    .external_root
                    .as_ref()
                    .map(|r| r.join(&path))
                    .and_then(|p| std::fs::read(p).ok());
                match found {
                    Some(bytes) => {
                        let blob = PathBuf::from(format!("streams/{}.{x}stm", file_name(name)));
                        match stream_tracks(&bytes, name, track_settings, &mut warnings) {
                            Ok((tracks, codec, version)) => {
                                stream_version.get_or_insert(version);
                                if let Some(e) = encoding(codec) {
                                    t.insert("encoding".into(), e.into());
                                }
                                let mut list = Vec::new();
                                for (k, (wav, volume, pan)) in tracks.into_iter().enumerate() {
                                    let p = PathBuf::from(format!(
                                        "streams/{}/track{k}.wav",
                                        file_name(name)
                                    ));
                                    let mut tt = Table::new();
                                    tt.insert("source".into(), path_text(&p).into());
                                    if volume != 127 {
                                        tt.insert("volume".into(), int(volume));
                                    }
                                    if pan != 64 {
                                        tt.insert("pan".into(), int(pan));
                                    }
                                    if let Some(ts) = track_settings.and_then(|ts| ts.get(k)) {
                                        track_extras(&mut tt, ts);
                                    }
                                    list.push(Value::Table(tt));
                                    files.push((p, wav));
                                }
                                t.insert("tracks".into(), Value::Array(list));
                            }
                            Err(e) => warnings.push(e),
                        }
                        t.insert("file".into(), path_text(&blob).into());
                        files.push((blob, bytes));
                    }
                    None => warnings.push(format!(
                        "stream `{name}`: `{path}` was not found, so only its path is kept"
                    )),
                }
                streams.push(Value::Table(t));
            }
            SoundDetail::Wave(w) => {
                sound_common(&mut t, name, info, &n, user_param(info));
                let set = set_of(i).cloned().unwrap_or_default();
                t.insert("set".into(), set.into());
                t.insert("index".into(), int(w.index));
                let wsd = wsd_cache
                    .entry(info.file_id)
                    .or_insert_with(|| {
                        data(&items, info.file_id).and_then(|d| WaveSoundSet::from_bytes(d).ok())
                    })
                    .as_ref();
                if let Some(ws) = wsd.and_then(|f| f.sounds.get(w.index as usize)) {
                    wave_settings(&mut t, ws);
                }
                let priority = w.options.get(option_bit::WAVE_PRIORITY).unwrap_or(64);
                if priority & 0xff != 64 {
                    t.insert("channel_priority".into(), int((priority & 0xff).min(127)));
                }
                if priority >> 8 & 1 != 0 {
                    t.insert("release_priority_fixed".into(), true.into());
                }
                waves.push(Value::Table(t));
            }
            SoundDetail::Sequence(q) => {
                sound_common(&mut t, name, info, &n, user_param(info));
                let entry = match seq_files.get(&info.file_id) {
                    Some(e) => Some(e),
                    None => match data(&items, info.file_id).map(Sequence::from_bytes) {
                        Some(Ok(seq)) => {
                            let p = PathBuf::from(format!("sequences/{}.mml", file_name(name)));
                            files.push((p.clone(), listing(&seq).into_bytes()));
                            owner.entry(info.file_id).or_insert_with(|| name.clone());
                            seq_files.insert(info.file_id, (p, seq));
                            seq_files.get(&info.file_id)
                        }
                        _ => None,
                    },
                };
                let Some((path, seq)) = entry else {
                    warnings.push(format!("sequence `{name}`: its file cannot be read"));
                    continue;
                };
                t.insert("source".into(), path_text(path).into());
                let start = q.start_offset();
                match seq
                    .labels
                    .iter()
                    .find(|l| l.offset == start)
                    .and_then(|l| l.name_str())
                {
                    Some(label) => t.insert("label".into(), label.into()),
                    None => t.insert("start_offset".into(), int(start)),
                };
                let banks: Vec<Value> = q
                    .banks
                    .iter()
                    .filter_map(|b| n.banks.get(b.index() as usize))
                    .map(|b| Value::String(b.clone()))
                    .collect();
                if !banks.is_empty() {
                    t.insert("banks".into(), Value::Array(banks));
                }
                t.insert("alloc_tracks".into(), int(q.alloc_track_flags));
                if q.channel_priority() != 64 {
                    t.insert(
                        "channel_priority".into(),
                        int(q.channel_priority().min(127)),
                    );
                }
                if q.release_priority_fix() {
                    t.insert("release_priority_fixed".into(), true.into());
                }
                if let Some(set) = set_of(i) {
                    t.insert("set".into(), set.as_str().into());
                }
                sequences.push(Value::Table(t));
            }
        }
    }

    // Sound sets, and the wave archive of each wave sound set, by set index.
    let mut wave_sets = Vec::new();
    let mut seq_sets = Vec::new();
    let mut set_warc: BTreeMap<usize, u32> = BTreeMap::new();
    for (si, (g, name)) in items.sound_groups.iter().zip(&n.sets).enumerate() {
        let mut t = Table::new();
        t.insert("name".into(), name.as_str().into());
        if g.item.detail_type == type_id::WAVE_SOUND_GROUP_INFO {
            let file = g.item.file_ids.as_ref().and_then(|f| f.first().copied());
            if let Some(f) = file {
                if let Some(bytes) = data(&items, f) {
                    let p = PathBuf::from(format!("wave_sound_sets/{}.{x}wsd", file_name(name)));
                    if let Ok(set) = WaveSoundSet::from_bytes(bytes) {
                        if let Some(w) = set.waves.first() {
                            if let Some((wn, _)) = n.warcs.get(w.archive.index() as usize) {
                                t.insert("wave_archive".into(), wn.as_str().into());
                                set_warc.insert(si, w.archive.index());
                            }
                        }
                    }
                    t.insert("file".into(), path_text(&p).into());
                    files.push((p, bytes.to_vec()));
                    owner.entry(f).or_insert_with(|| name.clone());
                }
            }
            let listed = g
                .item
                .wave_sound_group
                .as_ref()
                .and_then(|w| w.wave_archives.as_ref()?.first())
                .and_then(|w| n.warcs.get(w.index() as usize));
            if let Some((wn, _)) = listed {
                t.insert("wave_archive".into(), wn.as_str().into());
                if let Some(w) = g
                    .item
                    .wave_sound_group
                    .as_ref()
                    .and_then(|w| w.wave_archives.as_ref()?.first())
                {
                    set_warc.insert(si, w.index());
                }
            } else if t.contains_key("wave_archive") {
                t.insert("list_wave_archives".into(), false.into());
            }
            wave_sets.push(Value::Table(t));
        } else {
            seq_sets.push(Value::Table(t));
        }
    }

    // Banks, and the wave archives of each bank, by bank index.
    let mut banks = Vec::new();
    let mut bank_warcs: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
    for (bi, (b, name)) in items.banks.iter().zip(&n.banks).enumerate() {
        let mut t = Table::new();
        t.insert("name".into(), name.as_str().into());
        let p = PathBuf::from(format!("banks/{}.toml", file_name(name)));
        let bank = match data(&items, b.item.file_id).map(Bank::from_bytes) {
            Some(Ok(bank)) => bank,
            _ => {
                warnings.push(format!("bank `{name}`: its file cannot be read"));
                continue;
            }
        };
        files.push((p.clone(), bank_toml::to_toml(&bank).into_bytes()));
        owner.entry(b.item.file_id).or_insert_with(|| name.clone());
        t.insert("source".into(), path_text(&p).into());
        let mut ids: Vec<ItemId> = b.item.wave_archives.clone().unwrap_or_default();
        let listed = !ids.is_empty();
        if ids.is_empty() {
            // Many archives leave the table empty, and the bank's own waves name the archives.
            for w in &bank.waves {
                if !ids.contains(&w.archive) {
                    ids.push(w.archive);
                }
            }
        }
        bank_warcs.insert(
            bi,
            ids.iter()
                .filter(|w| (w.index() as usize) < n.warcs.len())
                .map(|w| w.index())
                .collect(),
        );
        let warcs: Vec<Value> = ids
            .iter()
            .filter_map(|w| n.warcs.get(w.index() as usize))
            .map(|w| Value::String(w.0.clone()))
            .collect();
        if !warcs.is_empty() {
            t.insert("wave_archives".into(), Value::Array(warcs));
            if !listed {
                t.insert("list_wave_archives".into(), false.into());
            }
        }
        banks.push(Value::Table(t));
    }

    // Wave archives, each with its waves as WAV files.
    let mut warcs = Vec::new();
    for (w, (name, made)) in items.wave_archives.iter().zip(&n.warcs) {
        let mut t = Table::new();
        t.insert("name".into(), name.as_str().into());
        if *made {
            t.insert("anonymous".into(), true.into());
        }
        let file_id = w.item.fields[0];
        if let Some(bytes) = data(&items, file_id) {
            let p = PathBuf::from(format!("wave_archives/{}.{x}war", file_name(name)));
            match WaveArchive::from_bytes(bytes) {
                Ok(war) => {
                    let mut list = Vec::new();
                    for k in 0..war.waves.len() {
                        let wp =
                            PathBuf::from(format!("wave_archives/{}/{k:04}.wav", file_name(name)));
                        match war.wave_data(k).map(decode_wave) {
                            Some(Ok(d)) => {
                                list.push(Value::String(path_text(&wp)));
                                files.push((wp, wav_of(&d)));
                            }
                            _ => {
                                warnings.push(format!("wave {k} of `{name}` cannot be decoded"));
                                list.clear();
                                break;
                            }
                        }
                    }
                    if !list.is_empty() {
                        t.insert("waves".into(), Value::Array(list));
                    }
                }
                Err(e) => warnings.push(format!("wave archive `{name}`: {e}")),
            }
            t.insert("file".into(), path_text(&p).into());
            files.push((p, bytes.to_vec()));
            owner.entry(file_id).or_insert_with(|| name.clone());
        }
        if w.item.fields[1] != 0 {
            t.insert("load_individually".into(), true.into());
        }
        warcs.push(Value::Table(t));
    }

    // Groups, listing the items whose files they hold.
    let expand = Expand {
        items: &items,
        set_warc: &set_warc,
        bank_warcs: &bank_warcs,
        names: &n,
        owner: &owner,
        // SoundMaker sorts a group's table by item ID from archive version 2.2.0; before that it is in item order.
        table_order: items.flavor != Flavor::Ctr && (items.version >> 8) & 0xffff < 0x0202,
    };
    let mut groups = Vec::new();
    for (gi, (g, name)) in (0u32..).zip(items.groups.iter().zip(&n.groups)) {
        let mut t = Table::new();
        t.insert("name".into(), name.as_str().into());
        let mut list: Vec<Value> = Vec::new();
        let mut without: Vec<String> = Vec::new();
        let mut embedded = true;
        let spec = match items.files.get(g.item.fields[0] as usize) {
            Some(ArchiveFile::Group(spec)) => Some(spec),
            _ => items.outside_groups.get(&gi),
        };
        if let Some(spec) = spec {
            embedded = spec.files.iter().all(|f| f.embedded);
            match spec.dependencies.as_deref() {
                Some(deps) if !deps.is_empty() => {
                    (list, without) = group_items(spec, deps, &expand, name, &mut warnings);
                }
                _ => {
                    let mut names: Vec<&String> = Vec::new();
                    for f in &spec.files {
                        if let Some(o) = owner.get(&f.file_id) {
                            if !names.contains(&o) {
                                names.push(o);
                            }
                        }
                    }
                    let in_group: BTreeSet<u32> = spec.files.iter().map(|f| f.file_id).collect();
                    let full: Vec<u32> = names
                        .iter()
                        .filter_map(|o| item_id(&n, o))
                        .filter_map(|item| {
                            expand.files(&Dependency {
                                item,
                                load_flags: LoadFlags::ALL.0,
                            })
                        })
                        .flatten()
                        .collect();
                    without = left_out(&expand, &in_group, &full, name, &mut warnings);
                    list = names.into_iter().map(|o| o.as_str().into()).collect();
                }
            }
        }
        if !embedded {
            t.insert("output".into(), "link".into());
        }
        t.insert("items".into(), Value::Array(list));
        if !without.is_empty() {
            t.insert(
                "without".into(),
                Value::Array(without.into_iter().map(Value::String).collect()),
            );
        }
        groups.push(Value::Table(t));
    }

    // Players.
    let mut players = Vec::new();
    for (p, name) in items.players.iter().zip(&n.players) {
        let mut t = Table::new();
        t.insert("name".into(), name.as_str().into());
        if p.item.fields[0] != 1 {
            t.insert("max_sounds".into(), int(p.item.fields[0]));
        }
        if let Some(h) = p.item.options.get(option_bit::PLAYER_HEAP_SIZE) {
            t.insert("heap_size".into(), int(h));
        }
        players.push(Value::Table(t));
    }

    // The archive settings.
    let mut a = Table::new();
    let platform = Platform::of(flavor).unwrap_or_default();
    if platform != Platform::Ctr {
        a.insert("platform".into(), platform.name().into());
    }
    let (major, minor, micro) = flavor.version_parts(items.version);
    a.insert("version".into(), format!("{major}.{minor}.{micro}").into());
    if !items.string_table {
        a.insert("string_table".into(), false.into());
    }
    if let Some(d) = stream_dir.filter(|d| d != "stream") {
        a.insert("stream_dir".into(), d.into());
    }
    if let Some(v) = stream_version {
        let (x, y, z) = flavor.version_parts(v);
        let text = format!("{x}.{y}.{z}");
        if !platform.encodes_stream_version((x, y, z)) {
            warnings.push(format!(
                "streams of version {text} can't be encoded, so edited streams use version {}",
                platform.default_stream_version()
            ));
        } else if text != platform.default_stream_version() {
            a.insert("stream_version".into(), text.into());
        }
    }
    a.insert("layout".into(), layout_file.into());
    let ps = &items.player_settings;
    let mut l = Table::new();
    for (key, v, default) in [
        ("sequences", ps.sequences, 16),
        ("sequence_tracks", ps.sequence_tracks, 32),
        ("streams", ps.streams, 4),
        ("stream_tracks", ps.stream_tracks, 4),
        ("stream_channels", ps.stream_channels, 8),
        ("stream_buffer_times", ps.stream_buffer_times, 0),
        ("wave_sounds", ps.waves, 16),
        ("wave_sound_tracks", ps.wave_tracks, 16),
    ] {
        if v != default {
            l.insert(key.into(), int(v));
        }
    }
    if !l.is_empty() {
        a.insert("limits".into(), l.into());
    }
    doc.insert("archive".into(), a.into());

    // Fixed indices, where the manifest order would give others.
    let sound_index: BTreeMap<&str, u32> = n
        .sounds
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i as u32))
        .collect();
    fix_ids(
        &mut [&mut streams, &mut waves, &mut sequences],
        &sound_index,
    );
    let set_index: BTreeMap<&str, u32> = n
        .sets
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i as u32))
        .collect();
    fix_ids(&mut [&mut wave_sets, &mut seq_sets], &set_index);

    for (key, list) in [
        ("players", players),
        ("streams", streams),
        ("wave_sound_sets", wave_sets),
        ("wave_sounds", waves),
        ("sequence_sets", seq_sets),
        ("sequences", sequences),
        ("banks", banks),
        ("wave_archives", warcs),
        ("groups", groups),
    ] {
        if !list.is_empty() {
            doc.insert(key.into(), Value::Array(list));
        }
    }

    if options.daw {
        // Files kept only inside groups are moved into the file table, where playback looks for them.
        let mut whole = items.clone();
        for f in &mut whole.files {
            if let ArchiveFile::GroupOnly(d) = f {
                *f = ArchiveFile::Internal(std::mem::take(d));
            }
        }
        match whole.build() {
            Ok(full) => daw_forms(&full, &n, &mut files, &mut warnings),
            Err(e) => warnings.push(format!("no MIDI and SoundFont forms: {e}")),
        }
    }

    // Files that no item owns are kept as they are.
    let mut kept = BTreeMap::new();
    for (id, f) in items.files.iter().enumerate() {
        if let ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d) = f {
            if !owner.contains_key(&(id as u32)) {
                let p = PathBuf::from(format!("files/{id:04}.bin"));
                kept.insert(id.to_string(), p.clone());
                files.push((p, d.clone()));
            }
        }
    }

    let manifest = toml::to_string(&doc).map_err(|e| e.to_string())?;
    let record = crate::layout::Record {
        hashes: files
            .iter()
            .filter(|(p, _)| p.extension().is_some_and(|e| e == "wav"))
            .map(|(p, d)| (path_text(p), crate::layout::hash(d)))
            .collect(),
        files: kept,
        original: Project::from_toml(&manifest).map_err(|e| e.to_string())?,
    };
    let record = toml::to_string(&record).map_err(|e| format!("layout record: {e}"))?;
    files.push((
        crate::layout::record_path(Path::new(layout_file)),
        record.into_bytes(),
    ));
    Ok(Unpacked {
        manifest,
        files,
        warnings,
    })
}

/// The settings a wave sound keeps in its set file.
/// The files each item of a group's table loads, as `build` works them out from the manifest.
struct Expand<'a> {
    items: &'a ArchiveItems,
    /// The wave archive of each wave sound set, by set index.
    set_warc: &'a BTreeMap<usize, u32>,
    /// The wave archives of each bank, by bank index.
    bank_warcs: &'a BTreeMap<usize, Vec<u32>>,
    names: &'a Names,
    /// The item that owns each file, by file ID.
    owner: &'a BTreeMap<u32, String>,
    /// True if group tables are in item order rather than sorted.
    table_order: bool,
}

/// An item of a group, as `unpack` finds it.
struct FoundItem {
    name: String,
    load: LoadFlags,
    /// True if the group's table lists it.
    listed: bool,
    /// The group's files it loads, in order.
    files: Vec<u32>,
    /// Every file a build gives it.
    full: Vec<u32>,
}

impl Expand<'_> {
    fn warc_file(&self, w: u32) -> Option<u32> {
        self.items
            .wave_archives
            .get(w as usize)
            .map(|w| w.item.fields[0])
    }

    fn bank(&self, b: usize, load: LoadFlags, out: &mut Vec<u32>) {
        let Some(bank) = self.items.banks.get(b) else {
            return;
        };
        if load.has(LoadFlags::BANK) {
            out.push(bank.item.file_id);
        }
        if load.has(LoadFlags::WAVE_ARCHIVE) {
            for &w in self.bank_warcs.get(&b).into_iter().flatten() {
                out.extend(self.warc_file(w));
            }
        }
    }

    fn wave_set_of(&self, sound: u32) -> Option<usize> {
        self.items.sound_groups.iter().position(|g| {
            g.item.detail_type == type_id::WAVE_SOUND_GROUP_INFO
                && !g.item.start_id.is_none()
                && g.item.start_id.index() <= sound
                && sound <= g.item.end_id.index()
        })
    }

    fn sound(&self, i: u32, load: LoadFlags, out: &mut Vec<u32>) {
        let Some(s) = self.items.sounds.get(i as usize) else {
            return;
        };
        let file = s.item.file_id;
        match &s.item.detail {
            SoundDetail::Sequence(q) => {
                if load.has(LoadFlags::SEQUENCE) {
                    out.push(file);
                }
                for b in q.banks.iter().filter(|b| !b.is_none()) {
                    self.bank(b.index() as usize, load, out);
                }
            }
            SoundDetail::Wave(_) => {
                if load.has(LoadFlags::WAVE_SOUND_SET) {
                    out.push(file);
                }
                if load.has(LoadFlags::WAVE_ARCHIVE) {
                    let warc = self.wave_set_of(i).and_then(|k| self.set_warc.get(&k));
                    out.extend(warc.and_then(|&w| self.warc_file(w)));
                }
            }
            SoundDetail::Stream(_) => {
                out.push(file);
                out.extend(s.item.stream_prefetch_file(self.items.flavor.endian()));
            }
        }
    }

    fn set(&self, k: usize, load: LoadFlags, out: &mut Vec<u32>) {
        let Some(g) = self.items.sound_groups.get(k) else {
            return;
        };
        let g = &g.item;
        if g.detail_type == type_id::WAVE_SOUND_GROUP_INFO {
            if load.has(LoadFlags::WAVE_SOUND_SET) {
                out.extend(g.file_ids.iter().flatten().take(1));
            }
            if load.has(LoadFlags::WAVE_ARCHIVE) {
                out.extend(self.set_warc.get(&k).and_then(|&w| self.warc_file(w)));
            }
        }
        if !g.start_id.is_none() && !g.end_id.is_none() {
            for s in g.start_id.index()..=g.end_id.index() {
                self.sound(s, load, out);
            }
        }
    }

    /// The files dependency `d` loads, or `None` for an item of another kind.
    fn files(&self, d: &Dependency) -> Option<Vec<u32>> {
        let (load, index) = (LoadFlags(d.load_flags), d.item.index());
        let mut out = Vec::new();
        match d.item.kind() {
            item_type::SOUND => self.sound(index, load, &mut out),
            item_type::SOUND_GROUP => self.set(index as usize, load, &mut out),
            item_type::BANK => self.bank(index as usize, load, &mut out),
            item_type::WAVE_ARCHIVE => {
                if load.has(LoadFlags::WAVE_ARCHIVE) {
                    out.extend(self.warc_file(index));
                }
            }
            _ => return None,
        }
        Some(out)
    }
}

/// The items of a Wii U or Switch group, from its table of items with their load flags. When group tables are in item
/// order, as in 2.0.0 Wii U archives, that order is kept; otherwise the table is sorted, and the items go in the order
/// that gives the group's file order. A file that no item loads is listed by its owner with `listed = false`, and the
/// owners of files a build would add that the group does not hold are returned to go in `without`.
fn group_items(
    spec: &GroupSpec,
    deps: &[Dependency],
    cx: &Expand<'_>,
    group: &str,
    warnings: &mut Vec<String>,
) -> (Vec<Value>, Vec<String>) {
    let n = cx.names;
    let in_group: BTreeSet<u32> = spec.files.iter().map(|f| f.file_id).collect();
    let mut found: Vec<FoundItem> = Vec::new();
    let mut covered: BTreeSet<u32> = BTreeSet::new();
    for (k, d) in deps.iter().enumerate() {
        if deps[..k].contains(d) {
            continue;
        }
        let index = d.item.index() as usize;
        let name = match d.item.kind() {
            item_type::SOUND => n.sounds.get(index),
            item_type::SOUND_GROUP => n.sets.get(index),
            item_type::BANK => n.banks.get(index),
            item_type::WAVE_ARCHIVE => n.warcs.get(index).map(|w| &w.0),
            _ => None,
        };
        let (Some(name), Some(full)) = (name, cx.files(d)) else {
            warnings.push(format!(
                "group `{group}`: item {:#010x} of its table cannot be listed",
                d.item.0
            ));
            continue;
        };
        if found.iter().any(|o| o.name == *name) {
            warnings.push(format!(
                "group `{group}`: `{name}` is in its table more than once, with other load flags; the first is kept"
            ));
            continue;
        }
        let files: Vec<u32> = full
            .iter()
            .copied()
            .filter(|f| in_group.contains(f))
            .collect();
        covered.extend(&files);
        found.push(FoundItem {
            name: name.clone(),
            load: LoadFlags(d.load_flags),
            listed: true,
            files,
            full,
        });
    }
    for f in &spec.files {
        if covered.contains(&f.file_id) {
            continue;
        }
        match cx.owner.get(&f.file_id) {
            Some(o) if !found.iter().any(|x| x.name == *o) => {
                let full = item_id(n, o)
                    .and_then(|item| {
                        cx.files(&Dependency {
                            item,
                            load_flags: LoadFlags::ALL.0,
                        })
                    })
                    .unwrap_or_else(|| vec![f.file_id]);
                found.push(FoundItem {
                    name: o.clone(),
                    load: LoadFlags::ALL,
                    listed: false,
                    files: vec![f.file_id],
                    full,
                });
            }
            Some(_) => {}
            None => warnings.push(format!(
                "group `{group}`: file {} belongs to no item, so a build leaves it out",
                f.file_id
            )),
        }
    }
    let pos = |f: &u32| spec.files.iter().position(|g| g.file_id == *f);
    let mut listed: BTreeSet<u32> = BTreeSet::new();
    let key: Vec<(usize, usize)> = if cx.table_order {
        // The table is in item order already: keep it, and put each file that no item in it loads where it is.
        let mut last = (0, 0);
        found
            .iter()
            .map(|x| {
                if !x.listed {
                    return (x.files.first().and_then(pos).unwrap_or(usize::MAX), 0);
                }
                let first_new = x.files.iter().find(|f| !listed.contains(f)).and_then(pos);
                listed.extend(&x.files);
                last = match first_new {
                    Some(p) => (p, 0),
                    None => (last.0, last.1 + 1),
                };
                last
            })
            .collect()
    } else {
        // A build lists each item's files in item order, skipping files already listed. So the items go in the order
        // that gives the group's own file order: at each file not yet listed, the item whose next new file it is.
        let mut key: Vec<Option<(usize, usize)>> = vec![None; found.len()];
        for (p, f) in spec.files.iter().enumerate() {
            let f = f.file_id;
            if listed.contains(&f) {
                continue;
            }
            let next_new = |k: usize| found[k].files.iter().find(|x| !listed.contains(x)).copied();
            let pick = (0..found.len())
                .find(|&k| key[k].is_none() && next_new(k) == Some(f))
                .or_else(|| {
                    (0..found.len()).find(|&k| key[k].is_none() && found[k].files.contains(&f))
                });
            if let Some(k) = pick {
                key[k] = Some((p, 0));
                listed.extend(&found[k].files);
            }
        }
        // Items that add no new file go after the item that listed their first file.
        key.into_iter()
            .zip(&found)
            .map(|(k, x)| k.unwrap_or((x.files.first().and_then(pos).unwrap_or(usize::MAX), 1)))
            .collect()
    };
    let mut out: Vec<((usize, usize), FoundItem)> = key.into_iter().zip(found).collect();
    out.sort_by_key(|o| o.0);
    let full: Vec<u32> = out.iter().flat_map(|o| o.1.full.iter().copied()).collect();
    let without = left_out(cx, &in_group, &full, group, warnings);
    let items = out
        .into_iter()
        .map(|(_, x)| {
            if x.load == LoadFlags::ALL && x.listed {
                return Value::String(x.name);
            }
            let mut t = Table::new();
            t.insert("name".into(), x.name.into());
            if x.load != LoadFlags::ALL {
                let v = match x.load.names() {
                    Some(names) => Value::Array(names.into_iter().map(Value::from).collect()),
                    None => int(x.load.0),
                };
                t.insert("load".into(), v);
            }
            if !x.listed {
                t.insert("listed".into(), false.into());
            }
            Value::Table(t)
        })
        .collect();
    (items, without)
}

/// The items whose own file a build would add to a group that does not hold it: of `full`, the files the group's
/// items give it in a build.
fn left_out(
    expand: &Expand<'_>,
    in_group: &BTreeSet<u32>,
    full: &[u32],
    group: &str,
    warnings: &mut Vec<String>,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for f in full {
        let internal = !matches!(
            expand.items.files.get(*f as usize),
            Some(ArchiveFile::External(_))
        );
        if internal && !in_group.contains(f) {
            match expand.owner.get(f) {
                Some(o) if !out.contains(o) => out.push(o.clone()),
                Some(_) => {}
                None => warnings.push(format!(
                    "group `{group}`: a build adds file {f}, which belongs to no item"
                )),
            }
        }
    }
    out
}

/// The item ID of the sound, set, bank or wave archive named `name`.
fn item_id(n: &Names, name: &str) -> Option<ItemId> {
    let find = |list: &[String]| list.iter().position(|x| x == name).map(|i| i as u32);
    if let Some(i) = find(&n.sounds) {
        return Some(ItemId::new(item_type::SOUND, i));
    }
    if let Some(i) = find(&n.sets) {
        return Some(ItemId::new(item_type::SOUND_GROUP, i));
    }
    if let Some(i) = find(&n.banks) {
        return Some(ItemId::new(item_type::BANK, i));
    }
    let i = n.warcs.iter().position(|w| w.0 == name)?;
    Some(ItemId::new(item_type::WAVE_ARCHIVE, i as u32))
}

fn wave_settings(t: &mut Table, ws: &wsd::WaveSound) {
    let info = &ws.info;
    if let Some(p) = info.pan().filter(|&p| p != 64) {
        t.insert("pan".into(), int(p.min(127)));
    }
    if let Some(p) = info.surround_pan().filter(|&p| p != 0) {
        t.insert("surround_pan".into(), int(p));
    }
    if let Some(p) = info.pitch().filter(|&p| p != 1.0 && p.is_finite()) {
        t.insert("pitch".into(), Value::Float(f64::from(p)));
    }
    if let Some(e) = &info.envelope {
        if e.release != 127 {
            t.insert("release".into(), int(e.release.min(127)));
        }
    }
    if let Some(sends) = info.sends.as_ref().and_then(sends_table) {
        t.insert("sends".into(), sends.into());
    }
}

/// The `prefetch` value of a stream sound with prefetch data: `true` for the usual version and block count, or else
/// a table with both.
fn prefetch(items: &ArchiveItems, info: &SoundInfo) -> Option<Value> {
    let id = info.stream_prefetch_file(items.flavor.endian())?;
    let data = match items.files.get(id as usize)? {
        ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d) => d,
        _ => return None,
    };
    let file = StreamPrefetch::from_bytes(data).ok()?;
    let (x, y, z) = items.flavor.version_parts(file.header.version);
    let block = file.info.block_size as usize * usize::from(file.info.channel_count);
    let held: usize = file.prefetch.iter().map(|p| p.data.len()).sum();
    let mut blocks = u32::try_from(held.div_ceil(block.max(1))).unwrap_or(u32::MAX);
    // A file that holds a whole short stream says nothing about how many blocks to keep.
    if blocks >= file.info.block_count {
        blocks = blocks.max(PREFETCH_BLOCKS);
    }
    let version = format!("{x}.{y}.{z}");
    if version == DEFAULT_PREFETCH_VERSION && blocks == PREFETCH_BLOCKS {
        return Some(true.into());
    }
    let mut t = Table::new();
    t.insert("version".into(), version.into());
    t.insert("blocks".into(), int(blocks));
    Some(t.into())
}

/// The non-default send levels as a manifest table.
fn sends_table(s: &wsd::Sends) -> Option<Table> {
    let mut sends = Table::new();
    let fx = s.fx_sends();
    for (key, v, default) in [
        ("main", s.main, 127),
        ("aux_a", fx.first().copied().unwrap_or(0), 0),
        ("aux_b", fx.get(1).copied().unwrap_or(0), 0),
    ] {
        if v != default {
            sends.insert(key.into(), int(v.min(127)));
        }
    }
    (!sends.is_empty()).then_some(sends)
}

/// Writes the surround pan, front bypass, filters and sends of a stream track that differ from the defaults.
fn track_extras(t: &mut Table, s: &StreamTrackSettings) {
    if s.surround_pan != 0 {
        t.insert("surround_pan".into(), int(s.surround_pan));
    }
    if s.flags & 1 != 0 {
        t.insert("front_bypass".into(), true.into());
    }
    let mut filters = Table::new();
    if s.lpf != 64 {
        filters.insert("lpf".into(), int(s.lpf.min(64)));
    }
    const BIQUADS: [&str; 6] = ["none", "lpf", "hpf", "bpf512", "bpf1024", "bpf2048"];
    if let Some(&kind) = BIQUADS
        .get(usize::from(s.biquad_type))
        .filter(|_| s.biquad_type != 0)
    {
        filters.insert("biquad_type".into(), kind.into());
    }
    if s.biquad != 0 {
        filters.insert("biquad".into(), int(s.biquad.min(127)));
    }
    if !filters.is_empty() {
        t.insert("filters".into(), filters.into());
    }
    if let Some(sends) = sends_table(&s.sends) {
        t.insert("sends".into(), sends.into());
    }
}

/// Each track of a stream as a WAV file with its volume and pan, the codec and the file version. The tracks come
/// from `settings` when given, and from the stream file's track table otherwise.
#[allow(clippy::type_complexity)]
fn stream_tracks(
    bytes: &[u8],
    name: &str,
    settings: Option<&[StreamTrackSettings]>,
    warnings: &mut Vec<String>,
) -> Result<(Vec<(Vec<u8>, u8, u8)>, Option<Codec>, u32), String> {
    let stream = Stream::from_bytes(bytes).map_err(|e| format!("stream `{name}`: {e}"))?;
    if !stream.version_known() {
        warnings.push(format!(
            "stream `{name}`: unknown version, its layout may be read wrong"
        ));
    }
    let d = decode_stream(bytes).map_err(|e| format!("stream `{name}`: {e}"))?;
    let channels = d.split();
    let list: Vec<(&[u8], u8, u8)> = match (settings, &stream.tracks) {
        (Some(s), _) => s
            .iter()
            .map(|t| (t.channels.as_slice(), t.volume, t.pan))
            .collect(),
        (None, Some(list)) => list
            .iter()
            .map(|t| (t.channels.as_slice(), t.volume, t.pan))
            .collect(),
        (None, None) => Vec::new(),
    };
    let tracks: Vec<(Vec<u8>, u8, u8)> = match list.is_empty() {
        false => list
            .into_iter()
            .map(|(ids, volume, pan)| {
                let chans: Vec<Vec<i16>> = ids
                    .iter()
                    .filter_map(|&c| channels.get(usize::from(c)).cloned())
                    .collect();
                (wav_bytes(&chans, d.sample_rate, d.loop_points), volume, pan)
            })
            .collect(),
        true => vec![(wav_bytes(&channels, d.sample_rate, d.loop_points), 127, 64)],
    };
    Ok((tracks, stream.codec(), stream.header.version))
}

/// Writes each sequence sound as `daw/NAME.mid`, its bank once as `daw/soundfonts/BANK.sf2` and the pairs in `daw/soundfonts.toml`.
fn daw_forms(
    archive: &SoundArchive,
    n: &Names,
    files: &mut Vec<(PathBuf, Vec<u8>)>,
    warnings: &mut Vec<String>,
) {
    let mut by_bank: BTreeMap<ItemId, Vec<usize>> = BTreeMap::new();
    for i in 0..n.sounds.len() {
        let Some(seq_info) = archive.sequence(i as u32) else {
            continue;
        };
        if let Some(&id) = sequence_banks(seq_info, BankSelection::Primary).first() {
            by_bank.entry(id).or_default().push(i);
        }
    }
    let mut index = Table::new();
    for (id, sounds) in by_bank {
        let bank_name = n
            .banks
            .get(id.index() as usize)
            .cloned()
            .unwrap_or_else(|| format!("BANK_{}", id.index()));
        let bank = match ResolvedBank::resolve(archive, &[id]) {
            Ok(bank) => bank,
            Err(e) => {
                for &i in &sounds {
                    let name = &n.sounds[i];
                    warnings.push(format!("`{name}` has no MIDI and SoundFont form: {e}"));
                }
                continue;
            }
        };
        let mut plan = ExportPlan::default();
        let mut midis = Vec::new();
        for i in sounds {
            let name = &n.sounds[i];
            match sequence_midi(archive, i as u32, name, &bank) {
                Ok(m) => {
                    for a in m.plan.aliases {
                        let same_slot = plan
                            .aliases
                            .iter()
                            .find(|b| (b.dst_bank, b.dst_preset) == (a.dst_bank, a.dst_preset));
                        match same_slot {
                            Some(b) if b != &a => warnings.push(format!(
                                "`{name}`: drum preset {} uses the version other sequences of `{bank_name}` play",
                                a.dst_preset
                            )),
                            Some(_) => {}
                            None => plan.aliases.push(a),
                        }
                    }
                    midis.push((name, m.bytes));
                }
                Err(e) => warnings.push(format!("`{name}` has no MIDI and SoundFont form: {e}")),
            }
        }
        if midis.is_empty() {
            continue;
        }
        let meta = Sf2Meta {
            name: bank_name.clone(),
            software: "sarkit".into(),
            comment: format!("Exported by sarkit ({bank_name})"),
        };
        let sf2 = match sf2::write(&bank, &meta, Some(&plan)) {
            Ok(s) => s,
            Err(e) => {
                for (name, _) in midis {
                    warnings.push(format!("`{name}` has no MIDI and SoundFont form: {e}"));
                }
                continue;
            }
        };
        let sf2_path = format!("soundfonts/{}.sf2", file_name(&bank_name));
        for (name, mid) in midis {
            files.push((format!("daw/{}.mid", file_name(name)).into(), mid));
            index.insert(name.clone(), Value::from(sf2_path.as_str()));
        }
        files.push((format!("daw/{sf2_path}").into(), sf2.bytes));
    }
    if !index.is_empty() {
        let text = format!(
            "# The SoundFont that each MIDI file plays with.\n{}",
            toml::to_string(&index).unwrap_or_default()
        );
        files.push(("daw/soundfonts.toml".into(), text.into_bytes()));
    }
}

/// Exports sequence sound `i` as MIDI for `bank`.
fn sequence_midi(
    archive: &SoundArchive,
    i: u32,
    name: &str,
    bank: &ResolvedBank,
) -> Result<midi::MidiExport, String> {
    let info = archive.sound(i).ok_or("no sound entry")?;
    let seq_info = archive.sequence(i).ok_or("no sequence entry")?;
    let bytes = archive.file_data(info.file_id).map_err(|e| e.to_string())?;
    let seq = Sequence::from_bytes(bytes).map_err(|e| e.to_string())?;
    let mut options = MidiOptions::default();
    options.name = name.to_string();
    // Plain programs, so the MIDI file compiles back to programs the game's banks have.
    options.variants = false;
    midi::export(
        seq.data(),
        seq.data_endian(),
        bank,
        seq_info.start_offset(),
        &options,
    )
    .map_err(|e| e.to_string())
}

/// Gives every item an `id` when the manifest order of `lists` would not give each its index.
fn fix_ids(lists: &mut [&mut Vec<Value>], index: &BTreeMap<&str, u32>) {
    let name = |v: &Value| v.get("name").and_then(Value::as_str).map(str::to_string);
    let in_order: Vec<u32> = lists
        .iter()
        .flat_map(|l| l.iter())
        .filter_map(|v| name(v).and_then(|n| index.get(n.as_str()).copied()))
        .collect();
    if in_order.iter().enumerate().all(|(i, &x)| x == i as u32) {
        return;
    }
    for list in lists.iter_mut() {
        for v in list.iter_mut() {
            let Some(n) = name(v) else { continue };
            if let (Some(&id), Value::Table(t)) = (index.get(n.as_str()), v) {
                t.insert("id".into(), int(id));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::PanCurve;

    #[test]
    fn pan_curve_names_match_the_manifest() {
        for (i, name) in PAN_CURVES.iter().enumerate() {
            let curve: PanCurve = Value::from(*name).try_into().unwrap();
            assert_eq!(curve as usize, i, "{name}");
        }
    }
}
