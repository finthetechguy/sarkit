//! Whole renders after the master stage match the reference renders.

use sarkit_engine::{MasterMode, RenderOptions, render_sound};
use sarkit_format::SoundArchive;
use sarkit_testkit::require_corpus;

fn hash(samples: &[f32]) -> u64 {
    samples
        .iter()
        .flat_map(|s| s.to_bits().to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        })
}

#[test]
fn master_modes_match_reference() {
    let dir = require_corpus!();
    let ar = SoundArchive::from_bytes(&std::fs::read(dir.join("mset.bcsar")).unwrap()).unwrap();
    let (index, _) = ar.sound_by_name("BGM_CTR_MSET").unwrap();
    let cases = [
        (MasterMode::Limit, 1.1, 0x7884_49cb_b373_0489),
        (MasterMode::Limit, 8.0, 0x0aea_c45d_17b9_b517),
        (MasterMode::Hard, 1.1, 0x7884_49cb_b373_0489),
        (MasterMode::Hard, 8.0, 0x3788_109f_9c56_88ac),
        (MasterMode::Tanh, 1.1, 0xbfd5_457e_a7dd_54dd),
        (MasterMode::Tanh, 8.0, 0x2d0e_fa0b_6551_d7da),
    ];
    let mut failed = Vec::new();
    for (master, gain, want) in cases {
        let options = RenderOptions {
            seconds: 10.0,
            master,
            master_gain: gain,
            ..Default::default()
        };
        let r = render_sound(&ar, index, &options).unwrap();
        assert_eq!(r.frames(), 480_000);
        assert_eq!(r.stats.attempts, 149);
        let got = hash(&r.samples);
        if got != want {
            failed.push(format!("{master:?} {gain}: {got:#018x}"));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn test_note_matches_reference() {
    let dir = require_corpus!();
    let ar = SoundArchive::from_bytes(&std::fs::read(dir.join("mset.bcsar")).unwrap()).unwrap();
    let (index, _) = ar.sound_by_name("BGM_CTR_MSET").unwrap();
    let options = RenderOptions {
        seconds: 1.0,
        ..Default::default()
    };
    let bank = sarkit_engine::render::sound_bank(&ar, index, options.banks).unwrap();
    let out = sarkit_engine::render_test_note(&bank, 2, 60, &options).unwrap();
    // The note stays below the limiter threshold, so the output is the plain mix.
    assert_eq!(hash(&out), 0xaed4_8f86_eab4_8622);
    assert!(sarkit_engine::render_test_note(&bank, 0, 60, &options).is_none());
}

#[test]
fn live_blocks_match_offline_render() {
    let dir = require_corpus!();
    let ar = SoundArchive::from_bytes(&std::fs::read(dir.join("mset.bcsar")).unwrap()).unwrap();
    let (index, _) = ar.sound_by_name("BGM_CTR_MSET_NET").unwrap();
    let options = RenderOptions {
        seconds: 6.0,
        master: MasterMode::Hard,
        ..Default::default()
    };
    let offline = render_sound(&ar, index, &options).unwrap().samples;
    let mut live = sarkit_engine::live_sound(&ar, index, &options).unwrap();
    let mut got = Vec::new();
    // Uneven block sizes cross tick boundaries at many places.
    for size in [1, 2, 37, 512, 1000, 4096].iter().cycle() {
        if got.len() >= offline.len() {
            break;
        }
        let mut block = vec![0.0; size * 2];
        let n = live.fill(&mut block);
        got.extend_from_slice(&block[..n]);
        assert_eq!(n, block.len());
    }
    assert_eq!(hash(&got[..offline.len()]), hash(&offline));
}
