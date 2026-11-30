#![no_main]

use libfuzzer_sys::fuzz_target;
use sarkit_convert::bank_toml::{from_toml, to_toml};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(bank) = from_toml(text) else {
        return;
    };
    let again = to_toml(&bank);
    assert_eq!(from_toml(&again).expect("written TOML reads"), bank);
    let _ = bank.to_bytes();
});
