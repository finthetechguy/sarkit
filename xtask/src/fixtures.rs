//! Builds the synthetic fixtures from sarkit's own structs, so tests need no retail data.

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use sarkit_format::bnk::{
    Bank, Envelope, Instrument, KeyRegion, Layout, RegionTable, Shared, VelocityRegion, WaveRef,
    velocity_bit,
};
use sarkit_format::common::{OptionParams, item_type, type_id};
use sarkit_format::grp::GroupEntry;
use sarkit_format::sar::file::FileBlock;
use sarkit_format::sar::info::{
    BankInfo, FileInfo, FileLocation, Info, SequenceSoundInfo, SimpleInfo, SoundDetail, SoundInfo,
};
use sarkit_format::seq::{Arg, Command, Event, Label, TimeMode, encode};
use sarkit_format::stm::{SeekEntry, StreamInfo, Track as StreamTrack};
use sarkit_format::wav::{AdpcmInfo, Channel, DspAdpcmInfo, DspContext};
use sarkit_format::wsd::{
    NoteEvent, NoteInfo, Sends, Track as WsdTrack, WaveSound, WaveSoundInfo, sound_bit,
};
use sarkit_format::{
    Endian, FileHeader, Group, ItemId, Sequence, SizedReference, SoundArchive, Stream, Strg, Wave,
    WaveArchive, WaveSoundSet, Writer,
};

use crate::sha256::hex_digest;

/// Where the fixtures live, relative to the workspace root.
pub(crate) const DIR: &str = "tests/fixtures/synthetic";
/// Name of the manifest file.
const MANIFEST: &str = "MANIFEST.sha256";

const SAMPLE_RATE: u32 = 32_000;
/// Samples in one sine period.
const PERIOD: usize = 64;
/// Total samples, a whole number of periods and of DSP-ADPCM frames.
const FRAMES: usize = PERIOD * 28;
const AMPLITUDE: i64 = 0x3000;

/// DSP-ADPCM coefficient pairs; pair 3 predicts this sine almost exactly.
const COEFFICIENTS: [(i16, i16); 8] = [
    (0, 0),
    (2048, 0),
    (4096, -2048),
    (4076, -2048),
    (3584, -1536),
    (3072, -1024),
    (4608, -2560),
    (1024, 0),
];

pub(crate) fn run(root: &Path, check: bool) -> ExitCode {
    let files = match build() {
        Ok(files) => files,
        Err(e) => {
            eprintln!("gen-fixtures: {e}");
            return ExitCode::FAILURE;
        }
    };
    let dir = root.join(DIR);
    let mut stale = Vec::new();
    for (name, bytes) in &files {
        let path = dir.join(name);
        if check {
            if fs::read(&path).ok().as_ref() != Some(bytes) {
                stale.push(name.clone());
            }
        } else if let Err(e) = fs::create_dir_all(&dir).and_then(|()| fs::write(&path, bytes)) {
            eprintln!("gen-fixtures: {}: {e}", path.display());
            return ExitCode::FAILURE;
        }
    }
    if !stale.is_empty() {
        for name in stale {
            eprintln!("gen-fixtures: {DIR}/{name} is missing or out of date");
        }
        eprintln!("gen-fixtures: run `cargo xtask gen-fixtures` to rebuild the fixtures");
        return ExitCode::FAILURE;
    }
    let verb = if check { "are up to date" } else { "written" };
    println!("gen-fixtures: {} files {verb} in {DIR}", files.len());
    ExitCode::SUCCESS
}

/// Every fixture file with its name, followed by the manifest.
pub(crate) fn build() -> Result<Vec<(String, Vec<u8>)>, String> {
    let pcm = sine_pcm16()?;
    let dsp = sine_dsp()?;
    let warc = wave_archive(vec![pcm.clone(), dsp.clone()])?;
    let bank = bank()?;
    let seq = sequence()?;
    let archive = archive(seq.clone(), bank.clone(), warc.clone())?;
    let group = group(bank.clone(), warc.clone())?;
    let mut files = vec![
        ("sine.bcstm".to_string(), stream()?),
        ("sine.bcwsd".to_string(), wave_sound_set()?),
        ("banks.bcgrp".to_string(), group),
        ("short.bcseq".to_string(), seq),
        ("sine.bcbnk".to_string(), bank),
        ("sine.bcwar".to_string(), warc),
        ("sine_dsp.bcwav".to_string(), dsp),
        ("sine_pcm16.bcwav".to_string(), pcm),
        ("synthetic.bcsar".to_string(), archive),
    ];
    files.sort();
    let manifest: String = files
        .iter()
        .map(|(name, bytes)| format!("{}  {name}\n", hex_digest(bytes)))
        .collect();
    files.push((MANIFEST.to_string(), manifest.into_bytes()));
    Ok(files)
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn header(magic: &[u8; 4], version: u32, header_size: u16, blocks: &[u16]) -> FileHeader {
    FileHeader {
        magic: *magic,
        endian: Endian::Little,
        header_size,
        version,
        file_size: 0,
        reserved: 0,
        blocks: blocks
            .iter()
            .map(|&t| SizedReference::new(t, 0, 0))
            .collect(),
        padding: vec![0; usize::from(header_size) - 0x14 - blocks.len() * 12],
    }
}

/// One period of a sine wave, using integer maths only so every platform gives the same bytes.
fn sine() -> Vec<i16> {
    let half = (PERIOD / 2) as i64;
    (0..FRAMES)
        .map(|i| {
            let p = (i % PERIOD) as i64;
            let q = p % half;
            let num = 16 * q * (half - q);
            let den = 5 * half * half - 4 * q * (half - q);
            let v = AMPLITUDE * num / den;
            (if p < half { v } else { -v }) as i16
        })
        .collect()
}

/// Pads a DATA block body so the block size is a multiple of 0x20.
fn pad_data(mut body: Vec<u8>) -> Vec<u8> {
    body.resize((8 + body.len()).next_multiple_of(0x20) - 8, 0);
    body
}

fn wave(encoding: u8, adpcm: AdpcmInfo, samples: &[u8]) -> Result<Vec<u8>, String> {
    let mut data = vec![0; 0x18];
    data.extend_from_slice(samples);
    let wave = Wave {
        header: header(
            b"CWAV",
            0x0201_0000,
            0x40,
            &[type_id::WAVE_INFO_BLOCK, type_id::WAVE_DATA_BLOCK],
        ),
        encoding,
        loop_flag: 1,
        reserved: 0,
        sample_rate: SAMPLE_RATE,
        loop_start: 0,
        loop_end: FRAMES as u32,
        original_loop_start: 0,
        channels: vec![Channel {
            sample_offset: 0x18,
            adpcm,
            reserved: 0,
        }],
        data: pad_data(data),
    };
    wave.to_bytes().map_err(err)
}

fn sine_pcm16() -> Result<Vec<u8>, String> {
    let samples: Vec<u8> = sine().iter().flat_map(|s| s.to_le_bytes()).collect();
    wave(1, AdpcmInfo::None { type_id: 0 }, &samples)
}

/// DSP data for the sine, its ADPCM info and the decoded samples.
fn sine_dsp_parts() -> (Vec<u8>, DspAdpcmInfo, Vec<i16>) {
    let (bytes, first_header, decoded) = encode_dsp(&sine());
    let context = DspContext {
        predictor_scale: u16::from(first_header),
        history1: 0,
        history2: 0,
    };
    let mut coefficients = [0i16; 16];
    for (i, (c1, c2)) in COEFFICIENTS.iter().enumerate() {
        coefficients[i * 2] = *c1;
        coefficients[i * 2 + 1] = *c2;
    }
    let info = DspAdpcmInfo {
        coefficients,
        context,
        loop_context: context,
        reserved: 0,
    };
    (bytes, info, decoded)
}

fn sine_dsp() -> Result<Vec<u8>, String> {
    let (bytes, info, _) = sine_dsp_parts();
    wave(2, AdpcmInfo::Dsp(info), &bytes)
}

/// Samples in each stream block: 32 DSP frames of 14 samples.
const STREAM_BLOCK_SAMPLES: usize = 32 * 14;

/// A mono DSP stream of the sine, in four blocks with a seek table.
fn stream() -> Result<Vec<u8>, String> {
    let (bytes, info, decoded) = sine_dsp_parts();
    let block_size = STREAM_BLOCK_SAMPLES / 14 * 8;
    let block_count = bytes.len().div_ceil(block_size);
    let last_size = bytes.len() - (block_count - 1) * block_size;
    let last_samples = FRAMES - (block_count - 1) * STREAM_BLOCK_SAMPLES;
    let mut data = vec![0; 0x18];
    data.extend_from_slice(&bytes);
    data.resize(
        0x18 + (block_count - 1) * block_size + last_size.next_multiple_of(0x20),
        0,
    );
    let seek = (0..block_count)
        .map(|i| {
            let at = i * STREAM_BLOCK_SAMPLES;
            let h = |back: usize| at.checked_sub(back).map_or(0, |j| decoded[j]);
            SeekEntry {
                history1: h(1),
                history2: h(2),
            }
        })
        .collect();
    Stream {
        header: header(
            b"CSTM",
            0x0200_0000,
            0x40,
            &[
                type_id::STREAM_INFO_BLOCK,
                type_id::STREAM_SEEK_BLOCK,
                type_id::STREAM_DATA_BLOCK,
            ],
        ),
        info: StreamInfo {
            encoding: 2,
            loop_flag: 1,
            channel_count: 1,
            reserved: 0,
            sample_rate: SAMPLE_RATE,
            loop_start: 0,
            loop_end: FRAMES as u32,
            block_count: block_count as u32,
            block_size: block_size as u32,
            block_samples: STREAM_BLOCK_SAMPLES as u32,
            last_block_size: last_size as u32,
            last_block_samples: last_samples as u32,
            last_block_padded_size: last_size.next_multiple_of(0x20) as u32,
            seek_size: 4,
            seek_interval: STREAM_BLOCK_SAMPLES as u32,
            sample_offset: 0x18,
        },
        tracks: Some(vec![StreamTrack {
            volume: 127,
            pan: 64,
            reserved: 0,
            channels: vec![0],
        }]),
        channels: vec![AdpcmInfo::Dsp(info)],
        seek,
        data,
    }
    .to_bytes()
    .map_err(err)
}

/// One wave sound that plays the DSP sine from wave archive 0.
fn wave_sound_set() -> Result<Vec<u8>, String> {
    let mut sound_options = OptionParams::default();
    sound_options.set(sound_bit::PAN, 64);
    WaveSoundSet {
        header: header(
            b"CWSD",
            0x0100_0000,
            0x20,
            &[type_id::WAVE_ARCHIVE_INFO_BLOCK],
        ),
        waves: vec![WaveRef {
            archive: ItemId::new(item_type::WAVE_ARCHIVE, 0),
            index: 1,
        }],
        sounds: vec![WaveSound {
            info: WaveSoundInfo {
                options: sound_options,
                sends: Some(Sends {
                    main: 127,
                    fx_count: 0,
                    fx: [0; 6],
                }),
                envelope: Some(Envelope {
                    attack: 127,
                    decay: 127,
                    sustain: 127,
                    hold: 0,
                    release: 100,
                }),
            },
            tracks: vec![WsdTrack {
                events: vec![NoteEvent {
                    position: 0.0,
                    length: 1.0,
                    note: 0,
                    reserved: 0,
                }],
            }],
            notes: vec![NoteInfo {
                wave: 0,
                options: OptionParams::default(),
            }],
        }],
    }
    .to_bytes()
    .map_err(err)
}

/// A group that holds the bank and the wave archive, as files 1 and 2 of the archive.
fn group(bank: Vec<u8>, warc: Vec<u8>) -> Result<Vec<u8>, String> {
    Group {
        header: header(
            b"CGRP",
            0x0100_0000,
            0x40,
            &[type_id::GROUP_INFO_BLOCK, type_id::GROUP_FILE_BLOCK],
        ),
        entries: vec![
            GroupEntry {
                file_id: 1,
                data: Some(bank),
            },
            GroupEntry {
                file_id: 2,
                data: Some(warc),
            },
        ],
        dependencies: None,
        trailing_padding: true,
    }
    .to_bytes()
    .map_err(err)
}

/// Error, frame header, nibbles, decoded samples and the two history samples of one try.
type Candidate = (i64, u8, Vec<u8>, Vec<i16>, i64, i64);

/// Encodes DSP-ADPCM by trying every predictor and scale for each frame; returns the data, the first frame header and the decoded samples.
fn encode_dsp(samples: &[i16]) -> (Vec<u8>, u8, Vec<i16>) {
    let (mut h1, mut h2) = (0i64, 0i64);
    let mut out = Vec::new();
    let mut decoded_all = Vec::with_capacity(samples.len());
    for frame in samples.chunks(14) {
        let mut best: Option<Candidate> = None;
        for (idx, &(c1, c2)) in COEFFICIENTS.iter().enumerate() {
            for scale in 0..=12u8 {
                let (mut a, mut b) = (h1, h2);
                let mut error = 0;
                let mut nibbles = Vec::with_capacity(14);
                let mut frame_out = Vec::with_capacity(14);
                for &x in frame {
                    let base = 1024 + i64::from(c1) * a + i64::from(c2) * b;
                    let step = 2048i64 << scale;
                    let diff = i64::from(x) * 2048 - base;
                    let nib = (diff + step / 2).div_euclid(step).clamp(-8, 7);
                    let decoded = ((nib << scale) * 2048 + base) >> 11;
                    let decoded = decoded.clamp(-32768, 32767);
                    error += (i64::from(x) - decoded).pow(2);
                    nibbles.push(nib as u8 & 0xf);
                    frame_out.push(decoded as i16);
                    b = a;
                    a = decoded;
                }
                if best.as_ref().is_none_or(|(e, ..)| error < *e) {
                    best = Some((error, (idx as u8) << 4 | scale, nibbles, frame_out, a, b));
                }
            }
        }
        let (_, head, nibbles, frame_out, a, b) = best.expect("at least one predictor");
        decoded_all.extend(frame_out);
        out.push(head);
        for pair in nibbles.chunks(2) {
            out.push(pair[0] << 4 | pair.get(1).copied().unwrap_or(0));
        }
        out.resize(out.len().next_multiple_of(8), 0);
        h1 = a;
        h2 = b;
    }
    let first = out.first().copied().unwrap_or(0);
    (out, first, decoded_all)
}

fn wave_archive(waves: Vec<Vec<u8>>) -> Result<Vec<u8>, String> {
    WaveArchive {
        header: header(
            b"CWAR",
            0x0100_0000,
            0x40,
            &[
                type_id::WAVE_ARCHIVE_INFO_BLOCK,
                type_id::WAVE_ARCHIVE_FILE_BLOCK,
            ],
        ),
        waves: waves.into_iter().map(Some).collect(),
    }
    .to_bytes()
    .map_err(err)
}

fn region(wave: u32, key: u32) -> VelocityRegion {
    let mut options = OptionParams::default();
    options.set(velocity_bit::ORIGINAL_KEY, key);
    options.set(velocity_bit::VOLUME, 127);
    options.set(velocity_bit::PAN, 64);
    options.set(velocity_bit::PITCH, 1.0f32.to_bits());
    options.set(velocity_bit::NOTE, 0);
    options.set(velocity_bit::ENVELOPE, 0);
    VelocityRegion {
        wave,
        options,
        envelope: Some(Envelope {
            attack: 127,
            decay: 127,
            sustain: 127,
            hold: 0,
            release: 100,
        }),
    }
}

fn single<T>(item: T) -> RegionTable<T> {
    RegionTable {
        layout: Layout::Direct,
        regions: Shared {
            entries: vec![Some(0)],
            items: vec![item],
        },
    }
}

fn bank() -> Result<Vec<u8>, String> {
    let instrument = Instrument {
        keys: RegionTable {
            layout: Layout::Range(vec![63, 127]),
            regions: Shared {
                entries: vec![Some(0), Some(1)],
                items: vec![
                    KeyRegion {
                        velocities: single(region(0, 71)),
                    },
                    KeyRegion {
                        velocities: single(region(1, 71)),
                    },
                ],
            },
        },
    };
    let mut bank = Bank {
        header: header(b"CBNK", 0x0100_0100, 0x20, &[type_id::BANK_INFO_BLOCK]),
        instruments: Shared {
            entries: vec![Some(0)],
            items: vec![instrument],
        },
        waves: (0..2)
            .map(|index| WaveRef {
                archive: ItemId::new(item_type::WAVE_ARCHIVE, 0),
                index,
            })
            .collect(),
    };
    let bytes = bank.to_bytes().map_err(err)?;
    bank = Bank::from_bytes(&bytes).map_err(err)?;
    bank.to_bytes().map_err(err)
}

fn bytecode() -> Result<Vec<u8>, String> {
    let plain = |command| Event::new(command);
    let note = |key, gate| {
        plain(Command::Note {
            key,
            velocity: 100,
            gate: Arg::varlen(gate),
        })
    };
    let wait = |ticks| plain(Command::Wait(Arg::varlen(ticks)));
    let control = |op, value| {
        plain(Command::Control {
            op,
            value: Arg::U8(value),
            time: None,
        })
    };
    let pan_sweep = Event {
        time_mode: Some(TimeMode::Time),
        ..plain(Command::Control {
            op: 0xc0,
            value: Arg::U8(0),
            time: Some(Arg::S16(96)),
        })
    };
    let events = [
        plain(Command::AllocTrack(0x0001)),
        control(0xb0, 48),
        plain(Command::Control16 {
            op: 0xe1,
            value: Arg::S16(120),
        }),
        control(0xc1, 127),
        plain(Command::Program(Arg::varlen(0))),
        note(60, 48),
        wait(48),
        note(64, 48),
        wait(48),
        note(67, 48),
        wait(48),
        pan_sweep,
        note(72, 96),
        wait(96),
        plain(Command::Fin),
    ];
    let mut w = Writer::new(Endian::Big);
    for e in &events {
        encode(e, &mut w).map_err(err)?;
    }
    Ok(w.into_inner())
}

fn sequence() -> Result<Vec<u8>, String> {
    let mut seq = Sequence {
        header: header(
            b"CSEQ",
            0x0100_0000,
            0x40,
            &[type_id::SEQ_DATA_BLOCK, type_id::SEQ_LABEL_BLOCK],
        ),
        data: pad_data(bytecode()?),
        labels: vec![Label {
            type_id: type_id::SAMPLE_DATA,
            reserved: 0,
            offset: 0,
            name: b"SEQ_SHORT".to_vec(),
        }],
        label_padding: vec![],
    };
    let labl = seq.to_bytes().map_err(err)?.len() - seq.data.len() - 0x48;
    seq.label_padding = vec![0; labl.next_multiple_of(0x20) - labl];
    seq.to_bytes().map_err(err)
}

fn options(values: &[(u32, u32)]) -> OptionParams {
    let mut o = OptionParams::default();
    for &(bit, value) in values {
        o.set(bit, value);
    }
    o
}

fn archive(seq: Vec<u8>, bank: Vec<u8>, warc: Vec<u8>) -> Result<Vec<u8>, String> {
    let sound = ItemId::new(item_type::SOUND, 0);
    let bank_id = ItemId::new(item_type::BANK, 0);
    let player = ItemId::new(item_type::PLAYER, 0);
    let strg = Strg::new(&[
        (b"SEQ_SHORT", sound),
        (b"BANK_SINE", bank_id),
        (b"PLAYER_MAIN", player),
    ])
    .map_err(err)?;
    let internal = || FileInfo {
        location: FileLocation::Internal(SizedReference::new(type_id::SAMPLE_DATA, 0, 0)),
        location_reserved: 0,
        options: OptionParams::default(),
        tail: vec![],
    };
    let mut info = Info {
        sounds: vec![SoundInfo {
            file_id: 0,
            player_id: player,
            volume: 127,
            remote_filter: 0,
            reserved: 0,
            detail_reserved: 0,
            options: options(&[(0, 0)]),
            sound_3d: None,
            detail: SoundDetail::Sequence(SequenceSoundInfo {
                bank_table_type: type_id::BYTE_TABLE,
                banks: vec![bank_id],
                alloc_track_flags: 0x0001,
                options: options(&[(0, 0), (1, 64)]),
            }),
            tail: vec![],
        }],
        sound_groups: vec![],
        banks: vec![BankInfo {
            file_id: 1,
            table_type: type_id::BYTE_TABLE,
            wave_archives: Some(vec![ItemId::new(item_type::WAVE_ARCHIVE, 0)]),
            options: options(&[(0, 1)]),
            tail: vec![],
        }],
        wave_archives: vec![SimpleInfo {
            fields: [2, 0],
            options: OptionParams::default(),
            tail: vec![],
        }],
        groups: vec![],
        players: vec![SimpleInfo {
            fields: [1],
            options: options(&[(0, 2)]),
            tail: vec![],
        }],
        files: vec![internal(), internal(), internal()],
        archive_player: [4u16, 16, 0, 0, 0, 4, 4, 0, 0, 0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect(),
    };
    let mut w = Writer::new(Endian::Little);
    info.write(&mut w).map_err(err)?;
    let len = w.pos();
    info.archive_player.resize(
        info.archive_player.len() + len.next_multiple_of(0x20) - len,
        0,
    );
    let archive = SoundArchive::from_parts(
        header(
            b"CSAR",
            0x0200_0000,
            0x40,
            &[
                type_id::STRG_BLOCK,
                type_id::INFO_BLOCK,
                type_id::FILE_BLOCK,
            ],
        ),
        Some(strg),
        info,
        FileBlock::from_files(vec![Some(seq), Some(bank), Some(warc)]),
    )
    .map_err(err)?;
    let bytes = archive.to_bytes().map_err(err)?;
    let back = SoundArchive::from_bytes(&bytes).map_err(err)?;
    if back.to_bytes().map_err(err)? != bytes {
        return Err("the archive does not write back identically".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_is_reproducible() {
        assert_eq!(build().unwrap(), build().unwrap());
    }

    #[test]
    fn sine_is_symmetric() {
        let s = sine();
        assert_eq!(s[0], 0);
        assert_eq!(s[PERIOD / 4], AMPLITUDE as i16);
        assert_eq!(s[PERIOD / 4 + PERIOD / 2], -AMPLITUDE as i16);
    }

    #[test]
    fn dsp_encoder_is_close() {
        let samples = sine();
        let (bytes, _, decoded) = encode_dsp(&samples);
        assert_eq!(bytes.len(), FRAMES / 14 * 8);
        let mut ours = Vec::new();
        let (mut h1, mut h2) = (0i64, 0i64);
        let mut worst = 0;
        for (frame, chunk) in bytes.chunks(8).zip(samples.chunks(14)) {
            let (c1, c2) = COEFFICIENTS[usize::from(frame[0] >> 4)];
            let scale = frame[0] & 0xf;
            for (i, &x) in chunk.iter().enumerate() {
                let byte = frame[1 + i / 2];
                let nib = if i % 2 == 0 { byte >> 4 } else { byte & 0xf };
                let nib = i64::from(nib as i8) - if nib >= 8 { 16 } else { 0 };
                let v = (((nib << scale) * 2048 + 1024 + i64::from(c1) * h1 + i64::from(c2) * h2)
                    >> 11)
                    .clamp(-32768, 32767);
                worst = worst.max((v - i64::from(x)).abs());
                ours.push(v as i16);
                h2 = h1;
                h1 = v;
            }
        }
        assert!(worst < AMPLITUDE / 64, "worst error {worst}");
        assert_eq!(ours, decoded);
    }

    #[test]
    fn stream_matches_wave() {
        let stream = Stream::from_bytes(&stream().unwrap()).unwrap();
        let (bytes, _, decoded) = encode_dsp(&sine());
        let blocks: Vec<u8> = (0..stream.info.block_count)
            .flat_map(|i| stream.block(i, 0).unwrap().to_vec())
            .collect();
        assert_eq!(blocks, bytes);
        for (i, entry) in stream.seek.iter().enumerate().skip(1) {
            let at = i * STREAM_BLOCK_SAMPLES;
            assert_eq!(
                (entry.history1, entry.history2),
                (decoded[at - 1], decoded[at - 2])
            );
        }
    }
}
