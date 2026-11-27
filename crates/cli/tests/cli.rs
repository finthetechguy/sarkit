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
fn whole_listing_assembles_back() {
    let path = fixture();
    let path = path.to_str().unwrap();
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("asm");
    std::fs::create_dir_all(&tmp).unwrap();
    let (ok, _, err) = run(&["extract", path, "-o", tmp.to_str().unwrap()]);
    assert!(ok, "{err}");
    let original = tmp.join("SEQ_SHORT.bcseq");
    let (ok, whole, err) = run(&["disasm", path, "SEQ_SHORT", "--whole"]);
    assert!(ok && whole.starts_with("SEQ_SHORT:\n"), "{err}");
    let (ok, loose, _) = run(&["disasm", original.to_str().unwrap()]);
    assert!(ok && loose == whole);
    let (text, built) = (tmp.join("short.mml"), tmp.join("short.bcseq"));
    std::fs::write(&text, &whole).unwrap();
    let (ok, out, err) = run(&["asm", text.to_str().unwrap(), "-o", built.to_str().unwrap()]);
    assert!(ok, "{err}");
    assert!(
        out.ends_with(": 192 bytes, 37 bytes of code, 1 label\n"),
        "{out}"
    );
    assert_eq!(
        std::fs::read(&built).unwrap(),
        std::fs::read(&original).unwrap()
    );

    std::fs::write(&text, "start:\n    jump nowhere\n").unwrap();
    let (ok, _, err) = run(&["asm", text.to_str().unwrap(), "-o", built.to_str().unwrap()]);
    assert!(
        !ok && err.contains("line 2: unknown label `nowhere`"),
        "{err}"
    );
    let (ok, _, err) = run(&["disasm", original.to_str().unwrap(), "SEQ_SHORT"]);
    assert!(!ok && err.contains("listed whole"), "{err}");
    let (ok, _, err) = run(&["disasm", path]);
    assert!(!ok && err.contains("name a sequence sound"), "{err}");
}

#[test]
fn compile_midi() {
    let path = fixture();
    let path = path.to_str().unwrap();
    let mid = temp_wav("compile.mid");
    let (ok, _, err) = run(&["export", path, "SEQ_SHORT", "--midi", mid.to_str().unwrap()]);
    assert!(ok, "{err}");
    let (out, mml) = (temp_wav("compile.bcseq"), temp_wav("compile.mml"));
    let (ok, text, err) = run(&[
        "compile",
        mid.to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
        "--name",
        "short",
        "--timebase",
        "48",
        "--mml",
        mml.to_str().unwrap(),
    ]);
    assert!(ok, "{err}");
    assert!(text.ends_with(" bytes, 1 track, 0 shared bars\n"), "{text}");
    let mml = std::fs::read_to_string(&mml).unwrap();
    assert!(mml.starts_with("SMF_short_Begin:\n"), "{mml}");
    assert!(!mml.contains("timebase"), "{mml}");
    // The listing of the compiled file is the text that was written, apart from blank lines.
    let (ok, listing, err) = run(&["disasm", out.to_str().unwrap()]);
    assert!(ok, "{err}");
    let lines = |t: &str| {
        t.lines()
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    assert_eq!(lines(&listing), lines(&mml));

    let (ok, _, err) = run(&["compile", path, "-o", out.to_str().unwrap()]);
    assert!(!ok && err.contains("not a MIDI file"), "{err}");
}

#[test]
fn bank_as_toml_and_back() {
    let path = fixture();
    let path = path.to_str().unwrap();
    let dir = temp_wav("bank");
    let (ok, _, err) = run(&["extract", path, "-o", dir.to_str().unwrap()]);
    assert!(ok, "{err}");
    let original = dir.join("BANK_SINE.bcbnk");
    let (text, built) = (dir.join("sine.toml"), dir.join("sine.bcbnk"));
    let (ok, out, err) = run(&[
        "bank",
        original.to_str().unwrap(),
        "-o",
        text.to_str().unwrap(),
    ]);
    assert!(ok, "{err}");
    assert!(out.contains(" bytes, 1 instrument, 2 waves\n"), "{out}");
    assert!(
        std::fs::read_to_string(&text)
            .unwrap()
            .contains("[[instruments]]")
    );
    let (ok, _, err) = run(&[
        "bank",
        text.to_str().unwrap(),
        "-o",
        built.to_str().unwrap(),
    ]);
    assert!(ok, "{err}");
    assert_eq!(
        std::fs::read(&built).unwrap(),
        std::fs::read(&original).unwrap()
    );

    std::fs::write(&text, "programs = 1\n").unwrap();
    let (ok, _, err) = run(&[
        "bank",
        text.to_str().unwrap(),
        "-o",
        built.to_str().unwrap(),
    ]);
    assert!(!ok && err.contains("missing field `file`"), "{err}");
}

#[test]
fn bank_from_sound_maker_xml() {
    let tone = temp("bank-tone.wav");
    std::fs::write(&tone, tone_wav(32000, 8000, None)).unwrap();
    let name = tone.file_name().unwrap().to_str().unwrap();
    let xml = temp("bank.xml");
    std::fs::write(
        &xml,
        format!("<Bank><Body><Bank><Items><Instrument><Parameters><ProgramNo>3</ProgramNo></Parameters>\
         <Items><KeyRegion><Items><VelocityRegion><Parameters><FilePath>{name}</FilePath>\
         </Parameters></VelocityRegion></Items></KeyRegion></Items></Instrument></Items></Bank></Body></Bank>"),
    )
    .unwrap();
    let (bank, war) = (temp("bank-xml.bcbnk"), temp("bank-xml.bcwar"));
    let (ok, out, err) = run(&[
        "bank",
        xml.to_str().unwrap(),
        "-o",
        bank.to_str().unwrap(),
        "--waves",
        war.to_str().unwrap(),
        "--archive-id",
        "0x05000002",
    ]);
    assert!(ok, "{err}");
    assert!(out.contains(" bytes, 1 instrument, 1 wave\n"), "{out}");
    assert!(out.contains("bank-xml.bcwar: "), "{out}");
    let bank = sarkit_format::Bank::from_bytes(&std::fs::read(&bank).unwrap()).unwrap();
    assert_eq!(bank.instruments.entries, [None, None, None, Some(0)]);
    assert_eq!(bank.waves[0].archive.0, 0x0500_0002);
    let war = sarkit_format::WaveArchive::from_bytes(&std::fs::read(&war).unwrap()).unwrap();
    assert!(war.wave(0).unwrap().is_ok());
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

    // The SoundFont imports back as a bank and a wave archive.
    let (bank, war) = (temp_wav("export.bcbnk"), temp_wav("export.bcwar"));
    let sf2_path = format!("{base_s}.sf2");
    let (ok, text, err) = run(&[
        "bank",
        &sf2_path,
        "-o",
        bank.to_str().unwrap(),
        "--waves",
        war.to_str().unwrap(),
        "--codec",
        "dsp",
    ]);
    assert!(ok && err.is_empty(), "{err}");
    assert!(text.contains("export.bcwar: "), "{text}");
    assert!(sarkit_format::Bank::from_bytes(&std::fs::read(&bank).unwrap()).is_ok());
    let war = sarkit_format::WaveArchive::from_bytes(&std::fs::read(&war).unwrap()).unwrap();
    assert!(war.wave(0).unwrap().unwrap().codec() == Some(sarkit_format::wav::Codec::DspAdpcm));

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
    let audio = decode_audio(&synthetic(name));
    let channels = audio.channels.len() as u16;
    let samples = (0..audio.len())
        .flat_map(|i| audio.channels.iter().map(move |c| c[i]))
        .collect();
    (audio.sample_rate, channels, samples)
}

/// Runs `decode` on a file and reads the WAV back.
fn decode_audio(file: &std::path::Path) -> sarkit_convert::audio::Audio {
    let name = file.file_name().unwrap().to_string_lossy();
    // Tests run in parallel and may decode the same file, so each call writes its own WAV.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let out = std::env::temp_dir().join(format!(
        "sarkit-decode-{}-{n}-{name}.wav",
        std::process::id()
    ));
    let (ok, _, err) = run(&[
        "decode",
        file.to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
    ]);
    assert!(ok, "{err}");
    let bytes = std::fs::read(&out).unwrap();
    std::fs::remove_file(&out).unwrap();
    let audio = sarkit_convert::audio::read(&bytes).unwrap();
    assert_eq!(audio.bits, 16);
    audio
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

#[test]
fn decode_writes_the_loop() {
    let wave = decode_audio(&synthetic("sine_dsp.bcwav"));
    let w = sarkit_format::Wave::from_bytes(&std::fs::read(synthetic("sine_dsp.bcwav")).unwrap())
        .unwrap();
    assert_eq!(
        wave.loop_points,
        w.looped().then_some((w.loop_start, w.loop_end))
    );
    let stream = decode_audio(&synthetic("sine.bcstm"));
    assert_eq!(stream.loop_points, Some((0, stream.len() as u32)));
}

/// A temporary path for this test run.
fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("sarkit-encode-{}-{name}", std::process::id()))
}

/// A stereo WAV of a 220 Hz tone, the right channel inverted.
fn tone_wav(rate: u32, frames: u32, looped: Option<(u32, u32)>) -> Vec<u8> {
    let left: Vec<i16> = (0..frames)
        .map(|i| {
            let t = f64::from(i) / f64::from(rate);
            ((2.0 * std::f64::consts::PI * 220.0 * t).sin() * 8000.0) as i16
        })
        .collect();
    let right = left.iter().map(|s| -s).collect();
    sarkit_convert::audio::wav_bytes(&[left, right], rate, looped)
}

#[test]
fn encode_and_decode_round_trip() {
    let input = temp("tone.wav");
    std::fs::write(&input, tone_wav(32000, 40_000, Some((5000, 39_000)))).unwrap();
    for (codec, ext) in [
        ("pcm16", "bcwav"),
        ("pcm8", "bcwav"),
        ("dsp", "bcwav"),
        ("ima", "bcwav"),
        ("pcm16", "bcstm"),
        ("dsp", "bcstm"),
        ("ima", "bcstm"),
    ] {
        let out = temp(&format!("tone-{codec}.{ext}"));
        let (ok, text, err) = run(&[
            "encode",
            input.to_str().unwrap(),
            "-o",
            out.to_str().unwrap(),
            "--codec",
            codec,
        ]);
        assert!(ok, "{codec} {ext}: {err}");
        let back = decode_audio(&out);
        let bytes = std::fs::read(&out).unwrap();
        std::fs::remove_file(&out).unwrap();
        let src = sarkit_convert::audio::read(&std::fs::read(&input).unwrap()).unwrap();
        assert_eq!(back.sample_rate, 32000);
        assert_eq!(back.channels.len(), 2);
        let (start, end) = back.loop_points.unwrap();
        assert!(text.ends_with(&format!("loop {start}..{end}\n")), "{text}");
        if ext == "bcwav" {
            assert_eq!((start, end), (5000, 39_000));
            if codec == "pcm16" {
                assert_eq!(
                    back.channels,
                    src.channels
                        .iter()
                        .map(|c| c[..39_000].to_vec())
                        .collect::<Vec<_>>()
                );
            }
        } else {
            // The loop start moves to the next block, and the loop repeats from there.
            assert_eq!(end - start, 34_000, "{codec}");
            let c = sarkit_format::Stream::from_bytes(&bytes)
                .unwrap()
                .codec()
                .unwrap();
            let block = sarkit_format::stm::block_samples(c, sarkit_format::stm::BLOCK_BYTES);
            assert_eq!(start, 5000u32.next_multiple_of(block), "{codec}");
        }
        // IMA-ADPCM needs a few hundred samples to reach the step size of the tone.
        for (a, b) in back.channels.iter().zip(&src.channels) {
            let err: i64 = a
                .iter()
                .zip(b)
                .take(5000)
                .skip(200)
                .map(|(x, y)| (i64::from(*x) - i64::from(*y)).abs())
                .max()
                .unwrap();
            assert!(err < 700, "{codec} {ext}: {err}");
        }
    }
    std::fs::remove_file(&input).unwrap();
}

#[test]
fn encode_options() {
    let input = temp("opts.wav");
    std::fs::write(&input, tone_wav(48000, 4800, Some((480, 4800)))).unwrap();
    let encode = |out: &str, extra: &[&str]| {
        let out = temp(out);
        let mut args = vec![
            "encode",
            input.to_str().unwrap(),
            "-o",
            out.to_str().unwrap(),
        ];
        args.extend_from_slice(extra);
        let result = run(&args);
        (result, out)
    };

    let ((ok, _, err), out) = encode("r.bcwav", &["--rate", "32000", "--codec", "pcm16"]);
    assert!(ok, "{err}");
    let back = decode_audio(&out);
    assert_eq!(
        (back.sample_rate, back.len(), back.loop_points),
        (32000, 3200, Some((320, 3200)))
    );

    let ((ok, _, err), out) = encode("l.bcwav", &["--loop", "100:200"]);
    assert!(ok, "{err}");
    assert_eq!(decode_audio(&out).loop_points, Some((100, 200)));
    let ((ok, _, err), out) = encode("n.bcwav", &["--no-loop"]);
    assert!(ok, "{err}");
    assert_eq!(decode_audio(&out).loop_points, None);

    let ((ok, _, err), out) = encode("t.bcstm", &["--tracks", "1,1"]);
    assert!(ok, "{err}");
    let stream = sarkit_format::Stream::from_bytes(&std::fs::read(&out).unwrap()).unwrap();
    let tracks = stream.tracks.unwrap();
    assert_eq!(
        tracks
            .iter()
            .map(|t| t.channels.clone())
            .collect::<Vec<_>>(),
        [vec![0], vec![1]]
    );

    for (name, extra, want) in [
        ("bad.wav", &[][..], "must end in .bcwav or .bcstm"),
        ("bad1.bcwav", &["--loop", "300:200"][..], "does not fit"),
        ("bad2.bcwav", &["--loop", "1:99999"][..], "does not fit"),
        (
            "bad3.bcwav",
            &["--tracks", "2"][..],
            "only applies to .bcstm",
        ),
        (
            "bad4.bcstm",
            &["--tracks", "1"][..],
            "gives 1 channel but the input has 2",
        ),
        ("bad5.bcwav", &["--loop", "x"][..], "is not START:END"),
        ("bad6.bcwav", &["--rate", "0"][..], "must be above 0"),
    ] {
        let ((ok, _, err), _) = encode(name, extra);
        assert!(!ok && err.contains(want), "{name}: {err}");
    }
    for name in ["r.bcwav", "l.bcwav", "n.bcwav", "t.bcstm"] {
        std::fs::remove_file(temp(name)).unwrap();
    }
    std::fs::remove_file(&input).unwrap();
}

#[test]
fn theme_example_from_the_docs() {
    let docs = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/src/tools.md"),
    )
    .unwrap();
    let theme = &docs[docs.find("### Home Menu theme music").unwrap()..];
    let block = theme
        .split("```text\n")
        .nth(1)
        .unwrap()
        .split("```")
        .next()
        .unwrap();
    let mut lines = block.lines();
    let command = lines.next().unwrap().strip_prefix("$ sarkit ").unwrap();
    let want = lines.next().unwrap();

    // A 90-second stereo song at 44100 Hz.
    let dir = temp("theme");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("song.wav"), tone_wav(44100, 44100 * 90, None)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_sarkit"))
        .args(command.split(' '))
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), want);

    let bytes = std::fs::read(dir.join("bgm.bcstm")).unwrap();
    assert!(bytes.len() <= 3_371_008);
    let stream = sarkit_format::Stream::from_bytes(&bytes).unwrap();
    assert_eq!(stream.codec(), Some(sarkit_format::wav::Codec::DspAdpcm));
    assert_eq!(stream.info.sample_rate, 32000);
    assert!(stream.looped());
    std::fs::remove_dir_all(&dir).unwrap();
}
