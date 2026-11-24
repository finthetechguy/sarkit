//! `extract` writes every stored file in the corpus exactly as it appears in its archive.

use std::process::Command;

use sarkit_format::SoundArchive;
use sarkit_testkit::{archives, require_corpus};

#[test]
fn corpus_extract_matches_archive() {
    let dir = require_corpus!();
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("corpus_extract");
    let (mut written, mut skipped, mut count) = (0, 0, 0);
    let mut failures = Vec::new();
    for path in archives(&dir) {
        count += 1;
        let archive = SoundArchive::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
        let out = root.join(count.to_string());
        let _ = std::fs::remove_dir_all(&out);
        let run = Command::new(env!("CARGO_BIN_EXE_sarkit"))
            .arg("extract")
            .arg(&path)
            .arg("-o")
            .arg(&out)
            .output()
            .unwrap();
        if !run.status.success() {
            failures.push(format!(
                "{}: {}",
                path.display(),
                String::from_utf8_lossy(&run.stderr)
            ));
            continue;
        }
        let report = String::from_utf8(run.stdout).unwrap();
        let mut seen = 0;
        for line in report.lines().filter(|l| l.starts_with("file ")) {
            let rest = line["file ".len()..].trim_start();
            let (id, what) = rest.split_once("  ").unwrap();
            let id: u32 = id.parse().unwrap();
            seen += 1;
            let data = archive.file_data(id);
            if what.ends_with("(not written)") {
                skipped += 1;
                if data.is_ok() {
                    failures.push(format!(
                        "{}: file {id} has data but was skipped",
                        path.display()
                    ));
                }
                continue;
            }
            written += 1;
            let got = std::fs::read(out.join(what)).unwrap();
            if data.ok() != Some(&got[..]) {
                failures.push(format!("{}: file {id} ({what}) differs", path.display()));
            }
        }
        if seen != archive.info().files.len() {
            failures.push(format!("{}: {seen} files reported", path.display()));
        }
        let on_disk = std::fs::read_dir(&out).unwrap().count();
        if on_disk
            != report
                .lines()
                .filter(|l| l.starts_with("file ") && !l.ends_with("(not written)"))
                .count()
        {
            failures.push(format!("{}: {on_disk} files on disk", path.display()));
        }
    }
    let _ = std::fs::remove_dir_all(&root);
    eprintln!("{count} archives: {written} files written, {skipped} skipped");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(written > 0);
}
