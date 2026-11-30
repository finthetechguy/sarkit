#![no_main]

use libfuzzer_sys::fuzz_target;
use sarkit_convert::asm::{assemble, decode_text};
use sarkit_format::Sequence;

fuzz_target!(|data: &[u8]| {
    let Ok(assembled) = assemble(&decode_text(data)) else {
        return;
    };
    let bytes = assembled
        .to_sequence()
        .to_bytes()
        .expect("an assembled sequence writes");
    let seq = Sequence::from_bytes(&bytes).expect("a written sequence parses");
    assert!(seq.data().starts_with(&assembled.data));
    assert_eq!(seq.to_bytes().expect("a parsed sequence writes"), bytes);
});
