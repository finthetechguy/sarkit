//! Every loose stream in the corpus writes back byte-identical.

use sarkit_format::Stream;
use sarkit_testkit::{loose_streams, require_corpus};

#[test]
fn corpus_streams_round_trip() {
    let dir = require_corpus!();
    let mut failures = Vec::new();
    let mut count = 0;
    for path in loose_streams(&dir) {
        count += 1;
        let bytes = std::fs::read(&path).unwrap();
        match Stream::from_bytes(&bytes) {
            Ok(s) => assert_eq!(s.to_bytes().unwrap(), bytes, "{}", path.display()),
            Err(e) => failures.push(format!("{}: {e}", path.display())),
        }
    }
    eprintln!("{count} streams");
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
