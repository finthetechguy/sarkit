//! Runtime engine behaviour on the synthetic archive; needs no corpus.

use sarkit_engine::{
    Engine, EngineConfig, Handle, MemorySource, PlayOptions, SoundState, TrackMute,
};
use sarkit_format::SoundArchive;

fn archive() -> SoundArchive {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/synthetic/synthetic.bcsar"
    );
    SoundArchive::from_bytes(&std::fs::read(path).unwrap()).unwrap()
}

fn engine() -> Engine {
    let mut e = Engine::new(
        archive(),
        EngineConfig {
            master: None,
            ..EngineConfig::default()
        },
    );
    // The fixture's one player allows a single sound; most tests play several.
    e.set_player_limit(0, 16);
    e
}

fn render(engine: &mut Engine, frames: usize) -> Vec<f32> {
    let mut out = vec![0.0; frames * 2];
    // Odd block sizes cross tick and fade steps at many places.
    for block in out.chunks_mut(2 * 333) {
        engine.render(block);
    }
    out
}

fn peak(buf: &[f32]) -> f32 {
    buf.iter().fold(0.0, |m, x| m.max(x.abs()))
}

#[test]
fn two_sounds_play_at_once() {
    let mut one = engine();
    one.play(0).unwrap();
    let single = render(&mut one, 24000);
    assert!(peak(&single) > 0.01);

    let mut two = engine();
    let a = two.play(0).unwrap();
    let b = two.play(0).unwrap();
    assert_ne!(a, b);
    assert_eq!(two.active_sounds(), 2);
    let both = render(&mut two, 24000);
    for (x, y) in single.iter().zip(&both) {
        assert!((2.0 * x - y).abs() < 1e-5, "{x} {y}");
    }
    assert_eq!(two.peak_voices(), 2 * one.peak_voices());
}

#[test]
fn stop_ends_one_sound_only() {
    let mut e = engine();
    let a = e.play(0).unwrap();
    let b = e.play(0).unwrap();
    render(&mut e, 4800);
    e.stop(a, 0);
    assert_eq!(e.state(a), SoundState::Stopped);
    assert_eq!(e.state(b), SoundState::Playing);
    assert!(e.tempo(a).is_some());
    let rest = render(&mut e, 4800);
    assert!(peak(&rest) > 0.01);
}

#[test]
fn sound_ends_by_itself() {
    let mut e = engine();
    let h = e.play(0).unwrap();
    render(&mut e, 48000 * 30);
    assert!(!e.is_active(h));
    assert!(e.stats(h).unwrap().attempts > 0);
    assert_eq!(e.active_voices(), 0);
}

#[test]
fn pause_holds_and_resume_continues() {
    let mut plain = engine();
    plain.play(0).unwrap();
    let expected = render(&mut plain, 9600);

    let mut e = engine();
    let h = e.play(0).unwrap();
    let mut got = render(&mut e, 4800);
    e.pause(h);
    assert_eq!(e.state(h), SoundState::Paused);
    assert_eq!(peak(&render(&mut e, 2000)), 0.0);
    e.resume(h);
    got.extend(render(&mut e, 4800));
    assert_eq!(got, expected);
}

#[test]
fn volume_pan_and_pitch_change_output() {
    let mut plain = engine();
    plain.play(0).unwrap();
    let base = render(&mut plain, 12000);

    let mut e = engine();
    let h = e.play(0).unwrap();
    e.set_volume(h, 0.5);
    let half = render(&mut e, 12000);
    for (x, y) in base.iter().zip(&half) {
        assert!((x * 0.5 - y).abs() < 1e-6);
    }

    let mut e = engine();
    let h = e.play(0).unwrap();
    e.set_pan(h, -1.0);
    let left = render(&mut e, 12000);
    let right_peak = peak(&left.iter().skip(1).step_by(2).copied().collect::<Vec<_>>());
    assert!(right_peak < 1e-3, "{right_peak}");

    let mut e = engine();
    let h = e.play(0).unwrap();
    e.set_pitch(h, 2.0);
    assert_ne!(render(&mut e, 12000), base);
}

#[test]
fn fades_ramp_and_fade_out_stops() {
    let mut e = engine();
    let h = e
        .play_with(
            0,
            PlayOptions {
                fade_in_ms: 200,
                ..PlayOptions::default()
            },
        )
        .unwrap();
    let start = render(&mut e, 480);
    let mut plain = engine();
    plain.play(0).unwrap();
    let full = render(&mut plain, 480);
    assert!(peak(&start) < peak(&full));

    e.fade_out(h, 100);
    assert_eq!(e.state(h), SoundState::Playing);
    render(&mut e, 4800 + 480);
    assert_eq!(e.state(h), SoundState::Stopped);
}

#[test]
fn reused_slot_does_not_answer_old_handle() {
    let mut e = Engine::new(
        archive(),
        EngineConfig {
            sounds: 1,
            ..EngineConfig::default()
        },
    );
    e.set_player_limit(0, 2);
    let a = e.play(0).unwrap();
    assert!(e.play(0).is_err());
    e.stop(a, 0);
    let b = e.play(0).unwrap();
    assert_ne!(a, b);
    assert_eq!(e.state(a), SoundState::Stopped);
    assert_eq!(e.state(b), SoundState::Playing);
    assert_eq!(Handle::from_raw(b.to_raw()), b);
}

#[test]
fn tempo_ratio_two_halves_the_length() {
    let mut e = engine();
    let normal = e.play(0).unwrap();
    let fast = e.play(0).unwrap();
    e.set_tempo_ratio(fast, 2.0);
    // 120 BPM at 48 ticks per beat is 96 ticks a second. The last sound frame to start within 0.5 s plays every tick
    // due before it ends, so 0.5 s covers 49 ticks, and 97 at twice the speed.
    render(&mut e, 24000);
    assert_eq!(e.ticks(normal), Some(49));
    assert_eq!(e.ticks(fast), Some(97));
    // The 240-tick sequence is over for the fast copy after 1.25 s.
    render(&mut e, 72000);
    assert!(e.ticks(fast).is_none_or(|t| t >= 240));
    assert_eq!(e.ticks(normal), Some(193));
}

#[test]
fn muted_tracks_and_zero_track_volume_are_silent() {
    for mute in [TrackMute::NoStop, TrackMute::Release, TrackMute::Stop] {
        let mut e = engine();
        let h = e.play(0).unwrap();
        e.set_track_mute(h, u32::MAX, mute);
        assert_eq!(peak(&render(&mut e, 24000)), 0.0, "{mute:?}");
    }
    let mut e = engine();
    let h = e.play(0).unwrap();
    e.set_track_mute(h, u32::MAX, TrackMute::NoStop);
    e.set_track_mute(h, u32::MAX, TrackMute::Off);
    assert!(peak(&render(&mut e, 24000)) > 0.01);

    let mut e = engine();
    let h = e.play(0).unwrap();
    e.set_track_volume(h, u32::MAX, 0.0);
    assert_eq!(peak(&render(&mut e, 24000)), 0.0);
}

#[test]
fn variables_read_back() {
    let mut e = engine();
    let h = e.play(0).unwrap();
    assert_eq!(e.variable(h, 3), Some(-1));
    assert!(e.set_variable(h, 3, 42));
    assert_eq!(e.variable(h, 3), Some(42));
    assert!(!e.set_variable(h, 16, 1));
    assert!(e.set_track_variable(h, 2, 15, -7));
    assert_eq!(e.track_variable(h, 2, 15), Some(-7));
    assert!(e.set_global_variable(5, 9));
    render(&mut e, 480);
    assert_eq!(e.global_variable(5), Some(9));
    assert_eq!(e.global_variable(16), None);
}

/// `ar` with each file in `moved` stored outside the archive at its path, and those files in memory.
fn move_out(ar: SoundArchive, moved: &[(u32, &str)]) -> (SoundArchive, MemorySource) {
    use sarkit_format::sar::info::FileLocation;
    let mut info = ar.info().clone();
    let mut files = ar.files().clone();
    let mut source = MemorySource::new();
    for &(id, path) in moved {
        source.insert(path, ar.file_data(id).unwrap().to_vec());
        let mut raw = path.as_bytes().to_vec();
        raw.push(0);
        info.files[id as usize].location = FileLocation::External(raw);
        files.slots[id as usize] = None;
    }
    let ar =
        SoundArchive::from_parts(ar.header().clone(), ar.strg().cloned(), info, files).unwrap();
    (ar, source)
}

/// The synthetic archive with the sequence file moved out to `seq/short.bcseq`.
fn external_archive() -> (SoundArchive, MemorySource) {
    let ar = archive();
    let file_id = ar.sound(0).unwrap().file_id;
    move_out(ar, &[(file_id, "seq/short.bcseq")])
}

#[test]
fn external_file_plays_from_the_file_source() {
    let mut plain = engine();
    plain.play(0).unwrap();
    let expected = render(&mut plain, 24000);

    let (ar, files) = external_archive();
    let config = EngineConfig {
        master: None,
        ..EngineConfig::default()
    };
    let mut e = Engine::new(ar.clone(), config);
    let err = e.play(0).unwrap_err().to_string();
    assert_eq!(err, "missing external file: seq/short.bcseq");

    let mut e = Engine::new(ar, config);
    e.set_file_source(Box::new(files));
    e.play(0).unwrap();
    assert_eq!(render(&mut e, 24000), expected);
}

#[test]
fn external_bank_and_wave_archive_load_from_the_file_source() {
    use sarkit_engine::bank::{BankSelection, sequence_banks};
    use sarkit_format::ItemId;
    use sarkit_format::common::item_type;

    let mut plain = engine();
    plain.play(0).unwrap();
    let expected = render(&mut plain, 24000);

    let ar = archive();
    let bank = sequence_banks(ar.sequence(0).unwrap(), BankSelection::Primary)[0];
    let bank_file = ar.bank(bank).unwrap().file_id;
    let warc_file = ar
        .wave_archive_file(ItemId::new(item_type::WAVE_ARCHIVE, 0))
        .unwrap();
    let (ar, files) = move_out(
        ar,
        &[
            (bank_file, "bank/sine.bcbnk"),
            (warc_file, "wave/sine.bcwar"),
        ],
    );
    let config = EngineConfig {
        master: None,
        ..EngineConfig::default()
    };
    let mut e = Engine::new(ar.clone(), config);
    let err = e.play(0).unwrap_err().to_string();
    assert!(
        err.ends_with("missing external file: bank/sine.bcbnk"),
        "{err}"
    );

    let mut e = Engine::new(ar, config);
    e.set_file_source(Box::new(files));
    e.play(0).unwrap();
    assert_eq!(render(&mut e, 24000), expected);
}

#[test]
fn default_settings_are_high_quality() {
    use sarkit_engine::{Interpolation, MasterMode, Quality, RenderOptions};
    assert_eq!(
        EngineConfig::default(),
        EngineConfig::with_quality(Quality::High)
    );
    assert_eq!(
        RenderOptions::default(),
        RenderOptions::with_quality(Quality::High)
    );
    let hw = RenderOptions::with_quality(Quality::Hardware);
    assert_eq!(hw.interpolation, Interpolation::Hardware);
    assert_eq!(hw.master, MasterMode::Hard);
    assert_eq!(hw.voices, sarkit_engine::quality::HARDWARE_VOICES);
    let config = EngineConfig::with_quality(Quality::Hardware);
    assert_eq!(config.master, Some(MasterMode::Hard));
    assert_eq!(config.voices, hw.voices);
}
