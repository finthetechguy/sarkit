//! Shared test helpers, including access to the corpus named by `SARKIT_CORPUS`.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

/// Name of the environment variable that points at the corpus folder.
pub const CORPUS_VAR: &str = "SARKIT_CORPUS";

/// Returns the corpus folder, or `None` when `SARKIT_CORPUS` is unset, and panics if it is not a folder.
pub fn corpus_dir() -> Option<PathBuf> {
    let value = std::env::var_os(CORPUS_VAR).filter(|v| !v.is_empty())?;
    let dir = PathBuf::from(value);
    assert!(
        dir.is_dir(),
        "{CORPUS_VAR} is set to {} but that is not a folder",
        dir.display()
    );
    Some(dir)
}

/// Evaluates to the corpus folder, or prints a note and returns from the test when it is unset.
#[macro_export]
macro_rules! require_corpus {
    () => {
        match $crate::corpus_dir() {
            Some(dir) => dir,
            None => {
                eprintln!("skipped: {} is not set", $crate::CORPUS_VAR);
                return;
            }
        }
    };
}

/// Every `.bcsar` sound archive under `root`, sorted by path.
pub fn archives(root: &Path) -> impl Iterator<Item = PathBuf> {
    files_with_ext(root, &["bcsar"]).into_iter()
}

/// Every Wii U `.bfsar` sound archive under `root`, sorted by path; Switch archives have a little-endian mark.
pub fn wii_u_archives(root: &Path) -> Vec<PathBuf> {
    files_with_ext(root, &["bfsar"])
        .into_iter()
        .filter(|p| {
            let mut mark = [0; 6];
            fs::File::open(p)
                .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut mark))
                .is_ok_and(|()| mark[4..] == [0xFE, 0xFF])
        })
        .collect()
}

/// Every loose `.bcwav` file under `root`, sorted by path.
pub fn loose_waves(root: &Path) -> impl Iterator<Item = PathBuf> {
    files_with_ext(root, &["bcwav"]).into_iter()
}

/// Every loose `.bcstm` file under `root`, sorted by path.
pub fn loose_streams(root: &Path) -> impl Iterator<Item = PathBuf> {
    files_with_ext(root, &["bcstm"]).into_iter()
}

/// Every reference export file with one of `exts`: files under a `ref/export` folder below `root`, sorted by path, skipping scratch copies under a `work` folder.
pub fn reference_exports(root: &Path, exts: &[&str]) -> Vec<PathBuf> {
    files_with_ext(root, exts)
        .into_iter()
        .filter(|p| {
            let parts: Vec<_> = p.components().map(|c| c.as_os_str()).collect();
            parts.windows(2).any(|w| w[0] == "ref" && w[1] == "export")
                && !parts.iter().any(|c| *c == "work")
        })
        .collect()
}

/// Every file under `root` with one of `exts`, ignoring case and hidden folders, sorted by path.
pub fn files_with_ext(root: &Path, exts: &[&str]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if !entry.file_name().to_string_lossy().starts_with('.') {
                    pending.push(path);
                }
            } else if has_ext(&path, exts) {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

fn has_ext(path: &Path, exts: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| exts.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_files_by_extension() {
        let dir = std::env::temp_dir().join(format!("sarkit-testkit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("a/b")).unwrap();
        fs::create_dir_all(dir.join("a/ref/export/s")).unwrap();
        fs::create_dir_all(dir.join(".hidden")).unwrap();
        for name in [
            "x.bcsar",
            "a/Y.BCSAR",
            "a/b/z.bcwav",
            "a/b/s.bcstm",
            "a/n.txt",
            "a/ref/export/s/out.sf2",
            "a/b/old.sf2",
            ".hidden/h.bcsar",
        ] {
            fs::write(dir.join(name), b"").unwrap();
        }
        let names = |v: Vec<PathBuf>| -> Vec<String> {
            v.iter()
                .map(|p| {
                    p.strip_prefix(&dir)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/")
                })
                .collect()
        };
        assert_eq!(names(archives(&dir).collect()), ["a/Y.BCSAR", "x.bcsar"]);
        assert_eq!(names(loose_waves(&dir).collect()), ["a/b/z.bcwav"]);
        assert_eq!(names(loose_streams(&dir).collect()), ["a/b/s.bcstm"]);
        assert_eq!(
            names(reference_exports(&dir, &["sf2"])),
            ["a/ref/export/s/out.sf2"]
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}

pub mod sf2;
pub mod smf;
