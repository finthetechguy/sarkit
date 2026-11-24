//! Every sequence in the corpus writes back unchanged and starts at its `_Start` label.

use sarkit_format::{Sequence, SoundArchive};
use sarkit_testkit::{archives, require_corpus};

/// Sounds that run setup commands (track allocation, tempo, a jump or a variable) before `_Start`.
const SETUP_BEFORE_START: [&str; 5] = [
    "BGM_CAVE_SYOKAI",
    "BGM_CAVE_WORLD_MAP",
    "BGM_CAVE_WORLD_MAP_MINT",
    "BGM_VOTE_RESULT",
    "BGM_VOTE_TOP2",
];

#[test]
fn corpus_sequences() {
    let dir = require_corpus!();
    let (mut files, mut starts_checked) = (0, 0);
    for path in archives(&dir) {
        let archive = SoundArchive::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
        for id in 0..archive.info().files.len() as u32 {
            let Ok(data) = archive.file_data(id) else {
                continue;
            };
            if !data.starts_with(b"CSEQ") {
                continue;
            }
            let seq = Sequence::from_bytes(data)
                .unwrap_or_else(|e| panic!("{} file {id}: {e}", path.display()));
            assert_eq!(
                seq.to_bytes().unwrap(),
                data,
                "{} file {id}",
                path.display()
            );
            files += 1;

            let starts: Vec<u32> = seq
                .labels
                .iter()
                .filter(|l| l.name.ends_with(b"_Start"))
                .map(|l| l.offset)
                .collect();
            for sound in archive.info().sounds.iter().filter(|s| s.file_id == id) {
                let Some(info) = sound.sequence() else {
                    continue;
                };
                let name = archive.string(sound.options.string_id().unwrap()).unwrap();
                if let [start] = starts[..] {
                    if SETUP_BEFORE_START.contains(&name) {
                        assert_ne!(info.start_offset(), start, "{}: {name}", path.display());
                    } else {
                        assert_eq!(info.start_offset(), start, "{}: {name}", path.display());
                    }
                    starts_checked += 1;
                }
            }
        }
    }
    eprintln!(
        "{files} sequences round-tripped, {starts_checked} sounds checked against a _Start label"
    );
    assert!(files > 0);
}
