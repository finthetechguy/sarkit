//! Sound archives (`CSAR` / `FSAR`).

pub mod archive;
pub mod build;
pub mod file;
pub mod info;
pub mod stream_settings;
pub mod strg;

pub use archive::{SoundArchive, SoundKind};
pub use build::{ArchiveFile, ArchiveItems, GroupFile, GroupSpec, Named, PlayerSettings};
pub use info::Info;
pub use stream_settings::{StreamSettings, StreamSettingsForm, StreamTrackSettings};
pub use strg::Strg;
