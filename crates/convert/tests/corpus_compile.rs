//! The sample project's MIDI file compiles to the sequence file in its compiled archive, and
//! sequences exported to MIDI compile back.

use midly::{MetaMessage, Smf, TrackEventKind};
use sarkit_convert::compile::{CompileOptions, compile};
use sarkit_convert::midi::{MidiOptions, export};
use sarkit_engine::bank::{BankSelection, ResolvedBank, sequence_banks};
use sarkit_engine::seq::note_mask_from_track_mask;
use sarkit_format::SoundArchive;
use sarkit_format::seq::Sequence;
use sarkit_testkit::require_corpus;

#[test]
fn sample_project_midi_compiles_to_the_compiled_file() {
    let dir = require_corpus!();
    let source = dir.join("NW4C_Sample/simple/mid/kart64_title.mid");
    let archive = dir.join("TetrisAxis/simple.bcsar");
    if !source.is_file() || !archive.is_file() {
        eprintln!("skipped: the sample project is not in the corpus");
        return;
    }
    let archive = SoundArchive::from_bytes(&std::fs::read(archive).unwrap()).unwrap();
    let (_, sound) = archive.sound_by_name("SEQ_MARIOKART").unwrap();
    let want = archive.file_data(sound.file_id).unwrap();
    let compiled = compile(
        &std::fs::read(source).unwrap(),
        &CompileOptions::new("kart64_title"),
    )
    .unwrap();
    assert!(compiled.warnings.is_empty(), "{:?}", compiled.warnings);
    assert_eq!(compiled.sequence.to_sequence().to_bytes().unwrap(), want);
}

/// Every event of a MIDI file except text, as (tick, event) in file order.
fn events(bytes: &[u8]) -> Vec<(u64, String)> {
    let smf = Smf::parse(bytes).unwrap();
    let mut out = Vec::new();
    for track in &smf.tracks {
        let mut tick = 0u64;
        for e in track {
            tick += u64::from(e.delta.as_int());
            if !matches!(e.kind, TrackEventKind::Meta(MetaMessage::Text(_))) {
                out.push((tick, format!("{:?}", e.kind)));
            }
        }
    }
    out
}

/// Exports a sequence sound, compiles the MIDI file and exports the result again.
///
/// Returns whether the compiled sequence is the same file, and what changed in the MIDI file.
fn round_trip(archive: &SoundArchive, name: &str) -> (bool, Vec<String>) {
    let (index, sound) = archive.sound_by_name(name).unwrap();
    let info = archive.sequence(index).unwrap();
    let bank =
        ResolvedBank::resolve(archive, &sequence_banks(info, BankSelection::Primary)).unwrap();
    let data = archive.file_data(sound.file_id).unwrap();
    let seq = Sequence::from_bytes(data).unwrap();
    let mut options = MidiOptions::default();
    options.max_seconds = 600.0;
    // Pinned results play only the tracks set in the high half of user parameter 0.
    options.note_mask = note_mask_from_track_mask((sound.user_param() >> 16) as u16);
    options.name = name.to_string();
    options.variants = false;
    let first = export(
        seq.data(),
        seq.data_endian(),
        &bank,
        info.start_offset(),
        &options,
    )
    .unwrap()
    .bytes;
    // Labels of sequences built from MIDI carry the name of the source file.
    let label = seq
        .labels
        .iter()
        .find_map(|l| {
            let n = l.name_str()?;
            n.strip_prefix("SMF_")?
                .strip_suffix("_Begin")
                .map(str::to_string)
        })
        .unwrap_or_else(|| name.to_string());
    let mut compile_options = CompileOptions::new(&label);
    compile_options.timebase = u16::from_be_bytes([first[12], first[13]]);
    let compiled = compile(&first, &compile_options).unwrap();
    let built = compiled.sequence.to_sequence();
    let same_file = built.to_bytes().unwrap() == data;
    let second = export(built.data(), built.data_endian(), &bank, 0, &options)
        .unwrap()
        .bytes;
    let mut changes = Vec::new();
    if events(&first) != events(&second) {
        changes.push("MIDI events differ".to_string());
    }
    let texts = |b: &[u8]| {
        let all = Smf::parse(b).unwrap().tracks.concat();
        all.iter()
            .filter(|e| matches!(e.kind, TrackEventKind::Meta(MetaMessage::Text(_))))
            .count()
    };
    let (before, after) = (texts(&first), texts(&second));
    if before != after {
        changes.push(format!("{before} text events became {after}"));
    }
    (same_file, changes)
}

#[test]
fn exported_sequences_compile_back() {
    let dir = require_corpus!();
    // Only the first sequence was built from a MIDI file; the others come from text MML, whose
    // commands without a MIDI form are exported as text events, which are not compiled.
    let cases = [
        ("TetrisAxis/simple.bcsar", "SEQ_MARIOKART", true, None),
        ("TetrisAxis/simple.bcsar", "SEQ_SUPER_MARIO", false, None),
        ("mset.bcsar", "BGM_CTR_MSET", false, Some((45, 37))),
        (
            "MoreApps/Miiverse/CAVE_olive.bcsar",
            "BGM_CAVE_MAIN_OFFLINE",
            false,
            Some((2592, 1732)),
        ),
        (
            "TomodachiLife/clone_sound.bcsar",
            "BGM_SONG_OPERA",
            false,
            Some((47, 15)),
        ),
        (
            "HomeMenu/menu.bcsar",
            "BGM_CTR_HOME",
            false,
            Some((157, 143)),
        ),
    ];
    let mut failures = Vec::new();
    for (file, name, same_file, texts) in cases {
        let path = dir.join(file);
        if !path.is_file() {
            continue;
        }
        let archive = SoundArchive::from_bytes(&std::fs::read(path).unwrap()).unwrap();
        let (same, changes) = round_trip(&archive, name);
        let want: Vec<String> = texts
            .map(|(a, b)| format!("{a} text events became {b}"))
            .into_iter()
            .collect();
        if same != same_file || changes != want {
            failures.push(format!("{name}: same file {same}, {changes:?}"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
