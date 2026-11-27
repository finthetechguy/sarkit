//! Build, unpack and patch sound archives.

#![forbid(unsafe_code)]

pub mod cache;
pub mod compile;
pub mod decode;
pub mod ids;
pub mod import;
pub mod layout;
pub mod manifest;
pub mod patch;
pub mod unpack;

pub use cache::Cache;
pub use compile::{BuildError, Built, build};
pub use manifest::{ManifestError, Project};
