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
