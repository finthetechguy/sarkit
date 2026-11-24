//! Walks every sequence sound like the runtime does and checks each command re-encodes exactly.

use std::collections::{BTreeMap, HashSet};

use sarkit_format::seq::{Command, decode, encode};
use sarkit_format::{Sequence, SoundArchive, Writer};
use sarkit_testkit::{archives, require_corpus};

#[test]
fn corpus_bytecode_walk() {
    let dir = require_corpus!();
    let mut commands = 0;
    for path in archives(&dir) {
        let archive = SoundArchive::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
        let mut parsed: BTreeMap<u32, Sequence> = BTreeMap::new();
        let mut visited: HashSet<(u32, usize)> = HashSet::new();
        for sound in &archive.info().sounds {
            let Some(info) = sound.sequence() else {
                continue;
            };
            let Ok(data) = archive.file_data(sound.file_id) else {
                continue;
            };
            let seq = parsed
                .entry(sound.file_id)
                .or_insert_with(|| Sequence::from_bytes(data).unwrap());
            let endian = seq.data_endian();
            let data = &seq.data;
            let mut pending = vec![info.start_offset() as usize];
            while let Some(mut pc) = pending.pop() {
                loop {
                    if !visited.insert((sound.file_id, pc)) {
                        break;
                    }
                    let (ev, next) = decode(data, pc, endian).unwrap_or_else(|e| {
                        panic!("{} file {} at 0x{pc:x}: {e}", path.display(), sound.file_id)
                    });
                    let mut w = Writer::new(endian);
                    encode(&ev, &mut w).unwrap();
                    assert_eq!(
                        w.as_slice(),
                        &data[pc..next],
                        "{} file {} at 0x{pc:x}: {ev:?}",
                        path.display(),
                        sound.file_id
                    );
                    commands += 1;
                    match ev.command {
                        Command::OpenTrack { offset, .. } | Command::Call(offset) => {
                            pending.push(offset as usize)
                        }
                        Command::Jump(offset) => {
                            pending.push(offset as usize);
                            if !ev.conditional {
                                break;
                            }
                        }
                        Command::Ret | Command::Fin if !ev.conditional => break,
                        _ => {}
                    }
                    pc = next;
                }
            }
        }
    }
    eprintln!("{commands} commands walked");
    assert!(commands > 0);
}
