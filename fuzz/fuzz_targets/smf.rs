#![no_main]

use libfuzzer_sys::fuzz_target;
use sarkit_convert::asm::assemble;
use sarkit_convert::compile::{CompileOptions, compile};

fuzz_target!(|data: &[u8]| {
    let Some((&timebase, smf)) = data.split_first() else {
        return;
    };
    let mut options = CompileOptions::new("fuzz");
    // Mostly the default timebase, sometimes another one.
    if timebase >= 0xf0 {
        options.timebase = u16::from(timebase & 0x0f) * 24;
    }
    let Ok(compiled) = compile(smf, &options) else {
        return;
    };
    assert_eq!(
        assemble(&compiled.text).expect("compiled text assembles"),
        compiled.sequence
    );
    compiled
        .sequence
        .to_sequence()
        .to_bytes()
        .expect("a compiled sequence writes");
});
