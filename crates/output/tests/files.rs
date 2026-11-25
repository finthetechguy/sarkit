//! Files beside an archive are read through `DirSource`.

use sarkit_engine::source::load_file;
use sarkit_engine::{FileError, FileSource, LoadError};
use sarkit_format::SoundArchive;
use sarkit_output::DirSource;
use sarkit_testkit::require_corpus;

#[test]
fn reads_beside_the_archive_and_refuses_escapes() {
    let dir = std::env::temp_dir().join(format!("sarkit-dirsource-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("stream")).unwrap();
    std::fs::write(dir.join("stream/a.bin"), b"0123456789").unwrap();
    let mut files = DirSource::beside(&dir.join("x.bcsar"));
    assert_eq!(files.size("stream/a.bin"), Ok(10));
    let mut buf = [0; 4];
    assert_eq!(files.read_at("stream/a.bin", 8, &mut buf), Ok(2));
    assert_eq!(&buf[..2], b"89");
    assert_eq!(files.size("stream/b.bin"), Err(FileError::Missing));
    assert_eq!(files.size("../a.bin"), Err(FileError::Missing));
    assert_eq!(files.size("/etc/hostname"), Err(FileError::Missing));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn external_entries_resolve_or_report_the_missing_path() {
    let dir = require_corpus!();
    let path = dir.join("NSMB2/BigRedSound.bcsar");
    let ar = SoundArchive::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
    let mut files = DirSource::beside(&path);
    let (mut found, mut missing) = (0, 0);
    for id in 0..ar.info().files.len() as u32 {
        let Some(want) = ar.file(id).unwrap().location.external_path() else {
            continue;
        };
        let want = String::from_utf8(want.to_vec()).unwrap();
        match load_file(&ar, Some(&mut files), id) {
            Ok(data) => {
                assert!(!data.is_empty());
                found += 1;
            }
            Err(e) => {
                let LoadError::External { path, error } = &e else {
                    panic!("{e}");
                };
                assert_eq!((path, *error), (&want, FileError::Missing));
                assert_eq!(e.to_string(), format!("missing external file: {want}"));
                missing += 1;
            }
        }
    }
    assert_eq!(found + missing, 99);
}
