//! `unpack`: a sound archive as a project to edit and build again.

use std::path::{Path, PathBuf};

use sarkit_build::Project;
use sarkit_build::unpack::{UnpackOptions, unpack};

/// Options of `unpack`.
#[derive(Debug, clap::Args)]
pub(crate) struct Options {
    /// Leave out the MIDI and SoundFont forms of the sequences.
    #[arg(long)]
    no_daw: bool,
    /// Folder that the archive's stream file paths count from [default: the archive's folder].
    #[arg(long, value_name = "DIR")]
    external: Option<PathBuf>,
}

/// Runs `unpack` and returns a summary.
pub(crate) fn run(archive: &Path, out: &Path, options: &Options) -> Result<String, String> {
    let bytes = std::fs::read(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let unpacked = unpack(
        &bytes,
        &UnpackOptions {
            daw: !options.no_daw,
            external_root: options
                .external
                .clone()
                .or_else(|| archive.parent().map(Path::to_path_buf)),
        },
    )
    .map_err(|e| format!("{}: {e}", archive.display()))?;
    for w in &unpacked.warnings {
        eprintln!("warning: {w}");
    }
    let write = |path: &Path, data: &[u8]| -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        std::fs::write(path, data).map_err(|e| format!("{}: {e}", path.display()))
    };
    let manifest = out.join("project.toml");
    write(&manifest, unpacked.manifest.as_bytes())?;
    for (path, data) in &unpacked.files {
        write(&out.join(path), data)?;
    }
    let project = Project::load(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let sounds = project.streams.len() + project.wave_sounds.len() + project.sequences.len();
    Ok(format!(
        "{}: {sounds} sounds, {} banks, {} wave archives, {} groups, {} files\n",
        manifest.display(),
        project.banks.len(),
        project.wave_archives.len(),
        project.groups.len(),
        unpacked.files.len() + 1,
    ))
}
