//! Every name in every corpus archive resolves to its own item through the lookup tree.

use sarkit_format::{Endian, FileHeader, Reader, Strg, Writer, common::type_id};
use sarkit_testkit::{archives, require_corpus};

#[test]
fn corpus_names_resolve_by_tree() {
    let dir = require_corpus!();
    let mut total = 0;
    for path in archives(&dir) {
        let data = std::fs::read(&path).unwrap();
        let file = Reader::new(&data, Endian::Little);
        let header = FileHeader::read(&mut file.clone()).unwrap();
        let block = header.block(type_id::STRG_BLOCK).unwrap();
        let block = file
            .sub(block.reference.offset as usize, block.size as usize)
            .unwrap();
        let strg = Strg::read(&block).unwrap_or_else(|e| panic!("{}: {e}", path.display()));

        let mut w = Writer::new(Endian::Little);
        strg.write(&mut w).unwrap();
        assert_eq!(w.as_slice(), block.data(), "{}", path.display());

        let mut leaves = 0;
        for node in strg.tree.nodes.iter().filter(|n| n.is_leaf()) {
            let name = strg.name(node.string_index as usize).unwrap();
            assert_eq!(strg.find(name), Some(node.item_id), "{}", path.display());
            leaves += 1;
        }
        assert_eq!(leaves, strg.len(), "{}", path.display());
        total += leaves;
    }
    eprintln!("{total} names resolved");
}
