#![no_main]

use libfuzzer_sys::fuzz_target;
use sarkit_format::{Wave, WaveArchive};

fn check_wave(data: &[u8]) {
    let Ok(wave) = Wave::from_bytes(data) else {
        return;
    };
    assert_eq!(wave.to_bytes().expect("a parsed wave writes"), data);
    let _ = wave.codec();
    for ch in 0..wave.channels.len() {
        let _ = wave.samples(ch);
    }
}

fuzz_target!(|data: &[u8]| {
    if let Ok(archive) = WaveArchive::from_bytes(data) {
        assert_eq!(archive.to_bytes().expect("a parsed archive writes"), data);
        for i in 0..archive.waves.len() {
            if let Some(bytes) = archive.wave_data(i) {
                check_wave(bytes);
            }
        }
        return;
    }
    check_wave(data);
});
