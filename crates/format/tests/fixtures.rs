//! Parses the synthetic fixtures and checks they write back byte-identical; needs no corpus.

use std::path::PathBuf;

use sarkit_format::bnk::Bank;
use sarkit_format::seq::{Command, decode};
use sarkit_format::wav::Codec;
use sarkit_format::{
    Group, Sequence, SoundArchive, SoundKind, Stream, Wave, WaveArchive, WaveSoundSet,
};

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/synthetic")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn waves() {
    for (name, codec, len) in [
        ("sine_pcm16.bcwav", Codec::Pcm16, 1792 * 2),
        ("sine_dsp.bcwav", Codec::DspAdpcm, 128 * 8),
    ] {
        let bytes = fixture(name);
        let wave = Wave::from_bytes(&bytes).unwrap();
        assert_eq!(wave.to_bytes().unwrap(), bytes, "{name}");
        assert_eq!(wave.codec(), Some(codec));
        assert_eq!(wave.sample_rate, 32_000);
        assert!(wave.looped());
        assert_eq!(wave.samples(0).unwrap().len(), len, "{name}");
    }
}

#[test]
fn wave_archive() {
    let bytes = fixture("sine.bcwar");
    let war = WaveArchive::from_bytes(&bytes).unwrap();
    assert_eq!(war.to_bytes().unwrap(), bytes);
    assert_eq!(war.wave_data(0).unwrap(), fixture("sine_pcm16.bcwav"));
    assert_eq!(war.wave_data(1).unwrap(), fixture("sine_dsp.bcwav"));
}

#[test]
fn bank() {
    let bytes = fixture("sine.bcbnk");
    let bank = Bank::from_bytes(&bytes).unwrap();
    assert_eq!(bank.to_bytes().unwrap(), bytes);
    assert_eq!(bank.region(0, 40, 100).unwrap().wave, 0);
    assert_eq!(bank.region(0, 80, 100).unwrap().wave, 1);
    assert_eq!(bank.region(0, 80, 100).unwrap().original_key(), Some(71));
    assert!(bank.instrument(1).is_none());
}

#[test]
fn sequence() {
    let bytes = fixture("short.bcseq");
    let seq = Sequence::from_bytes(&bytes).unwrap();
    assert_eq!(seq.to_bytes().unwrap(), bytes);
    let mut pc = seq.label("SEQ_SHORT").unwrap().offset as usize;
    let mut notes = Vec::new();
    loop {
        let (event, next) = decode(seq.data(), pc, seq.data_endian()).unwrap();
        match event.command {
            Command::Note { key, .. } => notes.push(key),
            Command::Fin => break,
            _ => {}
        }
        pc = next;
    }
    assert_eq!(notes, [60, 64, 67, 72]);
}

#[test]
fn archive() {
    let bytes = fixture("synthetic.bcsar");
    let archive = SoundArchive::from_bytes(&bytes).unwrap();
    assert_eq!(archive.to_bytes().unwrap(), bytes);
    let (index, sound) = archive.sound_by_name("SEQ_SHORT").unwrap();
    assert_eq!(index, 0);
    assert_eq!(sound.kind(), SoundKind::Sequence);
    assert_eq!(
        archive.file_data(sound.file_id).unwrap(),
        fixture("short.bcseq")
    );
    let bank_id = sound.sequence().unwrap().banks[0];
    assert_eq!(archive.name(bank_id), Some("BANK_SINE"));
    let bank = archive.bank(bank_id).unwrap();
    assert_eq!(
        archive.file_data(bank.file_id).unwrap(),
        fixture("sine.bcbnk")
    );
    let warc = bank.wave_archives.as_ref().unwrap()[0];
    let warc_file = archive.wave_archive_file(warc).unwrap();
    assert_eq!(archive.file_data(warc_file).unwrap(), fixture("sine.bcwar"));
    assert_eq!(archive.name(sound.player_id), Some("PLAYER_MAIN"));
}

#[test]
fn stream() {
    let bytes = fixture("sine.bcstm");
    let stream = Stream::from_bytes(&bytes).unwrap();
    assert_eq!(stream.to_bytes().unwrap(), bytes);
    assert_eq!(stream.codec(), Some(Codec::DspAdpcm));
    assert_eq!(stream.info.block_count, 4);
    let wave = Wave::from_bytes(&fixture("sine_dsp.bcwav")).unwrap();
    assert_eq!(stream.channels, [wave.channels[0].adpcm]);
    let blocks: Vec<u8> = (0..4)
        .flat_map(|i| stream.block(i, 0).unwrap().to_vec())
        .collect();
    assert_eq!(blocks, wave.samples(0).unwrap());
    // The loop tail spills past the last block, which adds a seek entry.
    assert_eq!(stream.seek.len(), 5);
}

#[test]
fn wave_sound_set() {
    let bytes = fixture("sine.bcwsd");
    let set = WaveSoundSet::from_bytes(&bytes).unwrap();
    assert_eq!(set.to_bytes().unwrap(), bytes);
    assert_eq!(set.sounds.len(), 1);
    assert_eq!(set.sound_wave(0).unwrap().index, 1);
}

#[test]
fn group() {
    let bytes = fixture("banks.bcgrp");
    let group = Group::from_bytes(&bytes).unwrap();
    assert_eq!(group.to_bytes().unwrap(), bytes);
    assert_eq!(group.file(1).unwrap(), fixture("sine.bcbnk"));
    assert_eq!(group.file(2).unwrap(), fixture("sine.bcwar"));
    assert!(group.dependencies.is_none());
}
