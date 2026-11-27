//! Stream decoding, looping and seeking on the synthetic stream; needs no corpus.

use sarkit_codec::{DspDecoder, DspHistory};
use sarkit_engine::{Engine, EngineConfig, MemoryStream, PlayOptions, StreamReader};
use sarkit_format::wav::AdpcmInfo;
use sarkit_format::{SoundArchive, Stream};

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../tests/fixtures/synthetic/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(path).unwrap()
}

/// The synthetic stream with its loop starting at `loop_start`.
fn stream(loop_start: u32) -> Stream {
    let mut s = Stream::from_bytes(&fixture("sine.bcstm")).unwrap();
    s.info.loop_start = loop_start;
    s
}

/// Channel 0 decoded in one pass over every block.
fn reference(s: &Stream) -> Vec<i16> {
    let AdpcmInfo::Dsp(d) = &s.channels[0] else {
        panic!("not DSP");
    };
    let data: Vec<u8> = (0..s.info.block_count)
        .flat_map(|b| s.block(b, 0).unwrap().to_vec())
        .collect();
    let history = DspHistory {
        history1: d.context.history1,
        history2: d.context.history2,
    };
    DspDecoder::new(d.coefficients, history)
        .decode(&data, s.info.loop_end as usize)
        .unwrap()
}

/// The sample played at step `k` from `from`, wrapping into the loop.
fn expected(r: &[i16], s: &Stream, from: u32, k: u32) -> i16 {
    let (start, end) = (s.info.loop_start, s.info.loop_end);
    let mut p = from + k;
    if p >= end {
        p = start + (p - end) % (end - start);
    }
    r[p as usize]
}

fn read(reader: &mut StreamReader, n: usize) -> Vec<i16> {
    (0..n).map(|_| reader.next().unwrap()[0]).collect()
}

#[test]
fn loop_seam_is_seamless() {
    // Loop starts mid-block, so the jump needs the seek entry and a partial block.
    for loop_start in [0, 448, 1000] {
        let s = stream(loop_start);
        let r = reference(&s);
        let len = s.info.loop_end;
        let mut reader = StreamReader::new(Box::new(MemoryStream::new(s.clone())), &[0]).unwrap();
        let got = read(&mut reader, 3 * len as usize);
        for (k, &v) in got.iter().enumerate() {
            assert_eq!(
                v,
                expected(&r, &s, 0, k as u32),
                "loop {loop_start} sample {k}"
            );
        }
    }
}

#[test]
fn seeking_matches_decoding_from_the_start() {
    let s = stream(1000);
    let r = reference(&s);
    let len = s.info.loop_end;
    let mut reader = StreamReader::new(Box::new(MemoryStream::new(s.clone())), &[0]).unwrap();
    for p in [0, 1, 13, 14, 447, 448, 449, 999, 1000, 1500, len - 1, len] {
        reader.seek(p);
        assert_eq!(reader.position(), p);
        let got = read(&mut reader, 700);
        for (k, &v) in got.iter().enumerate() {
            assert_eq!(v, expected(&r, &s, p, k as u32), "seek {p} sample {k}");
        }
    }
}

#[test]
fn unlooped_stream_ends() {
    let mut s = stream(0);
    s.info.loop_flag = 0;
    let len = s.info.loop_end as usize;
    let mut reader = StreamReader::new(Box::new(MemoryStream::new(s)), &[0]).unwrap();
    assert_eq!((0..).map_while(|_| reader.next()).count(), len);
}

#[test]
fn engine_plays_a_looping_stream_without_clicks() {
    let s = stream(1000);
    let r = reference(&s);
    let ar = SoundArchive::from_bytes(&fixture("synthetic.bcsar")).unwrap();
    let config = EngineConfig {
        sample_rate: s.info.sample_rate,
        master: None,
        ..EngineConfig::default()
    };
    let mut e = Engine::new(ar, config);
    let h = e
        .play_stream(
            Box::new(MemoryStream::new(s.clone())),
            PlayOptions::default(),
        )
        .unwrap();
    let frames = 3 * s.info.loop_end as usize;
    let mut out = vec![0.0; frames * 2];
    for block in out.chunks_mut(2 * 251) {
        e.render(block);
    }
    assert!(e.is_active(h));
    // At the stream's own rate every output frame is one sample times a fixed gain per side.
    let gains = [0, 1].map(|c| out[2 * 100 + c] / f32::from(r[100]));
    for k in 0..frames {
        let v = f32::from(expected(&r, &s, 0, k as u32));
        for c in 0..2 {
            assert!((out[2 * k + c] - v * gains[c]).abs() < 1e-6, "frame {k}");
        }
    }

    e.seek(h, 1200);
    assert_eq!(e.stream_position(h), Some(1202));
    e.stop(h, 0);
    assert!(!e.is_active(h));
}

const MULTI_LEN: usize = 4000;

/// A PCM16 stream of three one-channel tracks, each a different tone, panned left, centre and right.
fn three_tracks() -> Stream {
    use sarkit_format::stm::Track;
    let mut s = stream(0);
    let channel = |period: usize| -> Vec<u8> {
        let mut bytes: Vec<u8> = (0..MULTI_LEN)
            .flat_map(|i| {
                let v: i16 = if (i / period) % 2 == 0 { 6000 } else { -6000 };
                v.to_le_bytes()
            })
            .collect();
        bytes.resize(bytes.len().next_multiple_of(0x20), 0);
        bytes
    };
    let size = (MULTI_LEN * 2) as u32;
    let padded = size.next_multiple_of(0x20);
    let mut data = vec![0; 0x20];
    for period in [7, 19, 53] {
        data.extend(channel(period));
    }
    let info = &mut s.info;
    info.encoding = 1;
    info.loop_flag = 0;
    info.channel_count = 3;
    info.loop_start = 0;
    info.loop_end = MULTI_LEN as u32;
    info.block_count = 1;
    info.block_size = padded;
    info.block_samples = MULTI_LEN as u32;
    info.last_block_size = size;
    info.last_block_samples = MULTI_LEN as u32;
    info.last_block_padded_size = padded;
    info.seek_size = 0;
    info.sample_offset = 0x20;
    let track = |volume, pan, c| Track {
        volume,
        pan,
        reserved: 0,
        channels: vec![c],
    };
    s.tracks = Some(vec![track(127, 0, 0), track(100, 64, 1), track(60, 127, 2)]);
    s.channels = vec![AdpcmInfo::None { type_id: 0 }; 3];
    s.seek = Vec::new();
    s.data = data;
    s
}

fn play_multi(mask: Option<u32>, mute: u32) -> Vec<f32> {
    let s = three_tracks();
    let ar = SoundArchive::from_bytes(&fixture("synthetic.bcsar")).unwrap();
    let config = EngineConfig {
        sample_rate: s.info.sample_rate,
        master: None,
        ..EngineConfig::default()
    };
    let mut e = Engine::new(ar, config);
    let options = PlayOptions {
        note_mask: mask,
        ..PlayOptions::default()
    };
    let h = e
        .play_stream(Box::new(MemoryStream::new(s)), options)
        .unwrap();
    e.set_track_mute(h, mute, sarkit_engine::TrackMute::Stop);
    let mut out = vec![0.0; MULTI_LEN * 2];
    e.render(&mut out);
    out
}

#[test]
fn three_track_stream_mixes_and_mutes_per_track() {
    let all = play_multi(None, 0);
    let single: Vec<Vec<f32>> = (0..3).map(|t| play_multi(Some(1 << t), 0)).collect();
    // Track 0 is hard left and track 2 hard right; track 1 is near the centre.
    assert!(single[0].iter().skip(1).step_by(2).all(|&r| r.abs() < 1e-6));
    assert!(single[2].iter().step_by(2).all(|&l| l.abs() < 1e-6));
    let level = |b: &[f32]| b.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    let full = 6000.0 / 32768.0 * EngineConfig::default().master_gain;
    assert!((level(&single[0]) - full).abs() < 1e-4);
    assert!((level(&single[2]) - full * 60.0 / 127.0).abs() < 1e-4);
    for (k, &v) in all.iter().enumerate() {
        let sum: f32 = single.iter().map(|s| s[k]).sum();
        assert!((v - sum).abs() < 1e-6, "sample {k}");
    }
    for t in 0..3 {
        let muted = play_multi(None, 1 << t);
        for (k, &v) in muted.iter().enumerate() {
            let rest: f32 = (0..3).filter(|&o| o != t).map(|o| single[o][k]).sum();
            assert!((v - rest).abs() < 1e-6, "mute {t} sample {k}");
        }
    }
}

#[test]
fn archive_track_allocation_picks_the_tracks() {
    let dir = sarkit_testkit::require_corpus!();
    let ar = SoundArchive::from_bytes(&std::fs::read(dir.join("TetrisAxis/simple.bcsar")).unwrap())
        .unwrap();
    let s = three_tracks();
    let bytes = s.to_bytes().unwrap();
    let render = |name: &str, path: &str| {
        let mut files = sarkit_engine::MemorySource::new();
        files.insert(path, bytes.clone());
        let config = EngineConfig {
            sample_rate: s.info.sample_rate,
            master: None,
            ..EngineConfig::default()
        };
        let mut e = Engine::new(&ar, config);
        e.set_file_source(Box::new(files));
        let (index, info) = e.archive().sound_by_name(name).unwrap();
        let volume = f32::from(info.volume) / 127.0;
        e.play(index).unwrap();
        let mut out = vec![0.0; MULTI_LEN * 2];
        e.render(&mut out);
        (out, volume)
    };
    // The archive's volume byte scales the sound.
    let same = |(got, volume): (Vec<f32>, f32), want: Vec<f32>| {
        assert_eq!(got.len(), want.len());
        for (g, w) in got.iter().zip(&want) {
            assert!((g - w * volume).abs() <= 1e-6, "{g} {w} {volume}");
        }
    };
    // `STRM_MARIOKART` allocates track 0 only and `STRM_MULTI_TRACK` tracks 0 to 2.
    same(
        render("STRM_MARIOKART", "stream/STRM_MARIOKART.bcstm"),
        play_multi(Some(1), 0),
    );
    same(
        render("STRM_MULTI_TRACK", "stream/STRM_MULTI_TRACK.bcstm"),
        play_multi(Some(7), 0),
    );
}

/// A tone that does not repeat within the loop, so a wrong jump shows.
fn tone(len: usize) -> Vec<i16> {
    (0..len)
        .map(|i| ((i * 7919 % 4001) as i32 - 2000) as i16 * 8)
        .collect()
}

#[test]
fn built_pcm_stream_plays_the_source_loop() {
    use sarkit_format::stm::StreamSpec;
    use sarkit_format::wav::Codec;
    let (a, b) = (tone(9000), tone(9001)[1..].to_vec());
    let spec = StreamSpec::new(vec![&a, &b], Codec::Pcm16, 32000).looped(1000, 9000);
    let built = Stream::build(&spec).unwrap();
    let s = Stream::from_bytes(&built.to_bytes().unwrap()).unwrap();
    assert_eq!(s.info.loop_start % s.info.block_samples, 0);
    let mut reader = StreamReader::new(Box::new(MemoryStream::new(s)), &[0, 1]).unwrap();
    for p in 0..30_000usize {
        let src = if p < 9000 {
            p
        } else {
            1000 + (p - 9000) % 8000
        };
        let frame = reader.next().unwrap();
        assert_eq!(frame, [a[src], b[src]], "sample {p}");
    }
}

#[test]
fn built_dsp_stream_loops_seamlessly() {
    use sarkit_format::stm::StreamSpec;
    use sarkit_format::wav::Codec;
    let a = tone(40_000);
    let spec = StreamSpec::new(vec![&a], Codec::DspAdpcm, 32000).looped(5000, 40_000);
    let s = Stream::build(&spec).unwrap();
    let s = Stream::from_bytes(&s.to_bytes().unwrap()).unwrap();
    let r = reference(&s);
    let len = s.info.loop_end;
    let mut reader = StreamReader::new(Box::new(MemoryStream::new(s.clone())), &[0]).unwrap();
    let got = read(&mut reader, 3 * len as usize);
    for (k, &v) in got.iter().enumerate() {
        assert_eq!(v, expected(&r, &s, 0, k as u32), "sample {k}");
    }
}

#[test]
fn last_block_may_end_mid_frame() {
    use sarkit_format::stm::StreamSpec;
    use sarkit_format::wav::Codec;
    let a = tone(14336 + 1003);
    let s = Stream::build(&StreamSpec::new(vec![&a], Codec::DspAdpcm, 32000)).unwrap();
    let s = Stream::from_bytes(&s.to_bytes().unwrap()).unwrap();
    // 1003 samples are 71 frames and 9 samples, which end 5 bytes into the last frame.
    assert_eq!(s.info.last_block_size, 71 * 8 + 6);
    let AdpcmInfo::Dsp(d) = &s.channels[0] else {
        panic!("not DSP");
    };
    let mut data: Vec<u8> = (0..2)
        .flat_map(|b| s.block(b, 0).unwrap().to_vec())
        .collect();
    data.resize(sarkit_codec::dsp::frame_bytes(a.len()), 0);
    let want = DspDecoder::new(d.coefficients, DspHistory::default())
        .decode(&data, a.len())
        .unwrap();
    let mut reader = StreamReader::new(Box::new(MemoryStream::new(s)), &[0]).unwrap();
    assert_eq!(read(&mut reader, a.len()), want);
    assert!(reader.next().is_none());
    assert!(reader.error().is_none());
}
