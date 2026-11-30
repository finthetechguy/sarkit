//! `import-soundmaker`: a SoundMaker project as a project manifest.

use std::path::Path;

use sarkit_build::import::import;

/// Runs `import-soundmaker` and returns a summary.
pub(crate) fn run(cspj: &Path, out: &Path) -> Result<String, String> {
    let dir = match out.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let imported = import(cspj, dir).map_err(|e| e.to_string())?;
    for w in &imported.warnings {
        eprintln!("warning: {w}");
    }
    let text = imported
        .project
        .to_toml()
        .map_err(|e| format!("{}: {e}", out.display()))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    std::fs::write(out, text).map_err(|e| format!("{}: {e}", out.display()))?;
    let p = &imported.project;
    Ok(format!(
        "{}: {} sounds, {} banks, {} wave archives, {} groups\n",
        out.display(),
        p.streams.len() + p.wave_sounds.len() + p.sequences.len(),
        p.banks.len(),
        p.wave_archives.len(),
        p.groups.len(),
    ))
}
