//! Every group in the corpus writes back byte-identical, and so does every file embedded in one.

use sarkit_format::bnk::Bank;
use sarkit_format::sar::info::FileLocation;
use sarkit_format::{FileKind, Group, Sequence, SoundArchive, WaveArchive, WaveSoundSet};
use sarkit_testkit::{archives, require_corpus};

fn check_embedded(bytes: &[u8]) -> Result<(), String> {
    let kind = bytes
        .get(..4)
        .and_then(|m| FileKind::from_magic(m.try_into().unwrap()));
    let out = match kind {
        Some(FileKind::Bank) => Bank::from_bytes(bytes).map(|f| f.to_bytes()),
        Some(FileKind::WaveArchive) => WaveArchive::from_bytes(bytes).map(|f| f.to_bytes()),
        Some(FileKind::WaveSound) => WaveSoundSet::from_bytes(bytes).map(|f| f.to_bytes()),
        Some(FileKind::Sequence) => Sequence::from_bytes(bytes).map(|f| f.to_bytes()),
        other => return Err(format!("unexpected embedded file {other:?}")),
    };
    match out {
        Ok(Ok(b)) if b == bytes => Ok(()),
        Ok(Ok(_)) => Err(format!("{kind:?} does not write back identically")),
        Ok(Err(e)) | Err(e) => Err(format!("{kind:?}: {e}")),
    }
}

#[test]
fn corpus_groups_round_trip() {
    let dir = require_corpus!();
    let (mut groups, mut embedded, mut shared, mut group_only) = (0, 0, 0, 0);
    let mut failures = Vec::new();
    for path in archives(&dir) {
        let archive = SoundArchive::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
        for (gi, info) in archive.info().groups.iter().enumerate() {
            let what = format!("{} group {gi}", path.display());
            let data = archive.file_data(info.fields[0]).unwrap();
            groups += 1;
            let group = match Group::from_bytes(data) {
                Ok(g) => g,
                Err(e) => {
                    failures.push(format!("{what}: {e}"));
                    continue;
                }
            };
            assert_eq!(group.to_bytes().unwrap(), data, "{what}");
            for e in &group.entries {
                let Some(bytes) = &e.data else { continue };
                embedded += 1;
                if let Err(err) = check_embedded(bytes) {
                    failures.push(format!("{what} file {}: {err}", e.file_id));
                }
                match &archive.file(e.file_id).unwrap().location {
                    FileLocation::Internal(_) => {
                        assert_eq!(archive.file_data(e.file_id).unwrap(), &bytes[..], "{what}");
                        shared += 1;
                    }
                    FileLocation::None { .. } => group_only += 1,
                    FileLocation::External(_) => panic!("{what}: embedded file is external"),
                }
            }
        }
    }
    eprintln!(
        "{groups} groups, {embedded} embedded files ({shared} also in the archive, {group_only} only in the group)"
    );
    assert!(groups > 0 && embedded > 0);
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
