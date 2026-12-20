//! The project manifest (`project.toml`): every item of a sound archive and the files it is built from.
//!
//! Paths in a manifest are relative to the folder that holds the manifest.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use sarkit_format::Flavor;
use serde::{Deserialize, Serialize};

use crate::compile::{BuildError, err};

/// Most banks a sequence sound can use.
pub const MAX_BANKS: usize = 4;

/// Why a manifest could not be read or is not valid.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ManifestError {
    /// One message per problem.
    pub problems: Vec<String>,
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.problems.join("\n"))
    }
}

impl std::error::Error for ManifestError {}

impl ManifestError {
    fn one(message: impl Into<String>) -> Self {
        ManifestError {
            problems: vec![message.into()],
        }
    }
}

/// A whole project.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    /// Settings of the archive itself.
    #[serde(default)]
    pub archive: ArchiveSettings,
    /// Players.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub players: Vec<Player>,
    /// Stream sounds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub streams: Vec<StreamSound>,
    /// Wave sound sets: each one is a file that holds several wave sounds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wave_sound_sets: Vec<WaveSoundSet>,
    /// Wave sounds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wave_sounds: Vec<WaveSound>,
    /// Sequence sets: named ranges of sequence sounds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sequence_sets: Vec<SequenceSet>,
    /// Sequence sounds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sequences: Vec<SequenceSound>,
    /// Banks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub banks: Vec<Bank>,
    /// Wave archives that are named in the manifest; others are made as needed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wave_archives: Vec<WaveArchive>,
    /// Groups.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
}

/// The console an archive is built for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Platform {
    /// 3DS: `.bcsar` files.
    #[default]
    #[serde(rename = "3ds")]
    Ctr,
    /// Wii U: big-endian `.bfsar` files.
    #[serde(rename = "wiiu")]
    Cafe,
    /// Switch: little-endian `.bfsar` files.
    #[serde(rename = "switch")]
    Nx,
}

impl Platform {
    /// The file family the platform uses.
    pub fn flavor(self) -> Flavor {
        match self {
            Platform::Ctr => Flavor::Ctr,
            Platform::Cafe => Flavor::Cafe,
            Platform::Nx => Flavor::Nx,
        }
    }

    /// The platform of a file family.
    pub fn of(flavor: Flavor) -> Option<Self> {
        match flavor {
            Flavor::Ctr => Some(Platform::Ctr),
            Flavor::Cafe => Some(Platform::Cafe),
            Flavor::Nx => Some(Platform::Nx),
            _ => None,
        }
    }

    /// The name of the platform in a manifest.
    pub fn name(self) -> &'static str {
        match self {
            Platform::Ctr => "3ds",
            Platform::Cafe => "wiiu",
            Platform::Nx => "switch",
        }
    }

    /// True if streams of `version` can be encoded for the platform.
    pub fn encodes_stream_version(self, (major, minor, micro): (u8, u8, u8)) -> bool {
        match self {
            Platform::Ctr => matches!((major, minor, micro), (2, 0 | 2 | 3, 0)),
            Platform::Cafe => (major, minor, micro) == (3, 0, 0),
            Platform::Nx => matches!((major, minor, micro), (4 | 5, 0, 0) | (6, 1, 0)),
        }
    }

    /// The stream version encoded when the manifest gives none.
    pub fn default_stream_version(self) -> &'static str {
        match self {
            Platform::Ctr => "2.2.0",
            Platform::Cafe => "3.0.0",
            Platform::Nx => "4.0.0",
        }
    }

    fn is_ctr(&self) -> bool {
        *self == Platform::Ctr
    }
}

/// Settings of the archive itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ArchiveSettings {
    /// The console the archive is for.
    #[serde(skip_serializing_if = "Platform::is_ctr")]
    pub platform: Platform,
    /// Archive file version, such as `"2.0.0"`.
    pub version: String,
    /// True to store item names, so items can be found by name.
    pub string_table: bool,
    /// Folder for stream files, next to the archive.
    pub stream_dir: String,
    /// Version of the stream files that are encoded, such as `"2.2.0"`; `None` for the platform's usual one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_version: Option<String>,
    /// The tables of an unpacked archive, whose settings are kept where the manifest does not change them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<PathBuf>,
    /// How many sounds and tracks can play at once.
    pub limits: Limits,
}

impl Default for ArchiveSettings {
    fn default() -> Self {
        ArchiveSettings {
            platform: Platform::Ctr,
            version: "2.0.0".into(),
            string_table: true,
            stream_dir: "stream".into(),
            stream_version: None,
            layout: None,
            limits: Limits::default(),
        }
    }
}

/// How many sounds, tracks and channels of each kind can play at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Limits {
    /// Sequence sounds.
    pub sequences: u16,
    /// Sequence tracks.
    pub sequence_tracks: u16,
    /// Stream sounds.
    pub streams: u16,
    /// Stream tracks.
    pub stream_tracks: u16,
    /// Stream channels.
    pub stream_channels: u16,
    /// Stream buffer length, in units of the default length; 0 leaves it unset.
    pub stream_buffer_times: u16,
    /// Wave sounds.
    pub wave_sounds: u16,
    /// Wave sound tracks.
    pub wave_sound_tracks: u16,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            sequences: 16,
            sequence_tracks: 32,
            streams: 4,
            stream_tracks: 4,
            stream_channels: 8,
            stream_buffer_times: 0,
            wave_sounds: 16,
            wave_sound_tracks: 16,
        }
    }
}

/// A player: a channel that limits how many sounds play at once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Player {
    /// Name.
    pub name: String,
    /// Fixed index in the player table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    /// Most sounds that play at once.
    #[serde(default = "one")]
    pub max_sounds: u32,
    /// Bytes of player heap for loading sound data, or none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heap_size: Option<u32>,
}

fn one() -> u32 {
    1
}

/// 3D settings of a sound.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Sound3d {
    /// Distance changes the volume.
    pub volume: bool,
    /// Distance changes the priority.
    pub priority: bool,
    /// Position changes the pan.
    pub pan: bool,
    /// Position changes the surround pan.
    pub surround_pan: bool,
    /// Distance changes the filter.
    pub filter: bool,
    /// How fast the volume falls with distance.
    pub decay_ratio: f32,
    /// Shape of the fall.
    pub decay_curve: DecayCurve,
    /// Doppler factor, 0 for none.
    pub doppler_factor: u8,
}

impl Default for Sound3d {
    fn default() -> Self {
        Sound3d {
            volume: true,
            priority: true,
            pan: true,
            surround_pan: true,
            filter: false,
            decay_ratio: 0.5,
            decay_curve: DecayCurve::Log,
            doppler_factor: 0,
        }
    }
}

/// Shape of the 3D volume fall.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DecayCurve {
    /// Logarithmic.
    #[default]
    Log,
    /// Linear.
    Linear,
}

/// Pan mode of a sound.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanMode {
    /// Left and right are panned on their own.
    #[default]
    Dual,
    /// Left and right are balanced against each other.
    Balance,
}

/// Pan curve of a sound.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PanCurve {
    /// Square root, -3 dB at the centre.
    #[default]
    Sqrt,
    /// Square root, 0 dB at the centre.
    Sqrt0Db,
    /// Square root, 0 dB at the centre, clamped.
    Sqrt0DbClamp,
    /// Sine and cosine, -3 dB at the centre.
    Sincos,
    /// Sine and cosine, 0 dB at the centre.
    Sincos0Db,
    /// Sine and cosine, 0 dB at the centre, clamped.
    Sincos0DbClamp,
    /// Linear, -6 dB at the centre.
    Linear,
    /// Linear, 0 dB at the centre.
    Linear0Db,
    /// Linear, 0 dB at the centre, clamped.
    Linear0DbClamp,
}

/// Sample encoding of a wave or stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum Encoding {
    /// DSP-ADPCM.
    #[default]
    Adpcm,
    /// 16-bit PCM.
    Pcm16,
    /// 8-bit PCM.
    Pcm8,
}

/// Loop of a wave or stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Loop {
    /// `true` loops the whole sound, `false` plays it once; the loop in the source file wins when unset.
    Whole(bool),
    /// Loop start and end, in samples.
    Points([u32; 2]),
    /// Use the loop in the source file, if any.
    #[default]
    #[serde(skip)]
    FromSource,
}

impl Loop {
    fn is_from_source(&self) -> bool {
        *self == Loop::FromSource
    }
}

/// Effect sends, 0 to 127 each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Sends {
    /// Main output.
    pub main: u8,
    /// Effect bus A.
    pub aux_a: u8,
    /// Effect bus B.
    pub aux_b: u8,
}

impl Default for Sends {
    fn default() -> Self {
        Sends {
            main: 127,
            aux_a: 0,
            aux_b: 0,
        }
    }
}

impl Sends {
    fn is_default(&self) -> bool {
        *self == Sends::default()
    }
}

/// Kind of biquad filter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum BiquadType {
    /// No filter.
    #[default]
    None,
    /// Low-pass.
    Lpf,
    /// High-pass.
    Hpf,
    /// Band-pass around 512 Hz.
    Bpf512,
    /// Band-pass around 1024 Hz.
    Bpf1024,
    /// Band-pass around 2048 Hz.
    Bpf2048,
}

/// Filters of a voice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Filters {
    /// Low-pass cut-off, 0 to 64; 64 leaves the sound as it is.
    pub lpf: u8,
    /// Kind of biquad filter.
    pub biquad_type: BiquadType,
    /// Biquad strength, 0 to 127.
    pub biquad: u8,
}

impl Default for Filters {
    fn default() -> Self {
        Filters {
            lpf: 64,
            biquad_type: BiquadType::None,
            biquad: 0,
        }
    }
}

impl Filters {
    fn is_default(&self) -> bool {
        *self == Filters::default()
    }
}

/// Settings every sound has, written next to the kind-specific ones.
macro_rules! sound {
    ($(#[$m:meta])* $name:ident { $($(#[$fm:meta])* $field:ident : $ty:ty,)* }) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            /// Name.
            pub name: String,
            /// Fixed index in the sound table.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub id: Option<u32>,
            /// Player; may be left out when the project has one player or none.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub player: Option<String>,
            /// Volume, 0 to 255.
            #[serde(default = "volume")]
            pub volume: u8,
            /// Player priority, 0 to 127.
            #[serde(default = "priority")]
            pub player_priority: u8,
            /// Actor player, 0 to 3.
            #[serde(default)]
            pub actor_player: u8,
            /// User parameter.
            #[serde(default)]
            pub user_param: u32,
            /// Remote filter.
            #[serde(default)]
            pub remote_filter: u8,
            /// Pan mode.
            #[serde(default)]
            pub pan_mode: PanMode,
            /// Pan curve.
            #[serde(default)]
            pub pan_curve: PanCurve,
            /// Skip the front channels' effects.
            #[serde(default)]
            pub front_bypass: bool,
            /// 3D settings, or none.
            #[serde(default, skip_serializing_if = "Option::is_none", rename = "3d")]
            pub sound_3d: Option<Sound3d>,
            $($(#[$fm])* pub $field: $ty,)*
        }
    };
}

pub(crate) fn version_parts(text: &str) -> Option<(u8, u8, u8)> {
    let parts: Vec<u8> = text
        .split('.')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    match parts[..] {
        [a, b, c] => Some((a, b, c)),
        _ => None,
    }
}

fn volume() -> u8 {
    96
}

fn priority() -> u8 {
    64
}

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

fn pan() -> u8 {
    64
}

fn full() -> u8 {
    127
}

sound!(
    /// A stream sound: audio read from a separate file while it plays.
    StreamSound {
        /// The tracks; each one is a WAV or AIFF file, and all play together.
        #[serde(default)]
        tracks: Vec<StreamTrack>,
        /// Encoding.
        #[serde(default)]
        encoding: Encoding,
        /// Loop.
        #[serde(default, rename = "loop", skip_serializing_if = "Loop::is_from_source")]
        looping: Loop,
        /// Pitch ratio.
        #[serde(default = "pitch")]
        pitch: f32,
        /// Effect sends of the whole sound.
        #[serde(default, skip_serializing_if = "Sends::is_default")]
        sends: Sends,
        /// Path of the stream file next to the archive; `<stream_dir>/<name>.bcstm` when unset.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        /// Ready-made `.bcstm` file used as is, instead of encoding the tracks.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<PathBuf>,
        /// Prefetch data: the start of the stream, kept in memory so the stream starts at once; Wii U and Switch only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefetch: Option<Prefetch>,
    }
);

/// The prefetch data of a stream sound.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "PrefetchRepr", into = "PrefetchRepr")]
pub struct Prefetch {
    /// Version of the prefetch file, such as `"5.1.0"`.
    pub version: String,
    /// How many stream blocks the file holds.
    pub blocks: u32,
}

/// The prefetch file version written when the manifest gives none.
pub const DEFAULT_PREFETCH_VERSION: &str = "5.1.0";

impl Default for Prefetch {
    fn default() -> Self {
        Prefetch {
            version: DEFAULT_PREFETCH_VERSION.into(),
            blocks: sarkit_format::stm::PREFETCH_BLOCKS,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum PrefetchRepr {
    On(bool),
    Table(PrefetchTable),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrefetchTable {
    #[serde(default = "prefetch_version")]
    version: String,
    #[serde(default = "prefetch_blocks")]
    blocks: u32,
}

fn prefetch_version() -> String {
    DEFAULT_PREFETCH_VERSION.into()
}

fn prefetch_blocks() -> u32 {
    sarkit_format::stm::PREFETCH_BLOCKS
}

impl TryFrom<PrefetchRepr> for Prefetch {
    type Error = &'static str;

    fn try_from(r: PrefetchRepr) -> Result<Self, Self::Error> {
        match r {
            PrefetchRepr::On(true) => Ok(Prefetch::default()),
            PrefetchRepr::On(false) => {
                Err("`prefetch = false` is written by leaving `prefetch` out")
            }
            PrefetchRepr::Table(t) => Ok(Prefetch {
                version: t.version,
                blocks: t.blocks,
            }),
        }
    }
}

impl From<Prefetch> for PrefetchRepr {
    fn from(p: Prefetch) -> Self {
        if p == Prefetch::default() {
            PrefetchRepr::On(true)
        } else {
            PrefetchRepr::Table(PrefetchTable {
                version: p.version,
                blocks: p.blocks,
            })
        }
    }
}

/// One track of a stream sound.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamTrack {
    /// The WAV or AIFF file.
    pub source: PathBuf,
    /// Volume, 0 to 255; 127 plays the track as it is.
    #[serde(default = "full")]
    pub volume: u8,
    /// Pan, 0 (left) to 127 (right).
    #[serde(default = "pan")]
    pub pan: u8,
    /// Surround pan.
    #[serde(default)]
    pub surround_pan: u8,
    /// Skip the front channels' effects.
    #[serde(default)]
    pub front_bypass: bool,
    /// Filters.
    #[serde(default, skip_serializing_if = "Filters::is_default")]
    pub filters: Filters,
    /// Effect sends.
    #[serde(default, skip_serializing_if = "Sends::is_default")]
    pub sends: Sends,
}

/// A wave sound set: one file that holds wave sounds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaveSoundSet {
    /// Name.
    pub name: String,
    /// Fixed index in the sound group table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    /// Wave archive for the set's waves; a new one is made when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave_archive: Option<String>,
    /// Ready-made `.bcwsd` file used as is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
    /// True if the set's entry lists `wave_archive`; most archives list none.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub list_wave_archives: bool,
}

sound!(
    /// A wave sound: one wave played as a sound effect.
    WaveSound {
        /// The wave sound set that holds this sound.
        set: String,
        /// The WAV or AIFF file; may be left out when the set has a ready-made file.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<PathBuf>,
        /// Index in the set's file; only used with a ready-made file.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
        /// Encoding.
        #[serde(default)]
        encoding: Encoding,
        /// Loop.
        #[serde(default, rename = "loop", skip_serializing_if = "Loop::is_from_source")]
        looping: Loop,
        /// Pan, 0 (left) to 127 (right).
        #[serde(default = "pan")]
        pan: u8,
        /// Surround pan.
        #[serde(default)]
        surround_pan: u8,
        /// Pitch ratio.
        #[serde(default = "pitch")]
        pitch: f32,
        /// Release rate of the envelope, 0 to 127.
        #[serde(default = "full")]
        release: u8,
        /// Priority of the sound's voice, 0 to 127.
        #[serde(default = "priority")]
        channel_priority: u8,
        /// True if the voice keeps its priority once released.
        #[serde(default)]
        release_priority_fixed: bool,
        /// Filters.
        #[serde(default, skip_serializing_if = "Filters::is_default")]
        filters: Filters,
        /// Effect sends.
        #[serde(default, skip_serializing_if = "Sends::is_default")]
        sends: Sends,
    }
);

fn pitch() -> f32 {
    1.0
}

/// A sequence set: a named range of sequence sounds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SequenceSet {
    /// Name.
    pub name: String,
    /// Fixed index in the sound group table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
}

sound!(
    /// A sequence sound: bytecode played through banks.
    SequenceSound {
        /// MIDI (`.mid`), text MML (`.mml`, `.cseq`) or a ready-made `.bcseq` file.
        source: PathBuf,
        /// Label in the sequence where playback starts; the start of the data when unset.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// Byte offset where playback starts, instead of a label.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_offset: Option<u32>,
        /// Banks, in lookup order, up to four.
        #[serde(default)]
        banks: Vec<String>,
        /// Legacy track numbers that replace the upper 16 bits of `user_param`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tracks: Option<Vec<u8>>,
        /// Tracks to allocate, as a bit mask; worked out from the sequence when unset.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alloc_tracks: Option<u32>,
        /// Priority added to every note, 0 to 127.
        #[serde(default = "priority")]
        channel_priority: u8,
        /// True if released notes keep their priority.
        #[serde(default)]
        release_priority_fixed: bool,
        /// Sequence set the sound belongs to, if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        set: Option<String>,
        /// Ticks per quarter note when compiling a MIDI file.
        #[serde(default = "timebase")]
        timebase: u16,
    }
);

impl SequenceSound {
    pub(crate) fn packed_user_param(&self) -> u32 {
        match &self.tracks {
            None => self.user_param,
            Some(tracks) => tracks
                .iter()
                .fold(self.user_param & 0xffff, |value, &track| {
                    value | 0x8000_0000u32.checked_shr(track.into()).unwrap_or(0)
                }),
        }
    }
}

fn timebase() -> u16 {
    96
}

/// A bank of instruments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bank {
    /// Name.
    pub name: String,
    /// Fixed index in the bank table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    /// Bank TOML (`.toml`), SoundFont (`.sf2`), SoundMaker XML bank (`.cbnk`) or a ready-made `.bcbnk` file.
    pub source: PathBuf,
    /// Wave archives the bank plays from; a new one is made when unset.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wave_archives: Vec<String>,
    /// True if the bank's entry lists `wave_archives`; most archives list none.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub list_wave_archives: bool,
    /// Encoding of waves taken from a SoundFont.
    #[serde(default)]
    pub encoding: Encoding,
}

/// A wave archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaveArchive {
    /// Name; empty for an archive with no name.
    pub name: String,
    /// Fixed index in the wave archive table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    /// Ready-made `.bcwar` file used as is; the waves come from the banks and sets that use it when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
    /// True if each wave can be loaded on its own.
    #[serde(default)]
    pub load_individually: bool,
    /// True if the name is only used in the project, and the archive stores none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub anonymous: bool,
    /// The waves of the ready-made `file` as WAV files, in order, for editing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waves: Vec<PathBuf>,
}

/// How a group stores its files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GroupOutput {
    /// The group holds a copy of each file.
    #[default]
    Embed,
    /// The group only lists the files.
    Link,
}

/// A group: files a game loads together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// Name.
    pub name: String,
    /// Fixed index in the group table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    /// How the group stores its files.
    #[serde(default)]
    pub output: GroupOutput,
    /// Items whose files the group loads: sounds, sets, banks or wave archives, in the order of their files.
    pub items: Vec<GroupItem>,
    /// Items whose own file the group leaves out, though one of `items` needs it, as SoundMaker sometimes leaves out
    /// a bank's wave archive.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub without: Vec<String>,
}

/// One item of a group: a name, or a table with what to load of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "GroupItemRepr", into = "GroupItemRepr")]
pub struct GroupItem {
    /// Name of a sound, set, bank or wave archive.
    pub name: String,
    /// Which kinds of the item's files to load.
    pub load: LoadFlags,
    /// False if the group only holds the item's files: on Wii U and Switch, the item is then left out of the group's
    /// table of items to load, as SoundMaker leaves out the wave archive of an empty wave sound set.
    pub listed: bool,
}

impl GroupItem {
    /// An item loaded whole.
    pub fn new(name: impl Into<String>) -> Self {
        GroupItem {
            name: name.into(),
            load: LoadFlags::ALL,
            listed: true,
        }
    }
}

impl From<&str> for GroupItem {
    fn from(name: &str) -> Self {
        GroupItem::new(name)
    }
}

impl From<String> for GroupItem {
    fn from(name: String) -> Self {
        GroupItem::new(name)
    }
}

impl fmt::Display for GroupItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum GroupItemRepr {
    Name(String),
    Table(GroupItemTable),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupItemTable {
    name: String,
    #[serde(default, skip_serializing_if = "LoadFlags::is_all")]
    load: LoadFlags,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    listed: bool,
}

impl From<GroupItemRepr> for GroupItem {
    fn from(r: GroupItemRepr) -> Self {
        match r {
            GroupItemRepr::Name(name) => GroupItem::new(name),
            GroupItemRepr::Table(t) => GroupItem {
                name: t.name,
                load: t.load,
                listed: t.listed,
            },
        }
    }
}

impl From<GroupItem> for GroupItemRepr {
    fn from(g: GroupItem) -> Self {
        if g.load.is_all() && g.listed {
            GroupItemRepr::Name(g.name)
        } else {
            GroupItemRepr::Table(GroupItemTable {
                name: g.name,
                load: g.load,
                listed: g.listed,
            })
        }
    }
}

/// Which kinds of file a group loads of an item: a list of `sequence`, `wave_sound_set`, `bank` and `wave_archive`,
/// or the raw flags as a number. Every kind when unset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "LoadRepr", into = "LoadRepr")]
pub struct LoadFlags(pub u32);

impl LoadFlags {
    /// Every kind, as SoundMaker writes it.
    pub const ALL: LoadFlags = LoadFlags(u32::MAX);
    /// Sequence files.
    pub const SEQUENCE: u32 = 1;
    /// Wave sound set files.
    pub const WAVE_SOUND_SET: u32 = 2;
    /// Bank files.
    pub const BANK: u32 = 4;
    /// Wave archive files.
    pub const WAVE_ARCHIVE: u32 = 8;
    const NAMES: [(&'static str, u32); 4] = [
        ("sequence", Self::SEQUENCE),
        ("wave_sound_set", Self::WAVE_SOUND_SET),
        ("bank", Self::BANK),
        ("wave_archive", Self::WAVE_ARCHIVE),
    ];

    fn is_all(&self) -> bool {
        *self == Self::ALL
    }

    /// True if the flags load files of kind `kind`, one of the constants.
    pub fn has(self, kind: u32) -> bool {
        self.0 & kind != 0
    }

    /// The names of the flags, or `None` if they are every kind or have bits with no name.
    pub fn names(self) -> Option<Vec<&'static str>> {
        let known = Self::NAMES.iter().fold(0, |a, (_, b)| a | b);
        if self.is_all() || self.0 & !known != 0 {
            return None;
        }
        Some(
            Self::NAMES
                .iter()
                .filter(|(_, b)| self.0 & b != 0)
                .map(|(n, _)| *n)
                .collect(),
        )
    }
}

impl Default for LoadFlags {
    fn default() -> Self {
        Self::ALL
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum LoadRepr {
    Bits(u32),
    Names(Vec<LoadKind>),
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LoadKind {
    Sequence,
    WaveSoundSet,
    Bank,
    WaveArchive,
}

impl From<LoadRepr> for LoadFlags {
    fn from(r: LoadRepr) -> Self {
        match r {
            LoadRepr::Bits(b) => LoadFlags(b),
            LoadRepr::Names(n) => LoadFlags(n.iter().fold(0, |a, k| {
                a | match k {
                    LoadKind::Sequence => LoadFlags::SEQUENCE,
                    LoadKind::WaveSoundSet => LoadFlags::WAVE_SOUND_SET,
                    LoadKind::Bank => LoadFlags::BANK,
                    LoadKind::WaveArchive => LoadFlags::WAVE_ARCHIVE,
                }
            })),
        }
    }
}

impl From<LoadFlags> for LoadRepr {
    fn from(f: LoadFlags) -> Self {
        let kinds = [
            (LoadFlags::SEQUENCE, LoadKind::Sequence),
            (LoadFlags::WAVE_SOUND_SET, LoadKind::WaveSoundSet),
            (LoadFlags::BANK, LoadKind::Bank),
            (LoadFlags::WAVE_ARCHIVE, LoadKind::WaveArchive),
        ];
        match f.names() {
            Some(_) => LoadRepr::Names(
                kinds
                    .iter()
                    .filter(|(b, _)| f.has(*b))
                    .map(|(_, k)| *k)
                    .collect(),
            ),
            None => LoadRepr::Bits(f.0),
        }
    }
}

/// Kind of a named item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum ItemKind {
    /// A stream, wave or sequence sound.
    Sound,
    /// A wave sound set or sequence set.
    SoundSet,
    /// A bank.
    Bank,
    /// A player.
    Player,
    /// A wave archive.
    WaveArchive,
    /// A group.
    Group,
}

impl ItemKind {
    fn label(self) -> &'static str {
        match self {
            ItemKind::Sound => "sound",
            ItemKind::SoundSet => "sound set",
            ItemKind::Bank => "bank",
            ItemKind::Player => "player",
            ItemKind::WaveArchive => "wave archive",
            ItemKind::Group => "group",
        }
    }
}

impl Project {
    /// Reads a manifest from text.
    pub fn from_toml(text: &str) -> Result<Self, ManifestError> {
        toml::from_str(text).map_err(|e| ManifestError::one(e.to_string()))
    }

    /// Writes the manifest as text.
    pub fn to_toml(&self) -> Result<String, ManifestError> {
        toml::to_string(self).map_err(|e| ManifestError::one(e.to_string()))
    }

    /// Reads a manifest file and checks it against the files next to it.
    pub fn load(path: &Path) -> Result<Self, ManifestError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| ManifestError::one(format!("{}: {e}", path.display())))?;
        let project = Self::from_toml(&text)
            .map_err(|e| ManifestError::one(format!("{}: {e}", path.display())))?;
        project.validate(path.parent().unwrap_or(Path::new(".")))?;
        Ok(project)
    }

    /// The archive version packed as the platform stores it, such as `0x0200_0000` for `"2.0.0"` on 3DS.
    pub fn version(&self) -> Option<u32> {
        let (a, b, c) = version_parts(&self.archive.version)?;
        Some(self.flavor().pack_version(a, b, c))
    }

    /// The version of encoded stream files, packed as the platform stores it.
    pub fn stream_version(&self) -> Option<u32> {
        let (a, b, c) = version_parts(self.stream_version_text())?;
        Some(self.flavor().pack_version(a, b, c))
    }

    /// The file family the project builds.
    pub fn flavor(&self) -> Flavor {
        self.archive.platform.flavor()
    }

    fn stream_version_text(&self) -> &str {
        self.archive
            .stream_version
            .as_deref()
            .unwrap_or(self.archive.platform.default_stream_version())
    }

    /// Every named item with its kind, in manifest order.
    pub fn names(&self) -> Vec<(&str, ItemKind)> {
        let mut out = Vec::new();
        let sounds = self
            .streams
            .iter()
            .map(|s| &s.name)
            .chain(self.wave_sounds.iter().map(|s| &s.name))
            .chain(self.sequences.iter().map(|s| &s.name));
        out.extend(sounds.map(|n| (n.as_str(), ItemKind::Sound)));
        let sets = self
            .wave_sound_sets
            .iter()
            .map(|s| &s.name)
            .chain(self.sequence_sets.iter().map(|s| &s.name));
        out.extend(sets.map(|n| (n.as_str(), ItemKind::SoundSet)));
        out.extend(self.banks.iter().map(|b| (b.name.as_str(), ItemKind::Bank)));
        out.extend(
            self.players
                .iter()
                .map(|p| (p.name.as_str(), ItemKind::Player)),
        );
        out.extend(
            self.wave_archives
                .iter()
                .filter(|w| !w.name.is_empty())
                .map(|w| (w.name.as_str(), ItemKind::WaveArchive)),
        );
        out.extend(
            self.groups
                .iter()
                .map(|g| (g.name.as_str(), ItemKind::Group)),
        );
        out
    }

    /// Checks names, links between items, fixed indices and that every source file exists under `base`.
    pub fn validate(&self, base: &Path) -> Result<(), ManifestError> {
        let mut problems = Vec::new();
        let mut kinds: BTreeMap<&str, ItemKind> = BTreeMap::new();
        for (name, kind) in self.names() {
            if name.is_empty() {
                problems.push(format!("a {} has an empty name", kind.label()));
            } else if let Some(old) = kinds.insert(name, kind) {
                problems.push(format!(
                    "the name `{name}` is used by a {} and a {}",
                    old.label(),
                    kind.label()
                ));
            }
        }
        if self.version().is_none() {
            problems.push(format!(
                "archive version `{}` is not like \"2.0.0\"",
                self.archive.version
            ));
        }
        let platform = self.archive.platform;
        let known = version_parts(self.stream_version_text())
            .is_some_and(|v| platform.encodes_stream_version(v));
        let list = match platform {
            Platform::Ctr => "\"2.0.0\", \"2.2.0\" or \"2.3.0\"",
            Platform::Cafe => "\"3.0.0\"",
            Platform::Nx => "\"4.0.0\", \"5.0.0\" or \"6.1.0\"",
        };
        if !known {
            problems.push(format!(
                "stream version `{}` is not {list}",
                self.stream_version_text()
            ));
        }
        self.check_links(&kinds, &mut problems);
        self.check_values(&mut problems);
        self.check_ids(&mut problems);
        self.check_files(base, &mut problems);
        match problems.is_empty() {
            true => Ok(()),
            false => Err(ManifestError { problems }),
        }
    }

    fn check_links(&self, kinds: &BTreeMap<&str, ItemKind>, problems: &mut Vec<String>) {
        let mut check =
            |name: &str, want: &[ItemKind], user: &str, what: &str| match kinds.get(name) {
                Some(k) if want.contains(k) => {}
                Some(k) => problems.push(format!(
                    "{user} names `{name}` as its {what}, but `{name}` is a {}",
                    k.label()
                )),
                None => problems.push(format!(
                    "{user} names `{name}` as its {what}, but there is no such item"
                )),
            };
        let one_player = self.players.len() <= 1;
        let sounds = self
            .streams
            .iter()
            .map(|s| (&s.name, &s.player))
            .chain(self.wave_sounds.iter().map(|s| (&s.name, &s.player)))
            .chain(self.sequences.iter().map(|s| (&s.name, &s.player)));
        let mut lone = Vec::new();
        for (name, player) in sounds {
            match player {
                Some(p) => check(p, &[ItemKind::Player], &format!("sound `{name}`"), "player"),
                None if !one_player => lone.push(format!(
                    "sound `{name}` has no `player`, which is needed when the project has more than one player"
                )),
                None => {}
            }
        }
        for s in &self.wave_sounds {
            match self.wave_sound_sets.iter().find(|w| w.name == s.set) {
                Some(set) if set.file.is_none() && s.source.is_none() => lone.push(format!(
                    "wave sound `{}` has no `source`, and its set has no ready-made file",
                    s.name
                )),
                Some(_) => {}
                None => check(
                    &s.set,
                    &[],
                    &format!("wave sound `{}`", s.name),
                    "wave sound set",
                ),
            }
        }
        for s in &self.sequences {
            let user = format!("sequence `{}`", s.name);
            for b in &s.banks {
                check(b, &[ItemKind::Bank], &user, "bank");
            }
            if let Some(set) = &s.set {
                if !self.sequence_sets.iter().any(|q| &q.name == set) {
                    check(set, &[], &user, "sequence set");
                }
            }
        }
        for b in &self.banks {
            for w in &b.wave_archives {
                check(
                    w,
                    &[ItemKind::WaveArchive],
                    &format!("bank `{}`", b.name),
                    "wave archive",
                );
            }
        }
        for s in &self.wave_sound_sets {
            if let Some(w) = &s.wave_archive {
                check(
                    w,
                    &[ItemKind::WaveArchive],
                    &format!("wave sound set `{}`", s.name),
                    "wave archive",
                );
            }
        }
        let loadable = [
            ItemKind::Sound,
            ItemKind::SoundSet,
            ItemKind::Bank,
            ItemKind::WaveArchive,
        ];
        for g in &self.groups {
            for item in &g.items {
                check(
                    &item.name,
                    &loadable,
                    &format!("group `{}`", g.name),
                    "item",
                );
            }
            for name in &g.without {
                check(
                    name,
                    &loadable,
                    &format!("group `{}`", g.name),
                    "left-out item",
                );
            }
        }
        problems.extend(lone);
    }

    fn check_values(&self, problems: &mut Vec<String>) {
        let common = self
            .streams
            .iter()
            .map(|s| (&s.name, s.player_priority, s.actor_player))
            .chain(
                self.wave_sounds
                    .iter()
                    .map(|s| (&s.name, s.player_priority, s.actor_player)),
            )
            .chain(
                self.sequences
                    .iter()
                    .map(|s| (&s.name, s.player_priority, s.actor_player)),
            );
        for (name, priority, actor) in common {
            in_range(
                problems,
                format!("`player_priority` of `{name}`"),
                priority,
                127,
            );
            in_range(problems, format!("`actor_player` of `{name}`"), actor, 3);
        }
        for s in &self.sequences {
            if s.banks.len() > MAX_BANKS {
                problems.push(format!(
                    "sequence `{}` has {} banks, but the most is {MAX_BANKS}",
                    s.name,
                    s.banks.len()
                ));
            }
            if s.label.is_some() && s.start_offset.is_some() {
                problems.push(format!(
                    "sequence `{}` has both `label` and `start_offset`; give only one",
                    s.name
                ));
            }
            for &t in s.tracks.iter().flatten() {
                in_range(problems, format!("a track of `{}`", s.name), t, 15);
            }
            in_range(
                problems,
                format!("`channel_priority` of `{}`", s.name),
                s.channel_priority,
                127,
            );
        }
        for s in &self.wave_sounds {
            in_range(
                problems,
                format!("`channel_priority` of `{}`", s.name),
                s.channel_priority,
                127,
            );
            check_loop(problems, &s.name, s.looping);
            check_effects(problems, &s.name, &s.filters, &s.sends);
        }
        for s in &self.streams {
            if s.tracks.is_empty() && s.file.is_none() && s.path.is_none() {
                problems.push(format!(
                    "stream `{}` has no tracks, no ready-made file and no `path`",
                    s.name
                ));
            }
            for t in &s.tracks {
                let what = format!("a track of `{}`", s.name);
                in_range(problems, format!("the pan of {what}"), t.pan, 127);
                check_effects(problems, &s.name, &t.filters, &t.sends);
            }
            check_effects(problems, &s.name, &Filters::default(), &s.sends);
            check_loop(problems, &s.name, s.looping);
            if let Some(p) = &s.prefetch {
                if self.archive.platform == Platform::Ctr {
                    problems.push(format!(
                        "stream `{}` has `prefetch`, which 3DS archives don't have",
                        s.name
                    ));
                }
                if version_parts(&p.version).is_none() {
                    problems.push(format!(
                        "the prefetch version of `{}` is `{}`, not a version like `5.1.0`",
                        s.name, p.version
                    ));
                }
                if p.blocks == 0 {
                    problems.push(format!("the prefetch data of `{}` has no blocks", s.name));
                }
            }
        }
        for g in &self.groups {
            let mut seen = BTreeSet::new();
            for item in &g.items {
                if !seen.insert(&item.name) {
                    problems.push(format!("group `{}` lists `{item}` twice", g.name));
                }
            }
        }
    }

    fn check_ids(&self, problems: &mut Vec<String>) {
        let sounds: Vec<_> = self
            .streams
            .iter()
            .map(|s| (&s.name, s.id))
            .chain(self.wave_sounds.iter().map(|s| (&s.name, s.id)))
            .chain(self.sequences.iter().map(|s| (&s.name, s.id)))
            .collect();
        let sets: Vec<_> = self
            .wave_sound_sets
            .iter()
            .map(|s| (&s.name, s.id))
            .chain(self.sequence_sets.iter().map(|s| (&s.name, s.id)))
            .collect();
        let tables = [
            ("sound", sounds),
            ("sound set", sets),
            ("bank", self.banks.iter().map(|b| (&b.name, b.id)).collect()),
            (
                "player",
                self.players.iter().map(|p| (&p.name, p.id)).collect(),
            ),
            (
                "wave archive",
                self.wave_archives.iter().map(|w| (&w.name, w.id)).collect(),
            ),
            (
                "group",
                self.groups.iter().map(|g| (&g.name, g.id)).collect(),
            ),
        ];
        for (what, items) in tables {
            if let Err(e) = assign_ids(&items) {
                problems.push(format!("{what} ids: {e}"));
            }
        }
    }

    fn check_files(&self, base: &Path, problems: &mut Vec<String>) {
        let mut files: Vec<(String, &Path)> = Vec::new();
        for s in &self.streams {
            for t in &s.tracks {
                files.push((format!("stream `{}`", s.name), &t.source));
            }
            if let Some(f) = &s.file {
                files.push((format!("stream `{}`", s.name), f));
            }
        }
        for s in &self.wave_sound_sets {
            if let Some(f) = &s.file {
                files.push((format!("wave sound set `{}`", s.name), f));
            }
        }
        for s in &self.wave_sounds {
            if let Some(f) = &s.source {
                files.push((format!("wave sound `{}`", s.name), f));
            }
        }
        for s in &self.sequences {
            files.push((format!("sequence `{}`", s.name), &s.source));
        }
        for b in &self.banks {
            files.push((format!("bank `{}`", b.name), &b.source));
        }
        for w in &self.wave_archives {
            if let Some(f) = &w.file {
                files.push((format!("wave archive `{}`", w.name), f));
            }
            for f in &w.waves {
                files.push((format!("wave archive `{}`", w.name), f));
            }
        }
        if let Some(f) = &self.archive.layout {
            files.push(("the archive layout".into(), f));
        }
        let mut missing = BTreeSet::new();
        for (user, path) in files {
            let full = base.join(path);
            if !full.is_file() && missing.insert(full.clone()) {
                problems.push(format!("{user}: file `{}` not found", full.display()));
            }
        }
    }
}

fn in_range(problems: &mut Vec<String>, what: String, v: u8, max: u8) {
    if v > max {
        problems.push(format!("{what} is {v}, but the most is {max}"));
    }
}

fn check_effects(problems: &mut Vec<String>, name: &str, filters: &Filters, sends: &Sends) {
    in_range(problems, format!("`lpf` of `{name}`"), filters.lpf, 64);
    in_range(
        problems,
        format!("`biquad` of `{name}`"),
        filters.biquad,
        127,
    );
    for (key, v) in [
        ("main", sends.main),
        ("aux_a", sends.aux_a),
        ("aux_b", sends.aux_b),
    ] {
        in_range(problems, format!("the `{key}` send of `{name}`"), v, 127);
    }
}

fn check_loop(problems: &mut Vec<String>, name: &str, looping: Loop) {
    if let Loop::Points([a, b]) = looping {
        if a >= b {
            problems.push(format!(
                "the loop of `{name}` starts at {a}, which is not before its end {b}"
            ));
        }
    }
}

/// Gives each item its table index: fixed indices first, then the free indices in order.
///
/// Fixed indices must be unique and must leave no gap in the table.
pub fn assign_ids<S: AsRef<str>>(items: &[(S, Option<u32>)]) -> Result<Vec<u32>, BuildError> {
    let n = items.len() as u32;
    let mut used = BTreeSet::new();
    for (name, id) in items {
        let name = name.as_ref();
        if let Some(id) = *id {
            if id >= n {
                return Err(err(format!(
                    "`{name}` asks for index {id}, but there are only {n} items"
                )));
            }
            if !used.insert(id) {
                return Err(err(format!(
                    "index {id} is asked for twice, by `{name}` and another item"
                )));
            }
        }
    }
    let mut free = (0..n).filter(|i| !used.contains(i));
    Ok(items
        .iter()
        .map(|(_, id)| id.unwrap_or_else(|| free.next().unwrap_or(0)))
        .collect())
}
