//! `patch`: new sources for some sounds of an archive, with the rest kept as it is.

use std::path::{Path, PathBuf};

use sarkit_build::Cache;
use sarkit_build::patch::{Addition, PatchOptions, patch};

/// Options of `patch`.
#[derive(Debug, clap::Args)]
pub(crate) struct Options {
    /// A sound or bank and its new source, as `NAME=FILE`: `.mid` or `.mml` for a sequence, `.wav` for a stream or wave sound, `.toml` or `.sf2` for a bank.
    #[arg(long, value_name = "NAME=FILE")]
    replace: Vec<String>,
    /// A new sound with the settings, banks and groups of an existing one, as `NAME@LIKE=FILE`.
    #[arg(long, value_name = "NAME@LIKE=FILE")]
    add: Vec<String>,
    /// Folder that the archive's stream file paths count from [default: the archive's folder].
    #[arg(long, value_name = "DIR")]
    external: Option<PathBuf>,
}

fn split(arg: &str, what: &str) -> Result<(String, PathBuf), String> {
    let (name, file) = arg
        .split_once('=')
        .ok_or_else(|| format!("`{arg}`: write {what}"))?;
    Ok((name.to_string(), PathBuf::from(file)))
}

/// Runs `patch` and returns a summary.
pub(crate) fn run(archive: &Path, out: &Path, options: &Options) -> Result<String, String> {
    let bytes = std::fs::read(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let mut o = PatchOptions {
        external_root: options
            .external
            .clone()
            .or_else(|| archive.parent().map(Path::to_path_buf)),
        ..PatchOptions::default()
    };
    for r in &options.replace {
        o.replace.push(split(r, "`NAME=FILE`")?);
    }
    for a in &options.add {
        let (left, source) = split(a, "`NAME@LIKE=FILE`")?;
        let (name, like) = left
            .split_once('@')
            .ok_or_else(|| format!("`{a}`: write `NAME@LIKE=FILE`"))?;
        o.add.push(Addition {
            name: name.to_string(),
            like: like.to_string(),
            source,
        });
    }
    if o.replace.is_empty() && o.add.is_empty() {
        return Err("nothing to patch: give `--replace` or `--add`".into());
    }
    let patched = patch(&bytes, &o, &Cache::none()).map_err(|e| e.0)?;
    for w in &patched.warnings {
        eprintln!("warning: {w}");
    }
    std::fs::write(out, &patched.archive).map_err(|e| format!("{}: {e}", out.display()))?;
    let dir = out.parent().unwrap_or(Path::new(""));
    for (path, data) in &patched.streams {
        let full = dir.join(path);
        if let Some(d) = full.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        std::fs::write(&full, data).map_err(|e| format!("{}: {e}", full.display()))?;
    }
    Ok(format!(
        "{}: {} bytes, was {}; {} replaced, {} added, {} stream files\n",
        out.display(),
        patched.archive.len(),
        bytes.len(),
        o.replace.len(),
        o.add.len(),
        patched.streams.len()
    ))
}
