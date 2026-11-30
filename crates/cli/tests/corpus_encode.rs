//! Every loose corpus wave and stream decodes, encodes again with its own codec, and decodes to the
//! same rate, channels, length and loop, with PCM samples kept exactly and ADPCM samples close.

use std::path::{Path, PathBuf};
use std::process::Command;

use sarkit_convert::audio::{self, Audio};
use sarkit_format::wav::Codec;
use sarkit_format::{Stream, Wave};
use sarkit_testkit::{loose_streams, loose_waves, require_corpus};

/// Runs the tool and returns its error output if it fails.
fn sarkit(args: &[&Path]) -> Result<(), String> {
    let out = Command::new(env!("CARGO_BIN_EXE_sarkit"))
        .args(args)
        .output()
        .unwrap();
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

fn decode(file: &Path, wav: &Path) -> Result<Audio, String> {
    sarkit(&[Path::new("decode"), file, Path::new("-o"), wav])?;
    audio::read(&std::fs::read(wav).unwrap()).map_err(|e| e.to_string())
}

/// Signal to error ratio in dB of `b` against `a`.
fn snr(a: &[i16], b: &[i16]) -> f64 {
    let (mut s, mut e) = (0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (f64::from(*x), f64::from(*y));
        s += x * x;
        e += (x - y) * (x - y);
    }
    10.0 * (s / e.max(1.0)).log10()
}

/// Decodes, encodes and decodes one file, using `dir` for the files in between.
fn round_trip(file: &Path, dir: &Path) -> Result<(), String> {
    let bytes = std::fs::read(file).unwrap();
    let (codec, ext) = if file.extension().is_some_and(|e| e == "bcstm") {
        let s = Stream::from_bytes(&bytes).map_err(|e| e.to_string())?;
        (s.codec(), "bcstm")
    } else {
        let w = Wave::from_bytes(&bytes).map_err(|e| e.to_string())?;
        (w.codec(), "bcwav")
    };
    let codec = match codec.ok_or("unknown codec")? {
        Codec::DspAdpcm => "dsp",
        Codec::ImaAdpcm => "ima",
        Codec::Pcm16 => "pcm16",
        Codec::Pcm8 => "pcm8",
        other => return Err(format!("no encoder for {other:?}")),
    };
    let (first, encoded, second) = (
        dir.join("first.wav"),
        dir.join(format!("encoded.{ext}")),
        dir.join("second.wav"),
    );
    let a = decode(file, &first)?;
    sarkit(&[
        Path::new("encode"),
        &first,
        Path::new("-o"),
        &encoded,
        Path::new("--codec"),
        Path::new(codec),
    ])?;
    let b = decode(&encoded, &second)?;
    let shape = |x: &Audio| (x.sample_rate, x.channels.len(), x.len(), x.loop_points);
    if shape(&a) != shape(&b) {
        return Err(format!("{:?} became {:?}", shape(&a), shape(&b)));
    }
    for (ch, (x, y)) in a.channels.iter().zip(&b.channels).enumerate() {
        let peak = x.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
        let floor = match codec {
            "pcm16" | "pcm8" if x != y => return Err(format!("channel {ch}: PCM samples changed")),
            "dsp" => 15.0,
            "ima" => 30.0,
            _ => continue,
        };
        // Quiet channels are skipped, as rounding dominates their error.
        if peak >= 1024 && snr(x, y) < floor {
            return Err(format!("channel {ch}: {codec} at {:.1} dB", snr(x, y)));
        }
    }
    Ok(())
}

#[test]
fn corpus_decode_encode_decode() {
    let dir = require_corpus!();
    let files: Vec<PathBuf> = loose_waves(&dir).chain(loose_streams(&dir)).collect();
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get());
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR")).join("corpus-encode");
    let failures: Vec<String> = std::thread::scope(|scope| {
        let handles: Vec<_> = files
            .chunks(files.len().div_ceil(workers).max(1))
            .enumerate()
            .map(|(i, chunk)| {
                let work = tmp.join(i.to_string());
                scope.spawn(move || {
                    std::fs::create_dir_all(&work).unwrap();
                    chunk
                        .iter()
                        .filter_map(|f| {
                            round_trip(f, &work)
                                .err()
                                .map(|e| format!("{}: {e}", f.display()))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    });
    eprintln!("{} files round-trip", files.len() - failures.len());
    assert!(!files.is_empty());
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
