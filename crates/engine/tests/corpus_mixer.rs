//! Single held or gated notes from corpus banks render the same float mix as the reference.

use sarkit_engine::bank::{BankSelection, ResolvedBank, sequence_banks};
use sarkit_engine::{Controls, Interpolation, Lfo, LfoTarget, Mixer, Note, Portamento};
use sarkit_format::SoundArchive;
use sarkit_testkit::require_corpus;

/// Renders one second of a note at velocity 110, ticking gates every 1024 frames.
fn render(bank: &ResolvedBank, program: usize, key: i32, mode: Interpolation, gate: i64) -> u64 {
    let (region, _) = bank.find(program, key as u8).unwrap();
    let mut mixer = Mixer::new(48000, 64);
    mixer.set_interpolation(mode);
    let note = Note {
        track: 0,
        key,
        velocity: 110,
        transpose: 0,
        gate,
        ..Default::default()
    };
    mixer.note_on(bank, region, &note);
    let mut out = vec![0.0f32; 48000 * 2];
    for (i, block) in out.chunks_mut(512).enumerate() {
        mixer.render(bank, block);
        if gate > 0 && i % 4 == 0 {
            mixer.tick_gates();
        }
    }
    hash(&out)
}

fn hash(out: &[f32]) -> u64 {
    out.iter()
        .flat_map(|s| s.to_bits().to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        })
}

#[test]
fn single_notes_match_reference() {
    let dir = require_corpus!();
    let cases = [
        (
            "mset.bcsar",
            "BGM_CTR_MSET",
            BankSelection::Primary,
            2,
            60,
            Interpolation::Sinc,
            0,
            0xb49e_a5ae_9388_7971u64,
        ),
        (
            "mset.bcsar",
            "BGM_CTR_MSET",
            BankSelection::Primary,
            8,
            72,
            Interpolation::Linear,
            0,
            0xee4a_fafa_d55e_1039,
        ),
        (
            "mset.bcsar",
            "BGM_CTR_MSET",
            BankSelection::Primary,
            13,
            35,
            Interpolation::Sinc,
            0,
            0x416b_722b_5d0c_acc9,
        ),
        (
            "PhotosApp/PNOTE_Sound.bcsar",
            "SEQ_SYS_BGM1",
            BankSelection::Primary,
            0,
            60,
            Interpolation::Sinc,
            30,
            // The envelope steps through the console's 0.1 dB volume table, where the reference takes `pow` exactly.
            0x88a8_0928_604a_e6a1,
        ),
        (
            "PhotosApp/PNOTE_Sound.bcsar",
            "SEQ_SYS_BGM1",
            BankSelection::Primary,
            9,
            84,
            Interpolation::Sinc,
            5,
            // The envelope steps through the console's 0.1 dB volume table, where the reference takes `pow` exactly.
            0x5e99_d49f_066d_0a5d,
        ),
        (
            "MiiMaker/EditSound.bcsar",
            "MEDIT_BGM_FACE",
            BankSelection::All,
            82,
            60,
            Interpolation::Sinc,
            0,
            0xf4d7_1b57_3ae7_e469,
        ),
    ];
    let mut failed = Vec::new();
    for (file, sound, selection, program, key, mode, gate, expected) in cases {
        let ar = SoundArchive::from_bytes(&std::fs::read(dir.join(file)).unwrap()).unwrap();
        let (index, _) = ar.sound_by_name(sound).unwrap();
        let banks = sequence_banks(ar.sequence(index).unwrap(), selection);
        let bank = ResolvedBank::resolve(&ar, &banks).unwrap();
        let hash = render(&bank, program, key, mode, gate);
        if hash != expected {
            failed.push(format!("{sound} program {program} key {key}: {hash:#018x}"));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Plays a scripted scenario of LFO, glide, filter, stealing or tie on program 2 of the mset bank.
fn scenario(bank: &ResolvedBank, number: u32) -> u64 {
    let mut mixer = Mixer::new(48000, if number == 7 { 2 } else { 64 });
    // The reference steals by the earlier nearest-silence rule.
    mixer.set_allocation(sarkit_engine::Allocation::Legacy);
    let base = Controls {
        gain: 0.8,
        pan: 70,
        ..Default::default()
    };
    let lfo = |depth, speed, kind: i32, range| Lfo {
        depth,
        speed,
        target: LfoTarget::from(kind),
        range,
        ..Lfo::default()
    };
    let on = |mixer: &mut Mixer, track, key: i32, controls: Controls, tie, glide: (f32, i32)| {
        let Some((region, _)) = bank.find(2, key as u8) else {
            return;
        };
        let note = Note {
            track,
            key,
            velocity: 100,
            controls,
            tie,
            portamento: Portamento {
                start: glide.0,
                frames: glide.1,
                by_tick: false,
            },
            ..Default::default()
        };
        mixer.note_on(bank, region, &note);
    };
    let filtered = |kind, value| Controls {
        filter_kind: kind,
        filter_value: value,
        ..base
    };
    match number {
        1 => on(
            &mut mixer,
            0,
            60,
            Controls {
                lfo: lfo(0.5, 6.25, 0, 1),
                ..base
            },
            false,
            (0.0, 0),
        ),
        2 => on(
            &mut mixer,
            0,
            60,
            Controls {
                lfo: lfo(0.8, 3.0, 1, 2),
                ..base
            },
            false,
            (0.0, 0),
        ),
        3 => {
            let l = lfo(10.0 / 128.0, 16.0 * 0.39062, 2, 30);
            on(
                &mut mixer,
                0,
                60,
                Controls { lfo: l, ..base },
                false,
                (0.0, 0),
            );
        }
        4 => on(&mut mixer, 0, 60, base, false, (12.0, 40)),
        5 => on(&mut mixer, 0, 60, filtered(1, 0.6), false, (0.0, 0)),
        6 => on(&mut mixer, 0, 60, filtered(3, 0.6), false, (0.0, 0)),
        _ => on(&mut mixer, 0, 60, base, false, (0.0, 0)),
    }
    let mut out = vec![0.0f32; 48000 * 2];
    for b in 0..187 {
        if b == 50 {
            match number {
                8 => on(&mut mixer, 0, 67, base, true, (-7.0, 10)),
                7 => on(&mut mixer, 1, 62, base, false, (0.0, 0)),
                5 | 6 => {
                    let kind = if number == 5 { 2 } else { 4 };
                    mixer.update_track(
                        0,
                        Controls {
                            bend: 0.5,
                            ..filtered(kind, 0.3)
                        },
                    );
                }
                _ => {}
            }
        }
        if number == 7 && b == 60 {
            mixer.release_track(0);
            on(&mut mixer, 2, 64, base, false, (0.0, 0));
        }
        if number == 7 && b == 70 {
            on(&mut mixer, 3, 65, base, false, (0.0, 0));
        }
        if b == 120 {
            let c = Controls {
                gain: 0.5,
                pan: 40,
                bend: -1.0,
                lfo: lfo(0.3, 5.0, 0, 2),
                filter_kind: 5,
                filter_value: 0.9,
                lowpass: 1.0,
                ..Default::default()
            };
            mixer.update_track(0, c);
        }
        let start = b * 256;
        let end = (start + 256).min(48000);
        mixer.render(bank, &mut out[start * 2..end * 2]);
    }
    hash(&out)
}

#[test]
fn modulation_scenarios_match_reference() {
    let dir = require_corpus!();
    let ar = SoundArchive::from_bytes(&std::fs::read(dir.join("mset.bcsar")).unwrap()).unwrap();
    let (index, _) = ar.sound_by_name("BGM_CTR_MSET").unwrap();
    let banks = sequence_banks(ar.sequence(index).unwrap(), BankSelection::Primary);
    let bank = ResolvedBank::resolve(&ar, &banks).unwrap();
    let expected = [
        0xfccb_33cb_1484_a711,
        // The volume LFO steps through the console's 0.1 dB volume table, where the reference takes `pow` exactly.
        0x5264_8618_55b6_36a6,
        // The volume LFO uses `powf`, now rounded correctly, where the reference's platform `powf` is off by one bit.
        0xc944_9d86_1922_af36,
        0xa132_029e_bf72_0ad5,
        0xa4cd_38ed_e2d9_c6b8,
        0x3a5e_cf93_cc07_4648,
        0xbc30_3395_7a9f_58f3,
        0x024f_6b59_46e7_1e2e,
    ];
    let mut failed = Vec::new();
    for (number, want) in (1..).zip(expected) {
        let got = scenario(&bank, number);
        if got != want {
            failed.push(format!("scenario {number}: {got:#018x}"));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
