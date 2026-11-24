#![no_main]

use libfuzzer_sys::fuzz_target;
use sarkit_format::WaveSoundSet;

fuzz_target!(|data: &[u8]| {
    let Ok(set) = WaveSoundSet::from_bytes(data) else {
        return;
    };
    assert_eq!(set.to_bytes().expect("a parsed set writes"), data);
    for i in 0..set.sounds.len() {
        let _ = set.sound_wave(i);
    }
});
