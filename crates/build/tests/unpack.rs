//! Unpacking: the manifest validates, and the text forms give back the original files.

use std::fs;
use std::path::{Path, PathBuf};

use sarkit_build::unpack::{LAYOUT, UnpackOptions, unpack};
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
    let unpacked = unpack(
        bytes,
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
    let items = ArchiveItems::from_archive(&SoundArchive::from_bytes(bytes).unwrap()).unwrap();

    // The layout keeps every table.
    let layout = fs::read(dir.join(LAYOUT)).unwrap();
    let layout = ArchiveItems::from_archive(&SoundArchive::from_bytes(&layout).unwrap()).unwrap();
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
        let back = asm::assemble(&asm::decode_text(&text)).unwrap();
        let original = data(&items, items.sounds[i].item.file_id);
        assert!(
            back.to_sequence().to_bytes().unwrap() == original,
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
    let unpacked = unpack_and_check(&built.archive, &out, Some(archive_dir));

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
    for name in names {
        assert!(out.join(format!("daw/{name}.mid")).is_file(), "{name}");
        assert!(out.join(format!("daw/{name}.sf2")).is_file(), "{name}");
    }

    // A sound switched to its edited MIDI form builds and plays.
    let mut edited = unpacked.clone();
    let seq = &mut edited.sequences[2];
    seq.source = "daw/SEQ_TUNE.mid".into();
    seq.label = None;
    seq.start_offset = None;
    let built = build(&edited, &out, &Cache::none()).unwrap();
    let archive = SoundArchive::from_bytes(&built.archive).unwrap();
    let options = sarkit_engine::render::RenderOptions {
        seconds: 2.0,
        ..Default::default()
    };
    let played = sarkit_engine::render::render_sound(&archive, 5, &options).unwrap();
    let peak = played.samples.iter().fold(0f32, |m, s| m.max(s.abs()));
    assert!(peak > 0.05, "peak {peak}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn corpus_archives_unpack() {
    let Some(root) = sarkit_testkit::corpus_dir() else {
        return;
    };
    let mut count = 0;
    for path in sarkit_testkit::archives(&root) {
        let bytes = fs::read(&path).unwrap();
        let dir = scratch("corpus");
        unpack_and_check(&bytes, &dir, path.parent().map(Path::to_path_buf));
        let _ = fs::remove_dir_all(&dir);
        count += 1;
    }
    eprintln!("{count} archives unpacked");
    assert!(count > 0);
}
