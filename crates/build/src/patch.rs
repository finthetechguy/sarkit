//! Changing some sounds of a finished archive, and keeping the rest of it as it is.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use sarkit_convert::{audio, bank_toml, sf2_import};
use sarkit_format::common::{ItemId, item_type};
use sarkit_format::grp::Dependency;
use sarkit_format::sar::info::{SoundDetail, SoundInfo, option_bit};
use sarkit_format::sar::{ArchiveFile, ArchiveItems, GroupFile, Named};
use sarkit_format::stm::{StreamSpec, Track};
use sarkit_format::wav::{Codec, WaveSpec};
use sarkit_format::{Sequence, SoundArchive, Stream, Wave, WaveArchive, WaveSoundSet};

use crate::cache::Cache;
use crate::compile::{BuildError, alloc_tracks, compile_sequence_file, err, ext, read};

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
    /// Things to know about the result.
    pub warnings: Vec<String>,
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
    let before = ArchiveItems::from_archive(&archive).map_err(|e| err(format!("archive: {e}")))?;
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
            replace_bank(&mut items, b, source, here, &mut warnings)?;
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

    let archive = items
        .build()
        .and_then(|a| a.to_bytes())
        .map_err(|e| err(format!("archive: {e}")))?;
    Ok(Patched {
        before,
        after: items,
        archive,
        streams,
        warnings,
    })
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

fn label_at(seq: &Sequence, offset: u32) -> Option<String> {
    seq.labels
        .iter()
        .find(|l| l.offset == offset)
        .and_then(|l| l.name_str())
        .map(str::to_string)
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
    let new = compile_sequence_file(source, 96, Path::new(""), cache)?;
    let own_start = starts(items, file)
        .into_iter()
        .find(|&(j, _)| j == i)
        .map_or(0, |x| x.1);
    let own_label = label_at(&old, own_start);

    // Each sound that plays the file starts at the label of the same name in the new file.
    let mut moved = Vec::new();
    for (j, start) in starts(items, file) {
        let label = label_at(&old, start);
        let found = label
            .as_deref()
            .and_then(|l| new.sequence.label(l))
            .map(|l| l.offset);
        let new_start = match (found, &new.default_label) {
            (Some(o), _) => o,
            (None, Some(d)) if start == own_start => new.sequence.label(d).map_or(0, |l| l.offset),
            (None, None) if start == own_start && own_label.is_none() => 0,
            _ => {
                return Err(err(format!(
                    "sequence `{}` plays the same file as `{name}` from {}, which the new file has no label for",
                    name_of(items, j),
                    label.map_or_else(|| format!("offset {start:#x}"), |l| format!("label `{l}`")),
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
    war.waves[k] = Some(encode_wave(source, wave_codec(&war, k), cache)?);
    let bytes = war
        .to_bytes()
        .map_err(|e| err(format!("wave sound `{name}`: {e}")))?;
    set_file_data(items, warc, bytes);
    Ok(())
}

/// Encodes `source` as a stream, with the encoding and settings of the stream at `path` when it is found.
fn encode_stream(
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
            warnings.push(format!(
                "stream `{name}`: `{path}` was not found, so it is encoded as DSP ADPCM version 2.2 with one track"
            ));
            (Codec::DspAdpcm, 0x0202_0000, 127, 64)
        }
    };
    let channels: Vec<&[i16]> = a.channels.iter().map(Vec::as_slice).collect();
    let count = channels.len() as u16;
    let mut spec = StreamSpec::sound_maker(channels, codec, a.sample_rate);
    spec.loop_points = a.loop_points;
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
fn set_stream_detail(info: &mut SoundInfo, channels: u16) {
    if let SoundDetail::Stream(d) = &mut info.detail {
        if d.len() < 4 {
            d.resize(4, 0);
        }
        d[0..2].copy_from_slice(&1u16.to_le_bytes());
        d[2..4].copy_from_slice(&channels.to_le_bytes());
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
    let (bytes, channels) = encode_stream(&name, &path, source, options, warnings)?;
    set_stream_detail(&mut items.sounds[i].item, channels);
    Ok((path, bytes))
}

fn replace_bank(
    items: &mut ArchiveItems,
    b: usize,
    source: &Path,
    base: &Path,
    warnings: &mut Vec<String>,
) -> Result<(), BuildError> {
    let name = items.banks[b].name.clone().unwrap_or_default();
    let what = source.display().to_string();
    let file = items.banks[b].item.file_id;
    let bytes = match ext(source).as_str() {
        "toml" => {
            let text = String::from_utf8(read(base, source)?)
                .map_err(|_| err(format!("{what}: not UTF-8 text")))?;
            let bank = bank_toml::from_toml(&text).map_err(|e| err(format!("{what}: {e}")))?;
            bank.to_bytes().map_err(|e| err(format!("{what}: {e}")))?
        }
        "bcbnk" => read(base, source)?,
        "sf2" => {
            let warcs: Vec<u32> = items.banks[b]
                .item
                .wave_archives
                .iter()
                .flatten()
                .map(|w| w.index())
                .collect();
            let &[warc] = warcs.as_slice() else {
                return Err(err(format!(
                    "bank `{name}`: a SoundFont needs the bank to have one wave archive, not {}",
                    warcs.len()
                )));
            };
            let shared = items.banks.iter().enumerate().any(|(o, x)| {
                o != b
                    && x.item
                        .wave_archives
                        .iter()
                        .flatten()
                        .any(|w| w.index() == warc)
            });
            if shared {
                return Err(err(format!(
                    "bank `{name}`: its wave archive is used by other banks too, so a SoundFont cannot replace it"
                )));
            }
            let warc_file = items.wave_archives[warc as usize].item.fields[0];
            let codec = file_data(items, warc_file)
                .and_then(|d| WaveArchive::from_bytes(d).ok())
                .map_or(Codec::DspAdpcm, |w| wave_codec(&w, 0));
            let source_bytes = read(base, source)?;
            let options = sf2_import::ImportOptions {
                archive: ItemId::new(item_type::WAVE_ARCHIVE, warc),
                codec,
            };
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
            let new = compile_sequence_file(&a.source, 96, Path::new(""), cache)?;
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
                true => format!("{}.bcstm", a.name),
                false => format!("{dir}/{}.bcstm", a.name),
            };
            let (bytes, channels) = encode_stream(&a.name, &path, &a.source, options, warnings)?;
            set_stream_detail(&mut info, channels);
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
