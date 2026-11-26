#![no_main]

use libfuzzer_sys::fuzz_target;
use sarkit_format::Stream;
use sarkit_format::stm::StreamHeader;

fuzz_target!(|data: &[u8]| {
    let header = StreamHeader::prefix_len(data)
        .ok()
        .filter(|&n| n <= data.len())
        .and_then(|n| StreamHeader::from_prefix(&data[..n]).ok());
    let Ok(stream) = Stream::from_bytes(data) else {
        return;
    };
    let h = header.expect("a parsed stream has a parsed header");
    assert_eq!(
        (&h.info, &h.tracks, &h.channels, &h.seek),
        (&stream.info, &stream.tracks, &stream.channels, &stream.seek)
    );
    assert_eq!(stream.to_bytes().expect("a parsed stream writes"), data);
    let _ = stream.codec();
    for block in 0..stream.info.block_count.min(64) {
        for ch in 0..stream.channels.len().min(16) as u8 {
            let _ = stream.block(block, ch);
            let _ = stream.seek_entry(block, ch);
        }
    }
});
