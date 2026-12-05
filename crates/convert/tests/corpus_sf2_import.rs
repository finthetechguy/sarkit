//! SoundFonts exported from corpus banks import back to the same regions, settings and samples.

use std::collections::HashSet;

use sarkit_convert::midi::{MidiOptions, export};
use sarkit_convert::sf2::{Sf2Meta, write};
use sarkit_convert::sf2_import::{ImportOptions, Imported, import};
use sarkit_engine::bank::{BankSelection, DecodedWave, ResolvedBank, sequence_banks};
use sarkit_engine::seq::note_mask_from_track_mask;
use sarkit_format::SoundArchive;
use sarkit_format::seq::Sequence;
use sarkit_testkit::require_corpus;

/// Differences between the bank and the imported SoundFont, at every program, key and velocity.
fn differences(bank: &ResolvedBank, imported: &Imported) -> Vec<String> {
    let mut out = Vec::new();
    let mut checked = HashSet::new();
    let playable = |w: Option<usize>| {
        w.and_then(|w| bank.wave(w))
            .filter(|w| !w.samples.is_empty())
    };
    for (p, program) in bank.programs.iter().enumerate() {
        let regions = program.as_ref().map_or(&[][..], |p| &p.regions[..]);
        for key in 0..128u8 {
            for vel in 0..128u8 {
                let want = regions.iter().find(|r| {
                    (r.key_lo..=r.key_hi).contains(&key)
                        && (r.vel_lo..=r.vel_hi).contains(&vel)
                        && playable(r.wave).is_some()
                });
                let got = imported.bank.region(p, key, vel);
                let at = format!("program {p} key {key} velocity {vel}");
                let (r, v) = match (want, got) {
                    (None, None) => continue,
                    (Some(r), Some(v)) => (r, v),
                    (r, v) => {
                        out.push(format!("{at}: region {} vs {}", r.is_some(), v.is_some()));
                        continue;
                    }
                };
                let close = |a: u8, b: Option<u8>| b.is_some_and(|b| a.abs_diff(b) <= 1);
                let cents = 1200.0 * (v.pitch().unwrap() / r.pitch).log2();
                let e = v.envelope.unwrap();
                let checks = [
                    ("original key", v.original_key() == Some(r.base_note)),
                    ("volume", close(r.volume, v.volume())),
                    ("pan", v.pan() == Some(r.pan)),
                    ("pitch", cents.abs() <= 0.51),
                    ("key group", v.key_group() == Some(r.key_group)),
                    ("note-off", v.ignores_note_off() == Some(r.ignore_note_off)),
                    ("attack", close(r.envelope.attack, Some(e.attack))),
                    ("decay", close(r.envelope.decay, Some(e.decay))),
                    ("sustain", close(r.envelope.sustain, Some(e.sustain))),
                    ("hold", close(r.envelope.hold, Some(e.hold))),
                    // A note that plays on after note-off has no release in the SoundFont.
                    (
                        "release",
                        r.ignore_note_off || close(r.envelope.release, Some(e.release)),
                    ),
                ];
                for (name, ok) in checks {
                    if !ok {
                        out.push(format!("{at}: {name} differs: {r:?} vs {v:?}"));
                    }
                }
                if checked.insert((r.wave, v.wave)) {
                    let want = playable(r.wave).unwrap();
                    let got = imported
                        .waves
                        .wave_data(v.wave as usize)
                        .and_then(DecodedWave::decode);
                    if got.as_ref() != Some(want) {
                        out.push(format!("{at}: wave {} differs", v.wave));
                    }
                }
            }
        }
    }
    out
}

#[test]
fn exported_soundfonts_import_back() {
    let dir = require_corpus!();
    let cases = [
        ("mset.bcsar", "BGM_CTR_MSET", true),
        ("mset.bcsar", "BGM_CTR_MSET", false),
        ("HomeMenu/menu.bcsar", "BGM_CTR_HOME", true),
        ("HomeMenu/menu.bcsar", "BGM_CTR_HOME", false),
    ];
    let mut failed = Vec::new();
    for (file, name, variants) in cases {
        let ar = SoundArchive::from_bytes(&std::fs::read(dir.join(file)).unwrap()).unwrap();
        let (index, sound) = ar.sound_by_name(name).unwrap();
        let info = ar.sequence(index).unwrap();
        let bank =
            ResolvedBank::resolve(&ar, &sequence_banks(info, BankSelection::Primary)).unwrap();
        let seq = Sequence::from_bytes(ar.file_data(sound.file_id).unwrap()).unwrap();
        let mut options = MidiOptions::default();
        options.max_seconds = 600.0;
        // Pinned results play only the tracks set in the high half of user parameter 0.
        options.note_mask = note_mask_from_track_mask((sound.user_param() >> 16) as u16);
        options.variants = variants;
        options.name = name.to_string();
        let midi = export(
            seq.data(),
            seq.data_endian(),
            &bank,
            info.start_offset(),
            &options,
        )
        .unwrap();
        let sf2 = write(&bank, &Sf2Meta::default(), variants.then_some(&midi.plan)).unwrap();
        let imported = import(&sf2.bytes, &ImportOptions::default()).unwrap();
        eprintln!("{name} variants {variants}: {:?}", imported.warnings);
        if !variants && !imported.warnings.is_empty() {
            failed.push(format!("{name}: warnings {:?}", imported.warnings));
        }
        let diffs = differences(&bank, &imported);
        if !diffs.is_empty() {
            failed.push(format!(
                "{name} variants {variants}: {} differences, first {:#?}",
                diffs.len(),
                &diffs[..diffs.len().min(8)]
            ));
        }
        let bytes = imported.bank.to_bytes().unwrap();
        assert!(sarkit_format::Bank::from_bytes(&bytes).is_ok());
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
