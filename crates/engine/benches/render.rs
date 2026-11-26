//! Cost of mixing one 5 ms block, by quality profile and voice count.

use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use sarkit_engine::bank::BankSelection;
use sarkit_engine::{Mixer, Note, Quality, ResolvedBank, render};
use sarkit_format::SoundArchive;

const RATE: u32 = 48000;

/// Frames in one 5 ms block at 48 kHz.
const BLOCK: usize = 240;

fn bank() -> ResolvedBank {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/synthetic/synthetic.bcsar"
    );
    let archive = SoundArchive::from_bytes(&std::fs::read(path).unwrap()).unwrap();
    render::sound_bank(&archive, 0, BankSelection::Primary).unwrap()
}

/// A mixer with `voices` held notes spread over three octaves, so some play above their root key.
fn mixer(bank: &ResolvedBank, quality: Quality, voices: usize) -> Mixer {
    let mut mixer = Mixer::new(RATE, voices);
    mixer.set_interpolation(quality.interpolation());
    for i in 0..voices {
        let key = 48 + (i * 7 % 37) as i32;
        let (region, _) = bank.find(0, key as u8).unwrap();
        let note = Note {
            track: i % 16,
            key,
            velocity: 100,
            ..Note::default()
        };
        mixer.note_on(bank, region, &note);
    }
    let mut out = vec![0.0; BLOCK * 2];
    for _ in 0..10 {
        mixer.render(bank, &mut out);
    }
    assert_eq!(mixer.active_voices(), voices);
    mixer
}

fn block(c: &mut Criterion) {
    let bank = bank();
    let mut group = c.benchmark_group("block");
    for quality in [Quality::High, Quality::Hardware] {
        for voices in [1, 8, 24, 64] {
            let mut mixer = mixer(&bank, quality, voices);
            let mut out = vec![0.0f32; BLOCK * 2];
            group.throughput(Throughput::Elements(voices as u64));
            let id = BenchmarkId::new(format!("{quality:?}"), voices);
            group.bench_function(id, |b| {
                b.iter(|| {
                    mixer.render(&bank, black_box(&mut out));
                })
            });
        }
    }
    group.finish();
}

criterion_group!(benches, block);
criterion_main!(benches);
