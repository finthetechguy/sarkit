//! `compile`: a MIDI file as a sequence file.

use std::path::{Path, PathBuf};

use sarkit_convert::compile::{CompileOptions, compile};

/// Options of `compile`.
#[derive(Debug, clap::Args)]
pub(crate) struct Options {
    /// Name used in the labels, such as `SMF_NAME_Start`; the input's file name by default.
    #[arg(long)]
    name: Option<String>,
    /// Ticks per quarter note of the sequence.
    #[arg(long, default_value_t = 96)]
    timebase: u16,
    /// Also write the text MML to this file.
    #[arg(long, value_name = "FILE")]
    mml: Option<PathBuf>,
}

/// Runs `compile` and returns a summary line.
pub(crate) fn run(file: &Path, out: &Path, options: &Options) -> Result<String, String> {
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let name = options.name.clone().unwrap_or_else(|| {
        file.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let mut opts = CompileOptions::new(&name);
    opts.timebase = options.timebase;
    let compiled = compile(&bytes, &opts).map_err(|e| format!("{}: {e}", file.display()))?;
    for w in &compiled.warnings {
        eprintln!("warning: {w}");
    }
    // A `.bfseq` output is a Wii U sequence.
    let wii_u = out
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("bfseq"));
    let flavor = match wii_u {
        true => sarkit_format::Flavor::Cafe,
        false => sarkit_format::Flavor::Ctr,
    };
    let data = compiled
        .sequence
        .to_sequence_for(flavor)
        .to_bytes()
        .map_err(|e| format!("{}: {e}", out.display()))?;
    std::fs::write(out, &data).map_err(|e| format!("{}: {e}", out.display()))?;
    if let Some(mml) = &options.mml {
        std::fs::write(mml, &compiled.text).map_err(|e| format!("{}: {e}", mml.display()))?;
    }
    let (tracks, calls) = (compiled.tracks, compiled.shared_bars);
    Ok(format!(
        "{}: {} bytes, {tracks} track{}, {calls} shared bar{}\n",
        out.display(),
        data.len(),
        if tracks == 1 { "" } else { "s" },
        if calls == 1 { "" } else { "s" },
    ))
}
