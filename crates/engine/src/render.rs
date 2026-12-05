//! Offline rendering of a whole sequence, or of one test note, to an interleaved stereo buffer.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use sarkit_format::SoundArchive;
use sarkit_format::seq::Sequence;

use crate::bank::{BankError, BankSelection, ResolvedBank, sequence_banks};
use crate::engine::{Engine, EngineConfig, Handle, PlayOptions};
use crate::master::{self, MasterMode};
use crate::mixer::{Allocation, DEFAULT_MASTER_GAIN, Mixer};
use crate::platform::PlatformProfile;
use crate::quality::Quality;
use crate::resample::Interpolation;
use crate::seq::{DEFAULT_SEED, Stats};
use crate::source::{FileSource, LoadError};
use crate::stream::StreamError;
use crate::voice::Note;
use crate::wave::WaveSoundError;

/// Settings of an offline render.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct RenderOptions {
    /// Longest output in seconds; a sequence that ends earlier stops sooner.
    pub seconds: f64,
    /// Output sample rate in Hz.
    pub sample_rate: u32,
    /// Size of the voice pool.
    pub voices: usize,
    /// Gain applied to the mix before the master stage.
    pub master_gain: f32,
    /// How waves are read between samples.
    pub interpolation: Interpolation,
    /// How peaks are kept within full scale.
    pub master: MasterMode,
    /// Seed of random arguments.
    pub seed: u32,
    /// Tracks allowed to play notes, or `None` for the sound's own track mask.
    pub note_mask: Option<u32>,
    /// Which of the sequence's banks to load.
    pub banks: BankSelection,
    /// For a looping stream, how many times it plays to the loop end; `None` loops until `seconds`.
    pub loops: Option<u32>,
    /// How notes take voices when every voice is in use.
    pub allocation: Allocation,
    /// The console to follow, or `None` to pick it from the archive's file family.
    pub platform: Option<PlatformProfile>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self::with_quality(Quality::High)
    }
}

impl RenderOptions {
    /// Default options with the interpolation, master stage and voices of `quality`.
    pub fn with_quality(quality: Quality) -> Self {
        Self {
            seconds: 30.0,
            sample_rate: 48000,
            voices: quality.voices(),
            master_gain: DEFAULT_MASTER_GAIN,
            interpolation: quality.interpolation(),
            master: quality.master(),
            seed: DEFAULT_SEED,
            note_mask: None,
            banks: BankSelection::Used,
            loops: None,
            allocation: Allocation::default(),
            platform: None,
        }
    }

    /// Engine settings with the same voices, gain, interpolation, seed and banks.
    pub fn config(&self, master: Option<MasterMode>) -> EngineConfig {
        EngineConfig {
            sample_rate: self.sample_rate,
            voices: self.voices,
            master_gain: self.master_gain,
            interpolation: self.interpolation,
            master,
            seed: self.seed,
            banks: self.banks,
            allocation: self.allocation,
            platform: self.platform,
            ..EngineConfig::default()
        }
    }

    fn play(&self) -> PlayOptions {
        PlayOptions {
            note_mask: self.note_mask,
            loops: self.loops,
            ..PlayOptions::default()
        }
    }

    fn mixer(&self) -> Mixer {
        let mut mixer = Mixer::new(self.sample_rate, self.voices);
        mixer.set_master_gain(self.master_gain);
        mixer.set_interpolation(self.interpolation);
        mixer.set_allocation(self.allocation);
        mixer.set_platform(self.platform.unwrap_or_default());
        mixer
    }
}

/// A finished render.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Rendered {
    /// Interleaved stereo samples after the master stage.
    pub samples: Vec<f32>,
    /// Tempo when the render stopped.
    pub tempo: i32,
    /// Most voices sounding at once.
    pub peak_voices: usize,
    /// Note statistics.
    pub stats: Stats,
}

impl Rendered {
    /// Number of stereo frames.
    pub fn frames(&self) -> usize {
        self.samples.len() / 2
    }
}

/// Why a sound could not be rendered.
#[derive(Debug)]
#[non_exhaustive]
pub enum RenderError {
    /// No sound has that index.
    NoSuchSound(u32),
    /// The sound is not a sequence.
    NotSequence(u32),
    /// The sequence lists no bank.
    NoBank(u32),
    /// A bank could not be loaded.
    Bank(BankError),
    /// The sequence file could not be read.
    Sequence(sarkit_format::Error),
    /// Every sound slot is in use.
    NoFreeSound,
    /// The sound's player, or the sounds of its kind, are taken by sounds of higher priority, or its player plays none.
    Refused,
    /// A file stored outside the archive could not be read.
    External(LoadError),
    /// The stream file could not be read.
    StreamFile(sarkit_format::Error),
    /// The stream cannot be played.
    Stream(StreamError),
    /// The wave sound cannot be played.
    WaveSound(WaveSoundError),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::NoSuchSound(i) => write!(f, "no sound with index {i}"),
            RenderError::NotSequence(i) => write!(f, "sound {i} is not a sequence"),
            RenderError::NoBank(i) => write!(f, "sequence {i} references no bank"),
            RenderError::Bank(e) => write!(f, "{e}"),
            RenderError::Sequence(e) => write!(f, "sequence file: {e}"),
            RenderError::NoFreeSound => write!(f, "too many sounds playing"),
            RenderError::Refused => write!(f, "sounds of higher priority are playing"),
            RenderError::External(e) => write!(f, "{e}"),
            RenderError::StreamFile(e) => write!(f, "stream file: {e}"),
            RenderError::Stream(e) => write!(f, "{e}"),
            RenderError::WaveSound(e) => write!(f, "{e}"),
        }
    }
}

impl core::error::Error for RenderError {}

/// A sequence played block by block, for output that asks for audio as it goes.
#[derive(Debug)]
pub struct Live {
    engine: Engine,
    handle: Handle,
}

impl Live {
    /// True once the sequence has ended and every voice has faded out.
    pub fn ended(&self) -> bool {
        !self.engine.is_active(self.handle)
    }

    /// Tempo in beats per minute.
    pub fn tempo(&self) -> i32 {
        self.engine.tempo(self.handle).unwrap_or(0)
    }

    /// The engine that plays the sequence.
    pub fn engine(&mut self) -> &mut Engine {
        &mut self.engine
    }

    /// Fills interleaved stereo `out` and returns the samples written, which fall short only once the sequence has ended.
    pub fn fill(&mut self, out: &mut [f32]) -> usize {
        out.fill(0.0);
        let frames = out.len() / 2;
        let mut pos = 0;
        while pos < frames {
            let n = self.engine.advance();
            if !self.engine.is_active(self.handle) {
                break;
            }
            let n = n.min(frames - pos);
            self.engine.mix(&mut out[pos * 2..(pos + n) * 2]);
            pos += n;
        }
        let rate = self.engine.config().sample_rate;
        master::apply(&mut out[..pos * 2], MasterMode::Hard, rate);
        pos * 2
    }
}

/// Plays one held note at velocity 110 for `options.seconds`, or returns `None` if no region covers the key.
pub fn render_test_note(
    bank: &ResolvedBank,
    program: usize,
    key: u8,
    options: &RenderOptions,
) -> Option<Vec<f32>> {
    let (region, _) = bank.find(program, key)?;
    let mut mixer = options.mixer();
    let note = Note {
        key: i32::from(key),
        velocity: 110,
        ..Note::default()
    };
    mixer.note_on(bank, region, &note);
    let frames = (options.seconds * f64::from(options.sample_rate)) as usize;
    let mut out = vec![0.0; frames * 2];
    for block in out.chunks_mut(256 * 2) {
        mixer.render(bank, block);
    }
    master::apply(&mut out, options.master, options.sample_rate);
    Some(out)
}

/// The banks of sequence sound `index`, resolved for playback.
pub fn sound_bank(
    archive: &SoundArchive,
    index: u32,
    selection: BankSelection,
) -> Result<ResolvedBank, RenderError> {
    let seq = archive
        .sequence(index)
        .ok_or(RenderError::NotSequence(index))?;
    let code = archive
        .sound(index)
        .and_then(|s| archive.stored_file(s.file_id).ok())
        .and_then(|b| Sequence::from_bytes(b).ok());
    let selection = match &code {
        Some(file) => {
            selection.for_sequence(file.data(), seq.start_offset() as usize, file.data_endian())
        }
        None => selection,
    };
    let banks = sequence_banks(seq, selection);
    if banks.is_empty() {
        return Err(RenderError::NoBank(index));
    }
    ResolvedBank::resolve(archive, &banks).map_err(RenderError::Bank)
}

/// Renders sound `index` of `archive`: a sequence, stream or wave sound.
pub fn render_sound(
    archive: &SoundArchive,
    index: u32,
    options: &RenderOptions,
) -> Result<Rendered, RenderError> {
    render_sound_with(archive, index, options, None)
}

/// Like [`render_sound`], reading files stored outside the archive from `files`.
pub fn render_sound_with(
    archive: &SoundArchive,
    index: u32,
    options: &RenderOptions,
    files: Option<Box<dyn FileSource>>,
) -> Result<Rendered, RenderError> {
    let mut engine = Engine::new(archive, options.config(None));
    if let Some(files) = files {
        engine.set_file_source(files);
    }
    let handle = engine.play_with(index, options.play())?;
    let max = (options.seconds * f64::from(options.sample_rate)) as usize;
    let mut out = Vec::new();
    let mut total = 0;
    while total < max {
        let n = engine.advance().min(max - total);
        if !engine.is_active(handle) {
            break;
        }
        let base = out.len();
        out.resize(base + n * 2, 0.0);
        engine.mix(&mut out[base..]);
        total += n;
    }
    master::apply(&mut out, options.master, options.sample_rate);
    Ok(Rendered {
        samples: out,
        tempo: engine.tempo(handle).unwrap_or(0),
        peak_voices: engine.peak_voices(),
        stats: engine.stats(handle).unwrap_or_default(),
    })
}

/// Starts live playback of sequence sound `index` of `archive`, owning a copy of the archive.
pub fn live_sound(
    archive: &SoundArchive,
    index: u32,
    options: &RenderOptions,
) -> Result<Live, RenderError> {
    live_sound_with(archive, index, options, None)
}

/// Like [`live_sound`], reading files stored outside the archive from `files`.
pub fn live_sound_with(
    archive: &SoundArchive,
    index: u32,
    options: &RenderOptions,
    files: Option<Box<dyn FileSource>>,
) -> Result<Live, RenderError> {
    let mut engine = Engine::new(archive.clone(), options.config(Some(MasterMode::Hard)));
    if let Some(files) = files {
        engine.set_file_source(files);
    }
    let handle = engine.play_with(index, options.play())?;
    Ok(Live { engine, handle })
}
