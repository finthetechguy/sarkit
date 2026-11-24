//! Every bank in the corpus parses and writes back byte-identical.

use sarkit_format::bnk::{Bank, Layout};
use sarkit_format::{FileKind, SoundArchive};
use sarkit_testkit::{archives, require_corpus};

#[test]
fn corpus_banks_round_trip() {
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
                || FileKind::from_magic(data[..4].try_into().unwrap()) != Some(FileKind::Bank)
            {
                continue;
            }
            count += 1;
            match Bank::from_bytes(data) {
                Ok(bank) => assert_eq!(bank.to_bytes().unwrap(), data),
                Err(e) => failures.push(format!("{} file {id}: {e}", path.display())),
            }
        }
    }
    eprintln!("{count} banks");
    assert!(count > 0);
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn mset_bank_instruments() {
    let dir = require_corpus!();
    let path = dir.join("mset.bcsar");
    let archive = SoundArchive::from_bytes(&std::fs::read(path).unwrap()).unwrap();
    let id = archive.find("BANK_CTR_MSET_BGM").unwrap();
    let file = archive.bank(id).unwrap().file_id;
    let bank = Bank::from_bytes(archive.file_data(file).unwrap()).unwrap();
    let programs: Vec<usize> = bank.instruments.iter().map(|(i, _)| i).collect();
    assert_eq!(programs.len(), 11, "{programs:?}");
    let drums = bank.instrument(127).unwrap();
    assert!(matches!(
        drums.keys.layout,
        Layout::Index { .. } | Layout::Range(_)
    ));
    assert!(drums.keys.regions.items.len() > 1);
}
