//! `decode` gives the same samples as `vgmstream-cli` for the synthetic streams and waves, for streams built
//! with each PCM and DSP codec, and for every loose corpus wave and stream. Skipped when `vgmstream-cli` is not installed.

use std::path::{Path, PathBuf};
use std::process::Command;

use sarkit_testkit::{corpus_dir, loose_streams, loose_waves};

/// The WAV's channel count, rate and sample bytes.
fn read_wav(path: &Path) -> (u16, u32, Vec<u8>) {
    let bytes = std::fs::read(path).unwrap();
    assert_eq!(&bytes[..4], b"RIFF", "{}", path.display());
    let (mut format, mut data) = (None, None);
    let mut b = &bytes[12..];
    while b.len() >= 8 {
        let len = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
        let body = &b[8..(8 + len).min(b.len())];
        match &b[..4] {
            b"fmt " => format = Some(body.to_vec()),
            b"data" => data = Some(body.to_vec()),
            _ => {}
        }
        b = &b[(8 + len + (len & 1)).min(b.len())..];
    }
    let format = format.unwrap();
    let channels = u16::from_le_bytes([format[2], format[3]]);
    let rate = u32::from_le_bytes(format[4..8].try_into().unwrap());
    (channels, rate, data.unwrap())
}

/// Decodes `file` with both tools; `None` if `vgmstream-cli` does not run.
fn compare(file: &Path, out: &Path) -> Option<Result<(), String>> {
    let ours = out.join("sarkit.wav");
    let theirs = out.join("vgmstream.wav");
    let vgm = Command::new("vgmstream-cli")
        .arg("-i")
        .arg("-o")
        .arg(&theirs)
        .arg(file)
        .output()
        .ok()?;
    if !vgm.status.success() {
        return Some(Err(format!("{}: vgmstream failed", file.display())));
    }
    let run = Command::new(env!("CARGO_BIN_EXE_sarkit"))
        .arg("decode")
        .arg("-o")
        .arg(&ours)
        .arg(file)
        .output()
        .unwrap();
    if !run.status.success() {
        let err = String::from_utf8_lossy(&run.stderr);
        return Some(Err(format!("{}: {err}", file.display())));
    }
    let (a, b) = (read_wav(&ours), read_wav(&theirs));
    Some(if a == b {
        Ok(())
    } else {
        Err(format!(
            "{}: {} ch {} Hz {} bytes, vgmstream {} ch {} Hz {} bytes",
            file.display(),
            a.0,
            a.1,
            a.2.len(),
            b.0,
            b.1,
            b.2.len()
        ))
    })
}

/// Stereo streams built with the default retail layout, written to `dir`.
fn built_streams(dir: &Path) -> Vec<PathBuf> {
    use sarkit_format::Stream;
    use sarkit_format::stm::StreamSpec;
    use sarkit_format::wav::Codec;
    let tone = |phase: usize| -> Vec<i16> {
        (0..50_000)
            .map(|i| (((i + phase) * 7919 % 4001) as i32 - 2000) as i16 * 6)
            .collect()
    };
    let (a, b) = (tone(0), tone(13));
    [Codec::DspAdpcm, Codec::Pcm16, Codec::Pcm8]
        .iter()
        .map(|&codec| {
            let spec = StreamSpec::new(vec![&a, &b], codec, 32728).looped(3000, 49_000);
            let bytes = Stream::build(&spec).unwrap().to_bytes().unwrap();
            let path = dir.join(format!("built_{codec:?}.bcstm"));
            std::fs::write(&path, bytes).unwrap();
            path
        })
        .collect()
}

#[test]
fn decode_matches_vgmstream() {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/synthetic");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&fixtures)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "bcwav" || e == "bcstm"))
        .collect();
    files.sort();
    assert!(!files.is_empty());
    if let Some(dir) = corpus_dir() {
        files.extend(loose_waves(&dir));
        files.extend(loose_streams(&dir));
    }
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("vgmstream");
    std::fs::create_dir_all(&out).unwrap();
    files.extend(built_streams(&out));
    let mut failures = Vec::new();
    for file in &files {
        match compare(file, &out) {
            None => {
                eprintln!("skipped: vgmstream-cli is not installed");
                return;
            }
            Some(Err(e)) => failures.push(e),
            Some(Ok(())) => {}
        }
    }
    eprintln!("{} files match vgmstream", files.len() - failures.len());
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
