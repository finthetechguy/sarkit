#![no_main]

use std::path::Path;

use libfuzzer_sys::fuzz_target;
use sarkit_build::Project;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(project) = Project::from_toml(text) else {
        return;
    };
    // Some values, such as NaN, have no TOML text that reads back the same.
    if let Ok(again) = project.to_toml() {
        let _ = Project::from_toml(&again);
    }
    let _ = project.names();
    let _ = project.version();
    let _ = project.stream_version();
    let _ = project.validate(Path::new("/nonexistent-sarkit-fuzz"));
});
