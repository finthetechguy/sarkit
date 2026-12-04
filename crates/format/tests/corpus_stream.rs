//! Every loose stream in the corpus writes back byte-identical, and rebuilding it from its decoded
//! samples gives the same layout.

use sarkit_codec::{ByteOrder, DspDecoder, DspHistory, pcm};
use sarkit_format::Stream;
use sarkit_format::stm::{StreamInfo, StreamSpec};
use sarkit_format::wav::{AdpcmInfo, Codec};
use sarkit_testkit::{files_with_ext, loose_streams, require_corpus};

#[test]
fn corpus_streams_round_trip() {
    let dir = require_corpus!();
    let mut failures = Vec::new();
    let mut count = 0;
    for path in loose_streams(&dir) {
        count += 1;
        let bytes = std::fs::read(&path).unwrap();
        match Stream::from_bytes(&bytes) {
            Ok(s) => assert_eq!(s.to_bytes().unwrap(), bytes, "{}", path.display()),
            Err(e) => failures.push(format!("{}: {e}", path.display())),
        }
    }
    eprintln!("{count} streams");
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Channel `ch` decoded from the start through every block, up to the loop end.
fn decode(s: &Stream, ch: u8) -> Option<Vec<i16>> {
    let codec = s.codec()?;
    let mut data = Vec::new();
    for b in 0..s.info.block_count {
        data.extend_from_slice(s.block(b, ch)?);
    }
    let n = s.info.loop_end as usize;
    // The last block may end part way through a frame.
    data.resize(data.len().max(codec.data_size(s.info.loop_end)), 0);
    match (codec, s.channels.get(usize::from(ch))?) {
        (Codec::Pcm8, _) => pcm::decode_pcm8(&data, n).ok(),
        (Codec::Pcm16, _) => pcm::decode_pcm16(&data, ByteOrder::Little, n).ok(),
        (Codec::DspAdpcm, AdpcmInfo::Dsp(d)) => {
            let history = DspHistory {
                history1: d.context.history1,
                history2: d.context.history2,
            };
            DspDecoder::new(d.coefficients, history)
                .decode(&data, n)
                .ok()
        }
        _ => None,
    }
}

#[test]
fn corpus_streams_rebuild_with_the_same_layout() {
    let dir = require_corpus!();
    let mut failures = Vec::new();
    let mut same = 0;
    for path in loose_streams(&dir) {
        let what = path.display().to_string();
        let s = Stream::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
        let Some(codec) = s.codec() else {
            continue;
        };
        let Some(channels) = (0..s.info.channel_count)
            .map(|c| decode(&s, c))
            .collect::<Option<Vec<_>>>()
        else {
            failures.push(format!("{what}: does not decode"));
            continue;
        };
        let mut spec = StreamSpec::new(
            channels.iter().map(Vec::as_slice).collect(),
            codec,
            s.info.sample_rate,
        );
        if s.looped() {
            spec = spec.looped(s.info.loop_start, s.info.loop_end);
        }
        spec.version = s.header.version;
        spec.original_loop = s.info.original_loop;
        // Version 2.0 streams store no loop tail.
        spec.loop_tail = s.header.version >= 0x0201_0000;
        spec.tracks = s.tracks.clone();
        spec.block_bytes = s.info.block_size;
        spec.align_loop = false;
        let built = match Stream::build(&spec).and_then(|b| b.to_bytes()) {
            Ok(b) => Stream::from_bytes(&b).unwrap(),
            Err(e) => {
                failures.push(format!("{what}: {e}"));
                continue;
            }
        };
        let kinds = |x: &Stream| {
            x.channels
                .iter()
                .map(core::mem::discriminant)
                .collect::<Vec<_>>()
        };
        let mut problems = Vec::new();
        if built.header != s.header {
            problems.push("header");
        }
        if built.info != s.info {
            problems.push("stream info");
        }
        if built.tracks != s.tracks || kinds(&built) != kinds(&s) {
            problems.push("tracks or channels");
        }
        if built.seek.len() != s.seek.len() || built.data.len() != s.data.len() {
            problems.push("seek or data size");
        }
        if matches!(codec, Codec::Pcm8 | Codec::Pcm16) && built.data != s.data {
            problems.push("PCM samples");
        }
        if problems.is_empty() {
            same += 1;
        } else {
            failures.push(format!("{what}: {}", problems.join(", ")));
        }
    }
    eprintln!("{same} streams rebuild with the same layout");
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn corpus_checksums_match_and_rebuild() {
    let dir = require_corpus!();
    let mut failures = Vec::new();
    let mut count = 0;
    for path in files_with_ext(&dir, &["bfstm"]) {
        let what = path.display().to_string();
        let Ok(s) = Stream::from_bytes(&std::fs::read(&path).unwrap()) else {
            continue;
        };
        if s.info.extra.is_none() {
            continue;
        }
        count += 1;
        if s.checksum().unwrap() != s.info.extra {
            failures.push(format!("{what}: checksum differs"));
            continue;
        }
        let (Some(codec), Some(channels)) = (
            s.codec(),
            (0..s.info.channel_count)
                .map(|c| decode(&s, c))
                .collect::<Option<Vec<_>>>(),
        ) else {
            failures.push(format!("{what}: does not decode"));
            continue;
        };
        let mut spec = StreamSpec::new(
            channels.iter().map(Vec::as_slice).collect(),
            codec,
            s.info.sample_rate,
        );
        if s.looped() {
            spec = spec.looped(s.info.loop_start, s.info.loop_end);
        }
        spec.flavor = s.header.flavor().unwrap();
        spec.version = s.header.version;
        spec.original_loop = s.info.original_loop;
        spec.tracks = s.tracks.clone();
        spec.block_bytes = s.info.block_size;
        spec.align_loop = false;
        let built = Stream::build(&spec).unwrap();
        let back = Stream::from_bytes(&built.to_bytes().unwrap()).unwrap();
        if back.info.extra.is_none() || back.checksum().unwrap() != back.info.extra {
            failures.push(format!("{what}: rebuilt checksum is wrong"));
        }
        let kinds = |x: &Stream| {
            x.header
                .blocks
                .iter()
                .map(|b| b.reference.type_id)
                .collect::<Vec<_>>()
        };
        // REGN blocks are not built, so streams with regions are skipped.
        if s.regions.is_some() {
            continue;
        }
        let mut problems = Vec::new();
        if kinds(&back) != kinds(&s) {
            problems.push("blocks");
        }
        let info = |x: &Stream| StreamInfo {
            extra: None,
            ..x.info
        };
        if info(&back) != info(&s) {
            problems.push("stream info");
        }
        if back.seek.len() != s.seek.len() || back.data.len() != s.data.len() {
            problems.push("seek or data size");
        }
        if matches!(codec, Codec::Pcm8 | Codec::Pcm16) && back.data != s.data {
            problems.push("PCM samples");
        }
        if !problems.is_empty() {
            failures.push(format!("{what}: rebuilt {}", problems.join(", ")));
        }
    }
    eprintln!("{count} streams with a checksum");
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
