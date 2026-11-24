//! Every wave archive, embedded wave and loose wave in the corpus writes back byte-identical.

use sarkit_format::wav::Codec;
use sarkit_format::{FileKind, SoundArchive, Wave, WaveArchive};
use sarkit_testkit::{archives, loose_waves, require_corpus};

fn check_wave(bytes: &[u8], what: &str, failures: &mut Vec<String>) {
    match Wave::from_bytes(bytes) {
        Ok(wave) => {
            assert_eq!(wave.to_bytes().unwrap(), bytes, "{what}");
            for ch in 0..wave.channels.len() {
                assert!(wave.samples(ch).is_some(), "{what}: channel {ch} samples");
            }
        }
        Err(e) => failures.push(format!("{what}: {e}")),
    }
}

#[test]
fn corpus_waves_round_trip() {
    let dir = require_corpus!();
    let (mut archives_seen, mut waves) = (0, 0);
    let mut failures = Vec::new();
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
            archives_seen += 1;
            let what = format!("{} file {id}", path.display());
            let war = match WaveArchive::from_bytes(data) {
                Ok(war) => war,
                Err(e) => {
                    failures.push(format!("{what}: {e}"));
                    continue;
                }
            };
            assert_eq!(war.to_bytes().unwrap(), data, "{what}");
            for (i, wave) in war.waves.iter().enumerate() {
                if let Some(bytes) = wave {
                    waves += 1;
                    check_wave(bytes, &format!("{what} wave {i}"), &mut failures);
                }
            }
        }
    }
    let loose: Vec<_> = loose_waves(&dir).collect();
    for path in &loose {
        let bytes = std::fs::read(path).unwrap();
        check_wave(&bytes, &path.display().to_string(), &mut failures);
        let wave = Wave::from_bytes(&bytes).unwrap();
        if path.to_string_lossy().contains(".imaadpcm.") {
            assert_eq!(wave.codec(), Some(Codec::ImaAdpcm));
        }
    }
    eprintln!(
        "{archives_seen} wave archives, {waves} embedded waves, {} loose waves",
        loose.len()
    );
    assert!(archives_seen > 0 && waves > 0 && !loose.is_empty());
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
