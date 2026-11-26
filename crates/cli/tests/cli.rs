//! Runs the `sarkit` binary on the synthetic archive.

use std::path::PathBuf;
use std::process::Command;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/synthetic/synthetic.bcsar")
}

fn run(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_sarkit"))
        .args(args)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

fn json(args: &[&str]) -> serde_json::Value {
    let (ok, out, err) = run(args);
    assert!(ok, "{err}");
    serde_json::from_str(&out).unwrap()
}

#[test]
fn info() {
    let path = fixture();
    let path = path.to_str().unwrap();
    let v = json(&["info", "--json", path]);
    assert_eq!(v["format"], "CSAR");
    assert_eq!(v["version"], "2.0.0");
    assert_eq!(v["sounds"]["sequence"], 1);
    assert_eq!(v["files"]["internal"], 3);
    let (ok, text, _) = run(&["info", path]);
    assert!(ok && text.contains("sounds         1 (1 sequence, 0 wave, 0 stream)"));
}

#[test]
fn list() {
    let path = fixture();
    let path = path.to_str().unwrap();
    let v = json(&["list", "--json", path]);
    let s = &v["sounds"][0];
    assert_eq!(s["name"], "SEQ_SHORT");
    assert_eq!(s["kind"], "sequence");
    assert_eq!(s["file_id"], 0);
    assert_eq!(s["start_offset"], 0);
    assert_eq!(s["banks"], serde_json::json!([0]));
    assert_eq!(v["counts"]["files"], 3);
    let (ok, text, _) = run(&["list", path]);
    assert!(ok && text.contains("SEQ_SHORT"));
}

#[test]
fn tree() {
    let path = fixture();
    let path = path.to_str().unwrap();
    let v = json(&["tree", "--json", "--sound", "SEQ_SHORT", path]);
    let bank = &v[0]["banks"][0];
    assert_eq!(bank["name"], "BANK_SINE");
    assert_eq!(bank["file"]["id"], 1);
    assert_eq!(bank["wave_archives"][0]["file"]["id"], 2);
    let (ok, text, _) = run(&["tree", path]);
    assert!(ok);
    assert_eq!(
        text,
        "0 SEQ_SHORT  sequence  file 0\n  bank 0 BANK_SINE  file 1\n    wave archive 0 -  file 2\n"
    );
}

#[test]
fn errors() {
    let (ok, _, err) = run(&["list", "no-such-file.bcsar"]);
    assert!(!ok && err.starts_with("error: no-such-file.bcsar"));
    let path = fixture();
    let (ok, _, err) = run(&["tree", "--sound", "NOPE", path.to_str().unwrap()]);
    assert!(!ok && err.contains("no sound named `NOPE`"));
}

#[test]
fn extract() {
    let out = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("extract_synthetic");
    let _ = std::fs::remove_dir_all(&out);
    let path = fixture();
    let (ok, text, err) = run(&[
        "extract",
        path.to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
    ]);
    assert!(ok, "{err}");
    assert!(text.ends_with("skipped 0\n"), "{text}");
    let dir = fixture().parent().unwrap().to_path_buf();
    for (name, fixture) in [
        ("SEQ_SHORT.bcseq", "short.bcseq"),
        ("BANK_SINE.bcbnk", "sine.bcbnk"),
        ("FILE_2.bcwar", "sine.bcwar"),
    ] {
        assert_eq!(
            std::fs::read(out.join(name)).unwrap(),
            std::fs::read(dir.join(fixture)).unwrap(),
            "{name}"
        );
    }
    let (ok, text, _) = run(&[
        "extract",
        path.to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
        "--only",
        "BANK_SINE",
    ]);
    assert!(
        ok && text.starts_with("file    1  BANK_SINE.bcbnk\n"),
        "{text}"
    );
    let (ok, _, err) = run(&[
        "extract",
        path.to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
        "--only",
        "NOPE",
    ]);
    assert!(!ok && err.contains("no item named `NOPE`"));
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn disasm() {
    let path = fixture();
    let path = path.to_str().unwrap();
    let (ok, text, err) = run(&["disasm", path, "SEQ_SHORT"]);
    assert!(ok, "{err}");
    let snapshot =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../convert/tests/snapshots/short.mml");
    assert_eq!(text, std::fs::read_to_string(snapshot).unwrap());
    let (ok, text, _) = run(&["disasm", path, "SEQ_SHORT", "--from", "0x2"]);
    assert!(ok && text.starts_with("; 0x0002\n"), "{text}");
    let (ok, _, err) = run(&["disasm", path, "SEQ_SHORT", "--from", "0x100000"]);
    assert!(!ok && err.contains("past the end"), "{err}");
    let (ok, _, err) = run(&["disasm", path, "BANK_SINE"]);
    assert!(!ok && err.contains("no sound named `BANK_SINE`"), "{err}");
}

#[test]
fn census() {
    let dir = fixture().parent().unwrap().to_path_buf();
    let v = json(&["census", "--json", dir.to_str().unwrap()]);
    assert_eq!(v["archives"], 1);
    assert_eq!(v["sequences"], 1);
    let rows = v["commands"].as_array().unwrap();
    let row = |name: &str| rows.iter().find(|r| r["name"] == name).unwrap().clone();
    assert_eq!(row("note")["sites"], 4);
    assert_eq!(row("wait")["sites"], 4);
    assert_eq!(row("pan")["code"], "0xc0");
    assert_eq!(row("_t prefix")["sites"], 1);
    assert_eq!(row("fin")["archives"], 1);
    let (ok, text, _) = run(&["census", dir.to_str().unwrap()]);
    assert!(
        ok && text.starts_with("1 archives, 1 sequences, "),
        "{text}"
    );
}

fn temp_wav(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    dir.join(name)
}

#[test]
fn render_writes_a_wav() {
    let path = fixture();
    let path = path.to_str().unwrap();
    let (ok, _, err) = run(&["list", path]);
    assert!(ok, "{err}");
    let sound = synthetic_sequence(path);
    let out = temp_wav("render.wav");
    let out_s = out.to_str().unwrap();
    let (ok, text, err) = run(&["render", path, &sound, "-o", out_s, "--secs", "2"]);
    assert!(ok, "{err}");
    assert!(text.contains("notes:"), "{text}");
    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(&bytes[..4], b"RIFF");
    assert!(bytes.len() > 44 && bytes[44..].iter().any(|&b| b != 0));

    let (ok, _, err) = run(&[
        "render", path, &sound, "-o", out_s, "--secs", "1", "--float", "--mute", "0",
    ]);
    assert!(ok, "{err}");
    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(&bytes[20..22], &[3, 0]);
    assert!(
        bytes[44..].iter().all(|&b| b == 0),
        "muted track still plays"
    );

    let (ok, _, err) = run(&["render", path, &sound, "-o", out_s, "--solo", "16"]);
    assert!(!ok && err.contains("track 16"), "{err}");
    let (ok, _, err) = run(&["render", path, "NO_SUCH_SOUND", "-o", out_s]);
    assert!(!ok && err.contains("NO_SUCH_SOUND"), "{err}");
}

#[test]
fn quality_sets_defaults_that_options_override() {
    let path = fixture();
    let path = path.to_str().unwrap();
    let sound = synthetic_sequence(path);
    let render = |name: &str, extra: &[&str]| {
        let out = temp_wav(name);
        let mut args = vec![
            "render",
            path,
            &sound,
            "-o",
            out.to_str().unwrap(),
            "--secs",
            "2",
        ];
        args.extend_from_slice(extra);
        let (ok, _, err) = run(&args);
        assert!(ok, "{err}");
        std::fs::read(&out).unwrap()
    };
    let high = render("q_high.wav", &[]);
    assert_eq!(high, render("q_high_named.wav", &["--quality", "high"]));
    let hardware = render("q_hw.wav", &["--quality", "hardware"]);
    assert_ne!(high, hardware);
    let explicit = &[
        "--interp",
        "hardware",
        "--limiter",
        "hard",
        "--voices",
        "24",
    ];
    assert_eq!(hardware, render("q_hw_explicit.wav", explicit));
    let back = &[
        "--quality",
        "hardware",
        "--interp",
        "sinc",
        "--limiter",
        "limit",
    ];
    let back = render("q_hw_back.wav", back);
    assert_eq!(back, render("q_high_24.wav", &["--voices", "24"]));
}

#[test]
fn testnote_writes_a_wav() {
    let path = fixture();
    let path = path.to_str().unwrap();
    let sound = synthetic_sequence(path);
    let out = temp_wav("note.wav");
    let out_s = out.to_str().unwrap();
    let (ok, _, err) = run(&[
        "testnote", path, &sound, "0", "60", "-o", out_s, "--secs", "0.5",
    ]);
    assert!(ok, "{err}");
    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(bytes.len(), 44 + 24000 * 4);
    let (ok, _, err) = run(&["testnote", path, &sound, "5", "60", "-o", out_s]);
    assert!(!ok && err.contains("program 5"), "{err}");
}

/// Name of the synthetic archive's sequence sound.
fn synthetic_sequence(path: &str) -> String {
    let v = json(&["list", "--json", path]);
    v["sounds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["kind"] == "sequence")
        .unwrap()["name"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn export_writes_midi_and_soundfont() {
    let path = fixture();
    let path = path.to_str().unwrap();
    let sound = synthetic_sequence(path);
    let base = temp_wav("export");
    let base_s = base.to_str().unwrap();
    let (ok, text, err) = run(&["export", path, &sound, "-o", base_s]);
    assert!(ok, "{err}");
    assert!(
        text.contains("format 0") && text.contains("presets"),
        "{text}"
    );
    let mid = std::fs::read(format!("{base_s}.mid")).unwrap();
    let sf2 = std::fs::read(format!("{base_s}.sf2")).unwrap();
    assert_eq!(&mid[..4], b"MThd");
    assert_eq!((&sf2[..4], &sf2[8..12]), (&b"RIFF"[..], &b"sfbk"[..]));

    let only = temp_wav("only.mid");
    let only_s = only.to_str().unwrap();
    let (ok, _, err) = run(&[
        "export",
        path,
        &sound,
        "--midi",
        only_s,
        "--midi-format",
        "1",
        "--pure",
    ]);
    assert!(ok, "{err}");
    assert_eq!(&std::fs::read(&only).unwrap()[8..10], &[0, 1]);

    let (ok, _, err) = run(&["export", path, &sound]);
    assert!(!ok && err.contains("nothing to write"), "{err}");
    let (ok, _, _) = run(&["export", path, &sound, "-o", base_s, "--midi-format", "2"]);
    assert!(!ok);
}

fn synthetic(name: &str) -> PathBuf {
    fixture().with_file_name(name)
}

/// Runs `decode` on a synthetic file and returns the WAV's rate, channel count and samples.
fn decode(name: &str) -> (u32, u16, Vec<i16>) {
    let out = std::env::temp_dir().join(format!("sarkit-decode-{}-{name}.wav", std::process::id()));
    let (ok, _, err) = run(&[
        "decode",
        synthetic(name).to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
    ]);
    assert!(ok, "{err}");
    let bytes = std::fs::read(&out).unwrap();
    std::fs::remove_file(&out).unwrap();
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!(u16::from_le_bytes([bytes[34], bytes[35]]), 16);
    let channels = u16::from_le_bytes([bytes[22], bytes[23]]);
    let rate = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    let samples = bytes[44..]
        .chunks(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    (rate, channels, samples)
}

#[test]
fn decode_writes_the_exact_samples() {
    use sarkit_engine::bank::DecodedWave;
    use sarkit_format::{Endian, Wave};

    // PCM16 samples come out as stored.
    let bytes = std::fs::read(synthetic("sine_pcm16.bcwav")).unwrap();
    let wave = Wave::from_bytes(&bytes).unwrap();
    let raw = wave.samples(0).unwrap();
    let stored: Vec<i16> = raw[..wave.loop_end as usize * 2]
        .chunks(2)
        .map(|b| match wave.header.endian {
            Endian::Little => i16::from_le_bytes([b[0], b[1]]),
            Endian::Big => i16::from_be_bytes([b[0], b[1]]),
        })
        .collect();
    assert_eq!(decode("sine_pcm16.bcwav"), (wave.sample_rate, 1, stored));

    // DSP ADPCM matches the engine's wave decoder.
    let bytes = std::fs::read(synthetic("sine_dsp.bcwav")).unwrap();
    let engine = DecodedWave::decode(&bytes).unwrap();
    assert_eq!(
        decode("sine_dsp.bcwav"),
        (engine.sample_rate, 1, engine.samples)
    );

    // A looping stream is decoded once, to its loop end.
    let bytes = std::fs::read(synthetic("sine.bcstm")).unwrap();
    let stream = sarkit_format::Stream::from_bytes(&bytes).unwrap();
    let (rate, length) = (stream.info.sample_rate, stream.info.loop_end as usize);
    let reader =
        sarkit_engine::StreamReader::new(Box::new(sarkit_engine::MemoryStream::new(stream)), &[0])
            .unwrap();
    let once: Vec<i16> = reader.take(length).map(|[s, _]| s).collect();
    assert_eq!(decode("sine.bcstm"), (rate, 1, once));
}

#[test]
fn decode_refuses_other_files() {
    let out = std::env::temp_dir().join("sarkit-decode-refused.wav");
    let (ok, _, err) = run(&[
        "decode",
        fixture().to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
    ]);
    assert!(!ok && err.contains("not a wave or stream file"), "{err}");
}
