//! Every INFO block in the corpus reads and writes back unchanged.

use sarkit_format::{Endian, FileHeader, Info, Reader, Writer, common::type_id};
use sarkit_testkit::{archives, require_corpus};

#[test]
fn corpus_info_round_trip() {
    let dir = require_corpus!();
    let mut sounds = 0;
    let mut failures = Vec::new();
    for path in archives(&dir) {
        let data = std::fs::read(&path).unwrap();
        let file = Reader::new(&data, Endian::Little);
        let header = FileHeader::read(&mut file.clone()).unwrap();
        let block = header.block(type_id::INFO_BLOCK).unwrap();
        let block = file
            .sub(block.reference.offset as usize, block.size as usize)
            .unwrap();
        let info = Info::read(&block).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let mut w = Writer::new(Endian::Little);
        info.write(&mut w).unwrap();
        if w.as_slice() != block.data() {
            let at = w
                .as_slice()
                .iter()
                .zip(block.data())
                .position(|(a, b)| a != b)
                .unwrap_or(w.pos().min(block.len()));
            failures.push(format!(
                "{}: first difference at block offset 0x{at:x} (lengths 0x{:x} vs 0x{:x})",
                path.display(),
                w.pos(),
                block.len()
            ));
        }
        sounds += info.sounds.len();
    }
    eprintln!("{sounds} sounds read");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
