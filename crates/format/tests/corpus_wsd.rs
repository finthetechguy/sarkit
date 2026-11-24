//! Every wave sound set in the corpus writes back byte-identical.

use sarkit_format::{FileKind, SoundArchive, WaveSoundSet};
use sarkit_testkit::{archives, require_corpus};

#[test]
fn corpus_wave_sound_sets_round_trip() {
    let dir = require_corpus!();
    let mut count = 0;
    let mut failures = Vec::new();
    for path in archives(&dir) {
        let archive = SoundArchive::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
        for id in 0..archive.info().files.len() as u32 {
            let Ok(data) = archive.file_data(id) else {
                continue;
            };
            if data.len() < 4
                || FileKind::from_magic(data[..4].try_into().unwrap()) != Some(FileKind::WaveSound)
            {
                continue;
            }
            count += 1;
            match WaveSoundSet::from_bytes(data) {
                Ok(set) => assert_eq!(
                    set.to_bytes().unwrap(),
                    data,
                    "{} file {id}",
                    path.display()
                ),
                Err(e) => failures.push(format!("{} file {id}: {e}", path.display())),
            }
        }
    }
    eprintln!("{count} wave sound sets");
    assert!(count > 0);
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn simple_wave_sound_sets() {
    let dir = require_corpus!();
    let path = dir.join("TetrisAxis/simple.bcsar");
    let archive = SoundArchive::from_bytes(&std::fs::read(path).unwrap()).unwrap();
    for name in ["WSDSET_VOICE", "WSDSET_SE"] {
        let id = archive
            .find(name)
            .unwrap_or_else(|| panic!("{name} not found"));
        let group = &archive.info().sound_groups[id.index() as usize];
        let file = group.file_ids.as_ref().unwrap()[0];
        let set = WaveSoundSet::from_bytes(archive.file_data(file).unwrap()).unwrap();
        assert!(!set.sounds.is_empty(), "{name}");
        assert_eq!(set.to_bytes().unwrap(), archive.file_data(file).unwrap());
        for i in 0..set.sounds.len() {
            assert!(set.sound_wave(i).is_some(), "{name} sound {i}");
        }
    }
}
