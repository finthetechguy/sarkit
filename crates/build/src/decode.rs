//! Decoding wave and stream files to 16-bit samples.

use sarkit_engine::bank::DecodedWave;
use sarkit_engine::{MemoryStream, StreamReader};
use sarkit_format::{FileKind, Stream, Wave};

use crate::compile::{BuildError, err};

/// Samples interleaved over all channels, with the channel count and rate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    /// The samples, interleaved.
    pub samples: Vec<i16>,
    /// Number of channels.
    pub channels: u16,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Loop start and end in samples, the end being the first sample after the loop.
    pub loop_points: Option<(u32, u32)>,
    /// Whether the file version is one seen in real files, so its layout is known.
    pub version_known: bool,
}

/// Decodes every channel of a wave file from the start to its end.
pub fn decode_wave(bytes: &[u8]) -> Result<Decoded, BuildError> {
    let wave = Wave::from_bytes(bytes).map_err(|e| err(e.to_string()))?;
    let channels: Vec<DecodedWave> = (0..wave.channels.len())
        .map(|c| {
            DecodedWave::decode_channel(bytes, c)
                .ok_or_else(|| err(format!("channel {c} cannot be decoded")))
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
        version_known: true,
    })
}

/// Decodes every channel of a stream file from the start to its end.
pub fn decode_stream(bytes: &[u8]) -> Result<Decoded, BuildError> {
    let stream = Stream::from_bytes(bytes).map_err(|e| err(e.to_string()))?;
    let count = stream.info.channel_count;
    let sample_rate = stream.info.sample_rate;
    let loop_points = stream
        .looped()
        .then_some((stream.info.loop_start, stream.info.loop_end));
    let version_known = stream.version_known();
    let all: Vec<u8> = (0..count).collect();
    let mut reader = StreamReader::new(Box::new(MemoryStream::new(stream)), &all)
        .map_err(|e| err(e.to_string()))?;
    reader.set_loop_limit(Some(1));
    let mut samples = Vec::new();
    while let Some(frame) = reader.read() {
        samples.extend_from_slice(frame);
    }
    if let Some(e) = reader.error() {
        return Err(err(e.to_string()));
    }
    Ok(Decoded {
        samples,
        channels: u16::from(count),
        sample_rate,
        loop_points,
        version_known,
    })
}

/// Decodes a `.bcwav` or `.bcstm` file's bytes.
pub fn decode(bytes: &[u8]) -> Result<Decoded, BuildError> {
    let magic = bytes.get(..4).and_then(|m| <[u8; 4]>::try_from(m).ok());
    match magic.and_then(FileKind::from_magic) {
        Some(FileKind::Wave) => decode_wave(bytes),
        Some(FileKind::Stream) => decode_stream(bytes),
        _ => Err(err("not a wave or stream file")),
    }
}

impl Decoded {
    /// The samples split into one buffer per channel.
    pub fn split(&self) -> Vec<Vec<i16>> {
        let width = usize::from(self.channels.max(1));
        (0..width)
            .map(|c| {
                self.samples
                    .iter()
                    .skip(c)
                    .step_by(width)
                    .copied()
                    .collect()
            })
            .collect()
    }
}
