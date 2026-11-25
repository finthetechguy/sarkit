//! Offline rendering of a whole sequence, or of one test note, to an interleaved stereo buffer.

use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use sarkit_format::seq::Sequence;
use sarkit_format::{SoundArchive, SoundKind};

use crate::bank::{BankError, BankSelection, ResolvedBank, sequence_banks};
use crate::master::{self, MasterMode};
use crate::mixer::{DEFAULT_MASTER_GAIN, DEFAULT_VOICES, Mixer};
use crate::resample::Interpolation;
use crate::seq::{DEFAULT_SEED, Sequencer, Stats, note_mask_from_track_mask};
use crate::voice::Note;

/// Settings of an offline render.
#[derive(Debug, Clone, Copy, PartialEq)]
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
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            seconds: 30.0,
            sample_rate: 48000,
            voices: DEFAULT_VOICES,
            master_gain: DEFAULT_MASTER_GAIN,
            interpolation: Interpolation::Sinc,
            master: MasterMode::Limit,
            seed: DEFAULT_SEED,
            note_mask: None,
            banks: BankSelection::Primary,
        }
    }
}

impl RenderOptions {
    fn mixer(&self) -> Mixer {
        let mut mixer = Mixer::new(self.sample_rate, self.voices);
        mixer.set_master_gain(self.master_gain);
        mixer.set_interpolation(self.interpolation);
        mixer
    }
}

/// A finished render.
#[derive(Debug, Clone, PartialEq)]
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
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::NoSuchSound(i) => write!(f, "no sound with index {i}"),
            RenderError::NotSequence(i) => write!(f, "sound {i} is not a sequence"),
            RenderError::NoBank(i) => write!(f, "sequence {i} references no bank"),
            RenderError::Bank(e) => write!(f, "{e}"),
            RenderError::Sequence(e) => write!(f, "sequence file: {e}"),
        }
    }
}

impl core::error::Error for RenderError {}

/// Plays sequence `data` from `start` until it ends or `options.seconds` pass, then applies the master stage.
pub fn render_sequence(
    data: &[u8],
    endian: sarkit_format::Endian,
    bank: &ResolvedBank,
    start: u32,
    note_mask: u32,
    options: &RenderOptions,
) -> Rendered {
    let rate = options.sample_rate;
    let mut mixer = options.mixer();
    let mut player = Sequencer::new(data, endian, bank);
    player.set_note_mask(note_mask);
    player.set_seed(options.seed);
    player.start(start);
    let max = (options.seconds * f64::from(rate)) as i64;
    let mut out = Vec::new();
    let (mut total, mut accum, mut idle) = (0i64, 0.0f64, 0);
    let (mut tempo, mut peak_voices) = (0, 0);
    while total < max {
        let any = player.tick(&mut mixer);
        peak_voices = peak_voices.max(mixer.active_voices());
        tempo = player.tempo();
        // A tempo of 0 counts as 1 so a tick never lasts forever.
        let bpm = f64::from(player.tempo()).max(1.0);
        accum += f64::from(rate) * 60.0 / (bpm * f64::from(player.timebase()));
        let n = accum as usize;
        accum -= n as f64;
        if n > 0 {
            let base = out.len();
            out.resize(base + n * 2, 0.0);
            mixer.render(bank, &mut out[base..]);
            total += n as i64;
        }
        if !any && mixer.active_voices() == 0 {
            idle += 1;
            if idle > 4 {
                break;
            }
        } else {
            idle = 0;
        }
    }
    master::apply(&mut out, options.master, rate);
    Rendered {
        samples: out,
        tempo,
        peak_voices,
        stats: *player.stats(),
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
    let banks = sequence_banks(seq, selection);
    if banks.is_empty() {
        return Err(RenderError::NoBank(index));
    }
    ResolvedBank::resolve(archive, &banks).map_err(RenderError::Bank)
}

/// Renders sequence sound `index` of `archive`.
pub fn render_sound(
    archive: &SoundArchive,
    index: u32,
    options: &RenderOptions,
) -> Result<Rendered, RenderError> {
    let sound = archive
        .sound(index)
        .ok_or(RenderError::NoSuchSound(index))?;
    if sound.kind() != SoundKind::Sequence {
        return Err(RenderError::NotSequence(index));
    }
    let seq_info = archive
        .sequence(index)
        .ok_or(RenderError::NotSequence(index))?;
    let bank = sound_bank(archive, index, options.banks)?;
    let bytes = archive
        .file_data(sound.file_id)
        .map_err(RenderError::Sequence)?;
    let seq = Sequence::from_bytes(bytes).map_err(RenderError::Sequence)?;
    let mask = options
        .note_mask
        .unwrap_or_else(|| note_mask_from_track_mask(sound.track_mask()));
    Ok(render_sequence(
        seq.data(),
        seq.data_endian(),
        &bank,
        seq_info.start_offset(),
        mask,
        options,
    ))
}
