//! The project manifest: the example validates, and every kind of mistake is reported.

use std::fs;
use std::path::{Path, PathBuf};

use sarkit_build::manifest::{GroupOutput, Loop, Project, assign_ids};

/// The example manifest.
fn example_text() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/examples/project.toml");
    fs::read_to_string(path).unwrap()
}

/// A scratch folder holding an empty file for every source the project names.
fn folder_for(project: &Project, tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sarkit-manifest-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let mut paths: Vec<&Path> = Vec::new();
    for s in &project.streams {
        paths.extend(s.tracks.iter().map(|t| t.source.as_path()));
    }
    paths.extend(
        project
            .wave_sounds
            .iter()
            .filter_map(|s| s.source.as_deref()),
    );
    paths.extend(project.sequences.iter().map(|s| s.source.as_path()));
    paths.extend(project.banks.iter().map(|b| b.source.as_path()));
    paths.extend(
        project
            .wave_archives
            .iter()
            .filter_map(|w| w.file.as_deref()),
    );
    for p in paths {
        let full = dir.join(p);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, b"").unwrap();
    }
    dir
}

fn example() -> Project {
    Project::from_toml(&example_text()).unwrap()
}

/// Validates `project` next to the example's files and returns the problems.
fn problems(project: &Project) -> Vec<String> {
    let dir = folder_for(&example(), &format!("{:p}", project));
    let out = match project.validate(&dir) {
        Ok(()) => Vec::new(),
        Err(e) => e.problems,
    };
    fs::remove_dir_all(&dir).unwrap();
    out
}

fn expect(project: &Project, needle: &str) {
    let found = problems(project);
    assert!(
        found.iter().any(|p| p.contains(needle)),
        "expected a problem with `{needle}`, got {found:?}"
    );
}

#[test]
fn example_validates() {
    let project = example();
    assert_eq!(problems(&project), Vec::<String>::new());
    assert_eq!(project.version(), Some(0x0200_0000));
    assert_eq!(project.streams[0].tracks.len(), 2);
    assert_eq!(project.streams[0].looping, Loop::Whole(true));
    assert_eq!(project.wave_sounds[1].looping, Loop::Points([0, 4410]));
    assert_eq!(project.wave_sounds[0].looping, Loop::FromSource);
    assert_eq!(project.wave_sounds[1].sound_3d.unwrap().doppler_factor, 50);
    assert_eq!(project.wave_sounds[1].sends.aux_a, 30);
    assert_eq!(project.wave_sounds[1].sends.main, 127);
    assert_eq!(project.groups[0].output, GroupOutput::Embed);
    assert_eq!(project.sequences[0].volume, 96);
    assert_eq!(project.sequences[2].volume, 80);
}

#[test]
fn text_round_trip() {
    let project = example();
    let text = project.to_toml().unwrap();
    assert_eq!(Project::from_toml(&text).unwrap(), project);
}

#[test]
fn unknown_keys_are_errors() {
    let text = example_text().replace("max_sounds = 1", "max_sound = 1");
    let e = Project::from_toml(&text).unwrap_err();
    assert!(e.to_string().contains("max_sound"), "{e}");
}

#[test]
fn missing_file() {
    let project = example();
    let dir = folder_for(&project, "missing");
    fs::remove_file(dir.join("banks/drums.sf2")).unwrap();
    let e = project.validate(&dir).unwrap_err();
    fs::remove_dir_all(&dir).unwrap();
    assert_eq!(e.problems.len(), 1);
    assert!(e.problems[0].contains("bank `BANK_DRUMS`: file"), "{e}");
    assert!(e.problems[0].contains("drums.sf2"), "{e}");
}

#[test]
fn unknown_bank() {
    let mut p = example();
    p.sequences[0].banks = vec!["BANK_NONE".into()];
    expect(
        &p,
        "sequence `SEQ_COIN` names `BANK_NONE` as its bank, but there is no such item",
    );
}

#[test]
fn wrong_kind() {
    let mut p = example();
    p.sequences[0].banks = vec!["PLAYER_SE".into()];
    expect(&p, "`PLAYER_SE` is a player");
    let mut p = example();
    p.groups[0].items.push("PLAYER_BGM".into());
    expect(&p, "group `GROUP_TITLE` names `PLAYER_BGM` as its item");
}

#[test]
fn unknown_links() {
    let mut p = example();
    p.streams[0].player = Some("PLAYER_X".into());
    expect(&p, "names `PLAYER_X` as its player");
    let mut p = example();
    p.wave_sounds[0].set = "WSDSET_X".into();
    expect(&p, "names `WSDSET_X` as its wave sound set");
    let mut p = example();
    p.sequences[0].set = Some("SEQSET_X".into());
    expect(
        &p,
        "names `SEQSET_X` as its sequence set, but there is no such item",
    );
    let mut p = example();
    p.sequences[0].set = Some("WSDSET_VOICE".into());
    expect(
        &p,
        "names `WSDSET_VOICE` as its sequence set, but `WSDSET_VOICE` is a sound set",
    );
    let mut p = example();
    p.banks[0].wave_archives = vec!["WARC_X".into()];
    expect(&p, "names `WARC_X` as its wave archive");
    let mut p = example();
    p.wave_sound_sets[0].wave_archive = Some("BANK_SE".into());
    expect(&p, "`BANK_SE` is a bank");
}

#[test]
fn duplicate_name() {
    let mut p = example();
    p.banks[1].name = "SEQ_COIN".into();
    expect(&p, "the name `SEQ_COIN` is used by a sound and a bank");
    let mut p = example();
    p.players[0].name = String::new();
    expect(&p, "a player has an empty name");
}

#[test]
fn player_needed() {
    let mut p = example();
    p.sequences[0].player = None;
    expect(&p, "sound `SEQ_COIN` has no `player`");
    p.players.truncate(1);
    for s in &mut p.sequences {
        s.player = None;
    }
    for s in &mut p.wave_sounds {
        s.player = None;
    }
    p.streams[0].player = None;
    assert_eq!(problems(&p), Vec::<String>::new());
    p.players.clear();
    assert_eq!(problems(&p), Vec::<String>::new());
}

#[test]
fn wave_sound_needs_a_source() {
    let mut p = example();
    p.wave_sounds[0].source = None;
    expect(&p, "wave sound `SE_HELLO` has no `source`");
}

#[test]
fn value_ranges() {
    let mut p = example();
    p.sequences[1].banks = vec!["BANK_SE".into(); 5];
    expect(&p, "has 5 banks, but the most is 4");
    let mut p = example();
    p.sequences[0].start_offset = Some(4);
    expect(&p, "has both `label` and `start_offset`");
    let mut p = example();
    p.sequences[2].tracks = Some(vec![0, 16]);
    expect(&p, "a track of `SEQ_TITLE_INTRO` is 16, but the most is 15");
    let mut p = example();
    p.streams[0].player_priority = 128;
    expect(&p, "`player_priority` of `STRM_TITLE` is 128");
    let mut p = example();
    p.wave_sounds[0].actor_player = 4;
    expect(&p, "`actor_player` of `SE_HELLO` is 4");
    let mut p = example();
    p.sequences[0].channel_priority = 200;
    expect(&p, "`channel_priority` of `SEQ_COIN` is 200");
    let mut p = example();
    p.wave_sounds[0].channel_priority = 200;
    expect(&p, "`channel_priority` of `SE_HELLO` is 200");
    let mut p = example();
    p.streams[0].tracks[1].pan = 128;
    expect(&p, "the pan of a track of `STRM_TITLE` is 128");
    let mut p = example();
    p.streams[0].tracks[1].volume = 128;
    expect(&p, "the volume of a track of `STRM_TITLE` is 128");
    let mut p = example();
    p.wave_sounds[0].filters.lpf = 65;
    expect(&p, "`lpf` of `SE_HELLO` is 65, but the most is 64");
    let mut p = example();
    p.streams[0].tracks[0].sends.aux_b = 200;
    expect(&p, "the `aux_b` send of `STRM_TITLE` is 200");
}

#[test]
fn bad_loops() {
    let mut p = example();
    p.wave_sounds[1].looping = Loop::Points([10, 10]);
    expect(
        &p,
        "the loop of `SE_BUZZ` starts at 10, which is not before its end 10",
    );
    let mut p = example();
    p.streams[0].looping = Loop::Points([20, 5]);
    expect(&p, "the loop of `STRM_TITLE` starts at 20");
}

#[test]
fn empty_stream_and_repeated_group_item() {
    let mut p = example();
    p.streams[0].tracks.clear();
    expect(
        &p,
        "stream `STRM_TITLE` has no tracks, no ready-made file and no `path`",
    );
    p.streams[0].path = Some("stream/kept.bcstm".into());
    assert_eq!(problems(&p), Vec::<String>::new());
    let mut p = example();
    p.groups[0].items.push("SEQ_TITLE_INTRO".into());
    expect(&p, "group `GROUP_TITLE` lists `SEQ_TITLE_INTRO` twice");
}

#[test]
fn bad_version() {
    let mut p = example();
    p.archive.version = "2.0".into();
    expect(&p, "archive version `2.0` is not like");
    p.archive.version = "3.1.4".into();
    assert_eq!(p.version(), Some(0x0301_0400));
    p.archive.stream_version = Some("2.1.0".into());
    expect(&p, "stream version `2.1.0` is not");
    p.archive.stream_version = Some("2.3.0".into());
    assert_eq!(p.stream_version(), Some(0x0203_0000));

    // Wii U packs versions one byte lower, and encodes 3.0.0 streams.
    p.archive.platform = sarkit_build::manifest::Platform::Cafe;
    expect(&p, "stream version `2.3.0` is not \"3.0.0\"");
    p.archive.stream_version = None;
    p.archive.version = "2.0.0".into();
    assert_eq!(p.version(), Some(0x0002_0000));
    assert_eq!(p.stream_version(), Some(0x0003_0000));

    // Switch packs versions as Wii U does, and encodes 4.0.0, 5.0.0 and 6.1.0 streams.
    p.archive.platform = sarkit_build::manifest::Platform::Nx;
    assert_eq!(p.version(), Some(0x0002_0000));
    assert_eq!(p.stream_version(), Some(0x0004_0000));
    p.archive.stream_version = Some("5.0.0".into());
    assert_eq!(problems(&p), Vec::<String>::new());
    assert_eq!(p.stream_version(), Some(0x0005_0000));
    p.archive.stream_version = Some("6.1.0".into());
    assert_eq!(problems(&p), Vec::<String>::new());
    assert_eq!(p.stream_version(), Some(0x0006_0100));
    p.archive.stream_version = Some("3.0.0".into());
    expect(
        &p,
        "stream version `3.0.0` is not \"4.0.0\", \"5.0.0\" or \"6.1.0\"",
    );
}

#[test]
fn fixed_ids() {
    let mut p = example();
    p.banks[2].id = Some(0);
    assert_eq!(problems(&p), Vec::<String>::new());
    p.banks[0].id = Some(0);
    expect(&p, "bank ids: index 0 is asked for twice");
    let mut p = example();
    p.players[0].id = Some(2);
    expect(
        &p,
        "player ids: `PLAYER_BGM` asks for index 2, but there are only 2 items",
    );

    let names: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
    let items: Vec<_> = names.iter().zip([None, Some(0), None, Some(2)]).collect();
    assert_eq!(assign_ids(&items).unwrap(), [1, 0, 3, 2]);
}

#[test]
fn problems_are_all_reported() {
    let mut p = example();
    p.sequences[0].banks = vec!["BANK_NONE".into()];
    p.players[1].name = "PLAYER_BGM".into();
    p.archive.version = "x".into();
    assert!(problems(&p).len() >= 3);
}

/// The sample SoundMaker project can be written as a manifest.
#[test]
fn corpus_sample_project_manifest() {
    let dir = sarkit_testkit::require_corpus!();
    let path = dir.join("NW4C_Sample/simple/project.toml");
    if !path.is_file() {
        eprintln!("skipped: no sample project manifest");
        return;
    }
    let p = Project::load(&path).unwrap_or_else(|e| panic!("{e}"));
    assert!(!p.sequences.is_empty() && !p.streams.is_empty() && !p.wave_sounds.is_empty());
}
