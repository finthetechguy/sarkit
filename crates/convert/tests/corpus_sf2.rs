//! SoundFonts of corpus banks match the reference exports, apart from the name of the writing program.

use sarkit_convert::midi::{MidiOptions, export};
use sarkit_convert::sf2::{Sf2Meta, write};
use sarkit_engine::bank::{BankSelection, ResolvedBank, sequence_banks};
use sarkit_engine::seq::note_mask_from_track_mask;
use sarkit_format::SoundArchive;
use sarkit_format::seq::Sequence;
use sarkit_testkit::require_corpus;

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[test]
fn soundfonts_match_reference() {
    let dir = require_corpus!();
    let cases = [
        ("mset.bcsar", "BGM_CTR_MSET", true, 0x91e7_d82b_9f50_a869),
        ("mset.bcsar", "BGM_CTR_MSET", false, 0xd875_6f2e_406a_72de),
        (
            "HomeMenu/menu.bcsar",
            "BGM_CTR_HOME",
            true,
            0x42c6_d7c0_106c_f426,
        ),
    ];
    let mut failed = Vec::new();
    for (file, name, variants, want) in cases {
        let ar = SoundArchive::from_bytes(&std::fs::read(dir.join(file)).unwrap()).unwrap();
        let (index, sound) = ar.sound_by_name(name).unwrap();
        let info = ar.sequence(index).unwrap();
        let ids = sequence_banks(info, BankSelection::Primary);
        let bank = ResolvedBank::resolve(&ar, &ids).unwrap();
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
        let bank_name: Vec<&str> = ids.iter().filter_map(|&id| ar.name(id)).collect();
        let bank_name = bank_name.join("+");
        let meta = Sf2Meta {
            name: bank_name.clone(),
            software: "sarkit".into(),
            comment: format!("Exported by sarkit from {file} ({bank_name})"),
        };
        let got = fnv(&write(&bank, &meta, Some(&midi.plan)).unwrap().bytes);
        if got != want {
            failed.push(format!("{file} {name} {variants}: {got:#018x}"));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
