//! Smoke test that lists the corpus.

use sarkit_testkit::{archives, loose_streams, loose_waves, require_corpus};

#[test]
fn lists_corpus() {
    let dir = require_corpus!();
    let archives: Vec<_> = archives(&dir).collect();
    let waves = loose_waves(&dir).count();
    let streams = loose_streams(&dir).count();
    for path in &archives {
        eprintln!("{}", path.strip_prefix(&dir).unwrap_or(path).display());
    }
    eprintln!(
        "{} archives, {waves} loose waves, {streams} loose streams",
        archives.len()
    );
    assert!(
        !archives.is_empty(),
        "no .bcsar files found under {}",
        dir.display()
    );
}
