#![no_main]

use libfuzzer_sys::fuzz_target;
use sarkit_format::Group;

fuzz_target!(|data: &[u8]| {
    let Ok(group) = Group::from_bytes(data) else {
        return;
    };
    assert_eq!(group.to_bytes().expect("a parsed group writes"), data);
    for entry in &group.entries {
        let _ = group.file(entry.file_id);
    }
});
