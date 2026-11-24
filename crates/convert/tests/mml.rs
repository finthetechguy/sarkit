//! MML listings of the synthetic sequence, and of every sequence sound in the corpus.

use std::path::PathBuf;

use sarkit_convert::mml::disassemble;
use sarkit_format::{ItemId, Sequence, SoundArchive};
use sarkit_testkit::{archives, require_corpus};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Compares with a stored listing; `SARKIT_BLESS=1` rewrites the listing instead.
fn check_snapshot(name: &str, text: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(name);
    if std::env::var_os("SARKIT_BLESS").is_some() {
        std::fs::write(&path, text).unwrap();
        return;
    }
    let want = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        text, want,
        "{name} changed; run with SARKIT_BLESS=1 to accept"
    );
}

fn listing(seq: &Sequence, start: u32, name: &str) -> sarkit_convert::mml::Listing {
    let labels: Vec<(u32, &str)> = seq
        .labels
        .iter()
        .map(|l| (l.offset, l.name_str().unwrap()))
        .collect();
    disassemble(seq.data(), seq.data_endian(), start, name, &labels)
}

#[test]
fn synthetic_sequence() {
    let bytes = std::fs::read(root().join("tests/fixtures/synthetic/short.bcseq")).unwrap();
    let seq = Sequence::from_bytes(&bytes).unwrap();
    let l = listing(&seq, 0, "SEQ_SHORT");
    assert_eq!(l.problems, []);
    check_snapshot("short.mml", &l.text);
}

#[test]
fn synthetic_archive_matches_sequence() {
    let bytes = std::fs::read(root().join("tests/fixtures/synthetic/synthetic.bcsar")).unwrap();
    let archive = SoundArchive::from_bytes(&bytes).unwrap();
    let (_, sound) = archive.sound_by_name("SEQ_SHORT").unwrap();
    let seq = Sequence::from_bytes(archive.file_data(sound.file_id).unwrap()).unwrap();
    let start = sound.sequence().unwrap().start_offset();
    check_snapshot("short.mml", &listing(&seq, start, "SEQ_SHORT").text);
}

#[test]
fn corpus_sequences_are_clean() {
    let dir = require_corpus!();
    let (mut sounds, mut commands) = (0, 0);
    let mut failures = Vec::new();
    let mut named = Vec::new();
    for path in archives(&dir) {
        let archive = SoundArchive::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
        for (i, sound) in archive.info().sounds.iter().enumerate() {
            let Some(info) = sound.sequence() else {
                continue;
            };
            let Ok(data) = archive.file_data(sound.file_id) else {
                continue;
            };
            let seq = Sequence::from_bytes(data).unwrap();
            let name = archive.name(ItemId::new(1, i as u32)).unwrap_or("?");
            let l = listing(&seq, info.start_offset(), name);
            sounds += 1;
            commands += l.commands.len();
            if !l.problems.is_empty() {
                failures.push(format!("{} {name}: {:?}", path.display(), l.problems));
            }
            if l.text.contains("cmd_0x") {
                failures.push(format!("{} {name}: unnamed command", path.display()));
            }
            if name == "BGM_CTR_MSET"
                || (path.ends_with("TetrisAxis/simple.bcsar") && name.starts_with("SEQ_"))
            {
                named.push(name.to_string());
            }
        }
    }
    eprintln!("{sounds} sequence sounds, {commands} commands");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(
        named.iter().any(|n| n == "BGM_CTR_MSET"),
        "BGM_CTR_MSET not found"
    );
    assert!(
        named.iter().filter(|n| n.starts_with("SEQ_")).count() >= 14,
        "{named:?}"
    );
}
