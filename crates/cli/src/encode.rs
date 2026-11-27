//! The `encode` command: a WAV or AIFF file to a `.bcwav` or `.bcstm` file.

use std::path::Path;

use sarkit_convert::audio::{self, Audio};
use sarkit_format::stm::{StreamSpec, Track};
use sarkit_format::wav::{Codec, WaveSpec};
use sarkit_format::{Stream, Wave};

/// Sample format of the output file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum CodecArg {
    /// Nintendo DSP-ADPCM, 8 bytes per 14 samples.
    Dsp,
    /// IMA-ADPCM, 4 bits per sample.
    Ima,
    /// Signed 16-bit PCM.
    Pcm16,
    /// Signed 8-bit PCM.
    Pcm8,
}

impl From<CodecArg> for Codec {
    fn from(c: CodecArg) -> Self {
        match c {
            CodecArg::Dsp => Codec::DspAdpcm,
            CodecArg::Ima => Codec::ImaAdpcm,
            CodecArg::Pcm16 => Codec::Pcm16,
            CodecArg::Pcm8 => Codec::Pcm8,
        }
    }
}

/// Settings of one `encode` run.
pub(crate) struct Options {
    pub(crate) codec: CodecArg,
    pub(crate) loop_points: Option<(u32, u32)>,
    pub(crate) no_loop: bool,
    pub(crate) rate: Option<u32>,
    pub(crate) tracks: Option<Vec<u8>>,
    pub(crate) sound_maker: bool,
}

/// Parses `START:END` in samples.
pub(crate) fn parse_loop(s: &str) -> Result<(u32, u32), String> {
    let (a, b) = s
        .split_once(':')
        .ok_or_else(|| format!("`{s}` is not START:END"))?;
    let num = |v: &str| {
        v.trim()
            .parse::<u32>()
            .map_err(|e| format!("`{v}` is not a sample count: {e}"))
    };
    Ok((num(a)?, num(b)?))
}

/// Tracks of the given channel counts, taking channels in order.
fn tracks(counts: &[u8], channels: usize) -> Result<Vec<Track>, String> {
    let total: usize = counts.iter().map(|&c| usize::from(c)).sum();
    if total != channels || counts.contains(&0) {
        return Err(format!(
            "--tracks gives {} but the input has {channels}",
            crate::decode::channels_text(total)
        ));
    }
    let mut next = 0u8;
    Ok(counts
        .iter()
        .map(|&count| {
            let channels = (next..next + count).collect();
            next += count;
            Track {
                volume: 127,
                pan: 64,
                reserved: 0,
                channels,
            }
        })
        .collect())
}

/// Reads `input`, applies the options and returns the audio to encode.
fn prepare(input: &Path, opts: &Options) -> Result<Audio, String> {
    let bytes = std::fs::read(input).map_err(|e| format!("{}: {e}", input.display()))?;
    let mut audio = audio::read(&bytes).map_err(|e| format!("{}: {e}", input.display()))?;
    if audio.is_empty() {
        return Err(format!("{}: no samples", input.display()));
    }
    if let Some((start, end)) = opts.loop_points {
        if start >= end || end as usize > audio.len() {
            return Err(format!(
                "loop {start}:{end} does not fit {} samples",
                audio.len()
            ));
        }
        audio.loop_points = Some((start, end));
    }
    if opts.no_loop {
        audio.loop_points = None;
    }
    if let Some(rate) = opts.rate {
        if rate == 0 {
            return Err("--rate must be above 0".to_string());
        }
        audio = audio.resampled(rate);
    }
    Ok(audio)
}

/// Encodes `input` into the wave or stream file `out`, chosen by its extension.
pub(crate) fn run(input: &Path, out: &Path, opts: &Options) -> Result<String, String> {
    let ext = out
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let stream = match ext.as_deref() {
        Some("bcwav") => false,
        Some("bcstm") => true,
        _ => {
            return Err(format!(
                "{}: the name must end in .bcwav or .bcstm",
                out.display()
            ));
        }
    };
    if !stream && opts.tracks.is_some() {
        return Err("--tracks only applies to .bcstm files".to_string());
    }
    let audio = prepare(input, opts)?;
    let channels: Vec<&[i16]> = audio.channels.iter().map(Vec::as_slice).collect();
    let codec = Codec::from(opts.codec);
    let fail = |e: sarkit_format::Error| format!("{}: {e}", out.display());
    let (bytes, loop_points) = if stream {
        let mut spec = if opts.sound_maker {
            StreamSpec::sound_maker(channels, codec, audio.sample_rate)
        } else {
            StreamSpec::new(channels, codec, audio.sample_rate)
        };
        spec.loop_points = audio.loop_points;
        if let Some(counts) = &opts.tracks {
            spec.tracks = Some(tracks(counts, audio.channels.len())?);
        }
        let built = Stream::build(&spec).map_err(fail)?;
        let looped = built
            .looped()
            .then_some((built.info.loop_start, built.info.loop_end));
        (built.to_bytes().map_err(fail)?, looped)
    } else {
        let mut spec = if opts.sound_maker {
            WaveSpec::sound_maker(channels, codec, audio.sample_rate)
        } else {
            WaveSpec::new(channels, codec, audio.sample_rate)
        };
        spec.loop_points = audio.loop_points;
        let built = Wave::build(&spec).map_err(fail)?;
        let looped = built.looped().then_some((built.loop_start, built.loop_end));
        (built.to_bytes().map_err(fail)?, looped)
    };
    std::fs::write(out, &bytes).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(format!(
        "{}: {} bytes, {} at {} Hz{}\n",
        out.display(),
        bytes.len(),
        crate::decode::channels_text(audio.channels.len()),
        audio.sample_rate,
        crate::decode::loop_text(loop_points)
    ))
}
