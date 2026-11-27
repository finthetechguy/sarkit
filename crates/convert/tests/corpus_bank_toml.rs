//! Every corpus bank written as TOML and read back gives the same bytes.

use std::collections::HashSet;

use sarkit_convert::bank_toml::{from_toml, to_toml};
use sarkit_format::bnk::Bank;
use sarkit_format::{FileKind, SoundArchive};
use sarkit_testkit::{archives, files_with_ext, require_corpus};

#[test]
fn every_bank_round_trips_through_toml() {
    let dir = require_corpus!();
    let mut seen = HashSet::new();
    let mut banks: Vec<(String, Vec<u8>)> = Vec::new();
    for path in files_with_ext(&dir, &["bcbnk"]) {
        let bytes = std::fs::read(&path).unwrap();
        if seen.insert(bytes.clone()) {
            banks.push((path.display().to_string(), bytes));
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
            if magic.and_then(FileKind::from_magic) == Some(FileKind::Bank)
                && seen.insert(data.to_vec())
            {
                banks.push((format!("{} file {id}", path.display()), data.to_vec()));
            }
        }
    }
    let mut failures = Vec::new();
    for (name, bytes) in &banks {
        let bank = Bank::from_bytes(bytes).unwrap();
        let text = to_toml(&bank);
        match from_toml(&text) {
            // Sizes in the header are set when the bank is written.
            Ok(back)
                if back.instruments == bank.instruments
                    && back.waves == bank.waves
                    && back.to_bytes().unwrap() == *bytes => {}
            Ok(_) => failures.push(format!("{name}: reads back as another bank")),
            Err(e) => failures.push(format!("{name}: {e}")),
        }
    }
    eprintln!("{} banks round-trip", banks.len() - failures.len());
    assert!(!banks.is_empty());
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
