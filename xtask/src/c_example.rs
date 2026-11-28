//! Builds the C example against the C library, runs it and compares its samples with the Rust engine.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use sarkit_engine::{Engine, EngineConfig};
use sarkit_format::SoundArchive;

const SOUND: &str = "SEQ_SHORT";
const FRAMES: usize = 96_000;
const BLOCK_FRAMES: usize = 1024;

pub(crate) fn run(root: &Path) -> ExitCode {
    match check(root) {
        Ok(()) => {
            println!("c-example: C render matches the Rust render ({FRAMES} frames of {SOUND})");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("c-example: {e}");
            ExitCode::FAILURE
        }
    }
}

fn check(root: &Path) -> Result<(), String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    status(
        Command::new(cargo)
            .args(["build", "-p", "sarkit-ffi"])
            .current_dir(root),
    )?;

    let target =
        std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), PathBuf::from);
    let out_dir = target.join("c-example");
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let exe = out_dir.join("render");
    let lib = target.join("debug").join(static_lib());
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    status(
        Command::new(cc)
            .arg("-std=c99")
            .arg("-Wall")
            .arg("-Wextra")
            .arg("-Werror")
            .arg("-I")
            .arg(root.join("crates/ffi/include"))
            .arg(root.join("examples/c/render.c"))
            .arg(&lib)
            .args(system_libs())
            .arg("-o")
            .arg(&exe),
    )?;

    let archive = root.join("tests/fixtures/synthetic/synthetic.bcsar");
    let raw = out_dir.join("render.raw");
    status(
        Command::new(&exe)
            .arg(&archive)
            .arg(SOUND)
            .arg(FRAMES.to_string())
            .arg(&raw),
    )?;
    let c = std::fs::read(&raw).map_err(|e| format!("{}: {e}", raw.display()))?;
    let rust = rust_render(&archive)?;
    if rust.iter().all(|&x| x == 0.0) {
        return Err("the Rust render is silent".into());
    }
    let rust: Vec<u8> = rust.iter().flat_map(|x| x.to_ne_bytes()).collect();
    if c.len() != rust.len() {
        return Err(format!(
            "C render has {} bytes, Rust render has {}",
            c.len(),
            rust.len()
        ));
    }
    match c.chunks(4).zip(rust.chunks(4)).position(|(a, b)| a != b) {
        Some(i) => Err(format!("C and Rust renders differ at sample {i}")),
        None => Ok(()),
    }
}

fn rust_render(archive: &Path) -> Result<Vec<f32>, String> {
    let bytes = std::fs::read(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let archive = SoundArchive::from_bytes(&bytes).map_err(|e| e.to_string())?;
    let (index, _) = archive
        .sound_by_name(SOUND)
        .ok_or_else(|| format!("no sound called {SOUND}"))?;
    let mut engine = Engine::new(archive, EngineConfig::default());
    engine.play(index).map_err(|e| e.to_string())?;
    let mut out = vec![0.0; FRAMES * 2];
    for block in out.chunks_mut(BLOCK_FRAMES * 2) {
        engine.render(block);
    }
    Ok(out)
}

fn status(cmd: &mut Command) -> Result<(), String> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let s = cmd
        .status()
        .map_err(|e| format!("cannot run `{name}`: {e}"))?;
    if s.success() {
        Ok(())
    } else {
        Err(format!("`{name}` failed: {s}"))
    }
}

fn static_lib() -> &'static str {
    if cfg!(windows) {
        "sarkit_ffi.lib"
    } else {
        "libsarkit_ffi.a"
    }
}

fn system_libs() -> &'static [&'static str] {
    if cfg!(target_os = "linux") {
        &["-lm", "-lpthread", "-ldl"]
    } else {
        &["-lm"]
    }
}
