//! Every corpus archive, taken apart into its items and laid out again from them, parses back to
//! the same items.

use sarkit_format::SoundArchive;
use sarkit_format::sar::ArchiveItems;
use sarkit_testkit::{archives, require_corpus};

#[test]
fn corpus_archives_rebuild_from_items() {
    let dir = require_corpus!();
    let (mut total, mut same) = (0, 0);
    for path in archives(&dir) {
        let what = path.display();
        let bytes = std::fs::read(&path).unwrap();
        let archive = SoundArchive::from_bytes(&bytes).unwrap();
        let items = ArchiveItems::from_archive(&archive).unwrap_or_else(|e| panic!("{what}: {e}"));
        let built = items
            .build()
            .and_then(|a| a.to_bytes())
            .unwrap_or_else(|e| panic!("{what}: {e}"));
        let back = SoundArchive::from_bytes(&built).unwrap_or_else(|e| panic!("{what}: {e}"));
        let back = ArchiveItems::from_archive(&back).unwrap();
        assert!(back == items, "{what}: items differ after a rebuild");
        total += 1;
        if built == bytes {
            same += 1;
        } else {
            eprintln!("{what}: same items, different bytes");
        }
    }
    eprintln!("{total} archives rebuilt, {same} byte-identical");
}
