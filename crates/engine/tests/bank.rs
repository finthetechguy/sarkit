//! Resolves the synthetic archive's bank; needs no corpus.

use std::path::PathBuf;

use sarkit_engine::bank::{BankSelection, ResolvedBank, sequence_banks};
use sarkit_format::{ItemId, SoundArchive};

fn archive() -> SoundArchive {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/synthetic/synthetic.bcsar");
    SoundArchive::from_bytes(&std::fs::read(path).unwrap()).unwrap()
}

#[test]
fn synthetic_bank_resolves() {
    let ar = archive();
    let seq = ar.sequence(0).unwrap();
    let banks = sequence_banks(seq, BankSelection::Primary);
    assert_eq!(banks, sequence_banks(seq, BankSelection::All));
    let bank = ResolvedBank::resolve(&ar, &banks).unwrap();
    assert_eq!(
        bank.to_string(),
        "\
wave 0 WARC_0_000: 32000 Hz, 1792 samples, loop 1 [0..1792]
wave 1 WARC_0_001: 32000 Hz, 1792 samples, loop 1 [0..1792]
program 0: 2 regions
  key 0..63 vel 0..127 wave 0 base 71 vol 127 pan 64 adshr 127 127 127 0 100 pitch 3f800000 off 0 group 0 interp 0
  key 64..127 vel 0..127 wave 1 base 71 vol 127 pan 64 adshr 127 127 127 0 100 pitch 3f800000 off 0 group 0 interp 0
"
    );

    let (region, wave) = bank.find(0, 10).unwrap();
    assert_eq!((region.key_hi, region.wave), (63, Some(0)));
    assert_eq!(wave.samples.len(), 1792);
    assert_eq!(bank.find(0, 64).unwrap().0.wave, Some(1));
    assert!(bank.find(1, 60).is_none());
    assert_eq!(wave.sample(0), f32::from(wave.samples[0]) / 32768.0);
}

#[test]
fn missing_bank_is_skipped() {
    let ar = archive();
    let bank = ResolvedBank::resolve(&ar, &[ItemId::new(3, 9)]).unwrap();
    assert!(bank.programs.is_empty() && bank.waves.is_empty());
}

#[test]
fn velocity_layers_pick_the_sample() {
    use sarkit_engine::bank::{DecodedWave, Program, Region};
    let wave = |n: i16| DecodedWave {
        sample_rate: 32000,
        looped: false,
        loop_start: 0,
        loop_end: 4,
        samples: vec![n; 4],
    };
    let layer = |wave, vel_lo, vel_hi| Region {
        wave: Some(wave),
        vel_lo,
        vel_hi,
        ..Region::silent(0, 127)
    };
    let program = Program {
        regions: vec![layer(0, 0, 63), layer(1, 64, 127)],
    };
    assert!(program.has_layers());
    let bank = ResolvedBank {
        waves: vec![Some(wave(1)), Some(wave(2))],
        wave_names: vec![None, None],
        bank_bases: vec![0],
        other_banks: Vec::new(),
        programs: vec![Some(program)],
    };
    for (vel, want) in [(0, 0), (63, 0), (64, 1), (100, 1), (127, 1)] {
        assert_eq!(
            bank.find_layer(0, 60, vel).unwrap().0.wave,
            Some(want),
            "{vel}"
        );
    }
    assert_eq!(bank.find(0, 60).unwrap().0.wave, Some(0));
}

#[test]
fn bank_select_reads_the_chosen_bank() {
    use sarkit_engine::bank::{DecodedWave, Program, Region};
    let wave = DecodedWave {
        sample_rate: 32000,
        looped: false,
        loop_start: 0,
        loop_end: 4,
        samples: vec![1; 4],
    };
    let program = |wave| {
        Some(Program {
            regions: vec![Region {
                wave: Some(wave),
                ..Region::silent(0, 127)
            }],
        })
    };
    let bank = ResolvedBank {
        waves: vec![Some(wave.clone()), Some(wave)],
        wave_names: vec![None, None],
        bank_bases: vec![0, 1],
        other_banks: vec![vec![program(1)]],
        programs: vec![program(0)],
    };
    let wave_of = |b| bank.find_layer_in(b, 0, 60, 100).unwrap().0.wave;
    assert_eq!(wave_of(0), Some(0));
    assert_eq!(wave_of(1), Some(1));
    // A bank that isn't loaded falls back to the merged programs.
    assert_eq!(wave_of(3), Some(0));
}
