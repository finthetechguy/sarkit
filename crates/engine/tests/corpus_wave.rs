//! Wave sounds of corpus archives play through the engine.

use sarkit_engine::{Engine, EngineConfig, SoundState};
use sarkit_format::{SoundArchive, SoundKind};
use sarkit_testkit::{archives, require_corpus};

const RATE: usize = 48000;

fn config() -> EngineConfig {
    let mut config = EngineConfig::default();
    config.sample_rate = RATE as u32;
    config.master = None;
    config
}

/// Renders up to `seconds` of `name`, and reports whether the sound was still playing.
fn render(ar: &SoundArchive, name: &str, seconds: usize) -> (Vec<f32>, bool) {
    let mut e = Engine::new(ar, config());
    let (index, _) = ar.sound_by_name(name).unwrap();
    let h = e.play(index).unwrap();
    let mut out = vec![0.0; seconds * RATE * 2];
    e.render(&mut out);
    (out, e.state(h) != SoundState::Stopped)
}

fn peak(buf: &[f32]) -> f32 {
    buf.iter().fold(0.0, |m, x| m.max(x.abs()))
}

#[test]
fn sample_project_wave_sounds_play() {
    let dir = require_corpus!();
    let ar = SoundArchive::from_bytes(&std::fs::read(dir.join("TetrisAxis/simple.bcsar")).unwrap())
        .unwrap();

    // One-shot sounds end once their wave has played.
    for (name, length) in [
        ("SE_YOSHI", 30370.0 / 32000.0),
        ("SE_WIHAHO", 54031.0 / 44100.0),
    ] {
        let (out, playing) = render(&ar, name, 2);
        assert!(!playing, "{name} still playing");
        assert!(peak(&out) > 0.05, "{name} is silent");
        let last = out
            .chunks(2)
            .rposition(|f| f[0] != 0.0 || f[1] != 0.0)
            .unwrap();
        let seconds = last as f64 / RATE as f64;
        assert!((seconds - length).abs() < 0.05, "{name}: {seconds} s");
    }

    // The looped sine keeps playing at 440 Hz.
    let (out, playing) = render(&ar, "SE_SIN440", 2);
    assert!(playing);
    let left: Vec<f32> = out.iter().step_by(2).copied().skip(RATE / 2).collect();
    let rises = left
        .windows(2)
        .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
        .count();
    let hz = rises as f64 / (left.len() as f64 / RATE as f64);
    assert!((hz - 440.0).abs() < 1.0, "{hz} Hz");

    // The stereo wave puts its two channels on the two sides.
    let (out, _) = render(&ar, "SE_STEREO", 1);
    let (l, r): (Vec<f32>, Vec<f32>) = out.chunks(2).map(|f| (f[0], f[1])).unzip();
    assert!(peak(&l) > 0.05 && peak(&r) > 0.05);
    assert_ne!(l, r);
}

#[test]
fn every_corpus_wave_sound_plays() {
    let dir = require_corpus!();
    let (mut played, mut missing, mut silent) = (0, 0, Vec::new());
    for path in archives(&dir) {
        let Ok(ar) = SoundArchive::from_bytes(&std::fs::read(&path).unwrap()) else {
            continue;
        };
        let mut e = Engine::new(&ar, config());
        for index in 0..ar.info().sounds.len() as u32 {
            if ar.sound(index).unwrap().kind() != SoundKind::Wave {
                continue;
            }
            let h = match e.play(index) {
                Ok(h) => h,
                // Some sets are empty in the archive and loaded from groups at run time.
                Err(err)
                    if err
                        .to_string()
                        .ends_with("has no data in the archive (no data) at offset 0x0") =>
                {
                    missing += 1;
                    continue;
                }
                Err(err) => panic!("{} sound {index}: {err}", path.display()),
            };
            let mut out = vec![0.0; RATE / 2 * 2];
            e.render(&mut out);
            if peak(&out) == 0.0 {
                silent.push(format!("{} sound {index}", path.display()));
            }
            e.stop(h, 0);
            played += 1;
        }
    }
    eprintln!(
        "{played} wave sounds played, {} silent, {missing} with no data in the archive",
        silent.len()
    );
    for s in &silent {
        eprintln!("  silent: {s}");
    }
    assert!(played > 0);
    // The silent ones play placeholder waves of 17 to 23 zero samples, or have a volume of 0.
    assert_eq!(silent.len(), 20);
}
