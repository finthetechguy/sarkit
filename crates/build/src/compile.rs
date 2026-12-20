//! Compiling a project into a sound archive and its stream files.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use sarkit_convert::{asm, audio, bank_toml, bank_xml, compile as smf, sf2_import};
use sarkit_format::common::{
    FileHeader, FileKind, Flavor, ItemId, OptionParams, item_type, type_id,
};
use sarkit_format::grp::Dependency;
use sarkit_format::sar::info::{
    BankInfo, GroupInfo, PlayerInfo, SequenceSoundInfo, Sound3dInfo, SoundDetail, SoundGroupInfo,
    SoundInfo, WaveArchiveInfo, WaveSoundGroupInfo, WaveSoundInfo, option_bit,
};
use sarkit_format::sar::{
    ArchiveFile, ArchiveItems, GroupFile, GroupSpec, Named, PlayerSettings, StreamSettings,
    StreamSettingsForm,
};
use sarkit_format::seq::event::{Command, decode};
use sarkit_format::stm::{StreamSpec, Track};
use sarkit_format::wav::{Codec, WaveSpec};
use sarkit_format::wsd::{self, NoteEvent, NoteInfo, Sends, WaveSound, WaveSoundSet};
use sarkit_format::{Endian, Sequence, Stream, StreamPrefetch, Wave, WaveArchive as WarFile};

use crate::cache::Cache;
use crate::manifest::{
    self, DecayCurve, Encoding, GroupOutput, LoadFlags, Loop, PanMode, Project, Sound3d, assign_ids,
};

/// Version of the group files SoundMaker writes into archives.
const GROUP_VERSION: u32 = 0x0100_0000;
/// Version of the wave sound set files SoundMaker writes.
const WSD_VERSION: u32 = 0x0100_0000;
/// Reference type of a table of item IDs.
const TABLE: u16 = type_id::BYTE_TABLE;

/// Why a project could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildError(pub(crate) String);

impl BuildError {
    /// The message, which is also what [`Display`](fmt::Display) prints.
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BuildError {}

pub(crate) fn err(message: impl Into<String>) -> BuildError {
    BuildError(message.into())
}

/// A built archive.
#[derive(Debug, Clone)]
pub struct Built {
    /// The archive's items.
    pub items: ArchiveItems,
    /// The archive file.
    pub archive: Vec<u8>,
    /// Stream files, by the path the archive stores, relative to the archive.
    pub streams: Vec<(String, Vec<u8>)>,
    /// Group files kept outside the archive, by the file name they take next to it.
    pub groups: Vec<(String, Vec<u8>)>,
    /// Settings that were left out, and other notes.
    pub warnings: Vec<String>,
}

/// A wave in a wave archive that is built from source files.
#[derive(Debug, Clone, PartialEq)]
struct WaveEntry {
    path: PathBuf,
    codec: Codec,
    looping: Loop,
}

/// What fills a wave archive.
#[derive(Debug, Clone, Default)]
struct WarcContent {
    name: Option<String>,
    ready: Option<PathBuf>,
    waves: Vec<WaveEntry>,
    imported: Option<Vec<u8>>,
    load_individually: bool,
}

impl WarcContent {
    fn add(&mut self, entry: WaveEntry) -> u32 {
        match self.waves.iter().position(|w| *w == entry) {
            Some(i) => i as u32,
            None => {
                self.waves.push(entry);
                self.waves.len() as u32 - 1
            }
        }
    }
}

pub(crate) fn codec(e: Encoding) -> Codec {
    match e {
        Encoding::Adpcm => Codec::DspAdpcm,
        Encoding::Pcm16 => Codec::Pcm16,
        Encoding::Pcm8 => Codec::Pcm8,
    }
}

pub(crate) fn read(base: &Path, path: &Path) -> Result<Vec<u8>, BuildError> {
    let full = base.join(path);
    std::fs::read(&full).map_err(|e| err(format!("{}: {e}", full.display())))
}

pub(crate) fn ext(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Reads an audio file and applies a loop setting.
fn load_audio(path: &Path, looping: Loop) -> Result<audio::Audio, BuildError> {
    let bytes = std::fs::read(path).map_err(|e| err(format!("{}: {e}", path.display())))?;
    let mut a = audio::read(&bytes).map_err(|e| err(format!("{}: {e}", path.display())))?;
    if a.is_empty() {
        return Err(err(format!("{}: no samples", path.display())));
    }
    match looping {
        Loop::FromSource => {}
        Loop::Whole(false) => a.loop_points = None,
        Loop::Whole(true) => a.loop_points = Some((0, a.len() as u32)),
        Loop::Points([s, e]) => {
            if e as usize > a.len() {
                return Err(err(format!(
                    "{}: loop end {e} is past the last sample {}",
                    path.display(),
                    a.len()
                )));
            }
            a.loop_points = Some((s, e));
        }
    }
    Ok(a)
}

/// Encodes one wave as SoundMaker does.
fn encode_wave(entry: &WaveEntry, cache: &Cache) -> Result<Vec<u8>, BuildError> {
    let source =
        std::fs::read(&entry.path).map_err(|e| err(format!("{}: {e}", entry.path.display())))?;
    let key = format!("wave {:?} {:?}", entry.codec, entry.looping);
    cache.get_or(&key, &[&source], || {
        let a = load_audio(&entry.path, entry.looping)?;
        let channels: Vec<&[i16]> = a.channels.iter().map(Vec::as_slice).collect();
        let mut spec = WaveSpec::sound_maker(channels, entry.codec, a.sample_rate);
        spec.loop_points = a.loop_points;
        Wave::build(&spec)
            .and_then(|w| w.to_bytes())
            .map_err(|e| err(format!("{}: {e}", entry.path.display())))
    })
}

/// A compiled sequence file with its labels.
pub(crate) struct SeqFile {
    pub(crate) bytes: Vec<u8>,
    pub(crate) sequence: Sequence,
    pub(crate) default_label: Option<String>,
}

pub(crate) fn compile_sequence(
    s: &manifest::SequenceSound,
    flavor: Flavor,
    base: &Path,
    cache: &Cache,
) -> Result<SeqFile, BuildError> {
    compile_sequence_file(&s.source, s.timebase, flavor, base, cache)
}

/// Compiles a MIDI, text MML or `.bcseq` file into a sequence file.
pub(crate) fn compile_sequence_file(
    path: &Path,
    timebase: u16,
    flavor: Flavor,
    base: &Path,
    cache: &Cache,
) -> Result<SeqFile, BuildError> {
    let what = path.display().to_string();
    let source = read(base, path)?;
    let stem = path
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("sequence")
        .to_string();
    let (bytes, default_label) = match ext(path).as_str() {
        "mid" | "midi" | "smf" => {
            let key = format!("smf {stem} {timebase} {flavor:?}");
            let bytes = cache.get_or(&key, &[&source], || {
                let mut options = smf::CompileOptions::new(&stem);
                options.timebase = timebase;
                let compiled =
                    smf::compile(&source, &options).map_err(|e| err(format!("{what}: {e}")))?;
                let sequence = match flavor.sequence_data_endian() {
                    Endian::Big => compiled.sequence,
                    endian => asm::assemble_for(&compiled.text, endian)
                        .map_err(|e| err(format!("{what}: {e}")))?,
                };
                sequence
                    .to_sequence_for(flavor)
                    .to_bytes()
                    .map_err(|e| err(format!("{what}: {e}")))
            })?;
            (bytes, Some(format!("SMF_{stem}_Start")))
        }
        "bcseq" | "bfseq" => (
            crate::flavor::convert(source, flavor).map_err(|e| err(format!("{what}: {e}")))?,
            None,
        ),
        _ => {
            let key = match flavor {
                Flavor::Ctr => "mml".to_string(),
                _ => format!("mml {flavor:?}"),
            };
            let bytes = cache.get_or(&key, &[&source], || {
                let text = asm::decode_text(&source);
                let assembled = asm::assemble_for(&text, flavor.sequence_data_endian())
                    .map_err(|e| err(format!("{what}: {e}")))?;
                assembled
                    .to_sequence_for(flavor)
                    .to_bytes()
                    .map_err(|e| err(format!("{what}: {e}")))
            })?;
            (bytes, None)
        }
    };
    let sequence = Sequence::from_bytes(&bytes).map_err(|e| err(format!("{what}: {e}")))?;
    Ok(SeqFile {
        bytes,
        sequence,
        default_label,
    })
}

/// The tracks a sequence allocates when it starts at `pc`, from an `alloc_track` there or just before it.
///
/// Track 0 is always allocated.
pub(crate) fn alloc_tracks(seq: &Sequence, pc: u32) -> u32 {
    let at = |start: usize| match decode(seq.data(), start, seq.data_endian()) {
        Ok((event, next)) => match event.command {
            Command::AllocTrack(mask) => Some((u32::from(mask), next)),
            _ => None,
        },
        Err(_) => None,
    };
    let pc = pc as usize;
    let mask = at(pc)
        .map(|(m, _)| m)
        .or_else(|| {
            let before = pc.checked_sub(3)?;
            at(before).filter(|&(_, next)| next == pc).map(|(m, _)| m)
        })
        .unwrap_or(0);
    mask | 1
}

fn sound_options(
    pan_mode: PanMode,
    pan_curve: manifest::PanCurve,
    priority: u8,
    actor: u8,
    front_bypass: bool,
    user_param: u32,
) -> OptionParams {
    let mut o = OptionParams::default();
    let mode = match pan_mode {
        PanMode::Dual => 0,
        PanMode::Balance => 1,
    };
    o.set(option_bit::SOUND_PAN, mode | (pan_curve as u32) << 8);
    o.set(
        option_bit::SOUND_PRIORITY,
        u32::from(priority) | u32::from(actor) << 8,
    );
    if front_bypass {
        o.set(option_bit::SOUND_FRONT_BYPASS, 1);
    }
    o.set(31, user_param);
    o
}

pub(crate) fn sound_3d(s: &Option<Sound3d>) -> Option<Sound3dInfo> {
    let s = s.as_ref()?;
    let flags = [s.volume, s.priority, s.pan, s.surround_pan, s.filter]
        .iter()
        .enumerate()
        .map(|(i, &on)| u32::from(on) << i)
        .sum();
    Some(Sound3dInfo {
        flags,
        decay_ratio: s.decay_ratio.to_bits(),
        decay_curve: match s.decay_curve {
            DecayCurve::Log => 1,
            DecayCurve::Linear => 2,
        },
        doppler_factor: s.doppler_factor,
        reserved: [0; 6],
        extra: Vec::new(),
    })
}

fn priority_option(priority: u8, fixed: bool) -> OptionParams {
    let mut o = OptionParams::default();
    o.set(0, u32::from(priority) | u32::from(fixed) << 8);
    o
}

/// Builds a project whose files sit under `base`.
pub fn build(project: &Project, base: &Path, cache: &Cache) -> Result<Built, BuildError> {
    project
        .validate(base)
        .map_err(|e| err(format!("the project is not valid:\n{e}")))?;
    if project.archive.layout.is_some() {
        return crate::layout::build(project, base, cache);
    }
    let flavor = project.flavor();
    let mut warnings = Vec::new();
    let mut items = ArchiveItems::new(flavor, project.version().unwrap_or(0x0200_0000));
    items.string_table = project.archive.string_table;
    let l = &project.archive.limits;
    items.player_settings = PlayerSettings {
        sequences: l.sequences,
        sequence_tracks: l.sequence_tracks,
        streams: l.streams,
        stream_tracks: l.stream_tracks,
        stream_channels: l.stream_channels,
        waves: l.wave_sounds,
        wave_tracks: l.wave_sound_tracks,
        stream_buffer_times: l.stream_buffer_times,
        extra: 0,
    };

    // Table indices.
    #[derive(Clone, Copy)]
    enum Snd {
        Stream(usize),
        Wave(usize),
        Seq(usize),
    }
    let mut sound_list: Vec<(&String, Option<u32>, Snd)> = Vec::new();
    sound_list.extend(
        project
            .streams
            .iter()
            .enumerate()
            .map(|(i, s)| (&s.name, s.id, Snd::Stream(i))),
    );
    sound_list.extend(
        project
            .wave_sounds
            .iter()
            .enumerate()
            .map(|(i, s)| (&s.name, s.id, Snd::Wave(i))),
    );
    sound_list.extend(
        project
            .sequences
            .iter()
            .enumerate()
            .map(|(i, s)| (&s.name, s.id, Snd::Seq(i))),
    );
    let ids = assign_ids(&sound_list.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>())?;
    let mut sounds: Vec<Option<Snd>> = vec![None; sound_list.len()];
    let mut sound_id: BTreeMap<&str, u32> = BTreeMap::new();
    for (x, &id) in sound_list.iter().zip(&ids) {
        sounds[id as usize] = Some(x.2);
        sound_id.insert(x.0, id);
    }
    let sounds: Vec<Snd> = sounds.into_iter().flatten().collect();

    let index_of =
        |list: Vec<(&String, Option<u32>)>| -> Result<BTreeMap<String, u32>, BuildError> {
            let ids = assign_ids(&list)?;
            Ok(list
                .iter()
                .zip(ids)
                .map(|(x, id)| (x.0.clone(), id))
                .collect())
        };
    let mut set_list: Vec<(&String, Option<u32>)> = project
        .wave_sound_sets
        .iter()
        .map(|s| (&s.name, s.id))
        .collect();
    set_list.extend(project.sequence_sets.iter().map(|s| (&s.name, s.id)));
    let set_id = index_of(set_list)?;
    let bank_id = index_of(project.banks.iter().map(|b| (&b.name, b.id)).collect())?;
    let player_id = index_of(project.players.iter().map(|p| (&p.name, p.id)).collect())?;
    let group_id = index_of(project.groups.iter().map(|g| (&g.name, g.id)).collect())?;
    let named_warc_id = index_of(
        project
            .wave_archives
            .iter()
            .map(|w| (&w.name, w.id))
            .collect(),
    )?;

    // Wave archives: named ones first, then one for each set and bank that names none.
    let mut warcs: Vec<WarcContent> = vec![WarcContent::default(); project.wave_archives.len()];
    for w in &project.wave_archives {
        let c = &mut warcs[named_warc_id[&w.name] as usize];
        c.name = (!w.name.is_empty() && !w.anonymous).then(|| w.name.clone());
        c.ready = w.file.as_ref().map(|f| base.join(f));
        c.load_individually = w.load_individually;
    }
    let named_warcs = warcs.len();
    let mut set_warc: BTreeMap<&str, u32> = BTreeMap::new();
    let mut wsets: Vec<&manifest::WaveSoundSet> = project.wave_sound_sets.iter().collect();
    wsets.sort_by_key(|s| set_id[&s.name]);
    for s in &wsets {
        let id = match &s.wave_archive {
            Some(w) => named_warc_id[w],
            None if s.file.is_some() => continue,
            None => {
                warcs.push(WarcContent::default());
                warcs.len() as u32 - 1
            }
        };
        set_warc.insert(&s.name, id);
    }
    let mut banks: Vec<&manifest::Bank> = project.banks.iter().collect();
    banks.sort_by_key(|b| bank_id[&b.name]);
    let mut bank_warcs: BTreeMap<&str, Vec<u32>> = BTreeMap::new();
    for b in &banks {
        let ids = match b.wave_archives.is_empty() {
            false => b.wave_archives.iter().map(|w| named_warc_id[w]).collect(),
            true if ext(&b.source) == "bcbnk" => Vec::new(),
            true if !needs_new_archive(base, b)? => Vec::new(),
            true => {
                warcs.push(WarcContent::default());
                vec![warcs.len() as u32 - 1]
            }
        };
        bank_warcs.insert(&b.name, ids);
    }
    let warc_item = |i: u32| ItemId::new(item_type::WAVE_ARCHIVE, i);

    // Banks.
    let mut bank_files: Vec<Vec<u8>> = Vec::new();
    for b in &banks {
        let what = b.source.display().to_string();
        let own = &bank_warcs[b.name.as_str()];
        let first = own.first().copied();
        let bytes = match ext(&b.source).as_str() {
            "bcbnk" => read(base, &b.source)?,
            "sf2" => {
                let id =
                    first.ok_or_else(|| err(format!("bank `{}` has no wave archive", b.name)))?;
                let c = &mut warcs[id as usize];
                if c.ready.is_some() || !c.waves.is_empty() || c.imported.is_some() {
                    return Err(err(format!(
                        "bank `{}`: a SoundFont needs a wave archive of its own",
                        b.name
                    )));
                }
                let source = read(base, &b.source)?;
                let mut options = sf2_import::ImportOptions::default();
                options.archive = warc_item(id);
                options.codec = codec(b.encoding);
                let key = format!("sf2 {:?} {id}", options.codec);
                let both = cache.get_or(&key, &[&source], || {
                    let imported = sf2_import::import(&source, &options)
                        .map_err(|e| err(format!("{what}: {e}")))?;
                    let bank = imported
                        .bank
                        .to_bytes()
                        .map_err(|e| err(format!("{what}: {e}")))?;
                    let war = imported
                        .waves
                        .to_bytes()
                        .map_err(|e| err(format!("{what}: {e}")))?;
                    Ok(pack(&[&bank, &war]))
                })?;
                let parts = unpack(&both).ok_or_else(|| err("bad cache entry"))?;
                c.imported = Some(parts[1].clone());
                parts[0].clone()
            }
            "cbnk" | "xml" => {
                let id =
                    first.ok_or_else(|| err(format!("bank `{}` has no wave archive", b.name)))?;
                let text = String::from_utf8(read(base, &b.source)?)
                    .map_err(|_| err(format!("{what}: not UTF-8 text")))?;
                let c = &mut warcs[id as usize];
                let mut table = bank_xml::WaveTable::new(warc_item(id));
                table.sources = c
                    .waves
                    .iter()
                    .map(|w| bank_xml::WaveSource {
                        path: w.path.clone(),
                        codec: w.codec,
                    })
                    .collect();
                let dir = base.join(&b.source);
                let dir = dir.parent().unwrap_or(base);
                let bank = bank_xml::read_bank(&text, dir, &mut table)
                    .map_err(|e| err(format!("{what}: {e}")))?;
                for s in table.sources.into_iter().skip(c.waves.len()) {
                    c.waves.push(WaveEntry {
                        path: s.path,
                        codec: s.codec,
                        looping: Loop::FromSource,
                    });
                }
                bank.to_bytes().map_err(|e| err(format!("{what}: {e}")))?
            }
            _ => {
                let text = String::from_utf8(read(base, &b.source)?)
                    .map_err(|_| err(format!("{what}: not UTF-8 text")))?;
                let dir = base.join(&b.source);
                let dir = dir.parent().unwrap_or(base).to_path_buf();
                let text =
                    resolve_toml_waves(&text, &dir, first, codec(b.encoding), |id, path, codec| {
                        let c = &mut warcs[id as usize];
                        if c.ready.is_some() || c.imported.is_some() {
                            return Err(
                                "a wave with a `source` needs a wave archive built from files"
                                    .into(),
                            );
                        }
                        Ok(c.add(WaveEntry {
                            path,
                            codec,
                            looping: Loop::FromSource,
                        }))
                    })
                    .map_err(|e| err(format!("{what}: {e}")))?;
                let bank = bank_toml::from_toml(&text).map_err(|e| err(format!("{what}: {e}")))?;
                bank.to_bytes().map_err(|e| err(format!("{what}: {e}")))?
            }
        };
        bank_files.push(bytes);
    }

    // Wave sound sets.
    let mut set_sounds: BTreeMap<&str, Vec<u32>> = BTreeMap::new();
    for (i, s) in sounds.iter().enumerate() {
        match *s {
            Snd::Wave(w) => set_sounds
                .entry(&project.wave_sounds[w].set)
                .or_default()
                .push(i as u32),
            Snd::Seq(q) => {
                if let Some(set) = &project.sequences[q].set {
                    set_sounds.entry(set).or_default().push(i as u32);
                }
            }
            Snd::Stream(_) => {}
        }
    }
    let mut wsd_files: Vec<Vec<u8>> = Vec::new();
    let mut wave_index: BTreeMap<usize, u32> = BTreeMap::new();
    for s in &wsets {
        let members = set_sounds.get(s.name.as_str()).cloned().unwrap_or_default();
        if let Some(f) = &s.file {
            wsd_files.push(read(base, f)?);
            for (n, &sid) in members.iter().enumerate() {
                if let Snd::Wave(w) = sounds[sid as usize] {
                    wave_index.insert(w, project.wave_sounds[w].index.unwrap_or(n as u32));
                }
            }
            continue;
        }
        let warc = set_warc[s.name.as_str()];
        let mut set = WaveSoundSet {
            header: header(FileKind::WaveSound, WSD_VERSION, 0x20, &[0x6800]),
            waves: Vec::new(),
            sounds: Vec::new(),
        };
        for (n, &sid) in members.iter().enumerate() {
            let Snd::Wave(w) = sounds[sid as usize] else {
                continue;
            };
            let ws = &project.wave_sounds[w];
            let path = base.join(ws.source.as_ref().expect("validated"));
            let index = warcs[warc as usize].add(WaveEntry {
                path,
                codec: codec(ws.encoding),
                looping: ws.looping,
            });
            let wref = sarkit_format::bnk::WaveRef {
                archive: warc_item(warc),
                index,
            };
            let table_index = match set.waves.iter().position(|r| *r == wref) {
                Some(i) => i,
                None => {
                    set.waves.push(wref);
                    set.waves.len() - 1
                }
            };
            set.sounds
                .push(wave_sound(ws, table_index as u32, &mut warnings));
            wave_index.insert(w, n as u32);
        }
        wsd_files.push(
            set.to_bytes()
                .map_err(|e| err(format!("set `{}`: {e}", s.name)))?,
        );
    }

    // Sequence files, one per distinct source.
    let mut seq_sources: Vec<&Path> = Vec::new();
    let mut seq_files: Vec<SeqFile> = Vec::new();
    for s in &sounds {
        if let Snd::Seq(q) = *s {
            let src = project.sequences[q].source.as_path();
            if !seq_sources.contains(&src) {
                seq_sources.push(src);
                seq_files.push(compile_sequence(
                    &project.sequences[q],
                    flavor,
                    base,
                    cache,
                )?);
            }
        }
    }

    // Streams.
    let mut stream_files: Vec<(String, Vec<u8>, Vec<u16>, u16)> = Vec::new();
    for s in &sounds {
        if let Snd::Stream(i) = *s {
            stream_files.push(build_stream(
                project,
                &project.streams[i],
                base,
                cache,
                &mut warnings,
            )?);
        }
    }

    // Prefetch files, by stream index.
    let form = stream_form(project);
    let n_streams = stream_files.len();
    let mut prefetch_files: Vec<Vec<u8>> = Vec::new();
    let mut prefetch_of: Vec<Option<u32>> = Vec::new();
    let stream_list = sounds.iter().filter_map(|s| match *s {
        Snd::Stream(k) => Some(&project.streams[k]),
        _ => None,
    });
    for (i, (st, (path, bytes, ..))) in stream_list.zip(&stream_files).enumerate() {
        let Some(p) = &st.prefetch else {
            prefetch_of.push(None);
            continue;
        };
        if form != StreamSettingsForm::Long {
            warnings.push(format!(
                "stream `{}`: prefetch data needs archive version 2.2.0 or later, so it is left out",
                st.name
            ));
            prefetch_of.push(None);
            continue;
        }
        let file = prefetch_file(st, p, bytes, flavor)?;
        // Sounds that play the same stream file share its prefetch file, as in retail archives.
        let shared = (0..i).find_map(|j| {
            prefetch_of[j].filter(|&id| {
                stream_files[j].0 == *path && prefetch_files[id as usize - n_streams] == file
            })
        });
        let id = match shared {
            Some(id) => id,
            None => {
                prefetch_files.push(file);
                (n_streams + prefetch_files.len() - 1) as u32
            }
        };
        prefetch_of.push(Some(id));
    }

    // File IDs, in the order SoundMaker gives them.
    let seq_base = n_streams + prefetch_files.len();
    let wsd_base = seq_base + seq_files.len();
    let set_file: BTreeMap<&str, u32> = wsets
        .iter()
        .enumerate()
        .map(|(i, s)| (s.name.as_str(), (wsd_base + i) as u32))
        .collect();
    let bank_base = wsd_base + wsd_files.len();
    let warc_base = bank_base + bank_files.len();
    let group_base = warc_base + named_warcs;
    let auto_base = group_base + project.groups.len();
    let warc_file = |i: u32| -> u32 {
        let i = i as usize;
        if i < named_warcs {
            (warc_base + i) as u32
        } else {
            (auto_base + i - named_warcs) as u32
        }
    };

    for (path, ..) in &stream_files {
        items.files.push(ArchiveFile::External(path.clone()));
    }
    for f in prefetch_files {
        items.files.push(ArchiveFile::Internal(f));
    }
    for f in &seq_files {
        items.files.push(ArchiveFile::Internal(f.bytes.clone()));
    }
    for f in wsd_files {
        items.files.push(ArchiveFile::Internal(f));
    }
    for f in bank_files {
        items.files.push(ArchiveFile::Internal(f));
    }
    let mut warc_bytes = Vec::with_capacity(warcs.len());
    for (i, c) in warcs.iter().enumerate() {
        let bytes = if let Some(p) = &c.ready {
            std::fs::read(p).map_err(|e| err(format!("{}: {e}", p.display())))?
        } else if let Some(b) = &c.imported {
            b.clone()
        } else {
            let waves = c
                .waves
                .iter()
                .map(|w| encode_wave(w, cache))
                .collect::<Result<Vec<_>, _>>()?;
            if waves.is_empty() {
                warnings.push(format!("wave archive {i} has no waves"));
            }
            WarFile::build(Flavor::Ctr, waves)
                .to_bytes()
                .map_err(|e| err(format!("wave archive {i}: {e}")))?
        };
        warc_bytes.push(bytes);
    }
    for b in &warc_bytes[..named_warcs] {
        items.files.push(ArchiveFile::Internal(b.clone()));
    }
    let group_slot = items.files.len();
    for _ in &project.groups {
        items.files.push(ArchiveFile::None);
    }
    for b in &warc_bytes[named_warcs..] {
        items.files.push(ArchiveFile::Internal(b.clone()));
    }

    // Sound table.
    let player_of = |p: &Option<String>| -> ItemId {
        let i = match p {
            Some(p) => player_id[p],
            None => 0,
        };
        ItemId::new(item_type::PLAYER, i)
    };
    let mut seq_start: Vec<(u32, u32)> = Vec::new();
    let mut stream_n = 0;
    for (i, s) in sounds.iter().enumerate() {
        let (name, info) = match *s {
            Snd::Stream(k) => {
                let st = &project.streams[k];
                let (_, _, tracks, channels) = &stream_files[stream_n];
                let mut settings = stream_settings(st, tracks, form);
                settings.channels = *channels;
                settings.prefetch_file = prefetch_of[stream_n];
                let detail = settings.to_bytes(form, flavor);
                let file_id = stream_n as u32;
                stream_n += 1;
                if form != StreamSettingsForm::Long
                    && (st.pitch != 1.0 || st.sends != manifest::Sends::default())
                {
                    warnings.push(format!(
                        "stream `{}`: pitch and sends are not stored in this archive version",
                        st.name
                    ));
                }
                (
                    &st.name,
                    SoundInfo {
                        file_id,
                        player_id: player_of(&st.player),
                        volume: st.volume,
                        remote_filter: st.remote_filter,
                        reserved: 0,
                        detail_reserved: 0,
                        options: sound_options(
                            st.pan_mode,
                            st.pan_curve,
                            st.player_priority,
                            st.actor_player,
                            st.front_bypass,
                            st.user_param,
                        ),
                        sound_3d: sound_3d(&st.sound_3d),
                        detail: SoundDetail::Stream(detail),
                        tail: Vec::new(),
                    },
                )
            }
            Snd::Wave(k) => {
                let w = &project.wave_sounds[k];
                let set_pos = wsets
                    .iter()
                    .position(|s| s.name == w.set)
                    .expect("validated");
                (
                    &w.name,
                    SoundInfo {
                        file_id: (wsd_base + set_pos) as u32,
                        player_id: player_of(&w.player),
                        volume: w.volume,
                        remote_filter: w.remote_filter,
                        reserved: 0,
                        detail_reserved: 0,
                        options: sound_options(
                            w.pan_mode,
                            w.pan_curve,
                            w.player_priority,
                            w.actor_player,
                            w.front_bypass,
                            w.user_param,
                        ),
                        sound_3d: sound_3d(&w.sound_3d),
                        detail: SoundDetail::Wave(WaveSoundInfo {
                            index: wave_index[&k],
                            alloc_track_count: 1,
                            options: priority_option(w.channel_priority, w.release_priority_fixed),
                        }),
                        tail: Vec::new(),
                    },
                )
            }
            Snd::Seq(k) => {
                let q = &project.sequences[k];
                let f = seq_sources
                    .iter()
                    .position(|p| *p == q.source.as_path())
                    .expect("compiled");
                let file = &seq_files[f];
                let start = match (&q.label, q.start_offset) {
                    (_, Some(o)) => o,
                    (Some(l), None) => {
                        file.sequence.label(l).map(|l| l.offset).ok_or_else(|| {
                            err(format!(
                                "sequence `{}`: no label `{l}` in {}",
                                q.name,
                                q.source.display()
                            ))
                        })?
                    }
                    (None, None) => file
                        .default_label
                        .as_deref()
                        .and_then(|l| file.sequence.label(l))
                        .map_or(0, |l| l.offset),
                };
                seq_start.push((i as u32, start));
                let mut options = OptionParams::default();
                options.set(option_bit::SEQ_START_OFFSET, start);
                options.set(
                    option_bit::SEQ_PRIORITY,
                    u32::from(q.channel_priority) | u32::from(q.release_priority_fixed) << 8,
                );
                (
                    &q.name,
                    SoundInfo {
                        file_id: (seq_base + f) as u32,
                        player_id: player_of(&q.player),
                        volume: q.volume,
                        remote_filter: q.remote_filter,
                        reserved: 0,
                        detail_reserved: 0,
                        options: sound_options(
                            q.pan_mode,
                            q.pan_curve,
                            q.player_priority,
                            q.actor_player,
                            q.front_bypass,
                            q.packed_user_param(),
                        ),
                        sound_3d: sound_3d(&q.sound_3d),
                        detail: SoundDetail::Sequence(SequenceSoundInfo {
                            bank_table_type: TABLE,
                            banks: q
                                .banks
                                .iter()
                                .map(|b| ItemId::new(item_type::BANK, bank_id[b]))
                                .collect(),
                            alloc_track_flags: q
                                .alloc_tracks
                                .unwrap_or_else(|| alloc_tracks(&file.sequence, start)),
                            options,
                        }),
                        tail: Vec::new(),
                    },
                )
            }
        };
        items.sounds.push(Named::new(name, info));
    }

    // Sound groups.
    // Each set with whether it is a wave sound set, and the wave archive its entry lists.
    let mut sets: Vec<(&String, bool, Option<u32>)> = project
        .wave_sound_sets
        .iter()
        .map(|s| {
            let listed = s
                .wave_archive
                .as_ref()
                .filter(|_| s.list_wave_archives)
                .map(|w| named_warc_id[w]);
            (&s.name, true, listed)
        })
        .collect();
    sets.extend(project.sequence_sets.iter().map(|s| (&s.name, false, None)));
    sets.sort_by_key(|s| set_id[s.0]);
    for (name, wave, listed) in sets {
        let members = set_sounds.get(name.as_str()).cloned().unwrap_or_default();
        let (start_id, end_id, file_ids) = match (members.first(), members.last()) {
            (Some(&first), Some(&last)) => {
                if last - first + 1 != members.len() as u32 {
                    return Err(err(format!(
                        "the sounds of set `{name}` are not next to each other in the sound table; give them fixed ids or list them together"
                    )));
                }
                let mut file_ids: Vec<u32> = Vec::new();
                for &m in &members {
                    let f = items.sounds[m as usize].item.file_id;
                    if !file_ids.contains(&f) {
                        file_ids.push(f);
                    }
                }
                (
                    ItemId::new(item_type::SOUND, first),
                    ItemId::new(item_type::SOUND, last),
                    file_ids,
                )
            }
            // An empty wave sound set still lists its own file.
            _ => (
                ItemId::NONE,
                ItemId::NONE,
                set_file.get(name.as_str()).copied().into_iter().collect(),
            ),
        };
        items.sound_groups.push(Named::new(
            name,
            SoundGroupInfo {
                start_id,
                end_id,
                file_table_type: TABLE,
                file_ids: Some(file_ids),
                options: OptionParams::default(),
                detail_type: if wave {
                    type_id::WAVE_SOUND_GROUP_INFO
                } else {
                    0
                },
                wave_sound_group: wave.then(|| WaveSoundGroupInfo {
                    table_type: TABLE,
                    wave_archives: Some(listed.into_iter().map(warc_item).collect()),
                    options: OptionParams::default(),
                }),
                tail: Vec::new(),
            },
        ));
    }

    // Banks, wave archives and players.
    for (i, b) in banks.iter().enumerate() {
        items.banks.push(Named::new(
            &b.name,
            BankInfo {
                file_id: (bank_base + i) as u32,
                table_type: TABLE,
                wave_archives: Some(if b.list_wave_archives {
                    bank_warcs[b.name.as_str()]
                        .iter()
                        .map(|&w| warc_item(w))
                        .collect()
                } else {
                    Vec::new()
                }),
                options: OptionParams::default(),
                tail: Vec::new(),
            },
        ));
    }
    for (i, c) in warcs.iter().enumerate() {
        items.wave_archives.push(Named {
            name: c.name.clone(),
            item: WaveArchiveInfo {
                fields: [warc_file(i as u32), u32::from(c.load_individually)],
                options: OptionParams::default(),
                tail: Vec::new(),
            },
        });
    }
    let mut players: Vec<&manifest::Player> = project.players.iter().collect();
    players.sort_by_key(|p| player_id[&p.name]);
    for p in players {
        let mut options = OptionParams::default();
        if let Some(h) = p.heap_size {
            options.set(option_bit::PLAYER_HEAP_SIZE, h);
        }
        items.players.push(Named::new(
            &p.name,
            PlayerInfo {
                fields: [p.max_sounds],
                options,
                tail: Vec::new(),
            },
        ));
    }

    // Groups. Each file an item needs, with the load flag that picks it (0 for a stream, which is always needed).
    let (seq, wsd, bnk, war) = (
        LoadFlags::SEQUENCE,
        LoadFlags::WAVE_SOUND_SET,
        LoadFlags::BANK,
        LoadFlags::WAVE_ARCHIVE,
    );
    let bank_needs: Vec<Vec<(u32, u32)>> = banks
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let mut v = vec![((bank_base + i) as u32, bnk)];
            v.extend(
                bank_warcs[b.name.as_str()]
                    .iter()
                    .map(|&w| (warc_file(w), war)),
            );
            v
        })
        .collect();
    let sound_needs: Vec<Vec<(u32, u32)>> = items
        .sounds
        .iter()
        .zip(&sounds)
        .map(|(s, kind)| {
            let file = s.item.file_id;
            let mut v = Vec::new();
            match *kind {
                Snd::Seq(_) => {
                    v.push((file, seq));
                    if let SoundDetail::Sequence(q) = &s.item.detail {
                        for b in &q.banks {
                            v.extend_from_slice(&bank_needs[b.index() as usize]);
                        }
                    }
                }
                Snd::Wave(w) => {
                    v.push((file, wsd));
                    if let Some(&warc) = set_warc.get(project.wave_sounds[w].set.as_str()) {
                        v.push((warc_file(warc), war));
                    }
                }
                Snd::Stream(_) => {
                    v.push((file, 0));
                    if let Some(f) = prefetch_of[file as usize] {
                        v.push((f, 0));
                    }
                }
            }
            v
        })
        .collect();
    let set_needs = |name: &str| -> Vec<(u32, u32)> {
        let mut v = Vec::new();
        if let Some(&f) = set_file.get(name) {
            v.push((f, wsd));
        }
        if let Some(&w) = set_warc.get(name) {
            v.push((warc_file(w), war));
        }
        for &s in set_sounds.get(name).into_iter().flatten() {
            v.extend_from_slice(&sound_needs[s as usize]);
        }
        v
    };
    // Wii U and Switch groups are version 1.0.0, and their table of items is what the game loads.
    let f_file = flavor != Flavor::Ctr;
    let sorted_table = manifest::version_parts(&project.archive.version)
        .is_none_or(|(major, minor, _)| (major, minor) >= (2, 2));
    let mut groups: Vec<&manifest::Group> = project.groups.iter().collect();
    groups.sort_by_key(|g| group_id[&g.name]);
    for (i, g) in groups.iter().enumerate() {
        let mut needs: Vec<(u32, u32)> = Vec::new();
        let mut deps: Vec<Dependency> = Vec::new();
        for item in &g.items {
            let name = &item.name;
            let (id, v) = if let Some(&s) = sound_id.get(name.as_str()) {
                (
                    ItemId::new(item_type::SOUND, s),
                    sound_needs[s as usize].clone(),
                )
            } else if let Some(&k) = set_id.get(name) {
                (ItemId::new(item_type::SOUND_GROUP, k), set_needs(name))
            } else if let Some(&b) = bank_id.get(name) {
                (
                    ItemId::new(item_type::BANK, b),
                    bank_needs[b as usize].clone(),
                )
            } else if let Some(&w) = named_warc_id.get(name) {
                (
                    ItemId::new(item_type::WAVE_ARCHIVE, w),
                    vec![(warc_file(w), war)],
                )
            } else {
                continue;
            };
            needs.extend(v.into_iter().filter(|&(_, k)| k == 0 || item.load.has(k)));
            if item.listed {
                deps.push(Dependency {
                    item: id,
                    load_flags: item.load.0,
                });
            }
        }
        // SoundMaker writes the table in item order in 2.0.0 Wii U archives, and sorted by item ID from 2.2.0.
        if sorted_table {
            deps.sort_by_key(|d| d.item.0);
        }
        let mut seen = std::collections::HashSet::new();
        deps.retain(|d| seen.insert(*d));
        let left_out: Vec<u32> = g
            .without
            .iter()
            .filter_map(|name| {
                if let Some(&s) = sound_id.get(name.as_str()) {
                    Some(items.sounds[s as usize].item.file_id)
                } else if set_id.contains_key(name) {
                    set_file.get(name.as_str()).copied()
                } else if let Some(&b) = bank_id.get(name) {
                    Some((bank_base + b as usize) as u32)
                } else {
                    named_warc_id.get(name).map(|&w| warc_file(w))
                }
            })
            .collect();
        let mut files: Vec<GroupFile> = Vec::new();
        for (file_id, _) in needs {
            let external = matches!(items.files[file_id as usize], ArchiveFile::External(_));
            if !external
                && !left_out.contains(&file_id)
                && !files.iter().any(|f| f.file_id == file_id)
            {
                files.push(GroupFile {
                    file_id,
                    embedded: g.output == GroupOutput::Embed,
                });
            }
        }
        items.files[group_slot + i] = ArchiveFile::Group(GroupSpec {
            version: if f_file { 0x0001_0000 } else { GROUP_VERSION },
            files,
            dependencies: f_file.then_some(deps),
            unpadded_end: false,
            trailing_padding: false,
            copies: Default::default(),
        });
        items.groups.push(Named::new(
            &g.name,
            GroupInfo {
                fields: [(group_base + i) as u32],
                options: OptionParams::default(),
                tail: Vec::new(),
            },
        ));
    }

    for (id, f) in items.files.iter_mut().enumerate() {
        if let ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d) = f {
            *d = crate::flavor::convert(std::mem::take(d), flavor)
                .map_err(|e| err(format!("file {id}: {e}")))?;
        }
    }
    let archive = items
        .build()
        .and_then(|a| a.to_bytes())
        .map_err(|e| err(format!("archive: {e}")))?;
    Ok(Built {
        items,
        archive,
        streams: stream_files.into_iter().map(|(p, b, ..)| (p, b)).collect(),
        groups: Vec::new(),
        warnings,
    })
}

/// True if bank `b`, which names no wave archive, has waves that need a new one.
fn needs_new_archive(base: &Path, b: &manifest::Bank) -> Result<bool, BuildError> {
    if matches!(ext(&b.source).as_str(), "sf2" | "cbnk" | "xml") {
        return Ok(true);
    }
    let text = String::from_utf8(read(base, &b.source)?)
        .map_err(|_| err(format!("{}: not UTF-8 text", b.source.display())))?;
    let Ok(doc) = toml::from_str::<toml::Table>(&text) else {
        return Ok(true);
    };
    Ok(match doc.get("waves") {
        Some(toml::Value::Array(waves)) => waves
            .iter()
            .any(|w| w.as_table().is_none_or(|t| t.contains_key("source"))),
        _ => false,
    })
}

/// The wave sound entry of a set file.
fn wave_sound(ws: &manifest::WaveSound, table_index: u32, warnings: &mut Vec<String>) -> WaveSound {
    let mut options = OptionParams::default();
    options.set(
        wsd::sound_bit::PAN,
        u32::from(ws.pan) | u32::from(ws.surround_pan) << 8,
    );
    options.set(wsd::sound_bit::PITCH, ws.pitch.to_bits());
    options.set(wsd::sound_bit::SENDS, 0);
    let envelope = (ws.release != 127).then(|| {
        options.set(wsd::sound_bit::ENVELOPE, 0);
        sarkit_format::bnk::Envelope {
            attack: 127,
            decay: 127,
            sustain: 127,
            hold: 0,
            release: ws.release,
        }
    });
    if ws.filters != manifest::Filters::default() {
        warnings.push(format!(
            "wave sound `{}`: filters are not stored yet",
            ws.name
        ));
    }
    let mut fx = [0; 6];
    fx[0] = ws.sends.aux_a;
    fx[1] = ws.sends.aux_b;
    WaveSound {
        info: wsd::WaveSoundInfo {
            options,
            sends: Some(Sends {
                main: ws.sends.main,
                fx_count: 2,
                fx,
            }),
            envelope,
        },
        tracks: vec![wsd::Track {
            events: vec![NoteEvent {
                position: 0.0,
                length: 0.0,
                note: 0,
                reserved: 0,
            }],
        }],
        notes: vec![NoteInfo {
            wave: table_index,
            options: OptionParams::default(),
        }],
    }
}

/// A file header with empty blocks of the given types.
fn header(kind: FileKind, version: u32, size: u16, blocks: &[u16]) -> FileHeader {
    let flavor = Flavor::Ctr;
    FileHeader {
        magic: kind.magic(flavor),
        endian: flavor.endian(),
        header_size: size,
        version,
        file_size: 0,
        reserved: 0,
        padding: vec![0; usize::from(size) - 0x14 - blocks.len() * 12],
        blocks: blocks
            .iter()
            .map(|&t| sarkit_format::SizedReference::new(t, 0, 0))
            .collect(),
    }
}

/// The extension of stream files of `flavor`.
pub(crate) fn stream_ext(flavor: Flavor) -> &'static str {
    match flavor {
        Flavor::Ctr => "bcstm",
        _ => "bfstm",
    }
}

/// The prefetch file of stream sound `s`, made from its built stream file `stream`.
fn prefetch_file(
    s: &manifest::StreamSound,
    p: &manifest::Prefetch,
    stream: &[u8],
    flavor: Flavor,
) -> Result<Vec<u8>, BuildError> {
    let fail = |e: sarkit_format::Error| err(format!("stream `{}`: prefetch data: {e}", s.name));
    let (a, b, c) = manifest::version_parts(&p.version).expect("validated");
    let stream = Stream::from_bytes(stream).map_err(fail)?;
    StreamPrefetch::from_stream(&stream, flavor.pack_version(a, b, c), p.blocks)
        .and_then(|f| f.to_bytes())
        .map_err(fail)
}

/// The form of stream settings that `project` builds.
pub(crate) fn stream_form(project: &Project) -> StreamSettingsForm {
    let (major, minor, patch) =
        manifest::version_parts(&project.archive.version).unwrap_or((2, 0, 0));
    StreamSettingsForm::of(project.flavor(), major, minor, patch)
}

fn send_levels(s: &manifest::Sends) -> Sends {
    let mut fx = [0; 6];
    fx[0] = s.aux_a;
    fx[1] = s.aux_b;
    Sends {
        main: s.main,
        fx_count: if s.aux_a != 0 || s.aux_b != 0 { 2 } else { 0 },
        fx,
    }
}

/// The settings of stream sound `s`, whose tracks play `tracks` channels each.
fn stream_settings(
    s: &manifest::StreamSound,
    tracks: &[u16],
    form: StreamSettingsForm,
) -> StreamSettings {
    let mut settings = StreamSettings::with_tracks(tracks);
    if form == StreamSettingsForm::Plain {
        return settings;
    }
    for (t, m) in settings.tracks.iter_mut().zip(&s.tracks) {
        t.volume = m.volume;
        t.pan = m.pan;
        t.surround_pan = m.surround_pan;
        t.flags = u8::from(m.front_bypass);
        t.lpf = m.filters.lpf;
        t.biquad_type = m.filters.biquad_type as u8;
        t.biquad = m.filters.biquad;
        t.sends = send_levels(&m.sends);
    }
    settings.pitch = s.pitch;
    settings.sends = send_levels(&s.sends);
    settings
}

/// The channel count of each track's source, read from the file headers; `None` if one can't be read.
fn source_channels(base: &Path, tracks: &[manifest::StreamTrack]) -> Option<Vec<u16>> {
    use std::io::Read;
    tracks
        .iter()
        .map(|t| {
            let path = base.join(&t.source);
            let mut head = Vec::new();
            std::fs::File::open(&path)
                .ok()?
                .take(0x10000)
                .read_to_end(&mut head)
                .ok()?;
            audio::channel_count(&head)
                .ok()
                .or_else(|| audio::channel_count(&std::fs::read(&path).ok()?).ok())
        })
        .collect()
}

/// Builds a stream file; returns its path, bytes, the channel count of each track and the channel count.
pub(crate) fn build_stream(
    project: &Project,
    s: &manifest::StreamSound,
    base: &Path,
    cache: &Cache,
    warnings: &mut Vec<String>,
) -> Result<(String, Vec<u8>, Vec<u16>, u16), BuildError> {
    let path = s.path.clone().unwrap_or_else(|| {
        let ext = stream_ext(project.flavor());
        format!("{}/{}.{ext}", project.archive.stream_dir, s.name)
    });
    if let Some(f) = &s.file {
        let bytes = read(base, f)?;
        let stream =
            Stream::from_bytes(&bytes).map_err(|e| err(format!("{}: {e}", f.display())))?;
        if stream.header.flavor() != Some(project.flavor()) {
            return Err(err(format!(
                "{}: the stream is for another console than the project",
                f.display()
            )));
        }
        let channels = stream.info.channel_count as u16;
        let tracks = match &stream.tracks {
            Some(t) if !t.is_empty() => t.iter().map(|t| t.channels.len() as u16).collect(),
            _ => match source_channels(base, &s.tracks) {
                Some(c) if !c.is_empty() && c.iter().sum::<u16>() == channels => c,
                found => {
                    if found.is_some_and(|c| !c.is_empty()) {
                        warnings.push(format!(
                            "stream `{}`: the tracks' sources don't have the stream file's {channels} channels, so one track plays them all",
                            s.name
                        ));
                    }
                    vec![channels]
                }
            },
        };
        return Ok((path, bytes, tracks, channels));
    }
    if s.tracks.is_empty() {
        return Err(err(format!(
            "stream `{}` has no tracks and no ready-made file to build from",
            s.name
        )));
    }
    let form = stream_form(project);
    for t in &s.tracks {
        let panned = t.surround_pan != 0 || t.front_bypass;
        let filtered =
            t.filters != manifest::Filters::default() || t.sends != manifest::Sends::default();
        if (panned && form == StreamSettingsForm::Plain)
            || (filtered && form != StreamSettingsForm::Long)
        {
            warnings.push(format!(
                "stream `{}`: some track settings are not stored in this archive version",
                s.name
            ));
            break;
        }
    }
    let sources: Vec<Vec<u8>> = s
        .tracks
        .iter()
        .map(|t| read(base, &t.source))
        .collect::<Result<_, _>>()?;
    let refs: Vec<&[u8]> = sources.iter().map(Vec::as_slice).collect();
    let settings: Vec<(u8, u8)> = s.tracks.iter().map(|t| (t.volume, t.pan)).collect();
    let key = format!(
        "stream {:?} {:?} {settings:?} {:?}",
        s.encoding,
        s.looping,
        (project.flavor(), project.stream_version())
    );
    let mut channels = Vec::new();
    for (t, bytes) in s.tracks.iter().zip(&sources) {
        let n =
            audio::channel_count(bytes).map_err(|e| err(format!("{}: {e}", t.source.display())))?;
        channels.push(n);
    }
    let bytes = cache.get_or(&key, &refs, || {
        let mut audios = Vec::new();
        for (i, t) in s.tracks.iter().enumerate() {
            let looping = if i == 0 {
                s.looping
            } else {
                Loop::Whole(false)
            };
            audios.push(load_audio(&base.join(&t.source), looping)?);
        }
        let rate = audios[0].sample_rate;
        let len = audios.iter().map(|a| a.len()).max().unwrap_or(0);
        if audios.iter().any(|a| a.sample_rate != rate) {
            return Err(err(format!(
                "stream `{}`: the tracks have different sample rates",
                s.name
            )));
        }
        let mut all: Vec<Vec<i16>> = Vec::new();
        let mut tracks = Vec::new();
        for (a, t) in audios.iter().zip(&s.tracks) {
            let first = all.len() as u8;
            for ch in &a.channels {
                let mut ch = ch.clone();
                ch.resize(len, 0);
                all.push(ch);
            }
            tracks.push(Track {
                volume: t.volume,
                pan: t.pan,
                reserved: 0,
                channels: (first..all.len() as u8).collect(),
            });
        }
        let refs: Vec<&[i16]> = all.iter().map(Vec::as_slice).collect();
        let mut spec = StreamSpec::sound_maker(refs, codec(s.encoding), rate);
        spec.loop_points = audios[0].loop_points;
        spec.tracks = Some(tracks);
        spec.flavor = project.flavor();
        spec.version = project.stream_version().unwrap_or(0x0202_0000);
        Stream::build(&spec)
            .and_then(|st| st.to_bytes())
            .map_err(|e| err(format!("stream `{}`: {e}", s.name)))
    })?;
    let total = channels.iter().sum();
    Ok((path, bytes, channels, total))
}

/// Replaces `source` entries in a bank TOML wave table with the archive and index that `add` gives, and adds the usual `file` header when there is none.
pub(crate) fn resolve_toml_waves(
    text: &str,
    dir: &Path,
    warc: Option<u32>,
    default: Codec,
    mut add: impl FnMut(u32, PathBuf, Codec) -> Result<u32, String>,
) -> Result<String, String> {
    let mut doc: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut changed = false;
    if !doc.contains_key("file") {
        let mut file = toml::Table::new();
        file.insert("magic".into(), "CBNK".into());
        file.insert("endian".into(), "little".into());
        file.insert(
            "version".into(),
            format!("0x{:08x}", bank_xml::VERSION).into(),
        );
        doc.insert("file".into(), file.into());
        changed = true;
    }
    let mut empty = Vec::new();
    let waves = match doc.get_mut("waves") {
        Some(toml::Value::Array(waves)) => waves,
        _ => &mut empty,
    };
    for w in waves.iter_mut() {
        let Some(t) = w.as_table_mut() else { continue };
        let Some(src) = t.remove("source") else {
            continue;
        };
        let src = src
            .as_str()
            .ok_or("`source` of a wave must be a path")?
            .to_string();
        let codec = match t.remove("encoding") {
            Some(v) => match v.as_str() {
                Some("adpcm") => Codec::DspAdpcm,
                Some("pcm16") => Codec::Pcm16,
                Some("pcm8") => Codec::Pcm8,
                _ => {
                    return Err(format!(
                        "`encoding` of wave `{src}` is not adpcm, pcm16 or pcm8"
                    ));
                }
            },
            None => default,
        };
        let id = warc.ok_or("a wave with a `source` needs a wave archive")?;
        let index = add(id, dir.join(&src), codec)?;
        t.insert(
            "archive".into(),
            toml::Value::String(format!(
                "0x{:08x}",
                ItemId::new(item_type::WAVE_ARCHIVE, id).0
            )),
        );
        t.insert("index".into(), toml::Value::Integer(index.into()));
        changed = true;
    }
    match changed {
        true => toml::to_string(&doc).map_err(|e| e.to_string()),
        false => Ok(text.to_string()),
    }
}

/// Joins byte strings with their lengths.
fn pack(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for p in parts {
        out.extend_from_slice(&(p.len() as u64).to_le_bytes());
        out.extend_from_slice(p);
    }
    out
}

/// Splits what [`pack`] joined.
fn unpack(mut b: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let len = u64::from_le_bytes(b.get(..8)?.try_into().ok()?) as usize;
        out.push(b.get(8..8 + len)?.to_vec());
        b = &b[8 + len..];
    }
    Some(out)
}
