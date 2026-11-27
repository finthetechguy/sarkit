//! The `decode` command: a wave or stream file to WAV at its own rate, played once with the loop kept in a `smpl` chunk.

use std::path::Path;

use sarkit_convert::audio;
use sarkit_engine::bank::DecodedWave;
use sarkit_engine::{MemoryStream, StreamReader};
use sarkit_format::{FileKind, Stream, Wave};

/// Samples interleaved over all channels, with the channel count and rate.
pub(crate) struct Decoded {
    pub(crate) samples: Vec<i16>,
    pub(crate) channels: u16,
    pub(crate) sample_rate: u32,
    pub(crate) loop_points: Option<(u32, u32)>,
}

/// Decodes every channel of a wave file from the start to its end.
fn decode_wave(bytes: &[u8]) -> Result<Decoded, String> {
    let wave = Wave::from_bytes(bytes).map_err(|e| e.to_string())?;
    let channels: Vec<DecodedWave> = (0..wave.channels.len())
        .map(|c| {
            DecodedWave::decode_channel(bytes, c)
                .ok_or_else(|| format!("channel {c} cannot be decoded"))
        })
        .collect::<Result<_, _>>()?;
    let frames = channels.iter().map(|c| c.samples.len()).min().unwrap_or(0);
    let samples = (0..frames)
        .flat_map(|i| channels.iter().map(move |c| c.samples[i]))
        .collect();
    Ok(Decoded {
        samples,
        channels: channels.len() as u16,
        sample_rate: wave.sample_rate,
        loop_points: wave.looped().then_some((wave.loop_start, wave.loop_end)),
    })
}

/// Decodes every channel of a stream file from the start to its end.
fn decode_stream(bytes: &[u8]) -> Result<Decoded, String> {
    let stream = Stream::from_bytes(bytes).map_err(|e| e.to_string())?;
    let count = stream.info.channel_count;
    let sample_rate = stream.info.sample_rate;
    let loop_points = stream
        .looped()
        .then_some((stream.info.loop_start, stream.info.loop_end));
    let all: Vec<u8> = (0..count).collect();
    let mut reader =
        StreamReader::new(Box::new(MemoryStream::new(stream)), &all).map_err(|e| e.to_string())?;
    reader.set_loop_limit(Some(1));
    let mut samples = Vec::new();
    while let Some(frame) = reader.read() {
        samples.extend_from_slice(frame);
    }
    if let Some(e) = reader.error() {
        return Err(e.to_string());
    }
    Ok(Decoded {
        samples,
        channels: u16::from(count),
        sample_rate,
        loop_points,
    })
}

/// Decodes a `.bcwav` or `.bcstm` file's bytes.
pub(crate) fn decode(bytes: &[u8]) -> Result<Decoded, String> {
    let magic = bytes.get(..4).and_then(|m| <[u8; 4]>::try_from(m).ok());
    match magic.and_then(FileKind::from_magic) {
        Some(FileKind::Wave) => decode_wave(bytes),
        Some(FileKind::Stream) => decode_stream(bytes),
        _ => Err("not a wave or stream file".to_string()),
    }
}

/// Decodes `input` and writes it to `out` as 16-bit PCM.
pub(crate) fn run(input: &Path, out: &Path) -> Result<String, String> {
    let bytes = std::fs::read(input).map_err(|e| format!("{}: {e}", input.display()))?;
    let d = decode(&bytes).map_err(|e| format!("{}: {e}", input.display()))?;
    let width = usize::from(d.channels.max(1));
    let channels: Vec<Vec<i16>> = (0..width)
        .map(|c| d.samples.iter().skip(c).step_by(width).copied().collect())
        .collect();
    let wav = audio::wav_bytes(&channels, d.sample_rate, d.loop_points);
    std::fs::write(out, wav).map_err(|e| format!("{}: {e}", out.display()))?;
    let frames = d.samples.len() / width;
    Ok(format!(
        "{}: {frames} frames, {} at {} Hz{}\n",
        out.display(),
        channels_text(d.channels.into()),
        d.sample_rate,
        loop_text(d.loop_points)
    ))
}

/// The loop as text for a summary line, or nothing for a one-shot.
pub(crate) fn loop_text(loop_points: Option<(u32, u32)>) -> String {
    loop_points.map_or(String::new(), |(s, e)| format!(", loop {s}..{e}"))
}

/// A channel count as text, such as `1 channel` or `2 channels`.
pub(crate) fn channels_text(count: usize) -> String {
    if count == 1 {
        "1 channel".to_string()
    } else {
        format!("{count} channels")
    }
}
