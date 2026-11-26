//! Voice pool behaviour on synthetic waves; needs no corpus.

use sarkit_engine::bank::{DecodedWave, Program, Region, ResolvedBank};
use sarkit_engine::{Controls, Mixer, Note};

fn bank(looped: bool) -> ResolvedBank {
    let samples: Vec<i16> = (0..480)
        .map(|i| if i % 2 == 0 { 8192 } else { -8192 })
        .collect();
    let wave = DecodedWave {
        sample_rate: 48000,
        looped,
        loop_start: 0,
        loop_end: samples.len() as u32,
        samples,
    };
    let mut region = Region::silent(0, 127);
    region.wave = Some(0);
    region.base_note = 60;
    ResolvedBank {
        waves: vec![Some(wave)],
        wave_names: vec![None],
        bank_bases: vec![0],
        other_banks: Vec::new(),
        programs: vec![Some(Program {
            regions: vec![region],
        })],
    }
}

fn note(track: usize, key: i32, gate: i64) -> Note {
    Note {
        track,
        key,
        velocity: 127,
        transpose: 0,
        gate,
        ..Default::default()
    }
}

fn play(mixer: &mut Mixer, bank: &ResolvedBank, n: &Note) {
    let region = bank.find(0, n.key as u8).unwrap().0;
    mixer.note_on(bank, region, n);
}

fn render(mixer: &mut Mixer, bank: &ResolvedBank, frames: usize) -> Vec<f32> {
    let mut out = vec![0.0; frames * 2];
    mixer.render(bank, &mut out);
    out
}

/// Where sound frame `k` starts at 48 kHz: frames are 160 samples at the DSP's 32728.5 Hz.
fn frame_start(k: usize) -> usize {
    k * 48000 * 320 / 65457
}

#[test]
fn one_shot_voice_ends_with_its_sample() {
    let bank = bank(false);
    let mut mixer = Mixer::new(48000, 4);
    play(&mut mixer, &bank, &note(0, 60, 0));
    render(&mut mixer, &bank, 479);
    assert!(mixer.track_has_voice(0));
    render(&mut mixer, &bank, 2);
    assert_eq!(mixer.active_voices(), 0);
}

#[test]
fn held_looped_voice_runs_until_released() {
    let bank = bank(true);
    let mut mixer = Mixer::new(48000, 4);
    play(&mut mixer, &bank, &note(0, 60, 0));
    render(&mut mixer, &bank, 48000);
    assert_eq!(mixer.active_voices(), 1);
    mixer.note_off(0, 61);
    render(&mut mixer, &bank, 480);
    assert_eq!(mixer.active_voices(), 1);
    mixer.note_off(0, 60);
    // Release 127 frees the voice on the next 5 ms frame.
    render(&mut mixer, &bank, 480);
    assert_eq!(mixer.active_voices(), 0);
}

#[test]
fn gate_releases_after_its_ticks() {
    let bank = bank(true);
    let mut mixer = Mixer::new(48000, 4);
    play(&mut mixer, &bank, &note(1, 60, 3));
    for _ in 0..2 {
        mixer.tick_gates();
    }
    render(&mut mixer, &bank, 480);
    assert!(mixer.track_has_voice(1));
    mixer.tick_gates();
    render(&mut mixer, &bank, 480);
    assert!(!mixer.track_has_voice(1));
}

#[test]
fn stealing_prefers_released_voices() {
    let bank = bank(true);
    let mut mixer = Mixer::new(48000, 2);
    play(&mut mixer, &bank, &note(0, 60, 0));
    play(&mut mixer, &bank, &note(1, 60, 0));
    mixer.release_track(0);
    play(&mut mixer, &bank, &note(2, 60, 0));
    assert_eq!(mixer.active_voices(), 2);
    assert!(!mixer.track_has_voice(0));
    assert!(mixer.track_has_voice(1) && mixer.track_has_voice(2));
}

#[test]
fn pan_and_gain_controls() {
    let bank = bank(true);
    let mut mixer = Mixer::new(48000, 4);
    mixer.set_master_gain(1.0);
    play(&mut mixer, &bank, &note(0, 60, 0));
    mixer.update_track(
        0,
        Controls {
            gain: 0.5,
            pan: 0,
            ..Default::default()
        },
    );
    let out = render(&mut mixer, &bank, 4800);
    assert!(out.chunks(2).all(|f| f[1] == 0.0));
    let peak = out.chunks(2).map(|f| f[0].abs()).fold(0.0, f32::max);
    // The gain ramps in float steps, which can overshoot by a rounding error.
    assert!(peak > 0.1 && peak <= 0.125 + 1e-6, "{peak}");
}

/// A held note a fifth above the root of a noisy looped wave, read with `mode` from a region whose interpolation byte is `interpolation`.
fn interpolated(mode: sarkit_engine::Interpolation, interpolation: u8) -> Vec<f32> {
    let mut bank = bank(true);
    let wave = bank.waves[0].as_mut().unwrap();
    wave.samples = (0..480i32)
        .map(|i| ((i * 7919) % 16001 - 8000) as i16)
        .collect();
    bank.programs[0].as_mut().unwrap().regions[0].interpolation = interpolation;
    let mut mixer = Mixer::new(48000, 4);
    mixer.set_interpolation(mode);
    play(&mut mixer, &bank, &note(0, 67, 0));
    render(&mut mixer, &bank, 2000)
}

#[test]
fn hardware_mode_follows_the_region_interpolation() {
    use sarkit_engine::Interpolation::{Hardware, Linear};
    // A region marked linear (1) reads linearly; one marked polyphase (0) uses the DSP filter.
    assert_eq!(interpolated(Hardware, 1), interpolated(Linear, 1));
    assert_ne!(interpolated(Hardware, 0), interpolated(Linear, 0));
    // The other modes ignore the region's choice.
    assert_eq!(interpolated(Linear, 0), interpolated(Linear, 1));
}

#[test]
fn lfo_waits_for_its_delay() {
    use sarkit_engine::{Lfo, LfoTarget};
    let bank = bank(true);
    let held = |lfo: Lfo| {
        let mut mixer = Mixer::new(48000, 4);
        play(&mut mixer, &bank, &note(0, 60, 0));
        let controls = Controls {
            lfo,
            ..Default::default()
        };
        mixer.update_track(0, controls);
        render(&mut mixer, &bank, 9600)
    };
    let tremolo = Lfo {
        depth: 1.0,
        speed: 10.0,
        target: LfoTarget::Volume,
        range: 1,
        delay_ms: 0,
    };
    let plain = held(Lfo::default());
    let delayed = held(Lfo {
        delay_ms: 100,
        ..tremolo
    });
    // Still for the first 100 ms, which is 20 frames of a nominal 5 ms, then the tremolo moves the level.
    let split = frame_start(20) * 2;
    assert_eq!(delayed[..split], plain[..split]);
    assert_ne!(delayed[split..], plain[split..]);
    assert_ne!(held(tremolo)[..split], plain[..split]);
}

#[test]
fn damper_holds_notes_past_their_length() {
    let bank = bank(true);
    let mut mixer = Mixer::new(48000, 4);
    let held = Note {
        damper: true,
        ..note(0, 60, 2)
    };
    play(&mut mixer, &bank, &held);
    for _ in 0..5 {
        mixer.tick_gates();
    }
    render(&mut mixer, &bank, 480);
    assert!(mixer.track_has_voice(0));
    // Lifting the damper releases the note on the next tick.
    mixer.set_track_damper(0, false);
    mixer.tick_gates();
    render(&mut mixer, &bank, 480);
    assert!(!mixer.track_has_voice(0));
}

#[test]
fn monophonic_notes_take_over_the_sounding_voice() {
    let bank = bank(true);
    let mut mixer = Mixer::new(48000, 4);
    let mono = |key, gate| Note {
        monophonic: true,
        ..note(0, key, gate)
    };
    play(&mut mixer, &bank, &mono(60, 0));
    render(&mut mixer, &bank, 480);
    play(&mut mixer, &bank, &mono(64, 2));
    assert_eq!(mixer.active_voices(), 1);
    // The taken-over voice follows the new note's length.
    mixer.tick_gates();
    mixer.tick_gates();
    // A releasing voice stops, and the next note starts afresh.
    play(&mut mixer, &bank, &mono(67, 0));
    assert_eq!(mixer.active_voices(), 1);
    render(&mut mixer, &bank, 4800);
    assert!(mixer.track_has_voice(0));
}

#[test]
fn init_pan_offsets_the_region_pan() {
    let bank = bank(true);
    let mut mixer = Mixer::new(48000, 4);
    play(
        &mut mixer,
        &bank,
        &Note {
            init_pan: -64,
            ..note(0, 60, 0)
        },
    );
    let out = render(&mut mixer, &bank, 4800);
    assert!(out.chunks(2).all(|f| f[1] == 0.0));
    assert!(out.chunks(2).any(|f| f[0] != 0.0));
}

fn prio(track: usize, priority: u8) -> Note {
    Note {
        priority,
        ..note(track, 60, 0)
    }
}

#[test]
fn a_note_that_outranks_no_voice_does_not_play() {
    let bank = bank(true);
    let mut mixer = Mixer::new(48000, 2);
    play(&mut mixer, &bank, &prio(0, 100));
    play(&mut mixer, &bank, &prio(1, 100));
    play(&mut mixer, &bank, &prio(2, 99));
    assert!(mixer.track_has_voice(0) && mixer.track_has_voice(1));
    assert!(!mixer.track_has_voice(2));
    // Equal priority is enough, and the oldest gives way.
    play(&mut mixer, &bank, &prio(3, 100));
    assert!(!mixer.track_has_voice(0));
    assert!(mixer.track_has_voice(1) && mixer.track_has_voice(3));
}

#[test]
fn released_voices_drop_to_priority_one_unless_fixed() {
    let bank = bank(true);
    let mut mixer = Mixer::new(48000, 2);
    play(&mut mixer, &bank, &prio(0, 200));
    play(&mut mixer, &bank, &prio(1, 100));
    mixer.release_track(0);
    play(&mut mixer, &bank, &prio(2, 2));
    assert!(!mixer.track_has_voice(0));
    assert!(mixer.track_has_voice(1) && mixer.track_has_voice(2));

    let mut mixer = Mixer::new(48000, 2);
    let fixed = Note {
        release_priority_fix: true,
        ..prio(0, 200)
    };
    play(&mut mixer, &bank, &fixed);
    play(&mut mixer, &bank, &prio(1, 100));
    mixer.release_track(0);
    play(&mut mixer, &bank, &prio(2, 150));
    // The released voice keeps 200, so the held 100 gives way.
    assert!(mixer.track_has_voice(0) && mixer.track_has_voice(2));
    assert!(!mixer.track_has_voice(1));
}

#[test]
fn legacy_allocation_always_plays_the_note() {
    let bank = bank(true);
    let mut mixer = Mixer::new(48000, 2);
    mixer.set_allocation(sarkit_engine::Allocation::Legacy);
    play(&mut mixer, &bank, &prio(0, 200));
    play(&mut mixer, &bank, &prio(1, 200));
    play(&mut mixer, &bank, &prio(2, 0));
    assert!(mixer.track_has_voice(2));
}

#[test]
fn key_group_cuts_off_the_tracks_other_notes_in_it() {
    let mut bank = bank(true);
    let region = &mut bank.programs[0].as_mut().unwrap().regions[0];
    region.key_group = 1;
    region.envelope.release = 0;
    let mut mixer = Mixer::new(48000, 4);
    play(&mut mixer, &bank, &note(0, 60, 0));
    play(&mut mixer, &bank, &note(1, 60, 0));
    play(&mut mixer, &bank, &note(0, 62, 0));
    // Release 126 is fast enough to end within 100 ms; the other track's note is left alone.
    render(&mut mixer, &bank, 4800);
    assert_eq!(mixer.active_voices(), 2);
    mixer.note_off(0, 62);
    assert!(mixer.track_has_voice(1));
}

#[test]
fn pan_curves_match_the_players_chapter() {
    use sarkit_engine::voice::pan_ratio;
    let close = |a: f32, b: f32| (a - b).abs() < 1e-6;
    let half = core::f32::consts::FRAC_1_SQRT_2;
    // Centre, then fully left, for each family and variant.
    let cases: [(u8, f32, f32, f32); 9] = [
        (0, half, 1.0, 0.0),
        (1, 1.0, 1.0 / half, 0.0),
        (2, 1.0, 1.0, 0.0),
        (3, half, 1.0, 0.0),
        (4, 1.0, 1.0 / half, 0.0),
        (5, 1.0, 1.0, 0.0),
        (6, 0.5, 1.0, 0.0),
        (7, 1.0, 2.0, 0.0),
        (8, 1.0, 1.0, 0.0),
    ];
    for (curve, centre, near, far) in cases {
        assert!(close(pan_ratio(0.0, curve), centre), "{curve} centre");
        assert!(close(pan_ratio(-1.0, curve), near), "{curve} left");
        assert!(close(pan_ratio(1.0, curve), far), "{curve} right");
    }
    // Square root at a quarter to the right: x = 160 / 256.
    assert!(close(pan_ratio(0.25, 0), (1.0f32 - 160.0 / 256.0).sqrt()));
    // Pan is rounded to 1/128 first.
    assert_eq!(pan_ratio(0.001, 0), pan_ratio(0.0, 0));
    // Unknown curves fall back to curve 0.
    assert_eq!(pan_ratio(0.3, 9), pan_ratio(0.3, 0));
}

#[test]
fn a_region_that_ignores_note_off_plays_past_its_length() {
    let mut bank = bank(true);
    bank.programs[0].as_mut().unwrap().regions[0].ignore_note_off = true;
    let mut mixer = Mixer::new(48000, 4);
    play(&mut mixer, &bank, &note(0, 60, 1));
    mixer.tick_gates();
    mixer.note_off(0, 60);
    render(&mut mixer, &bank, 4800);
    assert!(mixer.track_has_voice(0));
    // An explicit release still ends it.
    mixer.release_track(0);
    render(&mut mixer, &bank, 4800);
    assert!(!mixer.track_has_voice(0));
}

#[test]
fn an_instant_release_fades_over_one_frame() {
    let mut bank = bank(true);
    bank.programs[0].as_mut().unwrap().regions[0]
        .envelope
        .release = 127;
    let mut mixer = Mixer::new(48000, 4);
    play(&mut mixer, &bank, &note(0, 60, 0));
    render(&mut mixer, &bank, frame_start(20));
    mixer.note_off(0, 60);
    // The frame after note-off falls steadily to silence instead of stopping at full level.
    let len = frame_start(21) - frame_start(20);
    let out = render(&mut mixer, &bank, len);
    let left: Vec<f32> = out.chunks(2).map(|f| f[0].abs()).collect();
    assert!(
        left[0] > 0.1 && left[len - 1] < left[0] / 50.0,
        "{} {}",
        left[0],
        left[len - 1]
    );
    assert!(left.windows(2).all(|w| w[1] <= w[0] + 1e-6));
    render(&mut mixer, &bank, 240);
    assert_eq!(mixer.active_voices(), 0);
}

#[test]
fn the_region_frequency_ratio_scales_the_pitch() {
    let held = |ratio: f32, key: i32| {
        let mut bank = bank(true);
        bank.programs[0].as_mut().unwrap().regions[0].pitch = ratio;
        let mut mixer = Mixer::new(48000, 4);
        play(&mut mixer, &bank, &note(0, key, 0));
        render(&mut mixer, &bank, 4800)
    };
    // A ratio of 2 is an octave up.
    assert_eq!(held(2.0, 60), held(1.0, 72));
    assert_ne!(held(1.0, 60), held(1.0, 72));
}
