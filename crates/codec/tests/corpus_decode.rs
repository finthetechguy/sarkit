//! Every corpus wave decodes, and every sample of every reference SF2 export equals a decoded wave.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use sarkit_codec::{ByteOrder, DspDecoder, DspHistory, pcm};
use sarkit_format::wav::{AdpcmInfo, Codec};
use sarkit_format::{Endian, FileKind, SoundArchive, Wave, WaveArchive};
use sarkit_testkit::{archives, loose_waves, reference_exports, require_corpus};

/// Decodes one channel, or `None` for codecs not handled here.
fn decode(wave: &Wave, channel: usize) -> Option<Result<Vec<i16>, String>> {
    let count = wave.loop_end as usize;
    let data = wave.samples(channel)?;
    let order = match wave.header.endian {
        Endian::Little => ByteOrder::Little,
        Endian::Big => ByteOrder::Big,
    };
    let result = match wave.codec()? {
        Codec::Pcm8 => pcm::decode_pcm8(data, count),
        Codec::Pcm16 => pcm::decode_pcm16(data, order, count),
        Codec::DspAdpcm => {
            let AdpcmInfo::Dsp(info) = wave.channels[channel].adpcm else {
                return Some(Err("DSP-ADPCM channel without coefficients".into()));
            };
            let history = DspHistory {
                history1: info.context.history1,
                history2: info.context.history2,
            };
            DspDecoder::new(info.coefficients, history).decode(data, count)
        }
        Codec::ImaAdpcm => return None,
    };
    Some(result.map_err(|e| e.to_string()))
}

fn hash(samples: &[i16]) -> u64 {
    let mut h = DefaultHasher::new();
    samples.hash(&mut h);
    h.finish()
}

/// Every wave in the corpus: embedded in archives, then loose.
fn corpus_waves(dir: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    let mut waves = Vec::new();
    for path in archives(dir) {
        let archive = SoundArchive::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
        for id in 0..archive.info().files.len() as u32 {
            let Ok(data) = archive.file_data(id) else {
                continue;
            };
            if data.len() < 4
                || FileKind::from_magic(data[..4].try_into().unwrap())
                    != Some(FileKind::WaveArchive)
            {
                continue;
            }
            let war = WaveArchive::from_bytes(data).unwrap();
            for (i, wave) in war.waves.iter().enumerate() {
                if let Some(bytes) = wave {
                    let what = format!("{} file {id} wave {i}", path.display());
                    waves.push((what, bytes.to_vec()));
                }
            }
        }
    }
    for path in loose_waves(dir) {
        waves.push((path.display().to_string(), std::fs::read(&path).unwrap()));
    }
    waves
}

/// The `smpl` data and `shdr` records of an SF2 file.
fn sf2_samples(bytes: &[u8]) -> Vec<Vec<i16>> {
    fn chunks(mut b: &[u8], out: &mut Vec<([u8; 4], Vec<u8>)>) {
        while b.len() >= 8 {
            let id: [u8; 4] = b[..4].try_into().unwrap();
            let len = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
            let body = &b[8..8 + len];
            if &id == b"LIST" {
                chunks(&body[4..], out);
            } else {
                out.push((id, body.to_vec()));
            }
            b = &b[(8 + len + (len & 1)).min(b.len())..];
        }
    }
    assert_eq!(&bytes[..4], b"RIFF");
    let mut found = Vec::new();
    chunks(&bytes[12..], &mut found);
    let get = |id: &[u8; 4]| &found.iter().find(|(i, _)| i == id).unwrap().1;
    let smpl: Vec<i16> = get(b"smpl")
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    let shdr = get(b"shdr");
    let records = shdr.len() / 46;
    (0..records.saturating_sub(1))
        .map(|i| {
            let r = &shdr[i * 46..];
            let start = u32::from_le_bytes(r[20..24].try_into().unwrap()) as usize;
            let end = u32::from_le_bytes(r[24..28].try_into().unwrap()) as usize;
            smpl[start..end].to_vec()
        })
        .collect()
}

#[test]
fn corpus_waves_decode_and_match_sf2_exports() {
    let dir = require_corpus!();
    let mut hashes = HashSet::new();
    let mut failures = Vec::new();
    let (mut decoded, mut skipped) = (0, 0);
    for (what, bytes) in corpus_waves(&dir) {
        let wave = Wave::from_bytes(&bytes).unwrap();
        for ch in 0..wave.channels.len() {
            match decode(&wave, ch) {
                None => skipped += 1,
                Some(Err(e)) => failures.push(format!("{what} channel {ch}: {e}")),
                Some(Ok(samples)) => {
                    assert_eq!(samples.len(), wave.loop_end as usize, "{what}");
                    decoded += 1;
                    if ch == 0 {
                        hashes.insert(hash(&samples));
                    }
                }
            }
        }
    }

    let (mut files, mut checked) = (0, 0);
    for path in reference_exports(&dir, &["sf2"]) {
        files += 1;
        for (i, s) in sf2_samples(&std::fs::read(&path).unwrap())
            .iter()
            .enumerate()
        {
            checked += 1;
            // A looped sample may end with 8 copies of its loop start.
            let tail = s.len().saturating_sub(8);
            if !hashes.contains(&hash(s)) && !hashes.contains(&hash(&s[..tail])) {
                failures.push(format!("{} sample {i}: no matching wave", path.display()));
            }
        }
    }
    eprintln!(
        "{decoded} channels decoded, {skipped} skipped; {checked} samples in {files} SF2 files"
    );
    assert!(decoded > 0 && checked > 0);
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
