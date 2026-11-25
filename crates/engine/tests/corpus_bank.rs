//! Banks of corpus sequences resolve to the same programs, regions and waves as the reference listings.

use std::collections::HashSet;

use sarkit_engine::bank::{BankError, BankSelection, ResolvedBank, sequence_banks};
use sarkit_format::SoundArchive;
use sarkit_testkit::{archives, require_corpus};

/// FNV-1a, which stays the same across Rust versions.
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[test]
fn reference_sounds_resolve_the_same() {
    let dir = require_corpus!();
    let cases = [
        (
            "mset.bcsar",
            "BGM_CTR_MSET",
            BankSelection::Primary,
            &[0][..],
            0xb27b_8cb4_d7b8_f23c,
        ),
        (
            "MiiMaker/EditSound.bcsar",
            "MEDIT_BGM_FACE",
            BankSelection::Primary,
            &[0],
            0x0721_253b_aa0b_98cf,
        ),
        (
            "MiiMaker/EditSound.bcsar",
            "MEDIT_BGM_FACE",
            BankSelection::All,
            &[0, 1],
            0x60eb_a06d_fd4d_5e54,
        ),
        (
            "PhotosApp/PNOTE_Sound.bcsar",
            "SEQ_SYS_BGM1",
            BankSelection::Primary,
            &[3],
            0x6abf_0abd_c70c_83bb,
        ),
    ];
    let mut report = Vec::new();
    for (file, sound, selection, expected_banks, expected_hash) in cases {
        let ar = SoundArchive::from_bytes(&std::fs::read(dir.join(file)).unwrap()).unwrap();
        let (index, _) = ar.sound_by_name(sound).unwrap();
        let banks = sequence_banks(ar.sequence(index).unwrap(), selection);
        let ids: Vec<u32> = banks.iter().map(|b| b.index()).collect();
        assert_eq!(ids, expected_banks, "{sound}");
        let hash = fnv(&ResolvedBank::resolve(&ar, &banks).unwrap().to_string());
        report.push(format!("{sound} {selection:?}: {hash:#018x}"));
        if hash != expected_hash {
            report.push("  ^ differs".into());
        }
    }
    let text = report.join("\n");
    eprintln!("{text}");
    assert!(!text.contains("differs"), "{text}");
}

#[test]
fn corpus_sequence_banks_resolve() {
    let dir = require_corpus!();
    let (mut resolved, mut missing) = (0, 0);
    for path in archives(&dir) {
        let ar = SoundArchive::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
        let mut seen = HashSet::new();
        for i in 0..ar.info().sounds.len() as u32 {
            let Some(seq) = ar.sequence(i) else {
                continue;
            };
            let banks = sequence_banks(seq, BankSelection::All);
            if !seen.insert(banks.clone()) {
                continue;
            }
            match ResolvedBank::resolve(&ar, &banks) {
                Ok(bank) => {
                    resolved += 1;
                    for program in bank.programs.iter().flatten() {
                        for r in &program.regions {
                            if let Some(w) = r.wave {
                                assert!(bank.wave(w).is_some(), "{}", path.display());
                            }
                        }
                    }
                }
                // Banks stored outside the archive come in a later phase.
                Err(BankError::Format(..)) => missing += 1,
                Err(e) => panic!("{}: {e}", path.display()),
            }
        }
    }
    eprintln!("{resolved} bank lists resolved, {missing} with banks stored elsewhere");
    assert!(resolved > 0);
}

#[test]
fn velocity_lookup_changes_only_layered_programs() {
    let dir = require_corpus!();
    let mut layered = Vec::new();
    for path in archives(&dir) {
        let Ok(ar) = SoundArchive::from_bytes(&std::fs::read(&path).unwrap()) else {
            continue;
        };
        let mut seen = HashSet::new();
        for index in 0..ar.info().sounds.len() as u32 {
            let Some(seq) = ar.sequence(index) else {
                continue;
            };
            let ids = sequence_banks(seq, BankSelection::Primary);
            if ids.is_empty() || !seen.insert(ids.clone()) {
                continue;
            }
            let Ok(bank) = ResolvedBank::resolve(&ar, &ids) else {
                continue;
            };
            for (p, program) in bank.programs.iter().enumerate() {
                let Some(program) = program else { continue };
                let has_layers = program
                    .regions
                    .iter()
                    .any(|r| (r.vel_lo, r.vel_hi) != (0, 127));
                if has_layers {
                    layered.push(format!("{} bank {:?} program {p}", path.display(), ids));
                    continue;
                }
                for key in 0..128u8 {
                    let any = bank.find(p, key).map(|(r, _)| r as *const _);
                    for vel in [0, 1, 64, 127] {
                        let got = bank.find_layer(p, key, vel).map(|(r, _)| r as *const _);
                        assert_eq!(got, any, "{} program {p} key {key}", path.display());
                    }
                }
            }
        }
    }
    println!("{} layered programs", layered.len());
    for l in &layered {
        println!("  {l}");
    }
}
