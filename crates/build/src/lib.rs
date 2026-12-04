//! Build, unpack and patch sound archives.
//!
//! - [`build`] compiles a project manifest and its source files into a new archive.
//! - [`unpack::unpack`] turns an archive into a project that builds back to the same bytes.
//! - [`patch::patch`] replaces or adds items in an existing archive and leaves the rest untouched.
//!
//! # Example
//!
//! ```no_run
//! use std::path::Path;
//!
//! use sarkit_build::patch::{PatchOptions, patch};
//! use sarkit_build::{Cache, Project, build};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let project = Project::load(Path::new("project/project.toml"))?;
//! let built = build(&project, Path::new("project"), &Cache::none())?;
//! std::fs::write("new.bcsar", &built.archive)?;
//!
//! let mut options = PatchOptions::default();
//! options.replace.push(("BGM_TITLE".into(), "title.mid".into()));
//! let patched = patch(&std::fs::read("game.bcsar")?, &options, &Cache::none())?;
//! std::fs::write("patched.bcsar", &patched.archive)?;
//! # Ok(())
//! # }
//! ```

#![deny(missing_docs)]
#![forbid(unsafe_code)]

pub mod cache;
pub mod compile;
pub mod decode;
pub mod flavor;
pub mod groups;
pub mod ids;
pub mod import;
pub mod layout;
pub mod manifest;
pub mod patch;
pub mod unpack;

pub use cache::Cache;
pub use compile::{BuildError, Built, build};
pub use manifest::{ManifestError, Project};
