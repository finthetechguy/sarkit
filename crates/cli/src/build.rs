//! `build`: a project manifest as a sound archive.

use std::path::{Path, PathBuf};

use sarkit_build::{Cache, Project};

/// Options of `build`.
#[derive(Debug, clap::Args)]
pub(crate) struct Options {
    /// Folder that keeps encoded audio between builds [default: `.sarkit-cache` next to the manifest].
    #[arg(long, value_name = "DIR", conflicts_with = "no_cache")]
    cache: Option<PathBuf>,
    /// Encode everything again, keeping nothing.
    #[arg(long)]
    no_cache: bool,
}

/// Runs `build` and returns a summary.
pub(crate) fn run(manifest: &Path, out: &Path, options: &Options) -> Result<String, String> {
    let project = Project::load(manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let base = manifest.parent().unwrap_or(Path::new("."));
    let cache = match (&options.cache, options.no_cache) {
        (_, true) => Cache::none(),
        (Some(dir), false) => Cache::new(dir),
        (None, false) => Cache::new(base.join(".sarkit-cache")),
    };
    let built = sarkit_build::build(&project, base, &cache).map_err(|e| e.to_string())?;
    for w in &built.warnings {
        eprintln!("warning: {w}");
    }
    let write = |path: &Path, bytes: &[u8]| -> Result<(), String> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
    };
    write(out, &built.archive)?;
    let dir = out.parent().unwrap_or(Path::new("."));
    for (path, bytes) in &built.streams {
        write(&dir.join(path), bytes)?;
    }
    let i = &built.items;
    Ok(format!(
        "{}: {} bytes, {} sounds, {} banks, {} wave archives, {} groups, {} stream files\n",
        out.display(),
        built.archive.len(),
        i.sounds.len(),
        i.banks.len(),
        i.wave_archives.len(),
        i.groups.len(),
        built.streams.len(),
    ))
}
