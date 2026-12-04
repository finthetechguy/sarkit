//! The `sarkit` command.

#![forbid(unsafe_code)]

mod bank;
mod build;
mod census;
mod compile;
mod decode;
mod disasm;
mod encode;
mod export;
mod extract;
mod import;
mod patch;
mod play;
mod render;
mod report;
mod unpack;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use sarkit_format::SoundArchive;

/// Inspect sound archives.
#[derive(Debug, Parser)]
#[command(name = "sarkit", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
    /// A group file kept outside the archive, matched to the group with the file's name. Group files named after
    /// their group are also found next to the archive. May be given more than once.
    #[arg(long, global = true, value_name = "FILE")]
    group: Vec<PathBuf>,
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
        /// The `.bcsar` or `.bfsar` file.
        archive: PathBuf,
        /// Folder to write into; created if needed.
        #[arg(short, long)]
        out: PathBuf,
        /// Only extract the files of the item with this name.
        #[arg(long)]
        only: Option<String>,
    },
    /// Print a sequence sound as text MML, following the code from its start.
    ///
    /// Given a `.bcseq` file, or `--whole`, it prints the whole sequence file instead, which `asm`
    /// turns back into the same bytes.
    Disasm {
        /// The `.bcsar`, `.bfsar`, `.bcseq` or `.bfseq` file.
        archive: PathBuf,
        /// Name of a sequence sound, needed for an archive.
        sound: Option<String>,
        /// Start at this offset into the sequence data instead, such as `0x1a0`.
        #[arg(long, value_parser = parse_offset, conflicts_with = "whole")]
        from: Option<u32>,
        /// Print the whole sequence file of the sound, with every label.
        #[arg(long)]
        whole: bool,
    },
    /// Write a `.bcbnk` file as TOML text, or TOML text as a `.bcbnk` file, picked by the output name.
    ///
    /// The text keeps every field, so a bank written as text and back gives the same bytes. A
    /// SoundMaker XML bank or a `.sf2` SoundFont is read too, and `--waves` writes its sounds as
    /// a wave archive.
    Bank {
        /// The `.bcbnk`, `.toml`, SoundMaker XML bank or `.sf2` file.
        file: PathBuf,
        /// `.toml` or `.bcbnk` file to write.
        #[arg(short, long)]
        out: PathBuf,
        /// `.bcwar` file to write with the sounds of a SoundMaker XML bank.
        #[arg(long)]
        waves: Option<PathBuf>,
        /// Item ID of the wave archive that the bank points at, in hex.
        #[arg(long, default_value = "05000000", value_parser = parse_hex)]
        archive_id: u32,
        /// Sample format of the waves of a SoundFont.
        #[arg(long, value_enum, default_value = "pcm16")]
        codec: encode::CodecArg,
    },
    /// Build a sound archive and its stream files from a `project.toml` manifest.
    ///
    /// Stream files are written next to the archive, under the folder the manifest names.
    Build {
        /// The project manifest.
        manifest: PathBuf,
        /// `.bcsar` or `.bfsar` file to write.
        #[arg(short, long)]
        out: PathBuf,
        #[command(flatten)]
        options: build::Options,
    },
    /// Turn an archive into a project that `build` turns back into it.
    ///
    /// Sequences are written as text MML, banks as bank TOML, and waves and streams as WAV files
    /// next to the original files. Each sequence sound is also written as MIDI, with one SoundFont per bank.
    Unpack {
        /// The `.bcsar` or `.bfsar` file. Stream files are looked for next to it.
        archive: PathBuf,
        /// Folder to write the project into; created if needed.
        #[arg(short, long)]
        out: PathBuf,
        #[command(flatten)]
        options: unpack::Options,
    },
    /// Write a project manifest from a SoundMaker project.
    ///
    /// Source paths in the manifest count from its folder, and the project's MIDI, MML, XML bank
    /// and AIFF files are used as they are.
    ImportSoundmaker {
        /// The `.cspj` file.
        project: PathBuf,
        /// Manifest to write.
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Give some sounds or banks of an archive new sources, and keep everything else as it is.
    ///
    /// Item IDs and names stay the same. New stream files are written next to the new archive.
    Patch {
        /// The `.bcsar` or `.bfsar` file.
        archive: PathBuf,
        /// A `patch.toml` file listing replacements and new sounds; its paths count from its folder.
        patch_file: Option<PathBuf>,
        /// `.bcsar` or `.bfsar` file to write.
        #[arg(short, long)]
        out: PathBuf,
        #[command(flatten)]
        options: patch::Options,
    },
    /// Compile a MIDI file into a `.bcseq` file, as SoundMaker converts MIDI files.
    ///
    /// Channel N plays on track N. Markers named `[` and `]` set the loop.
    Compile {
        /// The MIDI file.
        file: PathBuf,
        /// `.bcseq` file to write.
        #[arg(short, long)]
        out: PathBuf,
        #[command(flatten)]
        options: compile::Options,
    },
    /// Assemble text MML into a `.bcseq` file.
    ///
    /// The text may be UTF-8 or Shift-JIS. Labels that do not start with `_` go in the label table.
    Asm {
        /// The text MML file.
        file: PathBuf,
        /// `.bcseq` file to write.
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Render a sequence, stream or wave sound to a WAV file.
    Render {
        /// The `.bcsar` or `.bfsar` file.
        archive: PathBuf,
        /// Name of the sound.
        sound: String,
        #[command(flatten)]
        output: render::Output,
        #[command(flatten)]
        tracks: render::Tracks,
        /// Seed of random arguments, such as `42` or `0x1234`, or `time` for a new one each run.
        #[arg(long)]
        seed: Option<render::Seed>,
    },
    /// Export a sequence sound as MIDI, and its banks as a matching SoundFont.
    Export {
        /// The `.bcsar` or `.bfsar` file.
        archive: PathBuf,
        /// Name of a sequence sound.
        sound: String,
        #[command(flatten)]
        options: export::Options,
    },
    /// Play a sequence, stream or wave sound on the default audio device until it ends or Ctrl-C is pressed.
    Play {
        /// The `.bcsar` or `.bfsar` file.
        archive: PathBuf,
        /// Name of the sound.
        sound: String,
        #[command(flatten)]
        engine: render::Engine,
        #[command(flatten)]
        tracks: render::Tracks,
        /// Seed of random arguments, such as `42` or `0x1234`, or `time` for a new one each run.
        #[arg(long)]
        seed: Option<render::Seed>,
    },
    /// Render one held note from the banks of a sequence sound, at velocity 110.
    Testnote {
        /// The `.bcsar` or `.bfsar` file.
        archive: PathBuf,
        /// Name of the sequence sound whose banks to use.
        sound: String,
        /// Program number.
        program: usize,
        /// MIDI key.
        key: u8,
        #[command(flatten)]
        output: render::Output,
    },
    /// Decode a `.bcwav` or `.bcstm` file to a 16-bit WAV at its own rate, once from start to end, with the loop in a `smpl` chunk.
    Decode {
        /// The wave or stream file.
        file: PathBuf,
        /// WAV file to write.
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Encode a WAV or AIFF file as a `.bcwav` or `.bcstm` file, picked by the output name.
    ///
    /// The loop comes from the input's `smpl` or INST chunk unless `--loop` or `--no-loop` is given.
    /// A stream's loop start moves forward to the next block, with the loop end moving by the same amount.
    Encode {
        /// The WAV or AIFF file.
        file: PathBuf,
        /// `.bcwav` or `.bcstm` file to write.
        #[arg(short, long)]
        out: PathBuf,
        /// Sample format of the output.
        #[arg(long, value_enum, default_value = "dsp")]
        codec: encode::CodecArg,
        /// Loop from START to END in samples of the input, END being the first sample after the loop.
        #[arg(long = "loop", value_name = "START:END", value_parser = encode::parse_loop, conflicts_with = "no_loop")]
        loop_points: Option<(u32, u32)>,
        /// Play once, ignoring any loop in the input.
        #[arg(long)]
        no_loop: bool,
        /// Resample to this rate in Hz first.
        #[arg(long)]
        rate: Option<u32>,
        /// Group the channels of a stream into tracks of these sizes, in order, such as `2,2`.
        #[arg(long, value_delimiter = ',', value_name = "COUNTS")]
        tracks: Option<Vec<u8>>,
        /// Lay the file out as SoundMaker does, moving and repeating a wave's loop.
        #[arg(long)]
        sound_maker: bool,
    },
    /// Count how each sequence command is used across a folder of archives.
    Census {
        /// Folder to search for `.bcsar` and `.bfsar` files.
        dir: PathBuf,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

fn parse_offset(s: &str) -> Result<u32, String> {
    let r = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => s.parse(),
    };
    r.map_err(|e| format!("`{s}` is not an offset: {e}"))
}

#[derive(Debug, clap::Args)]
struct Target {
    /// The `.bcsar` or `.bfsar` file.
    archive: PathBuf,
    /// Print JSON instead of text.
    #[arg(long)]
    json: bool,
}

fn open(path: &Path, groups: &[PathBuf]) -> Result<SoundArchive, String> {
    sarkit_build::groups::open(path, groups).map_err(|e| e.to_string())
}

/// Writes to stdout, and stops quietly when the reader has closed the pipe.
fn emit(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    if let Err(e) = out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        if e.kind() != std::io::ErrorKind::BrokenPipe {
            eprintln!("error: {e}");
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    if let Cmd::Extract { archive, out, only } = &cli.command {
        emit(&extract::run(
            &open(archive, &cli.group)?,
            out,
            only.as_deref(),
        )?);
        return Ok(());
    }
    if let Cmd::Disasm {
        archive,
        sound,
        from,
        whole,
    } = &cli.command
    {
        emit(&disasm::run(
            archive,
            &cli.group,
            sound.as_deref(),
            *from,
            *whole,
        )?);
        return Ok(());
    }
    if let Cmd::Bank {
        file,
        out,
        waves,
        archive_id,
        codec,
    } = &cli.command
    {
        let codec = (*codec).into();
        emit(&bank::run(file, out, waves.as_deref(), *archive_id, codec)?);
        return Ok(());
    }
    if let Cmd::Build {
        manifest,
        out,
        options,
    } = &cli.command
    {
        emit(&build::run(manifest, out, options)?);
        return Ok(());
    }
    if let Cmd::Unpack {
        archive,
        out,
        options,
    } = &cli.command
    {
        emit(&unpack::run(archive, &cli.group, out, options)?);
        return Ok(());
    }
    if let Cmd::ImportSoundmaker { project, out } = &cli.command {
        emit(&import::run(project, out)?);
        return Ok(());
    }
    if let Cmd::Patch {
        archive,
        patch_file,
        out,
        options,
    } = &cli.command
    {
        if !cli.group.is_empty() {
            return Err("`patch` does not read group files kept outside the archive".into());
        }
        emit(&patch::run(archive, patch_file.as_deref(), out, options)?);
        return Ok(());
    }
    if let Cmd::Compile { file, out, options } = &cli.command {
        emit(&compile::run(file, out, options)?);
        return Ok(());
    }
    if let Cmd::Asm { file, out } = &cli.command {
        emit(&disasm::assemble(file, out)?);
        return Ok(());
    }
    if let Cmd::Render {
        archive,
        sound,
        output,
        tracks,
        seed,
    } = &cli.command
    {
        emit(&render::run(
            &open(archive, &cli.group)?,
            archive,
            sound,
            output,
            tracks,
            *seed,
        )?);
        return Ok(());
    }
    if let Cmd::Export {
        archive,
        sound,
        options,
    } = &cli.command
    {
        emit(&export::run(
            &open(archive, &cli.group)?,
            archive,
            sound,
            options,
        )?);
        return Ok(());
    }
    if let Cmd::Play {
        archive,
        sound,
        engine,
        tracks,
        seed,
    } = &cli.command
    {
        emit(&play::run(
            &open(archive, &cli.group)?,
            archive,
            sound,
            engine,
            tracks,
            *seed,
        )?);
        return Ok(());
    }
    if let Cmd::Testnote {
        archive,
        sound,
        program,
        key,
        output,
    } = &cli.command
    {
        emit(&render::test_note(
            &open(archive, &cli.group)?,
            sound,
            *program,
            *key,
            output,
        )?);
        return Ok(());
    }
    if let Cmd::Decode { file, out } = &cli.command {
        emit(&decode::run(file, out)?);
        return Ok(());
    }
    if let Cmd::Encode {
        file,
        out,
        codec,
        loop_points,
        no_loop,
        rate,
        tracks,
        sound_maker,
    } = &cli.command
    {
        let opts = encode::Options {
            codec: *codec,
            loop_points: *loop_points,
            no_loop: *no_loop,
            rate: *rate,
            tracks: tracks.clone(),
            sound_maker: *sound_maker,
        };
        emit(&encode::run(file, out, &opts)?);
        return Ok(());
    }
    if let Cmd::Census { dir, json } = &cli.command {
        emit(&census::run(dir, *json)?);
        return Ok(());
    }
    let (target, sound) = match &cli.command {
        Cmd::Info(t) | Cmd::List(t) => (t, None),
        Cmd::Tree { target, sound } => (target, sound.as_deref()),
        Cmd::Extract { .. }
        | Cmd::Disasm { .. }
        | Cmd::Asm { .. }
        | Cmd::Build { .. }
        | Cmd::Unpack { .. }
        | Cmd::Patch { .. }
        | Cmd::ImportSoundmaker { .. }
        | Cmd::Compile { .. }
        | Cmd::Bank { .. }
        | Cmd::Decode { .. }
        | Cmd::Encode { .. }
        | Cmd::Census { .. }
        | Cmd::Render { .. }
        | Cmd::Play { .. }
        | Cmd::Export { .. }
        | Cmd::Testnote { .. } => {
            unreachable!("handled above")
        }
    };
    let archive = open(&target.archive, &cli.group)?;
    let name = target.archive.display().to_string();
    let out = match &cli.command {
        Cmd::Info(_) => report::info(&archive, &name, target.json),
        Cmd::List(_) => report::list(&archive, &name, target.json),
        Cmd::Tree { .. } => report::tree(&archive, sound, target.json)?,
        Cmd::Extract { .. }
        | Cmd::Disasm { .. }
        | Cmd::Asm { .. }
        | Cmd::Build { .. }
        | Cmd::Unpack { .. }
        | Cmd::Patch { .. }
        | Cmd::ImportSoundmaker { .. }
        | Cmd::Compile { .. }
        | Cmd::Bank { .. }
        | Cmd::Decode { .. }
        | Cmd::Encode { .. }
        | Cmd::Census { .. }
        | Cmd::Render { .. }
        | Cmd::Play { .. }
        | Cmd::Export { .. }
        | Cmd::Testnote { .. } => {
            unreachable!("handled above")
        }
    };
    emit(&out);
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

/// A number in hex, with or without `0x`.
fn parse_hex(text: &str) -> Result<u32, String> {
    let digits = text.strip_prefix("0x").unwrap_or(text);
    u32::from_str_radix(digits, 16).map_err(|_| format!("`{text}` is not a hex number"))
}
