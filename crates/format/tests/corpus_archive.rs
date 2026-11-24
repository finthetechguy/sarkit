//! Lookups across the archive blocks on known corpus archives.

use std::path::Path;

use sarkit_format::{ErrorKind, SoundArchive, SoundKind, sar::info::FileLocation};
use sarkit_testkit::{archives, require_corpus};

fn open(dir: &Path, file_name: &str) -> SoundArchive {
    let path = archives(dir)
        .find(|p| p.file_name().is_some_and(|n| n == file_name))
        .unwrap_or_else(|| panic!("{file_name} not found in the corpus"));
    SoundArchive::from_bytes(&std::fs::read(&path).unwrap())
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn every_archive_opens_and_names_resolve() {
    let dir = require_corpus!();
    for path in archives(&dir) {
        let archive = SoundArchive::from_bytes(&std::fs::read(&path).unwrap())
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        for (i, sound) in archive.info().sounds.iter().enumerate() {
            let name = archive.string(sound.options.string_id().unwrap()).unwrap();
            let (index, _) = archive.sound_by_name(name).unwrap();
            assert_eq!(index as usize, i, "{}: {name}", path.display());
        }
    }
}

#[test]
fn every_archive_writes_back_unchanged() {
    let dir = require_corpus!();
    let mut count = 0;
    for path in archives(&dir) {
        let data = std::fs::read(&path).unwrap();
        let archive = SoundArchive::from_bytes(&data).unwrap();
        let out = archive
            .to_bytes()
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        if out != data {
            let at = out.iter().zip(&data).position(|(a, b)| a != b);
            panic!(
                "{}: output differs at {at:x?} (lengths 0x{:x} vs 0x{:x})",
                path.display(),
                out.len(),
                data.len()
            );
        }
        count += 1;
    }
    eprintln!("{count} archives written back unchanged");
}

#[test]
fn mset_track_masks_and_start() {
    let dir = require_corpus!();
    let mset = open(&dir, "mset.bcsar");

    let (_, main) = mset.sound_by_name("BGM_CTR_MSET").unwrap();
    assert_eq!(main.kind(), SoundKind::Sequence);
    assert_eq!(main.sequence().unwrap().start_offset(), 0x3);
    assert_eq!(main.track_mask(), 0xfe00);
    let tracks: Vec<u8> = (0..16).filter(|&n| main.plays_track(n)).collect();
    assert_eq!(tracks, (0..=6).collect::<Vec<_>>());

    let (_, net) = mset.sound_by_name("BGM_CTR_MSET_NET").unwrap();
    assert_eq!(net.track_mask(), 0x01ff);
    let tracks: Vec<u8> = (0..16).filter(|&n| net.plays_track(n)).collect();
    assert_eq!(tracks, (7..=15).collect::<Vec<_>>());

    let bank = main.sequence().unwrap().banks[0];
    let bank_file = mset.bank(bank).unwrap().file_id;
    assert!(mset.file_data(bank_file).unwrap().starts_with(b"CBNK"));
    assert!(mset.file_data(main.file_id).unwrap().starts_with(b"CSEQ"));
    let player = main.player_id;
    assert!(mset.name(player).is_some());
    assert!(mset.player_sound_limit(player).is_some());
}

#[test]
fn medit_face_has_two_banks() {
    let dir = require_corpus!();
    let edit = open(&dir, "EditSound.bcsar");
    let (_, face) = edit.sound_by_name("MEDIT_BGM_FACE").unwrap();
    let banks = &face.sequence().unwrap().banks;
    assert_eq!(banks.len(), 2);
    for &bank in banks {
        let file = edit.bank(bank).unwrap().file_id;
        assert!(edit.file_data(file).unwrap().starts_with(b"CBNK"));
    }
}

#[test]
fn nsmb2_null_files_report_missing_data() {
    let dir = require_corpus!();
    let nsmb2 = open(&dir, "BigRedSound.bcsar");
    let null = (0..nsmb2.info().files.len() as u32)
        .find(|&i| matches!(nsmb2.file(i).unwrap().location, FileLocation::None { .. }))
        .expect("NSMB2 has null file entries");
    let err = nsmb2.file_data(null).unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::MissingFile { file_id, .. } if *file_id == null));
    assert_eq!(
        err.to_string(),
        format!("file {null} has no data in the archive (no data) at offset 0x0")
    );
    let external = (0..nsmb2.info().files.len() as u32)
        .find(|&i| matches!(nsmb2.file(i).unwrap().location, FileLocation::External(_)))
        .unwrap();
    assert!(nsmb2.file_data(external).is_err());
}
