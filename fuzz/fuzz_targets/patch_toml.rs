#![no_main]

use std::path::Path;

use libfuzzer_sys::fuzz_target;
use sarkit_build::patch::PatchFile;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(file) = PatchFile::from_toml(text) else {
        return;
    };
    let options = file.options(Path::new("base"));
    assert_eq!(options.replace.len(), file.replace.len());
    assert_eq!(options.add.len(), file.add.len());
});
