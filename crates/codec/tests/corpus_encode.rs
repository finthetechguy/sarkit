//! Re-encoding the decoded corpus waves gives audio close to the original decode, with loop states that resume it exactly.

use sarkit_codec::{DspDecoder, DspHistory, ImaDecoder, ImaState, dsp, ima};
use sarkit_format::Wave;
use sarkit_format::wav::{AdpcmInfo, Codec};
use sarkit_testkit::{loose_waves, require_corpus};

fn snr(a: &[i16], b: &[i16]) -> f64 {
    let mut signal = 0.0;
    let mut noise = 0.0;
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (f64::from(*x), f64::from(*y));
        signal += x * x;
        noise += (x - y) * (x - y);
    }
    if noise == 0.0 {
        return f64::INFINITY;
    }
    10.0 * (signal / noise).log10()
}

/// Decodes channel `ch` from the start.
fn decode(wave: &Wave, ch: usize) -> Option<Vec<i16>> {
    let count = wave.loop_end as usize;
    let data = wave.samples(ch)?;
    match wave.channels[ch].adpcm {
        AdpcmInfo::Dsp(info) => {
            let history = DspHistory {
                history1: info.context.history1,
                history2: info.context.history2,
            };
            DspDecoder::new(info.coefficients, history)
                .decode(data, count)
                .ok()
        }
        AdpcmInfo::Ima(info) => {
            let state = ImaState {
                predictor: info.context.data,
                step_index: info.context.index,
            };
            ImaDecoder::new(state).decode(data, count).ok()
        }
        AdpcmInfo::None { .. } => None,
    }
}

#[test]
fn corpus_waves_reencode_closely() {
    let dir = require_corpus!();
    let mut failures = Vec::new();
    let (mut ima_n, mut ima_min, mut ima_sum) = (0, f64::INFINITY, 0.0);
    let (mut dsp_n, mut dsp_min, mut dsp_sum) = (0, f64::INFINITY, 0.0);
    for path in loose_waves(&dir) {
        let wave = Wave::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
        let loop_start = (wave.loop_flag != 0).then_some(wave.loop_start as usize);
        for ch in 0..wave.channels.len() {
            let Some(original) = decode(&wave, ch) else {
                continue;
            };
            let (again, loop_again) = match wave.codec() {
                Some(Codec::ImaAdpcm) => {
                    let enc = ima::encode(&original, loop_start);
                    let out = ImaDecoder::new(enc.start)
                        .decode(&enc.data, original.len())
                        .unwrap();
                    let tail = loop_start.map(|at| {
                        let mut t = vec![0; original.len() - at];
                        ImaDecoder::new(enc.loop_start)
                            .decode_into(&enc.data, at, &mut t)
                            .unwrap();
                        t
                    });
                    (out, tail)
                }
                Some(Codec::DspAdpcm) => {
                    let enc = dsp::encode(&original, loop_start);
                    let out = DspDecoder::new(enc.coefficients, DspHistory::default())
                        .decode(&enc.data, original.len())
                        .unwrap();
                    let tail = loop_start.map(|at| {
                        let mut t = vec![0; original.len() - at];
                        DspDecoder::new(enc.coefficients, enc.loop_start.history)
                            .decode_into(&enc.data, at, &mut t)
                            .unwrap();
                        t
                    });
                    (out, tail)
                }
                _ => continue,
            };
            if let (Some(at), Some(tail)) = (loop_start, loop_again) {
                if tail[..] != again[at..] {
                    failures.push(format!(
                        "{} channel {ch}: loop state is wrong",
                        path.display()
                    ));
                }
            }
            // A near-silent channel has no meaningful ratio.
            if original.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0) < 1024 {
                continue;
            }
            let db = snr(&original, &again);
            let (n, min, sum, floor) = if wave.codec() == Some(Codec::ImaAdpcm) {
                (&mut ima_n, &mut ima_min, &mut ima_sum, 30.0)
            } else {
                (&mut dsp_n, &mut dsp_min, &mut dsp_sum, 15.0)
            };
            *n += 1;
            *min = min.min(db);
            *sum += db.min(100.0);
            if db < floor {
                failures.push(format!("{} channel {ch}: {db:.1} dB", path.display()));
            }
        }
    }
    eprintln!(
        "IMA-ADPCM: {ima_n} channels, min {ima_min:.1} dB, mean {:.1} dB; \
         DSP-ADPCM: {dsp_n} channels, min {dsp_min:.1} dB, mean {:.1} dB",
        ima_sum / f64::from(ima_n.max(1)),
        dsp_sum / f64::from(dsp_n.max(1)),
    );
    assert!(ima_n > 0);
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
