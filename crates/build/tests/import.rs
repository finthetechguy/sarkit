//! SoundMaker projects become manifests that build the archive SoundMaker made.

use std::fs;
use std::path::PathBuf;

use sarkit_build::import::import;
use sarkit_build::{Cache, Project, build};
use sarkit_format::SoundArchive;
use sarkit_format::sar::{ArchiveFile, ArchiveItems};

fn sample() -> Option<(PathBuf, Vec<u8>)> {
    let root = sarkit_testkit::corpus_dir()?;
    let cspj = root.join("NW4C_Sample/simple/simple.cspj");
    let reference = root.join("TetrisAxis/simple.bcsar");
    if !cspj.is_file() || !reference.is_file() {
        eprintln!("skipped: the sample project is not in the corpus");
        return None;
    }
    Some((cspj, fs::read(reference).unwrap()))
}

fn items(bytes: &[u8]) -> ArchiveItems {
    ArchiveItems::from_archive(&SoundArchive::from_bytes(bytes).unwrap()).unwrap()
}

fn data(a: &ArchiveItems, id: u32) -> Option<&[u8]> {
    match &a.files[id as usize] {
        ArchiveFile::Internal(d) | ArchiveFile::GroupOnly(d) => Some(d),
        _ => None,
    }
}

/// The imported sample project equals the manifest written by hand, and builds the banks, wave
/// archives and sounds that SoundMaker built from it.
#[test]
fn corpus_sample_project_imports() {
    let Some((cspj, reference)) = sample() else {
        return;
    };
    let dir = cspj.parent().unwrap();
    let imported = import(&cspj, dir).unwrap();
    assert!(imported.warnings.is_empty(), "{:?}", imported.warnings);
    let by_hand = Project::load(&dir.join("project.toml")).unwrap();
    assert_eq!(imported.project, by_hand);

    let built = build(&imported.project, dir, &Cache::none()).unwrap();
    let (ours, theirs) = (items(&built.archive), items(&reference));
    assert_eq!(ours.players, theirs.players);
    for (a, b) in ours.banks.iter().zip(&theirs.banks) {
        assert_eq!(a.name, b.name);
        assert!(data(&ours, a.item.file_id) == data(&theirs, b.item.file_id));
    }
    for (a, b) in ours.wave_archives.iter().zip(&theirs.wave_archives) {
        assert_eq!(a.name, b.name);
        if a.name.is_some() {
            assert!(data(&ours, a.item.fields[0]) == data(&theirs, b.item.fields[0]));
        }
    }
    let names = |a: &ArchiveItems| -> Vec<Option<String>> {
        let sets = a.sound_groups.iter().map(|g| g.name.clone());
        sets.chain(a.groups.iter().map(|g| g.name.clone()))
            .collect()
    };
    assert_eq!(names(&ours), names(&theirs));

    // The sample project has gained sounds since the archive was built, and its MML sequence
    // has changed, so only the other sounds are compared in full.
    for b in &theirs.sounds {
        let name = b.name.as_deref().unwrap();
        let a = ours
            .sounds
            .iter()
            .find(|s| s.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("no {name}"));
        if matches!(name, "SEQ_MARIOKART" | "STRM_MARIOKART") {
            let mut item = b.item.clone();
            item.file_id = a.item.file_id;
            assert_eq!(a.item, item, "{name}");
            assert!(data(&ours, a.item.file_id) == data(&theirs, b.item.file_id));
        }
    }
}

/// Paths in the manifest count from the folder it is written to.
#[test]
fn corpus_paths_count_from_the_manifest() {
    let Some((cspj, _)) = sample() else {
        return;
    };
    let dir = cspj.parent().unwrap();
    let out = dir.join("../../imported-test");
    let imported = import(&cspj, &out).unwrap();
    let bank = &imported.project.banks[0].source;
    assert_eq!(bank, &PathBuf::from("../NW4C_Sample/simple/bnk/se_1.cbnk"));
    assert!(
        dir.join("../..")
            .join(bank.strip_prefix("..").unwrap())
            .is_file()
    );
}

#[test]
fn bad_projects_are_reported() {
    let dir = std::env::temp_dir().join(format!("sarkit-import-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let cspj = dir.join("p.cspj");
    fs::write(&cspj, "<Other/>").unwrap();
    let e = import(&cspj, &dir).unwrap_err();
    assert!(e.message().contains("not a SoundMaker project"), "{e}");
    let project = |set: &str| {
        format!(
            "<SoundProject><Body><SoundProject><ProjectSoundSets><ProjectSoundSet>\
             <Parameters><FilePath>{set}</FilePath></Parameters>\
             </ProjectSoundSet></ProjectSoundSets></SoundProject></Body></SoundProject>"
        )
    };
    fs::write(&cspj, project("missing.csst")).unwrap();
    let e = import(&cspj, &dir).unwrap_err();
    assert!(e.message().contains("missing.csst"), "{e}");
    fs::write(&cspj, project("s.csst")).unwrap();
    fs::write(
        dir.join("s.csst"),
        "<SoundSet><Body><SoundSet><Items>\
         <StreamSound Name=\"S\"><Parameters><Volume>300</Volume></Parameters></StreamSound>\
         </Items></SoundSet></Body></SoundSet>",
    )
    .unwrap();
    let e = import(&cspj, &dir).unwrap_err();
    assert!(
        e.message().contains("stream sound `S`") && e.message().contains("Volume"),
        "{e}"
    );
    let _ = fs::remove_dir_all(&dir);
}
