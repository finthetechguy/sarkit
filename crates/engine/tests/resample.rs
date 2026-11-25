//! Resampler tables and reads on synthetic waves match the reference values to the bit.

use sarkit_engine::DecodedWave;
use sarkit_engine::resample::{Interpolation, Resampler};

fn fnv(hash: u64, text: &str) -> u64 {
    text.bytes().fold(hash, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn wave(samples: &[i16], looped: Option<(u32, u32)>) -> DecodedWave {
    let (loop_start, loop_end) = looped.unwrap_or((0, samples.len() as u32));
    DecodedWave {
        sample_rate: 32000,
        looped: looped.is_some(),
        loop_start,
        loop_end,
        samples: samples.to_vec(),
    }
}

#[test]
fn matches_reference() {
    let r = Resampler::new();
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for c in r.phases().iter().flatten().chain(r.kernel_table()) {
        hash = fnv(hash, &format!("{:08x}\n", c.to_bits()));
    }
    assert_eq!(hash, 0x99cf_4d4d_bc9d_b99a, "tables");

    let mut rng = 12345u32;
    let base: Vec<i16> = (0..257)
        .map(|_| {
            rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (rng >> 16) as i16
        })
        .collect();
    let waves = [
        wave(&base, None),
        wave(&base, Some((40, 257))),
        wave(&base, Some((0, 257))),
        wave(&base, Some((200, 257))),
        wave(&base, Some((100, 100))),
        wave(&base[..5], Some((1, 5))),
    ];
    let fracs = [0.0f32, 0.001, 0.25, 0.5, 0.7731, 0.999];
    let advs = [0.5, 1.0, 1.0001, 1.7, 4.2, 9.5, 40.0];
    for w in &waves {
        for mode in [Interpolation::Sinc, Interpolation::Linear] {
            for looped in [false, true] {
                for idx in 0..w.samples.len() + 3 {
                    for frac in fracs {
                        for adv in advs {
                            let v = r.read(mode, w, idx, frac, adv, looped);
                            hash = fnv(hash, &format!("{:08x}\n", v.to_bits()));
                        }
                    }
                }
            }
        }
    }
    assert_eq!(hash, 0xfe27_4beb_fc13_5799, "reads");
}
