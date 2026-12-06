//! The `decode` command: a wave or stream file to WAV at its own rate, played once with the loop kept in a `smpl` chunk.

use std::path::Path;

use sarkit_build::decode::decode;
use sarkit_convert::audio;

/// Decodes `input` and writes it to `out` as 16-bit PCM.
pub(crate) fn run(input: &Path, out: &Path) -> Result<String, String> {
    let bytes = std::fs::read(input).map_err(|e| format!("{}: {e}", input.display()))?;
    let d = decode(&bytes).map_err(|e| format!("{}: {e}", input.display()))?;
    if !d.version_known {
        eprintln!(
            "warning: {}: unknown stream version, its layout may be read wrong",
            input.display()
        );
    }
    let width = usize::from(d.channels.max(1));
    let channels = d.split();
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
