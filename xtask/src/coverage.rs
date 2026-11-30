//! Line coverage per crate, from an lcov file written by `cargo llvm-cov --lcov`.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;

/// Lines found and lines hit, by crate folder name.
pub(crate) fn per_crate(lcov: &str, root: &Path) -> BTreeMap<String, (u64, u64)> {
    let crates = root.join("crates");
    let mut out: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in lcov.lines() {
        if let Some(path) = line.strip_prefix("SF:") {
            current = Path::new(path)
                .strip_prefix(&crates)
                .ok()
                .and_then(|p| p.components().next())
                .map(|c| c.as_os_str().to_string_lossy().into_owned());
        } else if let (Some(name), Some(n)) = (&current, line.strip_prefix("LF:")) {
            out.entry(name.clone()).or_default().0 += n.parse::<u64>().unwrap_or(0);
        } else if let (Some(name), Some(n)) = (&current, line.strip_prefix("LH:")) {
            out.entry(name.clone()).or_default().1 += n.parse::<u64>().unwrap_or(0);
        } else if line == "end_of_record" {
            current = None;
        }
    }
    out
}

/// Prints a Markdown table of line coverage per crate.
pub(crate) fn run(root: &Path, lcov: &Path) -> ExitCode {
    let text = match std::fs::read_to_string(lcov) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{}: {e}", lcov.display());
            return ExitCode::FAILURE;
        }
    };
    let table = per_crate(&text, root);
    if table.is_empty() {
        eprintln!("{}: no files under `crates/`", lcov.display());
        return ExitCode::FAILURE;
    }
    println!("| Crate | Lines | Covered |\n|-------|------:|--------:|");
    let (mut found, mut hit) = (0, 0);
    for (name, (f, h)) in &table {
        println!("| sarkit-{name} | {f} | {} |", percent(*h, *f));
        found += f;
        hit += h;
    }
    println!("| **all** | {found} | {} |", percent(hit, found));
    ExitCode::SUCCESS
}

fn percent(hit: u64, found: u64) -> String {
    match found {
        0 => "-".to_string(),
        _ => format!("{:.1}%", hit as f64 * 100.0 / found as f64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_summed_per_crate() {
        let lcov = "SF:/w/crates/format/src/a.rs\nLF:10\nLH:5\nend_of_record\n\
                    SF:/w/crates/format/src/b.rs\nLF:10\nLH:10\nend_of_record\n\
                    SF:/w/crates/codec/src/lib.rs\nLF:4\nLH:1\nend_of_record\n\
                    SF:/w/xtask/src/main.rs\nLF:99\nLH:0\nend_of_record\n";
        let table = per_crate(lcov, Path::new("/w"));
        assert_eq!(table.len(), 2);
        assert_eq!(table["format"], (20, 15));
        assert_eq!(table["codec"], (4, 1));
        assert_eq!(percent(15, 20), "75.0%");
        assert_eq!(percent(0, 0), "-");
    }
}
