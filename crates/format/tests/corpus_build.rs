//! Rebuilding every corpus wave from its decoded samples gives the same layout, and rebuilding
//! every wave archive from its waves gives the same bytes.

use sarkit_codec::{ByteOrder, DspDecoder, DspHistory, ImaDecoder, ImaState, pcm};
use sarkit_format::common::Flavor;
use sarkit_format::wav::{AdpcmInfo, Codec, LOOP_TAIL, WaveSpec};
use sarkit_format::{FileKind, SoundArchive, Wave, WaveArchive};
use sarkit_testkit::{archives, loose_waves, require_corpus};

/// Decodes `count` samples of a channel, which may run past the loop end.
fn decode(wave: &Wave, ch: usize, count: usize) -> Option<Vec<i16>> {
    let start = wave.channels[ch].sample_offset as usize;
    let data = wave.data.get(start..)?;
    match (wave.codec()?, wave.channels[ch].adpcm) {
        (Codec::Pcm8, _) => pcm::decode_pcm8(data, count).ok(),
        (Codec::Pcm16, _) => pcm::decode_pcm16(data, ByteOrder::Little, count).ok(),
        (Codec::DspAdpcm, AdpcmInfo::Dsp(d)) => DspDecoder::new(
            d.coefficients,
            DspHistory {
                history1: d.context.history1,
                history2: d.context.history2,
            },
        )
        .decode(data, count)
        .ok(),
        (Codec::ImaAdpcm, AdpcmInfo::Ima(i)) => ImaDecoder::new(ImaState {
            predictor: i.context.data,
            step_index: i.context.index,
        })
        .decode(data, count)
        .ok(),
        _ => None,
    }
}

/// Bytes a channel takes for `samples` samples.
fn channel_size(codec: Codec, samples: usize) -> usize {
    codec.data_size(samples as u32)
}

#[derive(Default)]
struct Tally {
    same: usize,
    unusual_tail: usize,
    failures: Vec<String>,
}

fn check_wave(bytes: &[u8], what: &str, t: &mut Tally) {
    let wave = Wave::from_bytes(bytes).unwrap();
    let Some(codec) = wave.codec() else {
        return;
    };
    let end = wave.loop_end as usize;
    let last = wave.channels.len() - 1;
    let stored = wave.data.len() - wave.channels[last].sample_offset as usize;
    let tail = wave.looped() && stored > channel_size(codec, end);
    if tail && stored != channel_size(codec, end + LOOP_TAIL) {
        t.unusual_tail += 1;
        return;
    }
    let mut channels = Vec::new();
    for ch in 0..wave.channels.len() {
        let Some(samples) = decode(&wave, ch, end) else {
            t.failures
                .push(format!("{what}: channel {ch} does not decode"));
            return;
        };
        channels.push(samples);
    }
    let mut spec = WaveSpec::new(
        channels.iter().map(Vec::as_slice).collect(),
        codec,
        wave.sample_rate,
    );
    if wave.looped() {
        spec = spec.looped(wave.loop_start, wave.loop_end);
    }
    spec.version = wave.header.version;
    spec.original_loop_start = wave.original_loop_start;
    spec.loop_tail = tail;
    let built = match Wave::build(&spec) {
        Ok(w) => w,
        Err(e) => {
            t.failures.push(format!("{what}: {e}"));
            return;
        }
    };
    let built = Wave::from_bytes(&built.to_bytes().unwrap()).unwrap();
    let offsets = |w: &Wave| {
        w.channels
            .iter()
            .map(|c| c.sample_offset)
            .collect::<Vec<_>>()
    };
    let mut problems = Vec::new();
    if built.header != wave.header {
        problems.push("header");
    }
    if (built.encoding, built.loop_flag, built.sample_rate)
        != (wave.encoding, wave.loop_flag, wave.sample_rate)
        || (built.loop_start, built.loop_end, built.original_loop_start)
            != (wave.loop_start, wave.loop_end, wave.original_loop_start)
    {
        problems.push("info fields");
    }
    if offsets(&built) != offsets(&wave) || built.data.len() != wave.data.len() {
        problems.push("layout");
    }
    let kinds = |w: &Wave| {
        w.channels
            .iter()
            .map(|c| core::mem::discriminant(&c.adpcm))
            .collect::<Vec<_>>()
    };
    if kinds(&built) != kinds(&wave) {
        problems.push("ADPCM info kind");
    }
    if matches!(codec, Codec::Pcm8 | Codec::Pcm16) && built.data != wave.data {
        problems.push("PCM samples");
    }
    if problems.is_empty() {
        t.same += 1;
    } else {
        t.failures.push(format!("{what}: {}", problems.join(", ")));
    }
}

#[test]
fn corpus_waves_rebuild_with_the_same_layout() {
    let dir = require_corpus!();
    let mut t = Tally::default();
    let mut archives_same = 0;
    for path in archives(&dir) {
        let archive = SoundArchive::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
        for id in 0..archive.info().files.len() as u32 {
            let Ok(data) = archive.file_data(id) else {
                continue;
            };
            if data.len() < 4
                || FileKind::from_magic(data[..4].try_into().unwrap())
                    != Some(FileKind::WaveArchive)
            {
                continue;
            }
            let war = WaveArchive::from_bytes(data).unwrap();
            let what = format!("{} file {id}", path.display());
            if war.waves.iter().all(Option::is_some) {
                let rebuilt =
                    WaveArchive::build(Flavor::Ctr, war.waves.iter().flatten().cloned().collect());
                if rebuilt.to_bytes().unwrap() == data {
                    archives_same += 1;
                } else {
                    t.failures.push(format!("{what}: wave archive differs"));
                }
            }
            for (i, wave) in war.waves.iter().enumerate() {
                if let Some(bytes) = wave {
                    check_wave(bytes, &format!("{what} wave {i}"), &mut t);
                }
            }
        }
    }
    for path in loose_waves(&dir) {
        check_wave(
            &std::fs::read(&path).unwrap(),
            &path.display().to_string(),
            &mut t,
        );
    }
    eprintln!(
        "{} waves rebuild with the same layout, {} skipped for an unusual loop tail; \
         {archives_same} wave archives rebuild byte-identical",
        t.same, t.unusual_tail
    );
    assert!(t.same > 0);
    assert!(
        t.failures.is_empty(),
        "{} failures:\n{}",
        t.failures.len(),
        t.failures[..t.failures.len().min(40)].join("\n")
    );
}
