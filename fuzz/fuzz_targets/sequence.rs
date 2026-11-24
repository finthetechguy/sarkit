#![no_main]

use libfuzzer_sys::fuzz_target;
use sarkit_convert::mml::disassemble;
use sarkit_format::seq::{decode, encode};
use sarkit_format::{Endian, Sequence, Writer};

/// Decodes every command in order, and checks each one encodes back to its bytes.
fn walk(code: &[u8], endian: Endian) {
    let mut pc = 0;
    while pc < code.len() {
        let Ok((event, next)) = decode(code, pc, endian) else {
            return;
        };
        let mut w = Writer::new(endian);
        encode(&event, &mut w).expect("a decoded command encodes");
        assert_eq!(w.into_inner(), &code[pc..next], "command at {pc:#x}");
        pc = next;
    }
}

fuzz_target!(|data: &[u8]| {
    if let Ok(seq) = Sequence::from_bytes(data) {
        assert_eq!(seq.to_bytes().expect("a parsed sequence writes"), data);
        let labels: Vec<(u32, &str)> = seq
            .labels
            .iter()
            .filter_map(|l| Some((l.offset, l.name_str()?)))
            .collect();
        for &(offset, name) in &labels {
            let _ = disassemble(seq.data(), seq.data_endian(), offset, name, &labels);
        }
        walk(seq.data(), seq.data_endian());
        return;
    }
    let Some((&flags, code)) = data.split_first() else {
        return;
    };
    let endian = if flags & 1 == 0 {
        Endian::Big
    } else {
        Endian::Little
    };
    walk(code, endian);
    let start = u32::from(flags >> 1).min(code.len() as u32);
    let _ = disassemble(code, endian, start, "start", &[]);
});
