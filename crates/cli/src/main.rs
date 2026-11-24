//! The `sarkit` command.

#![forbid(unsafe_code)]

mod extract;
mod report;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use sarkit_format::SoundArchive;

/// Inspect sound archives.
#[derive(Debug, Parser)]
#[command(name = "sarkit", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Show a summary of an archive with the size of each table.
    Info(Target),
    /// List every sound with its kind, file, start offset, track mask and banks.
    List(Target),
    /// Show which banks, wave archives and files each sound uses.
    Tree {
        #[command(flatten)]
        target: Target,
        /// Only show the sound with this name.
        #[arg(long)]
        sound: Option<String>,
    },
    /// Write each file stored in an archive to its own file, named after the item that uses it.
    Extract {
        /// The `.bcsar` file.
        archive: PathBuf,
        /// Folder to write into; created if needed.
        #[arg(short, long)]
        out: PathBuf,
        /// Only extract the files of the item with this name.
        #[arg(long)]
        only: Option<String>,
    },
}

#[derive(Debug, clap::Args)]
struct Target {
    /// The `.bcsar` file.
    archive: PathBuf,
    /// Print JSON instead of text.
    #[arg(long)]
    json: bool,
}

fn open(path: &PathBuf) -> Result<SoundArchive, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    SoundArchive::from_bytes(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn run(cli: Cli) -> Result<(), String> {
    if let Cmd::Extract { archive, out, only } = &cli.command {
        print!("{}", extract::run(&open(archive)?, out, only.as_deref())?);
        return Ok(());
    }
    let (target, sound) = match &cli.command {
        Cmd::Info(t) | Cmd::List(t) => (t, None),
        Cmd::Tree { target, sound } => (target, sound.as_deref()),
        Cmd::Extract { .. } => unreachable!("handled above"),
    };
    let archive = open(&target.archive)?;
    let name = target.archive.display().to_string();
    let out = match &cli.command {
        Cmd::Info(_) => report::info(&archive, &name, target.json),
        Cmd::List(_) => report::list(&archive, &name, target.json),
        Cmd::Tree { .. } => report::tree(&archive, sound, target.json)?,
        Cmd::Extract { .. } => unreachable!("handled above"),
    };
    print!("{out}");
    Ok(())
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
