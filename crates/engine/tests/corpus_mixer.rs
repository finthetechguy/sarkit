//! Single held or gated notes from corpus banks render the same float mix as the reference.

use sarkit_engine::bank::{BankSelection, ResolvedBank, sequence_banks};
use sarkit_engine::{Interpolation, Mixer, Note};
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
        controls: Default::default(),
        envelope: Default::default(),
    };
    mixer.note_on(bank, region, &note);
    let mut out = vec![0.0f32; 48000 * 2];
    for (i, block) in out.chunks_mut(512).enumerate() {
        mixer.render(bank, block);
        if gate > 0 && i % 4 == 0 {
            mixer.tick_gates();
        }
    }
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
            0xaed4_8f86_eab4_8622u64,
        ),
        (
            "mset.bcsar",
            "BGM_CTR_MSET",
            BankSelection::Primary,
            8,
            72,
            Interpolation::Linear,
            0,
            0x3298_4294_c776_8d92,
        ),
        (
            "mset.bcsar",
            "BGM_CTR_MSET",
            BankSelection::Primary,
            13,
            35,
            Interpolation::Sinc,
            0,
            0x52bd_f9b2_117f_113e,
        ),
        (
            "PhotosApp/PNOTE_Sound.bcsar",
            "SEQ_SYS_BGM1",
            BankSelection::Primary,
            0,
            60,
            Interpolation::Sinc,
            30,
            0xe7dd_6d4d_8d3b_7f22,
        ),
        (
            "PhotosApp/PNOTE_Sound.bcsar",
            "SEQ_SYS_BGM1",
            BankSelection::Primary,
            9,
            84,
            Interpolation::Sinc,
            5,
            0x402a_47fd_f236_a013,
        ),
        (
            "MiiMaker/EditSound.bcsar",
            "MEDIT_BGM_FACE",
            BankSelection::All,
            82,
            60,
            Interpolation::Sinc,
            0,
            0x87ba_236f_b958_be13,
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
