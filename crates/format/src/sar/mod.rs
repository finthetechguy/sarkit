//! Sound archives (`CSAR` / `FSAR`).

pub mod archive;
pub mod file;
pub mod info;
pub mod strg;

pub use archive::{SoundArchive, SoundKind};
pub use info::Info;
pub use strg::Strg;
