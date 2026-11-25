//! WAV files of synthetic buffers are byte-identical to the reference writer's.

use sarkit_convert::wav::{WavFormat, to_bytes};

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[test]
fn matches_reference() {
    let mut r = 7u32;
    let mut buf: Vec<f32> = (0..20000)
        .map(|_| {
            r = r.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            r as i32 as f32 / 2_147_483_648.0 * 1.3
        })
        .collect();
    let step = 1.0 / 32767.0;
    buf.extend([
        0.0,
        -0.0,
        1.0,
        -1.0,
        1.5,
        -1.5,
        0.5 * step,
        1.5 * step,
        2.5 * step,
        -0.5 * step,
        -2.5 * step,
        1e-9,
        0.99999,
        -0.99999,
    ]);
    assert_eq!(
        fnv(&to_bytes(&buf, 48000, 2, WavFormat::Pcm16)),
        0x39a2_731b_5f83_bb17
    );
    assert_eq!(
        fnv(&to_bytes(&buf, 48000, 2, WavFormat::Pcm16Dither)),
        0xf1f3_0c74_2adb_90e0
    );
    assert_eq!(
        fnv(&to_bytes(&buf, 32000, 1, WavFormat::Pcm16)),
        0xdca5_a8f6_f0a1_1112
    );
    assert_eq!(
        fnv(&to_bytes(&[], 48000, 2, WavFormat::Pcm16Dither)),
        0x8a6a_ec74_b128_4862
    );
}
