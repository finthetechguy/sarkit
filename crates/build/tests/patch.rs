//! Patching: only the replaced files change, group copies follow, and the result plays.

#![allow(clippy::field_reassign_with_default)]

use std::fs;
use std::path::{Path, PathBuf};

use sarkit_build::patch::{Addition, PatchOptions, patch, patch_archive};
use sarkit_build::unpack::{UnpackOptions, unpack};
use sarkit_build::{BuildError, Cache};
use sarkit_format::sar::info::SoundDetail;
use sarkit_format::sar::{ArchiveFile, ArchiveItems};
use sarkit_format::{SoundArchive, grp::Group};

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sarkit-patch-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn items(bytes: &[u8]) -> ArchiveItems {
    ArchiveItems::from_archive(&SoundArchive::from_bytes(bytes).unwrap()).unwrap()
}

fn data(items: &ArchiveItems, id: usize) -> Option<&[u8]> {
    match &items.files[id] {
        ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d) => Some(d),
        _ => None,
    }
}

/// File IDs whose data differ.
fn changed(a: &ArchiveItems, b: &ArchiveItems) -> Vec<usize> {
    (0..a.files.len().max(b.files.len()))
        .filter(|&i| a.files.get(i) != b.files.get(i))
        .collect()
}

/// The archive reads and writes back to the same bytes, as items too.
fn identity(bytes: &[u8]) {
    let archive = SoundArchive::from_bytes(bytes).unwrap();
    assert!(archive.to_bytes().unwrap() == bytes, "archive identity");
    let built = items(bytes).build().unwrap().to_bytes().unwrap();
    assert!(built == bytes, "items identity");
}

/// The peak level of sound `name` over a few seconds.
fn peak(bytes: &[u8], name: &str) -> f32 {
    let archive = SoundArchive::from_bytes(bytes).unwrap();
    let i = items(bytes)
        .sounds
        .iter()
        .position(|s| s.name.as_deref() == Some(name))
        .unwrap();
    let mut options = sarkit_engine::render::RenderOptions::default();
    options.seconds = 4.0;
    let out = sarkit_engine::render::render_sound(&archive, i as u32, &options).unwrap();
    out.samples.iter().fold(0f32, |m, s| m.max(s.abs()))
}

/// Raises the first note of a MIDI file by a whole tone.
fn edit_first_note(midi: &[u8]) -> Vec<u8> {
    use midly::{MidiMessage, Smf, TrackEventKind};
    let mut smf = Smf::parse(midi).unwrap();
    let mut target = None;
    'tracks: for track in &mut smf.tracks {
        for e in track.iter_mut() {
            if let TrackEventKind::Midi { channel, message } = &mut e.kind {
                match (message, target) {
                    (MidiMessage::NoteOn { key, vel }, None) if vel.as_int() > 0 => {
                        target = Some((*channel, key.as_int()));
                        *key = (key.as_int() + 2).into();
                    }
                    (MidiMessage::NoteOff { key, .. }, Some((c, k)))
                    | (MidiMessage::NoteOn { key, .. }, Some((c, k)))
                        if *channel == c && key.as_int() == k =>
                    {
                        *key = (k + 2).into();
                        break 'tracks;
                    }
                    _ => {}
                }
            }
        }
    }
    assert!(target.is_some(), "a note to edit");
    let mut out = Vec::new();
    smf.write_std(&mut out).unwrap();
    out
}

fn corpus_file(path: &str) -> Option<Vec<u8>> {
    let root = sarkit_testkit::corpus_dir()?;
    let full = root.join(path);
    match full.is_file() {
        true => Some(fs::read(full).unwrap()),
        false => {
            eprintln!("skipped: no {path}");
            None
        }
    }
}

#[test]
fn corpus_mset_bgm_from_edited_midi() {
    let Some(bytes) = corpus_file("mset.bcsar") else {
        return;
    };
    let dir = scratch("mset");
    let unpacked = unpack(
        &bytes,
        &UnpackOptions {
            daw: true,
            external_root: None,
        },
    )
    .unwrap();
    let (_, midi) = unpacked
        .files
        .iter()
        .find(|(p, _)| p == Path::new("daw/BGM_CTR_MSET.mid"))
        .unwrap();
    let source = dir.join("BGM_CTR_MSET.mid");
    fs::write(&source, edit_first_note(midi)).unwrap();
    let mut options = PatchOptions::default();
    options.replace = vec![("BGM_CTR_MSET".into(), source)];
    let patched = patch(&bytes, &options, &Cache::none()).unwrap();
    let (before, after) = (items(&bytes), items(&patched.archive));
    let i = before
        .sounds
        .iter()
        .position(|s| s.name.as_deref() == Some("BGM_CTR_MSET"))
        .unwrap();
    let file = before.sounds[i].item.file_id as usize;
    assert_eq!(changed(&before, &after), [file]);
    assert_eq!(before.banks, after.banks);
    assert_eq!(before.wave_archives, after.wave_archives);
    assert_eq!(before.players, after.players);
    // Only the sounds that play the replaced file change, and keep their names and IDs.
    for (x, y) in before.sounds.iter().zip(&after.sounds) {
        assert_eq!(x.name, y.name);
        assert_eq!(x.item.file_id, y.item.file_id);
        if x.item.file_id as usize != file {
            assert_eq!(x, y);
        }
    }
    assert!(
        patched
            .warnings
            .iter()
            .any(|w| w.contains("BGM_CTR_MSET_NET"))
    );
    identity(&patched.archive);
    assert!(peak(&patched.archive, "BGM_CTR_MSET") > 0.01);
    let _ = fs::remove_dir_all(&dir);
}

/// The start offset and track flags of each sequence sound that plays file `file`.
fn seq_starts(items: &ArchiveItems, file: u32) -> Vec<(Option<String>, u32, u32)> {
    items
        .sounds
        .iter()
        .filter(|s| s.item.file_id == file)
        .filter_map(|s| match &s.item.detail {
            SoundDetail::Sequence(q) => {
                Some((s.name.clone(), q.start_offset(), q.alloc_track_flags))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn corpus_mset_sounds_past_alloc_track() {
    let Some(bytes) = corpus_file("mset.bcsar") else {
        return;
    };
    let dir = scratch("alloc");
    let unpacked = unpack(&bytes, &UnpackOptions::default()).unwrap();
    // This set's labels each begin with `alloctrack`, and its sounds start just past it.
    let (_, mml) = unpacked
        .files
        .iter()
        .find(|(p, _)| p == Path::new("sequences/SE_CTR_MSET_BALLOON_CANCEL.mml"))
        .unwrap();
    let source = dir.join("set.mml");
    fs::write(&source, mml).unwrap();
    let mut options = PatchOptions::default();
    options.replace = vec![("SE_CTR_COMMON_OK".into(), source)];
    let patched = patch(&bytes, &options, &Cache::none()).unwrap();
    let (before, after) = (items(&bytes), items(&patched.archive));
    let file = before
        .sounds
        .iter()
        .find(|s| s.name.as_deref() == Some("SE_CTR_COMMON_OK"))
        .unwrap()
        .item
        .file_id;
    let old = seq_starts(&before, file);
    assert!(
        old.iter()
            .any(|(n, ..)| n.as_deref() == Some("SE_CTR_MSET_BALLOON_CANCEL"))
    );
    assert_eq!(seq_starts(&after, file), old);
    identity(&patched.archive);
    assert!(peak(&patched.archive, "SE_CTR_COMMON_OK") > 0.01);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn corpus_group_copies_follow() {
    let Some(bytes) = corpus_file("TetrisAxis/simple.bcsar") else {
        return;
    };
    let dir = scratch("group");
    let before = items(&bytes);
    let i = before
        .sounds
        .iter()
        .position(|s| s.name.as_deref() == Some("SEQ_MARIOKART"))
        .unwrap();
    let file = before.sounds[i].item.file_id;
    let seq = sarkit_format::Sequence::from_bytes(data(&before, file as usize).unwrap()).unwrap();
    let text = sarkit_convert::mml::listing(&seq);
    let at = text.find("    cn").expect("a C note");
    let edited = format!("{}    dn{}", &text[..at], &text[at + 6..]);
    let source = dir.join("SEQ_MARIOKART.mml");
    fs::write(&source, edited).unwrap();
    let mut options = PatchOptions::default();
    options.replace = vec![("SEQ_MARIOKART".into(), source)];
    let patched = patch(&bytes, &options, &Cache::none()).unwrap();
    let after = items(&patched.archive);
    assert_eq!(changed(&before, &after), [file as usize]);
    let new = data(&after, file as usize).unwrap();
    assert!(new != data(&before, file as usize).unwrap());

    // The group that embeds the file holds the new bytes.
    let archive = SoundArchive::from_bytes(&patched.archive).unwrap();
    let mut copies = 0;
    for g in &after.groups {
        let group = Group::from_bytes(archive.file_data(g.item.fields[0]).unwrap()).unwrap();
        for e in &group.entries {
            if e.file_id == file {
                if let Some(d) = &e.data {
                    assert!(d.as_slice() == new);
                    copies += 1;
                }
            }
        }
    }
    assert_eq!(copies, 1);
    identity(&patched.archive);
    assert!(peak(&patched.archive, "SEQ_MARIOKART") > 0.01);
    let _ = fs::remove_dir_all(&dir);
}

/// A WAV file of a short tone.
fn tone(rate: u32, seconds: f32) -> Vec<u8> {
    let n = (rate as f32 * seconds) as usize;
    let samples: Vec<i16> = (0..n)
        .map(|k| ((k as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 12000.0) as i16)
        .collect();
    sarkit_convert::audio::wav_bytes(&[samples], rate, None)
}

#[test]
fn corpus_waves_streams_banks_and_new_sounds() {
    let Some(bytes) = corpus_file("TetrisAxis/simple.bcsar") else {
        return;
    };
    let dir = scratch("kinds");
    let wav = dir.join("tone.wav");
    fs::write(&wav, tone(32000, 0.5)).unwrap();
    let before = items(&bytes);

    // A wave sound: only its wave archive changes.
    let mut options = PatchOptions::default();
    options.replace = vec![("SE_YOSHI".into(), wav.clone())];
    let patched = patch(&bytes, &options, &Cache::none()).unwrap();
    assert_eq!(changed(&before, &items(&patched.archive)), [12]);
    assert!(peak(&patched.archive, "SE_YOSHI") > 0.05);
    identity(&patched.archive);

    // A stream: a new stream file, and the archive keeps its path.
    let mut options = PatchOptions::default();
    options.replace = vec![("STRM_MARIOKART".into(), wav.clone())];
    let patched = patch(&bytes, &options, &Cache::none()).unwrap();
    assert_eq!(patched.streams.len(), 1);
    assert_eq!(patched.streams[0].0, "stream/STRM_MARIOKART.bcstm");
    assert!(sarkit_format::Stream::from_bytes(&patched.streams[0].1).is_ok());
    assert!(changed(&before, &items(&patched.archive)).is_empty());

    // A bank from its own TOML text.
    let bank = sarkit_format::Bank::from_bytes(data(&before, 8).unwrap()).unwrap();
    let toml = dir.join("bank.toml");
    fs::write(&toml, sarkit_convert::bank_toml::to_toml(&bank)).unwrap();
    let mut options = PatchOptions::default();
    options.replace = vec![("BANK_BGM".into(), toml)];
    let patched = patch(&bytes, &options, &Cache::none()).unwrap();
    assert!(patched.archive == bytes);

    // A new sequence sound, loaded with the group of the sound it copies.
    let mml = dir.join("new.mml");
    fs::write(
        &mml,
        "SEQ_NEW:\n    prg 0\n    cn4 100, 96\n    wait 96\n    fin\n",
    )
    .unwrap();
    let mut options = PatchOptions::default();
    options.add = vec![Addition {
        name: "SEQ_NEW".into(),
        like: "SEQ_MARIOKART".into(),
        source: mml,
    }];
    let patched = patch(&bytes, &options, &Cache::none()).unwrap();
    let after = items(&patched.archive);
    assert_eq!(after.sounds.len(), before.sounds.len() + 1);
    assert_eq!(
        after.sounds.last().unwrap().name.as_deref(),
        Some("SEQ_NEW")
    );
    assert_eq!(before.sounds[..], after.sounds[..before.sounds.len()]);
    let new_file = after.files.len() as u32 - 1;
    let in_group = after.files.iter().any(|f| match f {
        ArchiveFile::Group(g) => g.files.iter().any(|e| e.file_id == new_file && e.embedded),
        _ => false,
    });
    assert!(in_group);
    assert!(peak(&patched.archive, "SEQ_NEW") > 0.01);
    identity(&patched.archive);

    // A new stream sound gets its own stream file next to the one it copies.
    let mut options = PatchOptions::default();
    options.add = vec![Addition {
        name: "STRM_NEW".into(),
        like: "STRM_MARIOKART".into(),
        source: wav.clone(),
    }];
    let patched = patch(&bytes, &options, &Cache::none()).unwrap();
    assert_eq!(patched.streams[0].0, "stream/STRM_NEW.bcstm");
    let after = items(&patched.archive);
    assert_eq!(
        after.files.last(),
        Some(&ArchiveFile::External("stream/STRM_NEW.bcstm".into()))
    );
    identity(&patched.archive);

    // Mistakes are reported.
    let bad = |options: PatchOptions| -> String {
        let e: BuildError = patch(&bytes, &options, &Cache::none()).unwrap_err();
        e.to_string()
    };
    let e = bad({
        let mut options = PatchOptions::default();
        options.replace = vec![("NO_SUCH".into(), wav.clone())];
        options
    });
    assert!(e.contains("no sound or bank named `NO_SUCH`"), "{e}");
    let e = bad({
        let mut options = PatchOptions::default();
        options.add = vec![Addition {
            name: "SEQ_COIN".into(),
            like: "SEQ_JUMP".into(),
            source: wav.clone(),
        }];
        options
    });
    assert!(e.contains("already used"), "{e}");
    let e = bad({
        let mut options = PatchOptions::default();
        options.add = vec![Addition {
            name: "SE_NEW".into(),
            like: "SE_YOSHI".into(),
            source: wav,
        }];
        options
    });
    assert!(e.contains("new wave sounds cannot be added"), "{e}");
    let _ = fs::remove_dir_all(&dir);
}

/// A new wave in a Wii U or Switch archive is a wave of the same family.
#[test]
fn corpus_f_wave_sound_gets_an_f_wave() {
    let Some(root) = sarkit_testkit::corpus_dir() else {
        return;
    };
    let dir = scratch("f-wave");
    let wav = dir.join("tone.wav");
    fs::write(&wav, tone(32000, 0.5)).unwrap();
    let mut count = 0;
    let mut outside = Vec::new();
    for path in sarkit_testkit::f_archives(&root) {
        let bytes = fs::read(&path).unwrap();
        let archive = sarkit_build::groups::open(&path, &[]).unwrap();
        let before = ArchiveItems::from_archive(&archive).unwrap();
        let Some(name) = before
            .sounds
            .iter()
            .find(|s| matches!(s.item.detail, SoundDetail::Wave(_)))
            .and_then(|s| s.name.clone())
        else {
            continue;
        };
        let mut options = PatchOptions::default();
        options.replace = vec![(name.clone(), wav.clone())];
        let patched = patch_archive(&archive, &options, &Cache::none()).unwrap();
        let mut back = SoundArchive::from_bytes(&patched.archive).unwrap();
        for (&i, g) in archive.added_groups() {
            let file = sarkit_build::groups::file_name(&archive, i);
            let group = match patched.groups.iter().find(|(n, _)| *n == file) {
                Some((_, b)) => b.clone(),
                None => g.to_bytes().unwrap(),
            };
            back.add_group(i, &group).unwrap();
        }
        let after = ArchiveItems::from_archive(&back).unwrap();
        let changed_ids = changed(&before, &after);
        if archive.outside_groups().next().is_some() {
            let in_group = after.outside_groups.values().any(|g| {
                g.files
                    .iter()
                    .any(|f| f.embedded && changed_ids.contains(&(f.file_id as usize)))
            });
            assert!(
                in_group == !patched.groups.is_empty(),
                "{}: {name}: group files written {:?}",
                path.display(),
                patched.groups.iter().map(|g| &g.0).collect::<Vec<_>>()
            );
            outside.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
        for id in changed_ids {
            let Some(war) =
                data(&after, id).and_then(|d| sarkit_format::WaveArchive::from_bytes(d).ok())
            else {
                continue;
            };
            for w in war.waves.iter().flatten() {
                assert_eq!(&w[..4], b"FWAV", "{}: {name}", path.display());
                assert_eq!(w[4..6], bytes[4..6], "{}: {name}", path.display());
            }
        }
        count += 1;
    }
    eprintln!("{count} Wii U and Switch archives patched, with outside groups: {outside:?}");
    let _ = fs::remove_dir_all(&dir);
}

/// `path` under `dir`, matching each part of the path without regard to case.
fn find_any_case(dir: &Path, path: &str) -> Option<PathBuf> {
    let mut at = dir.to_path_buf();
    for part in path.split('/') {
        at = fs::read_dir(&at)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(part)))?;
    }
    Some(at)
}

/// Retail prefetch files are the start of their stream, and replacing a stream makes its prefetch file again.
#[test]
fn corpus_prefetch_follows_the_stream() {
    use sarkit_format::Stream;
    use sarkit_format::sar::info::FileLocation;
    use sarkit_format::stm::{PREFETCH_BLOCKS, StreamPrefetch};
    let Some(root) = sarkit_testkit::corpus_dir() else {
        return;
    };
    let dir = scratch("prefetch");
    let wav = dir.join("tone.wav");
    fs::write(&wav, tone(48000, 0.5)).unwrap();
    let (mut checked, mut patched_count) = (0, 0);
    for path in sarkit_testkit::f_archives(&root) {
        let archive = sarkit_build::groups::open(&path, &[]).unwrap();
        let endian = archive.header().endian;
        let mut first = None;
        for (i, s) in archive.info().sounds.iter().enumerate() {
            let Some(pf) = s.stream_prefetch_file(endian) else {
                continue;
            };
            assert!(archive.file(pf).is_some(), "{}: sound {i}", path.display());
            let Some(FileLocation::External(raw)) = archive.file(s.file_id).map(|f| &f.location)
            else {
                continue;
            };
            let rel: String = raw
                .iter()
                .take_while(|&&b| b != 0)
                .map(|&b| b as char)
                .collect();
            let Some(file) = find_any_case(path.parent().unwrap(), &rel) else {
                continue;
            };
            let stream = Stream::from_bytes(&fs::read(&file).unwrap()).unwrap();
            let Ok(stored) = archive.stored_file(pf) else {
                continue;
            };
            let old = StreamPrefetch::from_bytes(stored).unwrap();
            let rebuilt = StreamPrefetch::from_stream(&stream, old.header.version, PREFETCH_BLOCKS)
                .unwrap()
                .to_bytes()
                .unwrap();
            assert!(rebuilt == stored, "{}: sound {i}", path.display());
            checked += 1;
            first.get_or_insert((i, pf, rel, file, old.header.version));
        }
        let Some((i, pf, rel, file, version)) = first else {
            continue;
        };
        let ext = dir.join("ext");
        fs::create_dir_all(ext.join(&rel).parent().unwrap()).unwrap();
        fs::copy(&file, ext.join(&rel)).unwrap();
        let name = archive.string(archive.info().sounds[i].options.string_id().unwrap());
        let mut options = PatchOptions::default();
        options.replace = vec![(name.unwrap().to_string(), wav.clone())];
        options.external_root = Some(ext);
        let patched = patch_archive(&archive, &options, &Cache::none()).unwrap();
        assert!(
            !patched.warnings.iter().any(|w| w.contains("prefetch")),
            "{:?}",
            patched.warnings
        );
        let mut back = SoundArchive::from_bytes(&patched.archive).unwrap();
        for (&g, group) in archive.added_groups() {
            let file = sarkit_build::groups::file_name(&archive, g);
            let group = match patched.groups.iter().find(|(n, _)| *n == file) {
                Some((_, b)) => b.clone(),
                None => group.to_bytes().unwrap(),
            };
            back.add_group(g, &group).unwrap();
        }
        let stream = Stream::from_bytes(&patched.streams[0].1).unwrap();
        let expected = StreamPrefetch::from_stream(&stream, version, PREFETCH_BLOCKS)
            .unwrap()
            .to_bytes()
            .unwrap();
        assert!(
            back.stored_file(pf).unwrap() == expected,
            "{}",
            path.display()
        );
        patched_count += 1;
    }
    eprintln!("{checked} prefetch files rebuilt, {patched_count} archives patched");
    let _ = fs::remove_dir_all(&dir);
}

/// The example `patch.toml`.
fn example_patch_file() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/examples/patch.toml");
    fs::read_to_string(path).unwrap()
}

#[test]
fn example_patch_file_reads() {
    let file = sarkit_build::patch::PatchFile::from_toml(&example_patch_file()).unwrap();
    let options = file.options(Path::new("mods"));
    assert!(!options.replace.is_empty());
    assert!(options.replace.iter().all(|(_, p)| p.starts_with("mods")));
    assert!(!options.add.is_empty());
    assert!(sarkit_build::patch::PatchFile::from_toml("[replace]\nA = 1\nunknown = 2").is_err());
    assert!(sarkit_build::patch::PatchFile::from_toml("strict = true").is_err());
}

#[test]
fn corpus_size_report() {
    use sarkit_build::patch::load_cost;
    let Some(bytes) = corpus_file("TetrisAxis/simple.bcsar") else {
        return;
    };
    let dir = scratch("size");
    let before = items(&bytes);
    let i = before
        .sounds
        .iter()
        .position(|s| s.name.as_deref() == Some("SEQ_MARIOKART"))
        .unwrap();
    let file = before.sounds[i].item.file_id;
    let old = data(&before, file as usize).unwrap().to_vec();
    let seq = sarkit_format::Sequence::from_bytes(&old).unwrap();
    // A longer sequence: the same code with a run of extra notes before the end.
    let text = sarkit_convert::mml::listing(&seq);
    let extra: String = (0..2000).map(|_| "    cn4 100, 1\n    wait 1\n").collect();
    let at = text.rfind("    fin").unwrap();
    let longer = format!("{}{extra}{}", &text[..at], &text[at..]);
    let source = dir.join("long.mml");
    fs::write(&source, longer).unwrap();
    let mut options = PatchOptions::default();
    options.replace = vec![("SEQ_MARIOKART".into(), source.clone())];
    let patched = patch(&bytes, &options, &Cache::none()).unwrap();
    let new = data(&patched.after, file as usize).unwrap().len();
    let r = &patched.report;
    assert_eq!(
        (r.archive_before, r.archive_after),
        (bytes.len(), patched.archive.len())
    );
    assert_eq!(r.files.len(), 1);
    assert_eq!(
        (r.files[0].id, r.files[0].before, r.files[0].after),
        (file, old.len(), new)
    );
    assert_eq!(r.files[0].name, "sound SEQ_MARIOKART");

    // GROUP_BGM embeds its files, so its load is the group file alone.
    let group_size = |b: &[u8]| {
        let archive = SoundArchive::from_bytes(b).unwrap();
        let it = items(b);
        archive
            .file_data(it.groups[0].item.fields[0])
            .unwrap()
            .len()
    };
    let g = &r.groups[0];
    assert_eq!(g.name, "GROUP_BGM");
    assert_eq!(g.before, load_cost(group_size(&bytes)));
    assert_eq!(g.after, load_cost(group_size(&patched.archive)));
    assert!(g.after - g.before > 4096);
    assert!(
        patched
            .warnings
            .iter()
            .any(|w| w.contains("group GROUP_BGM"))
    );
    let text = r.to_string();
    let line = text.lines().find(|l| l.starts_with("file")).unwrap();
    let numbers: Vec<&str> = line.split_whitespace().collect();
    assert!(numbers.contains(&old.len().to_string().as_str()), "{text}");
    assert!(numbers.contains(&new.to_string().as_str()), "{text}");

    // Strict size checking refuses growth, and allows a patch that keeps sizes.
    let mut strict = options;
    strict.strict_size = true;
    let e = patch(&bytes, &strict, &Cache::none()).unwrap_err();
    assert!(e.message().contains("refuses any growth"), "{e}");
    let bank = sarkit_format::Bank::from_bytes(data(&before, 8).unwrap()).unwrap();
    let toml = dir.join("bank.toml");
    fs::write(&toml, sarkit_convert::bank_toml::to_toml(&bank)).unwrap();
    let mut same = PatchOptions::default();
    same.replace = vec![("BANK_BGM".into(), toml)];
    same.strict_size = true;
    let patched = patch(&bytes, &same, &Cache::none()).unwrap();
    assert!(patched.report.files.is_empty());
    assert!(patched.report.groups.iter().all(|g| g.before == g.after));
    let _ = fs::remove_dir_all(&dir);
}
