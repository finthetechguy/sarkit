//! `patch`: new sources for some sounds of an archive, with the rest kept as it is.

use std::path::{Path, PathBuf};

use sarkit_build::Cache;
use sarkit_build::patch::{Addition, PatchFile, PatchOptions, patch_archive};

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
    /// Refuse a patch that makes any file or group load larger.
    #[arg(long)]
    strict_size: bool,
}

fn split(arg: &str, what: &str) -> Result<(String, PathBuf), String> {
    let (name, file) = arg
        .split_once('=')
        .ok_or_else(|| format!("`{arg}`: write {what}"))?;
    Ok((name.to_string(), PathBuf::from(file)))
}

/// Runs `patch` and returns a summary.
pub(crate) fn run(
    archive: &Path,
    groups: &[PathBuf],
    patch_file: Option<&Path>,
    out: &Path,
    options: &Options,
) -> Result<String, String> {
    let mut o = match patch_file {
        Some(p) => PatchFile::load(p).map_err(|e| e.to_string())?,
        None => PatchOptions::default(),
    };
    if options.external.is_some() || o.external_root.is_none() {
        o.external_root = options
            .external
            .clone()
            .or_else(|| archive.parent().map(Path::to_path_buf));
    }
    o.strict_size |= options.strict_size;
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
        return Err("nothing to patch: give a `patch.toml` file, `--replace` or `--add`".into());
    }
    let parsed = sarkit_build::groups::open(archive, groups).map_err(|e| e.to_string())?;
    let patched = patch_archive(&parsed, &o, &Cache::none()).map_err(|e| e.to_string())?;
    for w in &patched.warnings {
        eprintln!("warning: {w}");
    }
    if let Some(d) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    std::fs::write(out, &patched.archive).map_err(|e| format!("{}: {e}", out.display()))?;
    let dir = out.parent().unwrap_or(Path::new(""));
    for (path, data) in patched.streams.iter().chain(&patched.groups) {
        let full = dir.join(path);
        if let Some(d) = full.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        std::fs::write(&full, data).map_err(|e| format!("{}: {e}", full.display()))?;
    }
    Ok(format!(
        "{}{}: {} replaced, {} added, {} stream files, {} group files\n",
        patched.report,
        out.display(),
        o.replace.len(),
        o.add.len(),
        patched.streams.len(),
        patched.groups.len()
    ))
}
