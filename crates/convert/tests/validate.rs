//! Exports pass the structural MIDI and SoundFont checks.

use std::path::{Path, PathBuf};

use sarkit_convert::midi::{MidiOptions, export};
use sarkit_convert::sf2::{Sf2Meta, write};
use sarkit_engine::bank::{BankSelection, ResolvedBank, sequence_banks};
use sarkit_engine::seq::note_mask_from_track_mask;
use sarkit_format::SoundArchive;
use sarkit_format::seq::Sequence;
use sarkit_testkit::{reference_exports, require_corpus, sf2, smf};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/synthetic/synthetic.bcsar")
}

/// Exports `sound` of `archive` as MIDI and SoundFont with `tweak` applied to the options.
fn export_pair(
    ar: &SoundArchive,
    sound: &str,
    tweak: impl Fn(&mut MidiOptions),
) -> (Vec<u8>, Vec<u8>) {
    let (index, info) = ar.sound_by_name(sound).unwrap();
    let seq_info = ar.sequence(index).unwrap();
    let ids = sequence_banks(seq_info, BankSelection::Primary);
    let bank = ResolvedBank::resolve(ar, &ids).unwrap();
    let seq = Sequence::from_bytes(ar.file_data(info.file_id).unwrap()).unwrap();
    let mut options = MidiOptions {
        note_mask: note_mask_from_track_mask(info.track_mask()),
        name: sound.to_string(),
        ..Default::default()
    };
    tweak(&mut options);
    let midi = export(
        seq.data(),
        seq.data_endian(),
        &bank,
        seq_info.start_offset(),
        &options,
    )
    .unwrap();
    let meta = Sf2Meta {
        name: sound.to_string(),
        software: "sarkit".into(),
        comment: String::new(),
    };
    let sf2 = write(&bank, &meta, Some(&midi.plan)).unwrap();
    (midi.bytes, sf2.bytes)
}

/// A change to the export options.
type Tweak = fn(&mut MidiOptions);

fn variants() -> [(&'static str, Tweak); 5] {
    [
        ("default", |_| {}),
        ("pure", |o| o.variants = false),
        ("format 1", |o| o.format = 1),
        ("3 loops", |o| o.loops = 3),
        ("ppq x2", |o| o.ppq = 96 * 2),
    ]
}

fn check(label: &str, mid: &[u8], sf: &[u8], failures: &mut Vec<String>) {
    if let Err(p) = smf::validate(mid) {
        failures.push(format!("{label} .mid: {p:?}"));
    }
    if let Err(p) = sf2::validate(sf) {
        failures.push(format!("{label} .sf2: {p:?}"));
    }
}

#[test]
fn synthetic_exports_are_valid() {
    let ar = SoundArchive::from_bytes(&std::fs::read(fixture()).unwrap()).unwrap();
    let mut failures = Vec::new();
    for (label, tweak) in variants() {
        let (mid, sf) = export_pair(&ar, "SEQ_SHORT", tweak);
        check(label, &mid, &sf, &mut failures);
    }
    assert!(failures.is_empty(), "{failures:#?}");
    let (mid, sf) = export_pair(&ar, "SEQ_SHORT", |_| {});
    assert!(smf::validate(&mid).unwrap().notes > 0);
    let s = sf2::validate(&sf).unwrap();
    assert!(s.presets > 0 && s.samples > 0);
}

#[test]
fn damaged_files_are_rejected() {
    let ar = SoundArchive::from_bytes(&std::fs::read(fixture()).unwrap()).unwrap();
    let (mid, sf) = export_pair(&ar, "SEQ_SHORT", |_| {});

    let mut cut = mid.clone();
    cut.truncate(cut.len() - 3);
    assert!(smf::validate(&cut).is_err());
    let mut no_end = mid.clone();
    let n = no_end.len();
    no_end[n - 2] = 0x01;
    assert!(smf::validate(&no_end).is_err());

    let find = |id: &[u8]| sf.windows(4).position(|w| w == id).unwrap();
    let mut no_eos = sf.clone();
    let shdr = find(b"shdr") + 8;
    let last = shdr + u32::from_le_bytes(sf[shdr - 4..shdr].try_into().unwrap()) as usize - 46;
    no_eos[last] = b'X';
    assert!(
        sf2::validate(&no_eos)
            .unwrap_err()
            .iter()
            .any(|p| p.contains("EOS"))
    );
    let mut bad_loop = sf.clone();
    bad_loop[shdr + 28..shdr + 32].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(
        sf2::validate(&bad_loop)
            .unwrap_err()
            .iter()
            .any(|p| p.contains("loop"))
    );
    let mut noisy_guard = sf.clone();
    let end = u32::from_le_bytes(sf[shdr + 24..shdr + 28].try_into().unwrap()) as usize;
    let smpl = find(b"smpl") + 8;
    noisy_guard[smpl + end * 2 + 10] = 1;
    assert!(
        sf2::validate(&noisy_guard)
            .unwrap_err()
            .iter()
            .any(|p| p.contains("zero points"))
    );
    let mut size = sf.clone();
    size.push(0);
    assert!(sf2::validate(&size).is_err());
}

/// The archive and sound a reference export belongs to, from its `archive/sound/variant/file` path.
fn source(root: &Path, file: &Path) -> (PathBuf, String) {
    let parts: Vec<String> = file
        .components()
        .rev()
        .skip(1)
        .take(3)
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    (root.join(parts[2].replace("__", "/")), parts[1].clone())
}

#[test]
fn corpus_exports_are_valid() {
    let dir = require_corpus!();
    let files = reference_exports(&dir, &["mid", "sf2"]);
    let mut failures = Vec::new();
    let mut sounds = std::collections::BTreeSet::new();
    for f in &files {
        let bytes = std::fs::read(f).unwrap();
        let result = if f.extension().is_some_and(|e| e == "mid") {
            smf::validate(&bytes).err()
        } else {
            sf2::validate(&bytes).err()
        };
        if let Some(p) = result {
            failures.push(format!("{}: {p:?}", f.display()));
        }
        sounds.insert(source(&dir, f));
    }
    assert!(
        !files.is_empty(),
        "no reference exports under {}",
        dir.display()
    );
    for (archive, sound) in &sounds {
        let ar = SoundArchive::from_bytes(&std::fs::read(archive).unwrap()).unwrap();
        // The other variants are covered by the synthetic archive and the reference exports, and each corpus export takes a while.
        for (label, tweak) in variants().into_iter().take(1) {
            let tweak = |o: &mut MidiOptions| {
                o.max_seconds = 600.0;
                tweak(o);
            };
            let (mid, sf) = export_pair(&ar, sound, tweak);
            check(
                &format!("{} {sound} {label}", archive.display()),
                &mid,
                &sf,
                &mut failures,
            );
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
