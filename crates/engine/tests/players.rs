//! Player limits, sound priority and the sound settings, on copies of the synthetic sequence; needs no corpus.

use sarkit_engine::{Engine, EngineConfig, Handle, PlayOptions, SoundState};
use sarkit_format::SoundArchive;
use sarkit_format::sar::info::option_bit;

/// The synthetic archive with one copy of its sequence per entry of `priorities`, all on a player that plays `limit` sounds.
fn archive(limit: u32, priorities: &[u8]) -> SoundArchive {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/synthetic/synthetic.bcsar"
    );
    let ar = SoundArchive::from_bytes(&std::fs::read(path).unwrap()).unwrap();
    let mut info = ar.info().clone();
    let base = info.sounds[0].clone();
    info.sounds = priorities
        .iter()
        .map(|&p| {
            let mut s = base.clone();
            s.options.set(option_bit::SOUND_PRIORITY, u32::from(p));
            s
        })
        .collect();
    info.players[0].fields[0] = limit;
    SoundArchive::from_parts(
        ar.header().clone(),
        ar.strg().cloned(),
        info,
        ar.files().clone(),
    )
    .unwrap()
}

fn engine(ar: SoundArchive) -> Engine {
    Engine::new(
        ar,
        EngineConfig {
            master: None,
            ..EngineConfig::default()
        },
    )
}

fn playing(e: &Engine, h: Handle) -> bool {
    e.state(h) == SoundState::Playing
}

fn peak(e: &mut Engine) -> f32 {
    let mut out = vec![0.0; 9600];
    e.render(&mut out);
    out.iter().fold(0.0, |m, x| m.max(x.abs()))
}

#[test]
fn a_player_that_plays_one_sound() {
    // Playing, started, and whether the started one replaces it.
    for (a, b, replaces) in [(64, 64, true), (64, 50, false), (50, 64, true)] {
        let mut e = engine(archive(1, &[a, b]));
        let ha = e.play(0).unwrap();
        let hb = e.play(1);
        assert_eq!(hb.is_ok(), replaces, "{a} then {b}");
        assert_eq!(playing(&e, ha), !replaces, "{a} then {b}");
        assert_eq!(e.active_sounds(), 1);
    }
    // A sound fading out has priority 0 and gives way to anything.
    let mut e = engine(archive(1, &[64, 10]));
    let ha = e.play(0).unwrap();
    e.fade_out(ha, 1000);
    let hb = e.play(1).unwrap();
    assert!(!playing(&e, ha) && playing(&e, hb));
}

#[test]
fn a_player_of_two_keeps_the_two_latest() {
    let mut e = engine(archive(2, &[64]));
    let h: Vec<Handle> = (0..4).map(|_| e.play(0).unwrap()).collect();
    assert_eq!(e.active_sounds(), 2);
    assert!(!playing(&e, h[0]) && !playing(&e, h[1]));
    assert!(playing(&e, h[2]) && playing(&e, h[3]));
}

#[test]
fn a_player_of_none_refuses_every_start() {
    let mut e = engine(archive(0, &[127]));
    assert!(e.play(0).is_err());
}

#[test]
fn priority_can_be_given_at_start_and_changed() {
    let mut e = engine(archive(1, &[64]));
    let low = PlayOptions {
        priority: Some(30),
        ..PlayOptions::default()
    };
    let a = e.play(0).unwrap();
    assert!(e.play_with(0, low).is_err());
    e.set_priority(a, 20);
    let b = e.play_with(0, low).unwrap();
    assert!(!playing(&e, a) && playing(&e, b));
}

#[test]
fn a_hold_start_competes_one_lower() {
    let mut e = engine(archive(1, &[64]));
    let hold = PlayOptions {
        hold: true,
        ..PlayOptions::default()
    };
    let a = e.play_with(0, hold).unwrap();
    // Another hold start can't push it out, but a normal start can.
    assert!(e.play_with(0, hold).is_err());
    assert!(playing(&e, a));
    let b = e.play(0).unwrap();
    assert!(!playing(&e, a) && playing(&e, b));
}

#[test]
fn the_sounds_of_a_kind_are_shared_by_every_player() {
    let mut ar = archive(1, &[64, 64, 50]);
    let mut info = ar.info().clone();
    // A second player for sounds 1 and 2, and room for one sequence sound in all.
    info.players.push(info.players[0].clone());
    let second = info.sounds[0].player_id.index() + 1;
    for s in &mut info.sounds[1..] {
        s.player_id = sarkit_format::ItemId::new(s.player_id.kind(), second);
    }
    let mut counts = vec![0u8; 14];
    counts[0] = 1;
    info.archive_player = counts;
    ar = SoundArchive::from_parts(
        ar.header().clone(),
        ar.strg().cloned(),
        info,
        ar.files().clone(),
    )
    .unwrap();
    let mut e = engine(ar);
    let a = e.play(0).unwrap();
    // A lower priority is refused even though its own player is free.
    assert!(e.play(2).is_err());
    assert!(playing(&e, a));
    let b = e.play(1).unwrap();
    assert!(!playing(&e, a) && playing(&e, b));
}

#[test]
fn lowering_the_limit_stops_the_lowest_sounds() {
    let mut e = engine(archive(3, &[50, 64]));
    let a = e.play(0).unwrap();
    let b = e.play(1).unwrap();
    let c = e.play(1).unwrap();
    e.set_player_limit(0, 1);
    assert!(!playing(&e, a) && !playing(&e, b) && playing(&e, c));
    assert_eq!(e.player_limit(0), 1);
}

#[test]
fn the_volume_byte_scales_the_sound() {
    let level = |volume: u8| {
        let mut ar = archive(1, &[64]);
        let mut info = ar.info().clone();
        info.sounds[0].volume = volume;
        ar = SoundArchive::from_parts(
            ar.header().clone(),
            ar.strg().cloned(),
            info,
            ar.files().clone(),
        )
        .unwrap();
        let mut e = engine(ar);
        e.play(0).unwrap();
        peak(&mut e)
    };
    let full = level(127);
    assert!(full > 0.01);
    assert_eq!(level(0), 0.0);
    assert!((level(254) / full - 2.0).abs() < 1e-3);
}
