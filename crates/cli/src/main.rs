//! The `sarkit` command.

#![forbid(unsafe_code)]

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
    let (target, sound) = match &cli.command {
        Cmd::Info(t) | Cmd::List(t) => (t, None),
        Cmd::Tree { target, sound } => (target, sound.as_deref()),
    };
    let archive = open(&target.archive)?;
    let name = target.archive.display().to_string();
    let out = match &cli.command {
        Cmd::Info(_) => report::info(&archive, &name, target.json),
        Cmd::List(_) => report::list(&archive, &name, target.json),
        Cmd::Tree { .. } => report::tree(&archive, sound, target.json)?,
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
