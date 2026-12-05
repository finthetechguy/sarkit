//! Whole renders after the master stage match pinned hashes.
//!
//! The hashes came from the reference renders. They were re-pinned where the reference's platform `powf` is off by one bit, again for the console's square-root pan curve, and again for the
//! console's 0.1 dB volume table, which the envelope and volume LFO read where the reference takes `pow` exactly.

use sarkit_engine::seq::note_mask_from_track_mask;
use sarkit_engine::{Engine, EngineConfig, MasterMode, RenderOptions, render_sound};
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
    let (index, info) = ar.sound_by_name("BGM_CTR_MSET").unwrap();
    let cases = [
        (MasterMode::Limit, 1.1, 0x1bd5_991c_6eb3_6623),
        (MasterMode::Limit, 8.0, 0xadcd_739f_f0d2_710a),
        (MasterMode::Hard, 1.1, 0x1bd5_991c_6eb3_6623),
        (MasterMode::Hard, 8.0, 0xb0e7_65bd_af2a_65b3),
        (MasterMode::Tanh, 1.1, 0x3e7d_2328_0321_c144),
        (MasterMode::Tanh, 8.0, 0xa678_43d2_ae3f_d833),
    ];
    let mut failed = Vec::new();
    for (master, gain, want) in cases {
        let mut options = RenderOptions::default();
        options.seconds = 10.0;
        options.master = master;
        options.master_gain = gain;
        // Pinned results play only the tracks set in the high half of user parameter 0.
        options.note_mask = Some(note_mask_from_track_mask((info.user_param() >> 16) as u16));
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
    let mut options = RenderOptions::default();
    options.seconds = 1.0;
    let bank = sarkit_engine::render::sound_bank(&ar, index, options.banks).unwrap();
    let out = sarkit_engine::render_test_note(&bank, 2, 60, &options).unwrap();
    // The note stays below the limiter threshold, so the output is the plain mix.
    assert_eq!(hash(&out), 0xb49e_a5ae_9388_7971);
    assert!(sarkit_engine::render_test_note(&bank, 0, 60, &options).is_none());
}

#[test]
fn live_blocks_match_offline_render() {
    let dir = require_corpus!();
    let ar = SoundArchive::from_bytes(&std::fs::read(dir.join("mset.bcsar")).unwrap()).unwrap();
    let (index, _) = ar.sound_by_name("BGM_CTR_MSET_NET").unwrap();
    let mut options = RenderOptions::default();
    options.seconds = 6.0;
    options.master = MasterMode::Hard;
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

#[test]
fn global_variable_changes_branch() {
    let dir = require_corpus!();
    let path = dir.join("TomodachiLife/clone_sound.bcsar");
    let ar = SoundArchive::from_bytes(&std::fs::read(path).unwrap()).unwrap();
    let (index, _) = ar.sound_by_name("SE_MII_HOUSE_SLEEP_BREATH_03").unwrap();
    let render = |global: Option<i16>| {
        let mut engine = Engine::new(&ar, EngineConfig::default());
        if let Some(v) = global {
            engine.set_global_variable(6, v);
        }
        engine.play(index).unwrap();
        let mut out = vec![0.0; 48000 * 3 * 2];
        engine.render(&mut out);
        let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        (peak, engine.global_variable(6))
    };
    // The sequence waits until global 6 is 0, sets it to 1 while it plays, then puts it back to 0.
    assert_eq!(render(None), (0.0, Some(-1)));
    let (peak, after) = render(Some(0));
    assert!(peak > 0.01, "{peak}");
    assert_eq!(after, Some(0));
}

#[test]
fn external_stream_sound_plays() {
    let dir = require_corpus!();
    let ar = SoundArchive::from_bytes(&std::fs::read(dir.join("TetrisAxis/simple.bcsar")).unwrap())
        .unwrap();
    let (index, _) = ar.sound_by_name("STRM_MARIOKART").unwrap();
    let mut engine = Engine::new(&ar, EngineConfig::default());
    let err = engine.play(index).unwrap_err().to_string();
    assert_eq!(err, "missing external file: stream/STRM_MARIOKART.bcstm");

    // The real stream is not in the corpus, so the synthetic one stands in at its path.
    let sine = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/synthetic/sine.bcstm"
    );
    let mut files = sarkit_engine::MemorySource::new();
    files.insert("stream/STRM_MARIOKART.bcstm", std::fs::read(sine).unwrap());
    engine.set_file_source(Box::new(files));
    let h = engine.play(index).unwrap();
    let mut out = vec![0.0; 48000 * 2];
    engine.render(&mut out);
    let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(peak > 0.1, "{peak}");
    assert!(engine.is_active(h));
}

#[test]
fn bgms_follow_their_players_limit() {
    let dir = require_corpus!();
    let ar = SoundArchive::from_bytes(&std::fs::read(dir.join("mset.bcsar")).unwrap()).unwrap();
    let names = ["BGM_CTR_MSET", "BGM_CTR_MSET_NET", "BGM_CTR_MSET_FIRST"];
    let sounds: Vec<u32> = names
        .iter()
        .map(|n| ar.sound_by_name(n).unwrap().0)
        .collect();
    let info = ar.sound(sounds[0]).unwrap();
    let player = info.player_id.index() as usize;
    // The BGM player allows two, so a third BGM stops the oldest.
    assert_eq!(ar.info().players[player].fields[0], 2);
    let mut e = Engine::new(&ar, EngineConfig::default());
    let h: Vec<_> = sounds.iter().map(|&s| e.play(s).unwrap()).collect();
    assert!(!e.is_active(h[0]) && e.is_active(h[1]) && e.is_active(h[2]));
    // With room for one, the next BGM replaces the playing one...
    let mut e = Engine::new(&ar, EngineConfig::default());
    e.set_player_limit(player, 1);
    let one = e.play(sounds[0]).unwrap();
    let two = e.play(sounds[1]).unwrap();
    assert!(!e.is_active(one) && e.is_active(two));
    assert_eq!(e.active_sounds(), 1);
    // ...unless it has a lower priority, when it is refused and the first plays on.
    let mut low = sarkit_engine::PlayOptions::default();
    low.priority = Some(info.player_priority() - 1);
    assert!(e.play_with(sounds[2], low).is_err());
    assert!(e.is_active(two));
}
