//! Building projects: the example project builds and every sound plays, and the cache is used.

use std::fs;
use std::path::{Path, PathBuf};

use sarkit_build::{Cache, Project, build};
use sarkit_engine::render::{RenderOptions, render_sound_with};
use sarkit_engine::source::MemorySource;
use sarkit_format::common::ItemId;
use sarkit_format::sar::{ArchiveFile, ArchiveItems};
use sarkit_format::{SoundArchive, SoundKind};

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project")
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sarkit-build-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &target);
        } else {
            fs::copy(e.path(), target).unwrap();
        }
    }
}

#[test]
fn example_project_builds_and_every_sound_plays() {
    let dir = example();
    let project = Project::load(&dir.join("project.toml")).unwrap();
    let built = build(&project, &dir, &Cache::none()).unwrap();
    assert!(built.warnings.is_empty(), "{:?}", built.warnings);
    let archive = SoundArchive::from_bytes(&built.archive).unwrap();
    assert_eq!(archive.info().sounds.len(), 6);
    assert_eq!(built.streams.len(), 1);
    assert_eq!(built.streams[0].0, "stream/STRM_DEMO.bcstm");
    let kinds: Vec<SoundKind> = (0..6).map(|i| archive.sound(i).unwrap().kind()).collect();
    assert_eq!(
        kinds,
        [
            SoundKind::Stream,
            SoundKind::Wave,
            SoundKind::Wave,
            SoundKind::Sequence,
            SoundKind::Sequence,
            SoundKind::Sequence
        ]
    );
    let mut options = RenderOptions::default();
    options.seconds = 2.0;
    for i in 0..6 {
        let mut files = MemorySource::new();
        for (path, bytes) in &built.streams {
            files.insert(path.clone(), bytes.clone());
        }
        let out = render_sound_with(&archive, i, &options, Some(Box::new(files))).unwrap();
        let peak = out.samples.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.05, "sound {i} is silent: peak {peak}");
    }
    let items = ArchiveItems::from_archive(&archive).unwrap();
    assert_eq!(items, built.items);
}

#[test]
fn second_build_comes_from_the_cache() {
    let dir = scratch("cache");
    copy_dir(&example(), &dir.join("project"));
    let base = dir.join("project");
    let project = Project::load(&base.join("project.toml")).unwrap();
    let first_cache = Cache::new(dir.join("cache"));
    let first = build(&project, &base, &first_cache).unwrap();
    assert_eq!(first_cache.hits(), 0);
    let built_files = first_cache.misses();
    assert_eq!(
        built_files, 6,
        "a stream, three waves and two sequence files"
    );

    let again = Cache::new(dir.join("cache"));
    let second = build(&project, &base, &again).unwrap();
    assert_eq!(second.archive, first.archive);
    assert_eq!(second.streams, first.streams);
    assert_eq!((again.hits(), again.misses()), (built_files, 0));

    // Only the changed wave is encoded again.
    let beep = base.join("audio/beep.wav");
    let mut bytes = fs::read(&beep).unwrap();
    let last = bytes.len() - 100;
    bytes[last] ^= 0x40;
    fs::write(&beep, bytes).unwrap();
    let changed = Cache::new(dir.join("cache"));
    let third = build(&project, &base, &changed).unwrap();
    assert_eq!((changed.hits(), changed.misses()), (built_files - 1, 1));
    assert_ne!(third.archive, first.archive);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sets_must_be_in_one_run() {
    // A Windows checkout may have CRLF line endings.
    let text = fs::read_to_string(example().join("project.toml"))
        .unwrap()
        .replace("\r\n", "\n")
        .replace(
            "[[wave_sounds]]\nname = \"SE_NOISE\"\nset = \"WSDSET_SE\"",
            "[[wave_sounds]]\nname = \"SE_NOISE\"\nid = 5\nset = \"WSDSET_SE\"",
        );
    let project = Project::from_toml(&text).unwrap();
    let e = build(&project, &example(), &Cache::none()).unwrap_err();
    assert!(e.message().contains("not next to each other"), "{e}");
}

#[test]
fn wave_archive_lists_follow_the_manifest() {
    let text = fs::read_to_string(example().join("project.toml"))
        .unwrap()
        .replace("\r\n", "\n")
        .replace(
            "name = \"WSDSET_SE\"\n",
            "name = \"WSDSET_SE\"\nwave_archive = \"WARC_SE\"\n",
        )
        .replace(
            "source = \"banks/synth.toml\"\n",
            "source = \"banks/synth.toml\"\nwave_archives = [\"WARC_SE\"]\nlist_wave_archives = false\n",
        )
        + "\n[[wave_archives]]\nname = \"WARC_SE\"\n";
    let project = Project::from_toml(&text).unwrap();
    let items = build(&project, &example(), &Cache::none()).unwrap().items;
    assert_eq!(items.wave_archives.len(), 1);
    let warc = ItemId::new(sarkit_format::common::item_type::WAVE_ARCHIVE, 0);
    let set = &items.sound_groups[0].item;
    let listed = set.wave_sound_group.as_ref().unwrap().wave_archives.clone();
    assert_eq!(listed, Some(vec![warc]));
    assert_eq!(items.banks[0].item.wave_archives, Some(Vec::new()));
}

#[test]
fn banks_with_no_waves_get_no_wave_archive() {
    let dir = scratch("empty-bank");
    copy_dir(&example(), &dir);
    fs::write(dir.join("banks/empty.toml"), "programs = 0\n").unwrap();
    let text = fs::read_to_string(dir.join("project.toml")).unwrap();
    let plain = build(&Project::from_toml(&text).unwrap(), &dir, &Cache::none()).unwrap();
    let text = text + "\n[[banks]]\nname = \"BANK_EMPTY\"\nsource = \"banks/empty.toml\"\n";
    let built = build(&Project::from_toml(&text).unwrap(), &dir, &Cache::none()).unwrap();
    let items = &built.items;
    assert_eq!(items.wave_archives.len(), plain.items.wave_archives.len());
    let bank = items
        .banks
        .iter()
        .find(|b| b.name.as_deref() == Some("BANK_EMPTY"))
        .unwrap();
    assert_eq!(bank.item.wave_archives, Some(Vec::new()));
    assert!(built.warnings.iter().all(|w| !w.contains("has no waves")));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn empty_sets_build_like_retail() {
    let text = fs::read_to_string(example().join("project.toml"))
        .unwrap()
        .replace("\r\n", "\n")
        .replace(
            "items = [\"WSDSET_SE\", \"SEQSET_SE\"]",
            "items = [\"WSDSET_SE\", \"SEQSET_SE\", \"WSDSET_EMPTY\", \"SEQSET_EMPTY\"]",
        )
        + "\n[[wave_sound_sets]]\nname = \"WSDSET_EMPTY\"\n\n[[sequence_sets]]\nname = \"SEQSET_EMPTY\"\n";
    let project = Project::from_toml(&text).unwrap();
    let built = build(&project, &example(), &Cache::none()).unwrap();
    let items = &built.items;
    let set = |name: &str| {
        &items
            .sound_groups
            .iter()
            .find(|s| s.name.as_deref() == Some(name))
            .unwrap()
            .item
    };
    let (wave, seq) = (set("WSDSET_EMPTY"), set("SEQSET_EMPTY"));
    for s in [wave, seq] {
        assert_eq!((s.start_id, s.end_id), (ItemId::NONE, ItemId::NONE));
    }
    assert_eq!(seq.file_ids, Some(Vec::new()));
    assert!(seq.wave_sound_group.is_none());
    let own = wave.file_ids.as_deref().unwrap();
    assert_eq!(own.len(), 1);
    assert!(wave.wave_sound_group.is_some());
    let ArchiveFile::Group(group) = &items.files[items.groups[0].item.fields[0] as usize] else {
        panic!("no group file");
    };
    assert!(group.files.iter().any(|f| f.file_id == own[0]));
}

#[test]
fn bad_projects_are_reported() {
    let text = fs::read_to_string(example().join("project.toml"))
        .unwrap()
        .replace("audio/beep.wav", "audio/missing.wav");
    let project = Project::from_toml(&text).unwrap();
    let e = build(&project, &example(), &Cache::none()).unwrap_err();
    assert!(e.message().contains("missing.wav"), "{e}");
}

/// The NW4C sample project, built again, gives the same banks, wave archives and MIDI sequence as SoundMaker.
#[test]
fn corpus_sample_project_matches_sound_maker() {
    let Some(root) = sarkit_testkit::corpus_dir() else {
        return;
    };
    let manifest = root.join("NW4C_Sample/simple/project.toml");
    let reference = root.join("TetrisAxis/simple.bcsar");
    if !manifest.exists() || !reference.exists() {
        return;
    }
    let project = Project::load(&manifest).unwrap();
    let built = build(&project, manifest.parent().unwrap(), &Cache::none()).unwrap();
    let ours =
        ArchiveItems::from_archive(&SoundArchive::from_bytes(&built.archive).unwrap()).unwrap();
    let theirs = ArchiveItems::from_archive(
        &SoundArchive::from_bytes(&fs::read(reference).unwrap()).unwrap(),
    )
    .unwrap();
    let data = |a: &ArchiveItems, id: u32| match &a.files[id as usize] {
        ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d) => d.clone(),
        _ => Vec::new(),
    };
    for (a, b) in ours.banks.iter().zip(&theirs.banks) {
        assert_eq!(a.name, b.name);
        let mut theirs_item = b.item.clone();
        theirs_item.file_id = a.item.file_id;
        assert_eq!(a.item, theirs_item);
        assert!(
            data(&ours, a.item.file_id) == data(&theirs, b.item.file_id),
            "{:?}",
            a.name
        );
    }
    for name in ["WARC_SAMPLE", "WARC_BGM"] {
        let find = |a: &ArchiveItems| {
            let w = a
                .wave_archives
                .iter()
                .find(|w| w.name.as_deref() == Some(name))
                .unwrap();
            data(a, w.item.fields[0])
        };
        assert!(find(&ours) == find(&theirs), "{name}");
    }
    let seq = |a: &ArchiveItems| {
        let s = a
            .sounds
            .iter()
            .find(|s| s.name.as_deref() == Some("SEQ_MARIOKART"))
            .unwrap();
        (s.item.detail.clone(), data(a, s.item.file_id))
    };
    assert!(seq(&ours) == seq(&theirs));
    let group = |a: &ArchiveItems| match &a.files[a.groups[0].item.fields[0] as usize] {
        ArchiveFile::Group(g) => (g.version, g.files.len(), g.dependencies.clone()),
        _ => panic!("not a group"),
    };
    assert_eq!(group(&ours), group(&theirs));
}

#[test]
fn soundfont_banks_build_and_play() {
    let dir = example();
    let project = Project::load(&dir.join("project.toml")).unwrap();
    let built = build(&project, &dir, &Cache::none()).unwrap();
    let archive = SoundArchive::from_bytes(&built.archive).unwrap();
    let bank = sarkit_engine::render::sound_bank(&archive, 5, Default::default()).unwrap();
    let sf2 = sarkit_convert::sf2::write(&bank, &Default::default(), None).unwrap();

    let scratch = scratch("sf2");
    copy_dir(&dir, &scratch);
    fs::write(scratch.join("banks/synth.sf2"), &sf2.bytes).unwrap();
    let text = fs::read_to_string(scratch.join("project.toml"))
        .unwrap()
        .replace("banks/synth.toml", "banks/synth.sf2");
    let project = Project::from_toml(&text).unwrap();
    let built = build(&project, &scratch, &Cache::none()).unwrap();
    let archive = SoundArchive::from_bytes(&built.archive).unwrap();
    let mut options = RenderOptions::default();
    options.seconds = 2.0;
    let out = render_sound_with(&archive, 5, &options, None).unwrap();
    let peak = out.samples.iter().fold(0f32, |m, s| m.max(s.abs()));
    assert!(peak > 0.05, "peak {peak}");
    let _ = fs::remove_dir_all(&scratch);
}
