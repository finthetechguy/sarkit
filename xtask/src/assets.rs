//! Rejects tracked files that look like retail sound data or are too large.

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const MAGICS: [&[u8; 4]; 18] = [
    b"CSAR", b"CSEQ", b"CBNK", b"CWAR", b"CWAV", b"CSTM", b"CWSD", b"CGRP", b"FSAR", b"FSEQ",
    b"FBNK", b"FWAR", b"FWAV", b"FSTM", b"FSTP", b"FWSD", b"FGRP", b"RSAR",
];

const MAX_SIZE: u64 = 2 * 1024 * 1024;

const ALLOWED_DIR: &str = "tests/fixtures/synthetic/";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Problem {
    Magic { path: PathBuf, magic: String },
    TooLarge { path: PathBuf, size: u64 },
    Unreadable { path: PathBuf, error: String },
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::Magic { path, magic } => write!(
                f,
                "{}: starts with `{magic}` but is not under `{ALLOWED_DIR}`",
                path.display()
            ),
            Problem::TooLarge { path, size } => {
                write!(f, "{}: {size} bytes is over the 2 MB limit", path.display())
            }
            Problem::Unreadable { path, error } => write!(f, "{}: {error}", path.display()),
        }
    }
}

pub(crate) fn run(root: &Path) -> ExitCode {
    let files = match tracked_files(root) {
        Ok(files) => files,
        Err(error) => {
            eprintln!("check-assets: {error}");
            return ExitCode::FAILURE;
        }
    };
    let problems = check(root, &files);
    if problems.is_empty() {
        println!("check-assets: {} tracked files are clean", files.len());
        return ExitCode::SUCCESS;
    }
    for problem in &problems {
        eprintln!("check-assets: {problem}");
    }
    ExitCode::FAILURE
}

pub(crate) fn tracked_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let output = Command::new("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(root)
        .output()
        .map_err(|e| format!("failed to run `git ls-files`: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(output
        .stdout
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| PathBuf::from(String::from_utf8_lossy(p).into_owned()))
        .collect())
}

pub(crate) fn check(root: &Path, files: &[PathBuf]) -> Vec<Problem> {
    let mut problems = Vec::new();
    for rel in files {
        let path = root.join(rel);
        // Files deleted from the work tree but still in the index are skipped.
        let Ok(meta) = path.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        if meta.len() > MAX_SIZE {
            problems.push(Problem::TooLarge {
                path: rel.clone(),
                size: meta.len(),
            });
        }
        let mut head = Vec::with_capacity(4);
        let read = File::open(&path).and_then(|f| f.take(4).read_to_end(&mut head));
        match read {
            Ok(4) if MAGICS.iter().any(|m| m[..] == head[..]) && !is_allowed(rel) => {
                problems.push(Problem::Magic {
                    path: rel.clone(),
                    magic: String::from_utf8_lossy(&head).into_owned(),
                })
            }
            Ok(_) => {}
            Err(e) => problems.push(Problem::Unreadable {
                path: rel.clone(),
                error: e.to_string(),
            }),
        }
    }
    problems
}

fn is_allowed(rel: &Path) -> bool {
    let rel = rel.to_string_lossy().replace('\\', "/");
    rel.starts_with(ALLOWED_DIR) || rel.contains(&format!("/{ALLOWED_DIR}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("sarkit-xtask-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }

        fn write(&self, rel: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
            PathBuf::from(rel)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn rejects_magic_outside_fixtures() {
        let dir = TempDir::new("magic");
        let bad = dir.write("data/song.bin", b"CSAR\xff\xfe\x40\x00");
        let problems = check(&dir.0, std::slice::from_ref(&bad));
        assert_eq!(
            problems,
            vec![Problem::Magic {
                path: bad,
                magic: "CSAR".into()
            }]
        );
    }

    #[test]
    fn allows_magic_in_synthetic_fixtures() {
        let dir = TempDir::new("fixture");
        let top = dir.write("tests/fixtures/synthetic/a.bcsar", b"CSAR....");
        let nested = dir.write(
            "crates/format/tests/fixtures/synthetic/b.bcwav",
            b"CWAV....",
        );
        assert!(check(&dir.0, &[top, nested]).is_empty());
    }

    #[test]
    fn allows_other_and_short_files() {
        let dir = TempDir::new("plain");
        let a = dir.write("a.txt", b"CS");
        let b = dir.write("b.txt", b"csar lower case");
        let c = dir.write("c.txt", b"");
        assert!(check(&dir.0, &[a, b, c]).is_empty());
    }

    #[test]
    fn rejects_large_files() {
        let dir = TempDir::new("large");
        let big = dir.write("big.bin", &vec![0u8; MAX_SIZE as usize + 1]);
        let problems = check(&dir.0, std::slice::from_ref(&big));
        assert_eq!(
            problems,
            vec![Problem::TooLarge {
                path: big,
                size: MAX_SIZE + 1
            }]
        );
    }

    #[test]
    fn workspace_tree_is_clean() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let Ok(files) = tracked_files(root) else {
            eprintln!("skipped: not a git checkout");
            return;
        };
        assert_eq!(check(root, &files), vec![]);
    }
}
