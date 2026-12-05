//! Every Wii U (Cafe) and Switch (Nx) file in the corpus parses and writes back byte-identical: archives, the files
//! stored in them, the files embedded in their groups, the waves inside their wave archives, and loose streams, waves
//! and sequences. Each has a header version that the format spec records.

use sarkit_format::{
    Bank, Endian, FileHeader, FileKind, Flavor, Group, Reader, Result, Sequence, SoundArchive,
    Stream, StreamPrefetch, Wave, WaveArchive, WaveSoundSet,
};
use sarkit_testkit::{files_with_ext, require_corpus};

/// The header versions recorded in the format spec; a new one means the spec table needs a new row.
const CAFE_VERSIONS: &[(FileKind, &[u32])] = &[
    (FileKind::SoundArchive, &[0x0002_0000, 0x0002_0200]),
    (FileKind::Sequence, &[0x0001_0000, 0x0002_0000]),
    (FileKind::Bank, &[0x0001_0000]),
    (FileKind::WaveArchive, &[0x0001_0000]),
    (FileKind::Wave, &[0x0001_0100]),
    (FileKind::WaveSound, &[0x0001_0000, 0x0001_0100]),
    (FileKind::Group, &[0x0001_0000]),
    (FileKind::Stream, &[0x0003_0000]),
];

/// The Switch header versions recorded in the format spec.
const NX_VERSIONS: &[(FileKind, &[u32])] = &[
    (
        FileKind::SoundArchive,
        &[0x0002_0200, 0x0002_0400, 0x0002_0500, 0x0002_0600],
    ),
    (FileKind::Sequence, &[0x0002_0000]),
    (FileKind::Bank, &[0x0001_0000]),
    (FileKind::WaveArchive, &[0x0001_0000]),
    (FileKind::Wave, &[0x0001_0200]),
    (FileKind::WaveSound, &[0x0001_0100]),
    (FileKind::Group, &[0x0001_0000]),
    (FileKind::Stream, &[0x0004_0000, 0x0005_0000, 0x0006_0100]),
    (FileKind::StreamPrefetch, &[0x0005_0100]),
];

fn known_versions(flavor: Flavor) -> &'static [(FileKind, &'static [u32])] {
    match flavor {
        Flavor::Nx => NX_VERSIONS,
        _ => CAFE_VERSIONS,
    }
}

/// Parses `data` as a file of `kind` and writes it back. Wave archives and groups also check each file they hold.
fn round_trip(
    flavor: Flavor,
    kind: FileKind,
    data: &[u8],
    what: &str,
    failures: &mut Vec<String>,
) -> usize {
    let mut checked = 1;
    let header = FileHeader::read(&mut Reader::new(data, Endian::Little));
    let header = match header {
        Ok(h) if h.flavor() == Some(flavor) => h,
        _ => {
            failures.push(format!("{what}: not a {flavor:?} file"));
            return checked;
        }
    };
    let known = known_versions(flavor)
        .iter()
        .find(|(k, _)| *k == kind)
        .is_some_and(|(_, v)| v.contains(&header.version));
    if !known {
        failures.push(format!(
            "{what}: {kind:?} version {:#010x} is not in the spec",
            header.version
        ));
    }
    let out: Result<Vec<u8>> = match kind {
        FileKind::SoundArchive => SoundArchive::from_bytes(data).and_then(|f| f.to_bytes()),
        FileKind::Sequence => Sequence::from_bytes(data).and_then(|f| f.to_bytes()),
        FileKind::Bank => Bank::from_bytes(data).and_then(|f| f.to_bytes()),
        FileKind::Wave => Wave::from_bytes(data).and_then(|f| f.to_bytes()),
        FileKind::WaveSound => WaveSoundSet::from_bytes(data).and_then(|f| f.to_bytes()),
        FileKind::Group => Group::from_bytes(data).and_then(|f| {
            for e in &f.entries {
                let Some(file) = &e.data else { continue };
                let what = format!("{what} entry {}", e.file_id);
                match kind_of(file) {
                    Some(kind) => checked += round_trip(flavor, kind, file, &what, failures),
                    None => failures.push(format!("{what}: unknown magic")),
                }
            }
            f.to_bytes()
        }),
        FileKind::Stream => Stream::from_bytes(data).and_then(|f| f.to_bytes()),
        FileKind::StreamPrefetch => StreamPrefetch::from_bytes(data).and_then(|f| f.to_bytes()),
        FileKind::WaveArchive => WaveArchive::from_bytes(data).and_then(|f| {
            for (i, wave) in f.waves.iter().enumerate() {
                if let Some(wave) = wave {
                    let what = format!("{what} wave {i}");
                    checked += round_trip(flavor, FileKind::Wave, wave, &what, failures);
                }
            }
            f.to_bytes()
        }),
        other => {
            failures.push(format!("{what}: no reader for {other:?}"));
            return checked;
        }
    };
    match out {
        Ok(out) if out == data => {}
        Ok(out) => failures.push(format!(
            "{what}: differs at {:x?} (lengths 0x{:x} vs 0x{:x})",
            out.iter().zip(data).position(|(a, b)| a != b),
            out.len(),
            data.len()
        )),
        Err(e) => failures.push(format!("{what}: {e}")),
    }
    checked
}

fn kind_of(data: &[u8]) -> Option<FileKind> {
    FileKind::from_magic(data.get(..4)?.try_into().ok()?)
}

fn flavor_of(data: &[u8]) -> Option<Flavor> {
    FileHeader::read(&mut Reader::new(data, Endian::Little))
        .ok()?
        .flavor()
}

#[test]
fn corpus_f_files_round_trip() {
    let dir = require_corpus!();
    let mut failures = Vec::new();
    let mut checked = [(Flavor::Cafe, 0), (Flavor::Nx, 0)];
    for path in files_with_ext(&dir, &["bfsar", "bfstm", "bfwav", "bfseq"]) {
        let what = path
            .strip_prefix(&dir)
            .unwrap_or(&path)
            .display()
            .to_string();
        let data = std::fs::read(&path).unwrap();
        let (Some(kind), Some(flavor)) = (kind_of(&data), flavor_of(&data)) else {
            failures.push(format!("{what}: unknown magic"));
            continue;
        };
        let Some((_, count)) = checked.iter_mut().find(|(f, _)| *f == flavor) else {
            failures.push(format!("{what}: not an F file"));
            continue;
        };
        *count += round_trip(flavor, kind, &data, &what, &mut failures);
        if kind != FileKind::SoundArchive {
            continue;
        }
        let Ok(archive) = SoundArchive::from_bytes(&data) else {
            continue;
        };
        for id in 0..archive.info().files.len() as u32 {
            let Ok(file) = archive.file_data(id) else {
                continue;
            };
            let what = format!("{what} file {id}");
            match kind_of(file) {
                Some(kind) => *count += round_trip(flavor, kind, file, &what, &mut failures),
                None => failures.push(format!("{what}: unknown magic")),
            }
        }
    }
    eprintln!("files checked: {checked:?}");
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn corpus_f_names_and_settings_resolve() {
    let dir = require_corpus!();
    for path in files_with_ext(&dir, &["bfsar"]) {
        let what = path.display();
        let archive = SoundArchive::from_bytes(&std::fs::read(&path).unwrap())
            .unwrap_or_else(|e| panic!("{what}: {e}"));
        let flavor = archive.header().flavor();
        assert!(matches!(flavor, Some(Flavor::Cafe | Flavor::Nx)), "{what}");
        for (i, sound) in archive.info().sounds.iter().enumerate() {
            let name = archive.string(sound.options.string_id().unwrap()).unwrap();
            assert_eq!(
                archive.sound_by_name(name).unwrap().0 as usize,
                i,
                "{what}: {name}"
            );
        }
        // Read in the wrong byte order these counts come out as multiples of 256.
        let counts = archive.sound_counts().unwrap();
        assert!(
            counts.sequences < 256 && counts.waves < 256,
            "{what}: {counts:?}"
        );
        for sound in &archive.info().sounds {
            if let Some(mask) = sound.stream_track_mask(archive.header().endian) {
                assert!(
                    mask != 0 && mask < 256,
                    "{what}: stream track mask {mask:#x}"
                );
            }
        }
    }
}
