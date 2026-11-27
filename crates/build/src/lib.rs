//! Build, unpack and patch sound archives.

#![forbid(unsafe_code)]

pub mod cache;
pub mod compile;
pub mod ids;
pub mod manifest;

pub use cache::Cache;
pub use compile::{BuildError, Built, build};
pub use manifest::{ManifestError, Project};
