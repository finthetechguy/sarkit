#![no_main]

use libfuzzer_sys::fuzz_target;
use sarkit_format::{ItemId, SoundArchive};

fuzz_target!(|data: &[u8]| {
    let Ok(archive) = SoundArchive::from_bytes(data) else {
        return;
    };
    let info = archive.info();
    for i in 0..info.files.len() as u32 {
        let _ = archive.file_data(i);
    }
    for (i, sound) in info.sounds.iter().enumerate() {
        let _ = archive.name(ItemId::new(1, i as u32));
        let _ = sound.track_mask();
        if let Some(seq) = sound.sequence() {
            let _ = seq.start_offset();
            for &bank in &seq.banks {
                let _ = archive.bank(bank);
            }
        }
    }
    let bytes = archive.to_bytes().expect("a parsed archive writes");
    let again = SoundArchive::from_bytes(&bytes).expect("a written archive parses");
    assert_eq!(again.to_bytes().expect("writes again"), bytes);
});
