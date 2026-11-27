//! The sample project's `se.cseq` assembles to the sequence file in its compiled archive, and the
//! whole-file listing of every corpus sequence assembles back to the same bytes.

use std::collections::HashSet;

use sarkit_convert::{asm, mml};
use sarkit_format::{FileKind, Sequence, SoundArchive};
use sarkit_testkit::{archives, files_with_ext, require_corpus};

#[test]
fn sample_project_sequence_assembles_to_the_compiled_file() {
    let dir = require_corpus!();
    let source = dir.join("NW4C_Sample/simple/seq/se.cseq");
    let archive = dir.join("TetrisAxis/simple.bcsar");
    if !source.is_file() || !archive.is_file() {
        eprintln!("skipped: the sample project is not in the corpus");
        return;
    }
    let archive = SoundArchive::from_bytes(&std::fs::read(archive).unwrap()).unwrap();
    let (_, coin) = archive.sound_by_name("SEQ_COIN").unwrap();
    let want = archive.file_data(coin.file_id).unwrap();
    let text = asm::decode_text(&std::fs::read(source).unwrap());
    assert!(text.contains("; コイン音"), "Shift-JIS comments decode");

    // The archive was built from an earlier revision of the source, which this rebuilds.
    let text = text.replace("\r\n", "\n");
    let older = earlier_revision(&text);
    let built = asm::assemble(&older).unwrap().to_sequence();
    assert_eq!(built.to_bytes().unwrap(), want);

    // The current source assembles too, with one more label.
    let full = asm::assemble(&text).unwrap();
    assert!(full.labels.iter().any(|l| l.0 == "filter"));
    assert_eq!(
        full.labels.len(),
        Sequence::from_bytes(want).unwrap().labels.len() + 1
    );
}

/// The source as it was when the archive was built: `jump_seq` played two notes with no pan,
/// `bank_select_seq` switched banks with plain values, and `filter` did not exist.
fn earlier_revision(text: &str) -> String {
    let jump_now = "_loop_start:\n    frontbypass_on\n    bn4 127, 48\n    gn4 127, 48\n    frontbypass_off\n    bn4 127, 48\n    gn4 127, 48\n";
    let bank_now = "bank_select_seq:\n    setvar VAR_0, 0\n    prg 0\n    cn5 127, 30\n    bank_select_r 0, 1\n    en5 100, 30\n    bank_select_v VAR_0\n    gn5 127, 30\n    fin\n";
    let bank_then = "bank_select_seq:\n    prg 0\n    cn5 127, 100\n    bank_select 1\n    cn5 100, 100\n    bank_select 0\n    cn5 127, 100\n    fin\n";
    for part in ["    pan 127\n_loop_start:", jump_now, bank_now, "\nfilter:"] {
        assert!(text.contains(part), "the source no longer has {part:?}");
    }
    let text = text
        .replace("    pan 127\n_loop_start:", "_loop_start:")
        .replace(jump_now, "_loop_start:\n    bn4 127, 48\n    gn4 127, 48\n")
        .replace(bank_now, bank_then);
    text[..text.find("\nfilter:").unwrap()].to_string()
}

#[test]
fn every_sequence_lists_and_assembles_back() {
    let dir = require_corpus!();
    let mut seen = HashSet::new();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for path in files_with_ext(&dir, &["bcseq"]) {
        let bytes = std::fs::read(&path).unwrap();
        if seen.insert(bytes.clone()) {
            files.push((path.display().to_string(), bytes));
        }
    }
    for path in archives(&dir) {
        let Ok(archive) = SoundArchive::from_bytes(&std::fs::read(&path).unwrap()) else {
            continue;
        };
        for id in 0..archive.info().files.len() as u32 {
            let Ok(data) = archive.file_data(id) else {
                continue;
            };
            let magic = data.get(..4).and_then(|m| <[u8; 4]>::try_from(m).ok());
            if magic.and_then(FileKind::from_magic) == Some(FileKind::Sequence)
                && seen.insert(data.to_vec())
            {
                files.push((format!("{} file {id}", path.display()), data.to_vec()));
            }
        }
    }
    let mut failures = Vec::new();
    let mut raw_bytes = 0;
    for (name, bytes) in &files {
        let seq = Sequence::from_bytes(bytes).unwrap();
        let text = mml::listing(&seq);
        raw_bytes += text
            .lines()
            .filter(|l| l.trim_start().starts_with("#bytes"))
            .map(|l| l.matches("0x").count())
            .sum::<usize>();
        match asm::assemble(&text) {
            Ok(a) if a.to_sequence().to_bytes().unwrap() == *bytes => {}
            Ok(_) => failures.push(format!("{name}: assembles to other bytes")),
            Err(e) => failures.push(format!("{name}: {e}")),
        }
    }
    eprintln!(
        "{} sequences round-trip, {raw_bytes} bytes kept with #bytes",
        files.len() - failures.len()
    );
    assert!(!files.is_empty());
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
