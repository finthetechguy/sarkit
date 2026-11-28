//! A fixed render must give the same bits on every platform, so CI runs this on Linux, Windows and macOS.

use sarkit_engine::{Engine, EngineConfig, Interpolation, MasterMode, MemorySource, MemoryStream};
use sarkit_format::sar::info::FileLocation;
use sarkit_format::seq::{Arg, Command, Event, encode};
use sarkit_format::{Endian, Sequence, SoundArchive, Stream, Writer};

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../tests/fixtures/synthetic/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(path).unwrap()
}

/// Bytecode with vibrato, portamento, a pitch bend and a pan sweep, so every maths function is used.
fn bytecode() -> Vec<u8> {
    let plain = Event::new;
    let control = |op, value| {
        plain(Command::Control {
            op,
            value: Arg::U8(value),
            time: None,
        })
    };
    let note = |key, gate| {
        plain(Command::Note {
            key,
            velocity: 100,
            gate: Arg::varlen(gate),
        })
    };
    let wait = |ticks| plain(Command::Wait(Arg::varlen(ticks)));
    let events = [
        plain(Command::AllocTrack(1)),
        control(0xb0, 48),
        plain(Command::Control16 {
            op: 0xe1,
            value: Arg::S16(150),
        }),
        plain(Command::Program(Arg::varlen(0))),
        control(0xca, 90),
        control(0xcb, 40),
        control(0xcd, 2),
        note(60, 96),
        wait(96),
        control(0xce, 1),
        control(0xcf, 30),
        note(67, 96),
        wait(96),
        control(0xce, 0),
        control(0xc4, 40),
        control(0xc0, 20),
        note(64, 96),
        wait(96),
        control(0xcc, 1),
        control(0xc0, 110),
        note(72, 96),
        wait(144),
        plain(Command::Fin),
    ];
    let mut w = Writer::new(Endian::Big);
    for e in &events {
        encode(e, &mut w).unwrap();
    }
    w.into_inner()
}

/// The synthetic archive playing the bytecode above, served as an external file.
fn archive() -> (SoundArchive, MemorySource) {
    let ar = SoundArchive::from_bytes(&fixture("synthetic.bcsar")).unwrap();
    let id = ar.sound(0).unwrap().file_id;
    let mut seq = Sequence::from_bytes(ar.file_data(id).unwrap()).unwrap();
    let mut data = bytecode();
    data.resize(data.len().next_multiple_of(0x20), 0);
    seq.data = data;
    let mut source = MemorySource::new();
    source.insert("seq/vibrato.bcseq", seq.to_bytes().unwrap());
    let mut info = ar.info().clone();
    let mut files = ar.files().clone();
    info.files[id as usize].location = FileLocation::External(b"seq/vibrato.bcseq\0".to_vec());
    files.slots[id as usize] = None;
    let ar =
        SoundArchive::from_parts(ar.header().clone(), ar.strg().cloned(), info, files).unwrap();
    (ar, source)
}

/// FNV-1a over the bits of every sample.
fn hash(samples: &[f32]) -> u64 {
    samples
        .iter()
        .flat_map(|s| s.to_bits().to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
        })
}

fn render(interpolation: Interpolation, master: MasterMode) -> Vec<f32> {
    let (ar, source) = archive();
    let config = EngineConfig {
        interpolation,
        master: Some(master),
        master_gain: 8.0,
        ..EngineConfig::default()
    };
    let mut e = Engine::new(ar, config);
    e.set_file_source(Box::new(source));
    let seq = e.play(0).unwrap();
    e.set_pitch(seq, 1.0594631);
    e.set_pan(seq, -0.4);
    let stream = Stream::from_bytes(&fixture("sine.bcstm")).unwrap();
    let options = sarkit_engine::PlayOptions::default();
    let s = e
        .play_stream(Box::new(MemoryStream::new(stream)), options)
        .unwrap();
    e.set_pitch(s, 0.75);
    e.set_volume(s, 0.4);
    e.fade_out(s, 900);
    let mut out = vec![0.0; 48000 * 3 * 2];
    e.render(&mut out);
    out
}

#[test]
fn renders_are_bit_identical_on_every_platform() {
    let renders = [
        render(Interpolation::Sinc, MasterMode::Limit),
        render(Interpolation::Linear, MasterMode::Tanh),
        render(Interpolation::Sinc, MasterMode::Hard),
    ];
    // The gain is high enough that each master stage changes the output.
    let peak = |b: &[f32]| b.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(peak(&renders[2]) == 1.0 && peak(&renders[0]) < 1.0);
    let hashes = renders.map(|r| hash(&r));
    assert!(hashes[0] != hashes[1] && hashes[0] != hashes[2] && hashes[1] != hashes[2]);
    let shown: Vec<String> = hashes.iter().map(|h| format!("{h:#018x}")).collect();
    assert_eq!(
        hashes,
        [
            0x2450_5726_a4d0_ba9e,
            0x6d40_718e_538f_5577,
            0xd9d3_fccb_4254_7857
        ],
        "hashes: {}",
        shown.join(", ")
    );
}
