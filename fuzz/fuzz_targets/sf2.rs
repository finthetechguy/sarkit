#![no_main]

use libfuzzer_sys::fuzz_target;
use sarkit_convert::sf2_import::{ImportOptions, import};
use sarkit_format::Bank;

fuzz_target!(|data: &[u8]| {
    let Ok(imported) = import(data, &ImportOptions::default()) else {
        return;
    };
    let bytes = imported.bank.to_bytes().expect("an imported bank writes");
    let back = Bank::from_bytes(&bytes).expect("a written bank parses");
    // The header's sizes and offsets are only filled in when the bank is written.
    assert_eq!(back.instruments, imported.bank.instruments);
    assert_eq!(back.waves, imported.bank.waves);
    imported.waves.to_bytes().expect("imported waves write");
});
