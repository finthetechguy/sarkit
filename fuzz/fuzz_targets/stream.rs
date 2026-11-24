#![no_main]

use libfuzzer_sys::fuzz_target;
use sarkit_format::Stream;

fuzz_target!(|data: &[u8]| {
    let Ok(stream) = Stream::from_bytes(data) else {
        return;
    };
    assert_eq!(stream.to_bytes().expect("a parsed stream writes"), data);
    let _ = stream.codec();
    for block in 0..stream.info.block_count.min(64) {
        for ch in 0..stream.channels.len().min(16) as u8 {
            let _ = stream.block(block, ch);
            let _ = stream.seek_entry(block, ch);
        }
    }
});
