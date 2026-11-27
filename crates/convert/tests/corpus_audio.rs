//! Every AIFF and WAV of the sample project reads, and each loop of a file the project uses
//! matches the compiled wave, whose loop start moves forward to a multiple of 896 samples,
//! repeating a short loop. A stream source's loop start moves forward to the next block instead.

use sarkit_codec::{DspDecoder, DspHistory};
use sarkit_convert::audio::{self, Audio};
use sarkit_format::stm::{BLOCK_BYTES, block_samples};
use sarkit_format::wav::{AdpcmInfo, Codec};
use sarkit_format::{FileKind, SoundArchive, Stream, Wave, WaveArchive};
use sarkit_testkit::{files_with_ext, loose_streams, require_corpus};

/// Every DSP wave of the archive, decoded from the start.
fn compiled_waves(archive: &SoundArchive) -> Vec<(Wave, Vec<i16>)> {
    let mut out = Vec::new();
    for id in 0..archive.info().files.len() as u32 {
        let Ok(data) = archive.file_data(id) else {
            continue;
        };
        if FileKind::from_magic(data[..4].try_into().unwrap()) != Some(FileKind::WaveArchive) {
            continue;
        }
        for wave in WaveArchive::from_bytes(data)
            .unwrap()
            .waves
            .iter()
            .flatten()
        {
            let wave = Wave::from_bytes(wave).unwrap();
            let AdpcmInfo::Dsp(d) = wave.channels[0].adpcm else {
                continue;
            };
            let history = DspHistory {
                history1: d.context.history1,
                history2: d.context.history2,
            };
            let pcm = DspDecoder::new(d.coefficients, history)
                .decode(wave.samples(0).unwrap(), wave.loop_end as usize)
                .unwrap();
            out.push((wave, pcm));
        }
    }
    out
}

/// A file name up to its first dot.
fn stem(name: &str) -> &str {
    name.split('.').next().unwrap_or_default()
}

/// File names that the project's sound set and banks point at.
fn referenced_files(project: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    for path in files_with_ext(project, &["csst", "cbnk"]) {
        let text = String::from_utf8_lossy(&std::fs::read(path).unwrap()).into_owned();
        for part in text.split("<FilePath>").skip(1) {
            let file = part.split("</FilePath>").next().unwrap_or_default();
            out.push(
                file.rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default()
                    .to_string(),
            );
        }
    }
    out
}

/// Signal to error ratio in dB over the first `n` samples.
fn snr(a: &[i16], b: &[i16], n: usize) -> f64 {
    let (mut s, mut e) = (0.0, 0.0);
    for (x, y) in a.iter().zip(b).take(n) {
        let (x, y) = (f64::from(*x), f64::from(*y));
        s += x * x;
        e += (x - y) * (x - y);
    }
    10.0 * (s / e.max(1.0)).log10()
}

#[test]
fn sample_project_audio_reads_with_its_loops() {
    let dir = require_corpus!();
    let project = dir.join("NW4C_Sample/simple");
    let archive = dir.join("TetrisAxis/simple.bcsar");
    if !project.is_dir() || !archive.is_file() {
        eprintln!("skipped: the sample project is not in the corpus");
        return;
    }
    let archive = SoundArchive::from_bytes(&std::fs::read(archive).unwrap()).unwrap();
    let compiled = compiled_waves(&archive);
    let used = referenced_files(&project);
    let streams: Vec<(String, Option<(u32, u32)>)> = loose_streams(&dir)
        .map(|p| {
            let s = Stream::from_bytes(&std::fs::read(&p).unwrap()).unwrap();
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            let looped = s.looped().then_some((s.info.loop_start, s.info.loop_end));
            (stem(&name).to_string(), looped)
        })
        .collect();
    let mut stream_checked = 0;
    let (mut read, mut matched, mut looped) = (0, 0, 0);
    let mut failures = Vec::new();
    for path in files_with_ext(&project, &["aiff", "aif", "wav"]) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let audio: Audio = match audio::read(&std::fs::read(&path).unwrap()) {
            Ok(a) => a,
            Err(e) => {
                failures.push(format!("{name}: {e}"));
                continue;
            }
        };
        read += 1;
        let pcm = &audio.channels[0];
        let candidates: Vec<(f64, &Wave)> = compiled
            .iter()
            .filter(|(w, _)| w.sample_rate == audio.sample_rate)
            .map(|(w, p)| {
                let n = (w.loop_start.max(w.loop_end.min(2000)) as usize).min(pcm.len());
                (snr(pcm, p, n), w)
            })
            .filter(|c| c.0 > 15.0)
            .collect();
        if let Some(stream) = streams.iter().find(|s| s.0 == stem(&name)) {
            stream_checked += 1;
            let block = block_samples(Codec::DspAdpcm, BLOCK_BYTES);
            let want = audio.loop_points.map(|(start, end)| {
                (
                    start.next_multiple_of(block),
                    end + start.next_multiple_of(block) - start,
                )
            });
            if want != stream.1 {
                failures.push(format!(
                    "{name}: loop {:?} moves to {want:?}, stream has {:?}",
                    audio.loop_points, stream.1
                ));
            }
            continue;
        }
        if candidates.is_empty() || !used.contains(&name) {
            eprintln!(
                "{name}: {} Hz, loop {:?}, no compiled wave",
                audio.sample_rate, audio.loop_points
            );
            continue;
        }
        matched += 1;
        let got = audio.loop_points;
        let fits = |wave: &Wave| match (got, wave.looped()) {
            (Some((start, end)), true) => {
                // The start moves up to a multiple of 896 and a short loop may be repeated.
                let moved = start.next_multiple_of(896) - start;
                let len = end - start;
                let compiled_len = wave.loop_end - wave.loop_start;
                wave.loop_start == start + moved && compiled_len % len == 0
            }
            // A one-shot loses its last sample.
            (None, false) => wave.loop_end as usize + 1 == pcm.len(),
            _ => false,
        };
        let best = candidates
            .iter()
            .filter(|c| fits(c.1))
            .chain(&candidates)
            .max_by(|a, b| (fits(a.1), a.0).partial_cmp(&(fits(b.1), b.0)).unwrap())
            .unwrap();
        let (db, wave) = *best;
        if got.is_some() {
            looped += 1;
        }
        if !fits(wave) {
            failures.push(format!(
                "{name}: loop {got:?}, {} samples; compiled {}..{} loop flag {}",
                pcm.len(),
                wave.loop_start,
                wave.loop_end,
                wave.loop_flag
            ));
        }
        eprintln!(
            "{name}: {db:.1} dB, loop {got:?}, compiled {}..{}",
            wave.loop_start, wave.loop_end
        );
    }
    eprintln!(
        "{read} files read, {matched} matched a compiled wave, {looped} of them looped, {stream_checked} matched a stream"
    );
    assert!(read > 0);
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
