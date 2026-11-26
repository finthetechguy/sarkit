//! Corpus sequences play the same notes as the reference renders.
//!
//! The mix hashes were re-pinned where the reference's platform `powf` is off by one bit.

use std::path::Path;

use sarkit_engine::bank::{BankSelection, ResolvedBank, sequence_banks};
use sarkit_engine::seq::note_mask_from_track_mask;
use sarkit_engine::{Interpolation, Mixer, Sequencer};
use sarkit_format::SoundArchive;
use sarkit_format::seq::Sequence;
use sarkit_testkit::require_corpus;

/// Result of playing a sound.
struct Played {
    tracks: [u64; 16],
    attempts: u64,
    misses: u64,
    frames: usize,
    hash: u64,
}

/// Plays up to `secs` seconds of `sound` through the mixer, before any master stage.
fn play(
    dir: &Path,
    file: &str,
    sound: &str,
    secs: f64,
    selection: BankSelection,
    mode: Interpolation,
    seed: Option<u32>,
) -> Played {
    let ar = SoundArchive::from_bytes(&std::fs::read(dir.join(file)).unwrap()).unwrap();
    let (index, info) = ar.sound_by_name(sound).unwrap();
    let seq_info = ar.sequence(index).unwrap();
    let banks = sequence_banks(seq_info, selection);
    let bank = ResolvedBank::resolve(&ar, &banks).unwrap();
    let seq = Sequence::from_bytes(ar.file_data(info.file_id).unwrap()).unwrap();
    let rate = 48000u32;
    let mut mixer = Mixer::new(rate, 64);
    mixer.set_interpolation(mode);
    let mut player = Sequencer::new(seq.data(), seq.data_endian(), &bank);
    player.set_note_mask(note_mask_from_track_mask(info.track_mask()));
    if let Some(seed) = seed {
        player.set_seed(seed);
    }
    player.start(seq_info.start_offset());
    let max = (secs * f64::from(rate)) as i64;
    let (mut total, mut accum, mut idle) = (0i64, 0.0f64, 0);
    let mut out = Vec::new();
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    while total < max {
        let any = player.tick(&mut mixer);
        let bpm = f64::from(player.tempo()).max(1.0);
        accum += f64::from(rate) * 60.0 / (bpm * f64::from(player.timebase()));
        let n = accum as usize;
        accum -= n as f64;
        if n > 0 {
            out.clear();
            out.resize(n * 2, 0.0);
            mixer.render(&bank, &mut out);
            for b in out.iter().flat_map(|s| s.to_bits().to_le_bytes()) {
                hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            }
            total += n as i64;
        }
        if !any && mixer.active_voices() == 0 {
            idle += 1;
            if idle > 4 {
                break;
            }
        } else {
            idle = 0;
        }
    }
    let stats = player.stats();
    Played {
        tracks: stats.track_notes,
        attempts: stats.attempts,
        misses: stats.misses,
        frames: total as usize,
        hash,
    }
}

#[test]
fn mset_note_counts() {
    let dir = require_corpus!();
    let p = play(
        &dir,
        "mset.bcsar",
        "BGM_CTR_MSET",
        30.0,
        BankSelection::Primary,
        Interpolation::Sinc,
        None,
    );
    assert_eq!(p.tracks[..7], [100, 137, 136, 33, 42, 42, 42]);
    assert!(p.tracks[7..].iter().all(|&n| n == 0));
    assert_eq!((p.attempts, p.misses), (532, 0));
    assert_eq!((p.frames, p.hash), (1_440_000, 0xf191_73bc_38f6_39ca));
}

#[test]
fn mixes_match_reference() {
    let dir = require_corpus!();
    let cases = [
        (
            "mset.bcsar",
            "BGM_CTR_MSET_NET",
            BankSelection::Primary,
            Interpolation::Sinc,
            388,
            0,
            0xe775_b230_1588_fa93,
        ),
        (
            "PhotosApp/PNOTE_Sound.bcsar",
            "SEQ_SYS_BGM1",
            BankSelection::Primary,
            Interpolation::Sinc,
            391,
            0,
            0x62e2_809a_0327_0b5e,
        ),
        (
            "MiiMaker/EditSound.bcsar",
            "MEDIT_BGM_FACE",
            BankSelection::All,
            Interpolation::Linear,
            448,
            47,
            0xeaa9_9b2e_b56e_4eba,
        ),
    ];
    let mut failed = Vec::new();
    for (file, sound, selection, mode, attempts, misses, hash) in cases {
        let p = play(&dir, file, sound, 20.0, selection, mode, None);
        if (p.attempts, p.misses, p.hash) != (attempts, misses, hash) {
            failed.push(format!(
                "{sound}: {} {} {:#018x}",
                p.attempts, p.misses, p.hash
            ));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn variables_and_random_arguments_match_reference() {
    let dir = require_corpus!();
    let cases = [
        // A false compare on an unset global keeps the sound silent.
        (
            "TomodachiLife/clone_sound.bcsar",
            "SE_MII_HOUSE_SLEEP_BREATH_03",
            10.0,
            None,
            0,
            0,
            0x8e8e_7e9a_bd9a_0325,
        ),
        // A global counter starting at -1 picks the first variant.
        (
            "HomeMenu/menu.bcsar",
            "SE_CTR_HOME_EX_ICON_SCROLL",
            10.0,
            None,
            4,
            0,
            0x3fec_b42c_d618_8370,
        ),
        // Random phrase choice through a random operand.
        (
            "MoreApps/Miiverse/CAVE_olive.bcsar",
            "BGM_CAVE_MAIN",
            20.0,
            None,
            86,
            0,
            0x629e_5ad9_f683_8f5d,
        ),
        (
            "MoreApps/Miiverse/CAVE_olive.bcsar",
            "BGM_CAVE_MAIN_LOOP",
            20.0,
            None,
            3,
            0,
            0x8969_93f2_933e_8eb8,
        ),
        (
            "MoreApps/Miiverse/CAVE_olive.bcsar",
            "BGM_CAVE_MAIN_OFFLINE",
            20.0,
            None,
            25,
            0,
            0xe982_18f0_5712_e269,
        ),
        // Random waits from a variable argument.
        (
            "mset.bcsar",
            "BGM_CTR_MSET_TWL",
            20.0,
            None,
            694,
            0,
            0x8ba6_2119_a476_ea1f,
        ),
        (
            "mset.bcsar",
            "BGM_CTR_MSET_TWL",
            20.0,
            Some(42),
            780,
            0,
            0x13d1_dbd9_40c5_7a37,
        ),
    ];
    let mut failed = Vec::new();
    for (file, sound, secs, seed, attempts, misses, hash) in cases {
        let p = play(
            &dir,
            file,
            sound,
            secs,
            BankSelection::Primary,
            Interpolation::Sinc,
            seed,
        );
        if (p.attempts, p.misses, p.hash) != (attempts, misses, hash) {
            failed.push(format!(
                "{sound} {seed:?}: {} {} {:#018x}",
                p.attempts, p.misses, p.hash
            ));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
