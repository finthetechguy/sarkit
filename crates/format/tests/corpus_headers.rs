//! Every file header in the corpus reads and writes back unchanged.

use sarkit_format::{Endian, FileHeader, FileKind, Flavor, Reader, Writer};
use sarkit_testkit::{files_with_ext, require_corpus};

#[test]
fn corpus_headers_round_trip() {
    let dir = require_corpus!();
    let mut checked = 0;
    for path in files_with_ext(&dir, &["bcsar", "bcwav", "bcstm"]) {
        let data = std::fs::read(&path).unwrap();
        for start in 0..data.len().saturating_sub(6) {
            let magic: [u8; 4] = data[start..start + 4].try_into().unwrap();
            if FileKind::from_magic(magic).is_none() || data[start + 4..start + 6] != [0xff, 0xfe] {
                continue;
            }
            let mut r = Reader::new(&data[start..], Endian::Little);
            let header = FileHeader::read(&mut r)
                .unwrap_or_else(|e| panic!("{} at 0x{start:x}: {e}", path.display()));
            assert_eq!(header.flavor(), Some(Flavor::Ctr));
            let mut w = Writer::new(Endian::Little);
            header.write(&mut w);
            assert_eq!(
                w.as_slice(),
                &data[start..start + r.pos()],
                "{} at 0x{start:x}",
                path.display()
            );
            checked += 1;
        }
    }
    eprintln!("{checked} headers checked");
    assert!(checked > 0);
}
