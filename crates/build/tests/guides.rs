//! The steps of the modding and homebrew guides, on the example project.

use std::fs;
use std::path::{Path, PathBuf};

use sarkit_build::patch::{PatchFile, patch};
use sarkit_build::unpack::{UnpackOptions, unpack};
use sarkit_build::{Cache, Project, build};
use sarkit_engine::{Engine, EngineConfig, MemorySource};
use sarkit_format::SoundArchive;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sarkit-guide-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The example project built, as a game's archive would be found.
fn example() -> sarkit_build::Built {
    let dir = root().join("examples/project");
    let project = Project::load(&dir.join("project.toml")).unwrap();
    build(&project, &dir, &Cache::none()).unwrap()
}

/// An example file from `tests/examples`.
fn example_file(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/examples")
        .join(name);
    fs::read_to_string(path).unwrap()
}

fn sound(archive: &SoundArchive, name: &str) -> u32 {
    let items = sarkit_format::sar::ArchiveItems::from_archive(archive).unwrap();
    items
        .sounds
        .iter()
        .position(|s| s.name.as_deref() == Some(name))
        .unwrap() as u32
}

fn peak(bytes: &[u8], name: &str) -> f32 {
    let archive = SoundArchive::from_bytes(bytes).unwrap();
    let mut options = sarkit_engine::RenderOptions::default();
    options.seconds = 2.0;
    let out = sarkit_engine::render_sound(&archive, sound(&archive, name), &options).unwrap();
    out.samples.iter().fold(0f32, |m, s| m.max(s.abs()))
}

/// Raises every note of a MIDI file by a whole tone, as an edit in a DAW would change it.
fn transpose(midi: &[u8]) -> Vec<u8> {
    use midly::{MidiMessage, Smf, TrackEventKind};
    let mut smf = Smf::parse(midi).unwrap();
    for track in &mut smf.tracks {
        for e in track.iter_mut() {
            if let TrackEventKind::Midi {
                message: MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. },
                ..
            } = &mut e.kind
            {
                *key = (key.as_int() + 2).into();
            }
        }
    }
    let mut out = Vec::new();
    smf.write_std(&mut out).unwrap();
    out
}

#[test]
fn modding_guide() {
    let game = example();
    let dir = scratch("mod");

    // Unpack, and build again with no edits.
    let unpacked = unpack(
        &game.archive,
        &UnpackOptions {
            daw: true,
            external_root: None,
        },
    )
    .unwrap();
    let project_dir = dir.join("mod");
    fs::create_dir_all(&project_dir).unwrap();
    fs::write(project_dir.join("project.toml"), &unpacked.manifest).unwrap();
    for (path, data) in &unpacked.files {
        let full = project_dir.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, data).unwrap();
    }
    let project = Project::load(&project_dir.join("project.toml")).unwrap();
    let rebuilt = build(&project, &project_dir, &Cache::none()).unwrap();
    assert!(rebuilt.archive == game.archive);

    // Edit the song and a sound effect, and patch with the guide's `patch.toml`.
    let midi = project_dir.join("daw/SEQ_TUNE.mid");
    fs::write(&midi, transpose(&fs::read(&midi).unwrap())).unwrap();
    fs::copy(
        root().join("examples/project/audio/tone.wav"),
        project_dir.join("new-beep.wav"),
    )
    .unwrap();
    let text = example_file("modding_patch.toml");
    let options = PatchFile::from_toml(&text).unwrap().options(&project_dir);
    let patched = patch(&game.archive, &options, &Cache::none()).unwrap();
    let report = patched.report.to_string();
    assert!(report.contains("sound SEQ_TUNE"), "{report}");
    assert!(report.contains("group  GROUP_SE"), "{report}");
    assert!(peak(&patched.archive, "SEQ_TUNE") > 0.01);
    assert!(peak(&patched.archive, "SE_BEEP") > 0.01);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn homebrew_guide() {
    let built = example();

    // The constants that `--emit-ids` writes are the expected ones.
    let consts = sarkit_build::ids::rust_consts(&built.items, "demo.bcsar").unwrap();
    for line in example_file("homebrew_ids.txt").lines() {
        assert!(consts.contains(line), "{line}");
    }
    const STRM_DEMO: u32 = 0x0100_0000;
    const SE_BEEP: u32 = 0x0100_0001;
    assert!(consts.contains("pub const STRM_DEMO: u32 = 0x0100_0000;"));
    assert!(consts.contains("pub const SE_BEEP: u32 = 0x0100_0001;"));

    // The guide's code.
    fn index(id: u32) -> u32 {
        id & 0x00ff_ffff
    }
    let archive = SoundArchive::from_bytes(&built.archive).unwrap();
    let mut engine = Engine::new(&archive, EngineConfig::default());
    let mut files = MemorySource::new();
    for (path, data) in &built.streams {
        files.insert(path.clone(), data.clone());
    }
    engine.set_file_source(Box::new(files));
    let music = engine.play(index(STRM_DEMO)).unwrap();
    engine.play(index(SE_BEEP)).unwrap();
    let mut buffer = vec![0f32; 2 * 1024];
    let mut loud = 0f32;
    for _ in 0..20 {
        engine.render(&mut buffer);
        loud = buffer.iter().fold(loud, |m, s| m.max(s.abs()));
    }
    assert!(loud > 0.01);
    engine.fade_out(music, 500);
}
