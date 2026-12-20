//! Unpacking: the manifest validates, and the text forms give back the original files.

use std::fs;
use std::path::{Path, PathBuf};

use sarkit_build::unpack::{LAYOUT_GROUPS, UnpackOptions, layout_name, unpack, unpack_archive};
use sarkit_build::{Cache, Project, build};
use sarkit_convert::{asm, bank_toml};
use sarkit_format::SoundArchive;
use sarkit_format::sar::{ArchiveFile, ArchiveItems};

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sarkit-unpack-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn data(items: &ArchiveItems, id: u32) -> Vec<u8> {
    match &items.files[id as usize] {
        ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d) => d.clone(),
        _ => Vec::new(),
    }
}

/// Unpacks `bytes` into `dir`, checks the result and returns the project.
fn unpack_and_check(bytes: &[u8], dir: &Path, external: Option<PathBuf>) -> Project {
    unpack_archive_and_check(&SoundArchive::from_bytes(bytes).unwrap(), dir, external)
}

/// Unpacks `archive`, with the group files added to it, into `dir`, checks the result and returns the project.
fn unpack_archive_and_check(
    archive: &SoundArchive,
    dir: &Path,
    external: Option<PathBuf>,
) -> Project {
    let unpacked = unpack_archive(
        archive,
        &UnpackOptions {
            daw: true,
            external_root: external,
        },
    )
    .unwrap();
    fs::write(dir.join("project.toml"), &unpacked.manifest).unwrap();
    for (path, data) in &unpacked.files {
        let full = dir.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, data).unwrap();
    }
    let project = Project::load(&dir.join("project.toml")).unwrap();
    let items = ArchiveItems::from_archive(archive).unwrap();

    // The layout keeps every table.
    let layout = fs::read(dir.join(layout_name(items.flavor))).unwrap();
    let mut layout = SoundArchive::from_bytes(&layout).unwrap();
    sarkit_build::groups::load_dir(&mut layout, &dir.join(LAYOUT_GROUPS)).unwrap();
    let layout = ArchiveItems::from_archive(&layout).unwrap();
    assert_eq!(layout.sounds, items.sounds);
    assert_eq!(layout.sound_groups, items.sound_groups);
    assert_eq!(layout.banks, items.banks);
    assert_eq!(layout.wave_archives, items.wave_archives);
    assert_eq!(layout.groups, items.groups);
    assert_eq!(layout.players, items.players);
    assert_eq!(layout.player_settings, items.player_settings);
    assert_eq!(layout.files.len(), items.files.len());

    // Text MML and bank TOML give back the same files.
    for s in &project.sequences {
        let i = items
            .sounds
            .iter()
            .position(|x| x.name.as_deref() == Some(&s.name))
            .unwrap();
        let text = fs::read(dir.join(&s.source)).unwrap();
        let endian = items.flavor.sequence_data_endian();
        let back = asm::assemble_for(&asm::decode_text(&text), endian).unwrap();
        let original = data(&items, items.sounds[i].item.file_id);
        assert!(
            back.to_sequence_for(items.flavor).to_bytes().unwrap() == original,
            "{}",
            s.name
        );
    }
    for b in &project.banks {
        let i = items
            .banks
            .iter()
            .position(|x| x.name.as_deref() == Some(&b.name))
            .unwrap();
        let text = fs::read_to_string(dir.join(&b.source)).unwrap();
        let back = bank_toml::from_toml(&text).unwrap().to_bytes().unwrap();
        assert!(
            back == data(&items, items.banks[i].item.file_id),
            "{}",
            b.name
        );
    }
    // Each wave of a wave archive is there as a WAV file.
    for (w, info) in project.wave_archives.iter().zip(&items.wave_archives) {
        let war = sarkit_format::WaveArchive::from_bytes(&data(&items, info.item.fields[0]));
        if let Ok(war) = war {
            assert_eq!(w.waves.len(), war.waves.len(), "{}", w.name);
        }
    }
    project
}

/// Builds an unpacked project and checks it gives back the archive, its stream files and its group files.
fn same_bytes(project: &Project, dir: &Path, bytes: &[u8], streams: &Path, what: &Path) {
    let built =
        build(project, dir, &Cache::none()).unwrap_or_else(|e| panic!("{}: {e}", what.display()));
    assert!(
        built.archive == bytes,
        "{}: the archive differs",
        what.display()
    );
    for (path, data) in &built.streams {
        let original = fs::read(streams.join(path)).unwrap();
        assert!(
            *data == original,
            "{}: stream {path} differs",
            what.display()
        );
    }
    for (name, data) in &built.groups {
        let original = fs::read(streams.join(name)).unwrap();
        assert!(
            *data == original,
            "{}: group {name} differs",
            what.display()
        );
    }
}

#[test]
fn example_archive_unpacks() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project");
    let project = Project::load(&example.join("project.toml")).unwrap();
    let built = build(&project, &example, &Cache::none()).unwrap();
    let dir = scratch("example");
    let archive_dir = dir.join("archive");
    for (path, bytes) in &built.streams {
        let full = archive_dir.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, bytes).unwrap();
    }
    let out = dir.join("project");
    fs::create_dir_all(&out).unwrap();
    let unpacked = unpack_and_check(&built.archive, &out, Some(archive_dir.clone()));
    same_bytes(&unpacked, &out, &built.archive, &archive_dir, &out);

    assert_eq!(unpacked.streams.len(), 1);
    let stream = &unpacked.streams[0];
    assert_eq!(stream.tracks.len(), 2);
    assert_eq!(stream.tracks[1].pan, 40);
    assert_eq!(stream.path.as_deref(), Some("stream/STRM_DEMO.bcstm"));
    assert!(out.join(stream.file.as_ref().unwrap()).is_file());
    let names: Vec<&str> = unpacked.sequences.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["SEQ_JINGLE", "SEQ_ARP", "SEQ_TUNE"]);
    assert_eq!(unpacked.sequences[1].label.as_deref(), Some("arp"));
    assert_eq!(unpacked.wave_sounds[1].pan, 96);
    assert!(unpacked.wave_archives.iter().all(|w| w.anonymous));
    let index: toml::Table =
        toml::from_str(&std::fs::read_to_string(out.join("daw/soundfonts.toml")).unwrap()).unwrap();
    for name in names {
        assert!(out.join(format!("daw/{name}.mid")).is_file(), "{name}");
        let sf2 = index[name].as_str().unwrap();
        assert!(out.join("daw").join(sf2).is_file(), "{name}");
    }

    // A sound switched to its edited MIDI form builds and plays.
    let mut edited = unpacked.clone();
    let seq = &mut edited.sequences[2];
    seq.source = "daw/SEQ_TUNE.mid".into();
    seq.label = None;
    seq.start_offset = None;
    let built = build(&edited, &out, &Cache::none()).unwrap();
    let archive = SoundArchive::from_bytes(&built.archive).unwrap();
    let mut options = sarkit_engine::render::RenderOptions::default();
    options.seconds = 2.0;
    let played = sarkit_engine::render::render_sound(&archive, 5, &options).unwrap();
    let peak = played.samples.iter().fold(0f32, |m, s| m.max(s.abs()));
    assert!(peak > 0.05, "peak {peak}");

    // Items cannot be added on top of the layout.
    let mut more = unpacked.clone();
    let mut extra = more.players[0].clone();
    extra.name = "PLAYER_EXTRA".into();
    more.players.push(extra);
    let e = build(&more, &out, &Cache::none()).unwrap_err();
    assert!(e.message().contains("new: PLAYER_EXTRA"), "{e}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn example_builds_for_wii_u() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project");
    let mut project = Project::load(&example.join("project.toml")).unwrap();
    project.archive.platform = sarkit_build::manifest::Platform::Cafe;
    let built = build(&project, &example, &Cache::none()).unwrap();
    let archive = SoundArchive::from_bytes(&built.archive).unwrap();
    assert_eq!(archive.header().flavor(), Some(sarkit_format::Flavor::Cafe));
    assert_eq!(archive.header().version, 0x0002_0000);
    let items = ArchiveItems::from_archive(&archive).unwrap();
    for (i, f) in items.files.iter().enumerate() {
        if let ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d) = f {
            assert_eq!((d[0], &d[4..6]), (b'F', &[0xfe, 0xff][..]), "file {i}");
        }
    }
    let (path, stream) = &built.streams[0];
    assert!(path.ends_with(".bfstm"), "{path}");
    assert_eq!(&stream[..4], b"FSTM");

    // Every sound plays, the stream included.
    let mut options = sarkit_engine::render::RenderOptions::default();
    options.seconds = 1.0;
    for s in 0..archive.info().sounds.len() as u32 {
        let mut files = sarkit_engine::MemorySource::new();
        files.insert(path.clone(), stream.clone());
        let played =
            sarkit_engine::render::render_sound_with(&archive, s, &options, Some(Box::new(files)))
                .unwrap();
        let peak = played.samples.iter().fold(0f32, |m, x| m.max(x.abs()));
        assert!(peak > 0.01, "sound {s}: peak {peak}");
    }
}

#[test]
fn example_builds_for_switch() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project");
    let mut project = Project::load(&example.join("project.toml")).unwrap();
    project.archive.platform = sarkit_build::manifest::Platform::Nx;
    let built = build(&project, &example, &Cache::none()).unwrap();
    let archive = SoundArchive::from_bytes(&built.archive).unwrap();
    assert_eq!(archive.header().flavor(), Some(sarkit_format::Flavor::Nx));
    assert_eq!(archive.header().version, 0x0002_0000);
    assert_eq!(archive.to_bytes().unwrap(), built.archive);
    let items = ArchiveItems::from_archive(&archive).unwrap();
    for (i, f) in items.files.iter().enumerate() {
        if let ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d) = f {
            assert_eq!((d[0], &d[4..6]), (b'F', &[0xff, 0xfe][..]), "file {i}");
        }
    }
    let (path, stream) = &built.streams[0];
    assert!(path.ends_with(".bfstm"), "{path}");
    assert_eq!(&stream[..6], b"FSTM\xff\xfe");

    // Every sound plays, the stream included.
    let mut options = sarkit_engine::render::RenderOptions::default();
    options.seconds = 1.0;
    for s in 0..archive.info().sounds.len() as u32 {
        let mut files = sarkit_engine::MemorySource::new();
        files.insert(path.clone(), stream.clone());
        let played =
            sarkit_engine::render::render_sound_with(&archive, s, &options, Some(Box::new(files)))
                .unwrap();
        let peak = played.samples.iter().fold(0f32, |m, x| m.max(x.abs()));
        assert!(peak > 0.01, "sound {s}: peak {peak}");
    }
}

#[test]
fn groups_kept_outside_build_back() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project");
    let mut project = Project::load(&example.join("project.toml")).unwrap();
    project.archive.platform = sarkit_build::manifest::Platform::Nx;
    let built = build(&project, &example, &Cache::none()).unwrap();
    let mut items =
        ArchiveItems::from_archive(&SoundArchive::from_bytes(&built.archive).unwrap()).unwrap();

    // The group moves to its own file, and the archive keeps an empty entry in its place.
    let slot = items.groups[0].item.fields[0] as usize;
    let ArchiveFile::Group(mut spec) =
        std::mem::replace(&mut items.files[slot], ArchiveFile::Empty)
    else {
        panic!("file {slot} is not a group");
    };
    spec.trailing_padding = true;
    items.groups[0].item.fields[0] = u32::MAX;
    items.outside_groups.insert(0, spec);
    let outside = items.build().unwrap();
    let bytes = outside.to_bytes().unwrap();
    let group = outside.added_groups()[&0].to_bytes().unwrap();

    let options = UnpackOptions {
        daw: false,
        external_root: None,
    };
    let error = unpack(&bytes, &options).unwrap_err().to_string();
    assert!(error.contains("GROUP_SE.bfgrp"), "{error}");
    let mut archive = SoundArchive::from_bytes(&bytes).unwrap();
    archive.add_group(0, &group).unwrap();
    let unpacked = unpack_archive(&archive, &options).unwrap();
    let dir = scratch("outside-groups");
    fs::write(dir.join("project.toml"), &unpacked.manifest).unwrap();
    for (path, data) in &unpacked.files {
        let full = dir.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, data).unwrap();
    }
    let project = Project::load(&dir.join("project.toml")).unwrap();
    let rebuilt = build(&project, &dir, &Cache::none()).unwrap();
    assert!(rebuilt.archive == bytes, "the archive differs");
    assert!(
        rebuilt.groups == [("GROUP_SE.bfgrp".to_string(), group)],
        "the group file differs"
    );
}

#[test]
fn corpus_archives_unpack() {
    let Some(root) = sarkit_testkit::corpus_dir() else {
        return;
    };
    let mut count = 0;
    let f_archives = sarkit_testkit::f_archives(&root);
    for path in sarkit_testkit::archives(&root).chain(f_archives) {
        let bytes = fs::read(&path).unwrap();
        let archive = sarkit_build::groups::open(&path, &[]).unwrap();
        let dir = scratch("corpus");
        let project =
            unpack_archive_and_check(&archive, &dir, path.parent().map(Path::to_path_buf));
        same_bytes(&project, &dir, &bytes, path.parent().unwrap(), &path);
        let _ = fs::remove_dir_all(&dir);
        count += 1;
    }
    eprintln!("{count} archives unpacked");
    assert!(count > 0);
}

/// Indices of the files that differ between two archives.
fn changed_files(a: &[u8], b: &[u8]) -> Vec<usize> {
    let a = ArchiveItems::from_archive(&SoundArchive::from_bytes(a).unwrap()).unwrap();
    let b = ArchiveItems::from_archive(&SoundArchive::from_bytes(b).unwrap()).unwrap();
    assert_eq!(a.sounds, b.sounds);
    assert_eq!(a.banks, b.banks);
    assert_eq!(a.wave_archives, b.wave_archives);
    assert_eq!(a.files.len(), b.files.len());
    (0..a.files.len())
        .filter(|&i| data(&a, i as u32) != data(&b, i as u32))
        .collect()
}

#[test]
fn corpus_edits_change_only_their_file() {
    let Some(root) = sarkit_testkit::corpus_dir() else {
        return;
    };
    let path = root.join("TetrisAxis/simple.bcsar");
    if !path.is_file() {
        eprintln!("skipped: no sample archive");
        return;
    }
    let bytes = fs::read(&path).unwrap();
    let items = ArchiveItems::from_archive(&SoundArchive::from_bytes(&bytes).unwrap()).unwrap();
    let dir = scratch("edit");
    let project = unpack_and_check(&bytes, &dir, None);

    // One note of one sequence.
    let seq = &project.sequences[0];
    let file = dir.join(&seq.source);
    let text = fs::read_to_string(&file).unwrap();
    let at = text.find("    cn5 ").expect("a C5 note");
    let edited = format!("{}    dn5 {}", &text[..at], &text[at + 8..]);
    fs::write(&file, edited).unwrap();
    let built = build(&project, &dir, &Cache::none()).unwrap();
    let i = items
        .sounds
        .iter()
        .position(|s| s.name.as_deref() == Some(&seq.name))
        .unwrap();
    let seq_file = items.sounds[i].item.file_id as usize;
    assert_eq!(changed_files(&bytes, &built.archive), [seq_file]);
    fs::write(&file, text).unwrap();

    // One sample of one wave.
    let warc = project
        .wave_archives
        .iter()
        .find(|w| !w.waves.is_empty())
        .unwrap();
    let wav = dir.join(&warc.waves[0]);
    let mut samples = fs::read(&wav).unwrap();
    let last = samples.len() - 2;
    samples[last] ^= 0x40;
    fs::write(&wav, samples).unwrap();
    let built = build(&project, &dir, &Cache::none()).unwrap();
    let k = project
        .wave_archives
        .iter()
        .position(|w| w.name == warc.name)
        .unwrap();
    let warc_file = items.wave_archives[k].item.fields[0] as usize;
    assert_eq!(changed_files(&bytes, &built.archive), [warc_file]);
    let _ = fs::remove_dir_all(&dir);
}

/// Renders sound `name` of `archive` for a few seconds.
fn render(archive: &[u8], name: &str) -> Vec<f32> {
    let archive = SoundArchive::from_bytes(archive).unwrap();
    let items = ArchiveItems::from_archive(&archive).unwrap();
    let i = items
        .sounds
        .iter()
        .position(|s| s.name.as_deref() == Some(name))
        .unwrap();
    let mut options = sarkit_engine::render::RenderOptions::default();
    options.seconds = 8.0;
    sarkit_engine::render::render_sound(&archive, i as u32, &options)
        .unwrap()
        .samples
}

#[test]
fn corpus_daw_midi_plays_like_the_original() {
    let Some(root) = sarkit_testkit::corpus_dir() else {
        return;
    };
    let path = root.join("mset.bcsar");
    if !path.is_file() {
        eprintln!("skipped: no mset archive");
        return;
    }
    let bytes = fs::read(&path).unwrap();
    let dir = scratch("daw");
    let mut project = unpack_and_check(&bytes, &dir, None);
    let seq = project
        .sequences
        .iter_mut()
        .find(|s| s.name == "BGM_CTR_MSET")
        .unwrap();
    seq.source = "daw/BGM_CTR_MSET.mid".into();
    seq.label = None;
    seq.start_offset = None;
    let built = build(&project, &dir, &Cache::none()).unwrap();
    let (a, b) = (
        render(&bytes, "BGM_CTR_MSET"),
        render(&built.archive, "BGM_CTR_MSET"),
    );
    let energy: f64 = a.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
    let noise: f64 = a
        .iter()
        .zip(&b)
        .map(|(&x, &y)| (f64::from(x) - f64::from(y)).powi(2))
        .sum();
    let snr = 10.0 * (energy / noise.max(1e-12)).log10();
    assert!(energy > 0.0 && snr > 60.0, "snr {snr:.1} dB");
    let _ = fs::remove_dir_all(&dir);
}

/// Built without its layout, an unpacked project keeps every item and the banks keep their wave archives.
#[test]
fn corpus_projects_build_without_layout() {
    let Some(root) = sarkit_testkit::corpus_dir() else {
        return;
    };
    let path = root.join("mset.bcsar");
    if !path.is_file() {
        eprintln!("skipped: no mset archive");
        return;
    }
    let bytes = fs::read(&path).unwrap();
    let dir = scratch("full");
    let mut project = unpack_and_check(&bytes, &dir, None);
    assert!(project.banks.iter().all(|b| !b.wave_archives.is_empty()));
    project.archive.layout = None;
    let built = build(&project, &dir, &Cache::none()).unwrap();
    let (a, b) = (items_of(&bytes), items_of(&built.archive));
    let names = |i: &ArchiveItems| -> Vec<Option<String>> {
        let s = i.sounds.iter().map(|x| x.name.clone());
        s.chain(i.banks.iter().map(|x| x.name.clone())).collect()
    };
    assert_eq!(names(&a), names(&b));
    assert_eq!(a.wave_archives.len(), b.wave_archives.len());
    for (x, y) in a.banks.iter().zip(&b.banks) {
        assert!(
            data(&a, x.item.file_id) == data(&b, y.item.file_id),
            "{:?}",
            x.name
        );
    }
    assert!(render(&bytes, "BGM_CTR_MSET") == render(&built.archive, "BGM_CTR_MSET"));
    let _ = fs::remove_dir_all(&dir);
}

fn items_of(bytes: &[u8]) -> ArchiveItems {
    ArchiveItems::from_archive(&SoundArchive::from_bytes(bytes).unwrap()).unwrap()
}

#[test]
fn legacy_sequence_tracks_pack_into_user_param() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project");
    let text = fs::read_to_string(base.join("project.toml"))
        .unwrap()
        .replace(
            "name = \"SEQ_JINGLE\"",
            "name = \"SEQ_JINGLE\"\ntracks = [0, 1, 1, 15]\nuser_param = 0x1234abcd",
        );
    let mut project = Project::from_toml(&text).unwrap();
    let built = build(&project, &base, &Cache::none()).unwrap();
    let dir = scratch("legacy");
    let mut back = unpack_and_check(&built.archive, &dir, None);
    assert_eq!(back.sequences[0].user_param, 0xc001_abcd);
    assert_eq!(back.sequences[0].tracks, None);
    back.sequences[0].tracks = Some(vec![]);
    let edited = build(&back, &dir, &Cache::none()).unwrap();
    let items = items_of(&edited.archive);
    let seq = items
        .sounds
        .iter()
        .find(|s| s.name.as_deref() == Some("SEQ_JINGLE"))
        .unwrap();
    assert_eq!(seq.item.user_param(), 0xabcd);
    project.sequences[0].tracks = Some(vec![16]);
    assert!(project.validate(&base).is_err());
    fs::remove_dir_all(dir).unwrap();
}
