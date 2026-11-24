#![no_main]

use libfuzzer_sys::fuzz_target;
use sarkit_format::Bank;

fuzz_target!(|data: &[u8]| {
    let Ok(bank) = Bank::from_bytes(data) else {
        return;
    };
    assert_eq!(bank.to_bytes().expect("a parsed bank writes"), data);
    for program in 0..bank.instruments.len().min(64) {
        for key in (0..128).step_by(7) {
            for velocity in [0, 64, 127] {
                let _ = bank.region(program, key, velocity);
            }
        }
    }
});
