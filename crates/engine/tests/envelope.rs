//! A sweep of envelope parameters matches pinned values to the bit.
//!
//! The hash came from the reference and was re-pinned for the correctly rounded `powf` in `db_to_linear`, then again when
//! `db_to_linear` moved to the console's 0.1 dB volume table.

use std::fmt::Write;

use sarkit_engine::envelope::{Envelope, EnvelopeParams, Phase, db_to_linear};

fn fnv(text: &str, hash: u64) -> u64 {
    text.bytes().fold(hash, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn phase_number(phase: Phase) -> u8 {
    match phase {
        Phase::Attack => 0,
        Phase::Hold => 1,
        Phase::Decay => 2,
        Phase::Sustain => 3,
        Phase::Release => 4,
    }
}

#[test]
fn sweep_matches_reference() {
    let params = [
        0u8, 1, 2, 30, 49, 50, 64, 90, 100, 110, 120, 124, 125, 126, 127,
    ];
    let mut hash = 0xcbf2_9ce4_8422_2325;
    let mut line = String::new();
    for a in params {
        for d in params {
            for s in [0u8, 3, 64, 100, 127] {
                for r in params {
                    for h in [0u8, 1, 9, 40, 127] {
                        let sum = u32::from(a) * 7 + u32::from(d) * 3 + u32::from(s);
                        if (sum + u32::from(r) * 5 + u32::from(h)) % 3 != 0 {
                            continue;
                        }
                        let p = EnvelopeParams::new(a, d, s, r, h);
                        line.clear();
                        writeln!(
                            line,
                            "{a} {d} {s} {r} {h} {:08x} {:08x} {:08x} {:08x} {}",
                            p.attack_mul.to_bits(),
                            p.decay_per_frame.to_bits(),
                            p.release_per_frame.to_bits(),
                            p.sustain.to_bits(),
                            p.hold_ms
                        )
                        .unwrap();
                        hash = fnv(&line, hash);
                        let mut env = Envelope::new(p);
                        for frame in 0..200 {
                            if frame == 100 {
                                env.release();
                            }
                            if !env.step() {
                                break;
                            }
                            line.clear();
                            writeln!(
                                line,
                                " {} {:08x} {:08x}",
                                phase_number(env.phase()),
                                env.value().to_bits(),
                                db_to_linear(env.value()).to_bits()
                            )
                            .unwrap();
                            hash = fnv(&line, hash);
                        }
                    }
                }
            }
        }
    }
    assert_eq!(hash, 0x2ffb_2e34_7b4e_c835);
}
