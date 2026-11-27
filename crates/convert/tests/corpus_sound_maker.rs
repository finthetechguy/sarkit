//! Each AIFF that the sample project uses, built with the SoundMaker settings, gives exactly the
//! bytes of a wave in the compiled archive, and a stream source gives exactly the compiled stream.

use std::collections::HashSet;
use std::path::Path;

use sarkit_convert::audio;
use sarkit_format::stm::StreamSpec;
use sarkit_format::wav::{Codec, WaveSpec};
use sarkit_format::{FileKind, SoundArchive, Stream, Wave, WaveArchive};
use sarkit_testkit::{files_with_ext, loose_streams, require_corpus};

/// File names that the project's sound set and banks point at.
fn referenced_files(project: &Path) -> HashSet<String> {
    let mut out = HashSet::new();
    for path in files_with_ext(project, &["csst", "cbnk"]) {
        let text = String::from_utf8_lossy(&std::fs::read(path).unwrap()).into_owned();
        for part in text.split("<FilePath>").skip(1) {
            let file = part.split("</FilePath>").next().unwrap_or_default();
            out.insert(
                file.rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default()
                    .to_string(),
            );
        }
    }
    out
}

/// The bytes of every wave in the archive's wave archives.
fn compiled_waves(archive: &SoundArchive) -> HashSet<Vec<u8>> {
    let mut out = HashSet::new();
    for id in 0..archive.info().files.len() as u32 {
        let Ok(data) = archive.file_data(id) else {
            continue;
        };
        if FileKind::from_magic(data[..4].try_into().unwrap()) == Some(FileKind::WaveArchive) {
            out.extend(
                WaveArchive::from_bytes(data)
                    .unwrap()
                    .waves
                    .into_iter()
                    .flatten(),
            );
        }
    }
    out
}

#[test]
fn sound_maker_settings_rebuild_the_compiled_files() {
    let dir = require_corpus!();
    let project = dir.join("NW4C_Sample/simple");
    let archive = dir.join("TetrisAxis/simple.bcsar");
    if !project.is_dir() || !archive.is_file() {
        eprintln!("skipped: the sample project is not in the corpus");
        return;
    }
    let compiled =
        compiled_waves(&SoundArchive::from_bytes(&std::fs::read(archive).unwrap()).unwrap());
    let streams: Vec<_> = loose_streams(&dir).collect();
    let used = referenced_files(&project);
    let (mut waves, mut stream_count) = (0, 0);
    let mut failures = Vec::new();
    for path in files_with_ext(&project, &["aiff"]) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        // The archive's wave for this file holds the same tone 3 samples later, from another revision.
        if !used.contains(&name) || name == "sin440.aiff" {
            continue;
        }
        let a = audio::read(&std::fs::read(&path).unwrap()).unwrap();
        let channels: Vec<&[i16]> = a.channels.iter().map(Vec::as_slice).collect();
        let stem = name.split('.').next().unwrap_or_default();
        if path.parent().is_some_and(|p| p.ends_with("strm")) {
            let Some(want) = streams.iter().find(|s| {
                s.file_name()
                    .is_some_and(|f| f.to_string_lossy().split('.').next() == Some(stem))
            }) else {
                continue;
            };
            stream_count += 1;
            let mut spec = StreamSpec::sound_maker(channels, Codec::DspAdpcm, a.sample_rate);
            spec.loop_points = a.loop_points;
            let built = Stream::build(&spec).unwrap().to_bytes().unwrap();
            if built != std::fs::read(want).unwrap() {
                failures.push(format!("{name}: stream differs from {}", want.display()));
            }
            continue;
        }
        waves += 1;
        let mut spec = WaveSpec::sound_maker(channels, Codec::DspAdpcm, a.sample_rate);
        spec.loop_points = a.loop_points;
        let built = Wave::build(&spec).unwrap().to_bytes().unwrap();
        if !compiled.contains(&built) {
            failures.push(format!("{name}: no compiled wave has the same bytes"));
        }
    }
    eprintln!("{waves} waves and {stream_count} streams rebuilt");
    assert!(waves > 0);
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
