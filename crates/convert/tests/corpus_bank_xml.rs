//! The sample project's XML banks and AIFF files build the banks and wave archives of its
//! compiled archive.

use sarkit_convert::bank_toml::to_toml;
use sarkit_convert::bank_xml::{WaveTable, read_bank};
use sarkit_format::common::ItemId;
use sarkit_format::{Bank, SoundArchive};
use sarkit_testkit::require_corpus;

/// The bytes of an archive file, found by the name of the item that uses it.
fn compiled(archive: &SoundArchive, bank: &str) -> (Vec<u8>, Vec<u8>, ItemId) {
    let info = archive.bank(archive.find(bank).unwrap()).unwrap();
    let bank_bytes = archive.file_data(info.file_id).unwrap().to_vec();
    let war = Bank::from_bytes(&bank_bytes).unwrap().waves[0].archive;
    let war_file = archive.wave_archive_file(war).unwrap();
    (
        bank_bytes,
        archive.file_data(war_file).unwrap().to_vec(),
        war,
    )
}

#[test]
fn sample_project_banks_build_the_compiled_files() {
    let dir = require_corpus!();
    let project = dir.join("NW4C_Sample/simple/bnk");
    let archive = dir.join("TetrisAxis/simple.bcsar");
    if !project.is_dir() || !archive.is_file() {
        eprintln!("skipped: the sample project is not in the corpus");
        return;
    }
    let archive = SoundArchive::from_bytes(&std::fs::read(archive).unwrap()).unwrap();
    let read = |name: &str, table: &mut WaveTable| {
        let text = std::fs::read_to_string(project.join(name)).unwrap();
        read_bank(&text, &project, table).unwrap()
    };

    let (bank, war, id) = compiled(&archive, "BANK_BGM");
    let mut table = WaveTable::new(id);
    let built = read("bgm_kart.cbnk", &mut table);
    assert_eq!(to_toml(&built), to_toml(&Bank::from_bytes(&bank).unwrap()));
    assert_eq!(built.to_bytes().unwrap(), bank);
    assert_eq!(table.build().unwrap().to_bytes().unwrap(), war);

    // The two sound effect banks share one wave archive.
    let (se, war, id) = compiled(&archive, "BANK_SE");
    let (se2, _, _) = compiled(&archive, "BANK_SE2");
    let mut table = WaveTable::new(id);
    assert_eq!(read("se_1.cbnk", &mut table).to_bytes().unwrap(), se);
    assert_eq!(read("se_2.cbnk", &mut table).to_bytes().unwrap(), se2);
    assert_eq!(table.build().unwrap().to_bytes().unwrap(), war);
}
