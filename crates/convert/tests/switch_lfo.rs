//! A synthetic Switch sequence that uses LFO 2: listing, assembly and render.

use sarkit_convert::asm::assemble_for;
use sarkit_convert::mml::disassemble;
use sarkit_engine::{
    DecodedWave, Mixer, PlatformProfile, Program, Region, ResolvedBank, Sequencer,
};
use sarkit_format::Endian;

/// LFO 2 as a 2 Hz tremolo, then one held note.
const LFO2: [u8; 18] = [
    0xf0, 0xa2, 0x7f, // mod2_depth 127
    0xf0, 0xa4, 0x01, // mod2_type MOD_TYPE_VOLUME
    0xf0, 0xe1, 0x00, 0x00, // mod2_delay 0
    0xf0, 0xe2, 0x32, 0x00, // mod2_period 50
    0x3c, 0x7f, 0x60, // cn4 127, 96
    0xff,
];

fn bank() -> ResolvedBank {
    let samples: Vec<i16> = (0..480)
        .map(|i| if i % 2 == 0 { 8192 } else { -8192 })
        .collect();
    let wave = DecodedWave {
        sample_rate: 48000,
        looped: true,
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

fn render(code: &[u8]) -> Vec<f32> {
    let bank = bank();
    let mut player = Sequencer::new(code, Endian::Little, &bank);
    let mut mixer = Mixer::new(48000, 4);
    mixer.set_platform(PlatformProfile::Nx);
    player.start(0);
    let mut out = vec![0.0; 48000 * 2];
    for chunk in out.chunks_mut(480 * 2) {
        player.tick(&mut mixer);
        mixer.render(&bank, chunk);
    }
    out
}

#[test]
fn lfo2_lists_assembles_back_and_plays() {
    let l = disassemble(&LFO2, Endian::Little, 0, "main", &[]);
    assert_eq!(l.problems, []);
    for line in [
        "mod2_depth 127",
        "mod2_type MOD_TYPE_VOLUME",
        "mod2_delay 0",
        "mod2_period 50",
    ] {
        assert!(l.text.contains(line), "{line} missing from\n{}", l.text);
    }
    assert_eq!(assemble_for(&l.text, Endian::Little).unwrap().data, LFO2);

    let plain = render(&LFO2[14..]);
    let tremolo = render(&LFO2);
    assert!(plain.iter().any(|&s| s != 0.0));
    assert_ne!(plain, tremolo);
}
