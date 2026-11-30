//! Developer tasks.

#![forbid(unsafe_code)]

mod assets;
mod c_example;
mod coverage;
mod fixtures;
mod sha256;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("check-assets") => assets::run(&workspace_root()),
        Some("c-example") => c_example::run(&workspace_root()),
        Some("coverage-summary") => match args.get(1) {
            Some(lcov) => coverage::run(&workspace_root(), Path::new(lcov)),
            None => {
                eprintln!("coverage-summary: needs the lcov file");
                ExitCode::FAILURE
            }
        },
        Some("gen-fixtures") => match args.get(1).map(String::as_str) {
            None => fixtures::run(&workspace_root(), false),
            Some("--check") => fixtures::run(&workspace_root(), true),
            Some(other) => {
                eprintln!("gen-fixtures: unknown option `{other}`");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!(
                "usage: cargo xtask <task>\n\ntasks:\n  c-example\n  check-assets\n  coverage-summary <lcov file>\n  gen-fixtures [--check]"
            );
            ExitCode::FAILURE
        }
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives inside the workspace")
        .to_path_buf()
}
