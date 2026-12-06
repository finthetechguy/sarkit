//! The `render` and `testnote` commands.

use std::path::{Path, PathBuf};

use sarkit_convert::wav::{self, WavFormat};
use sarkit_engine::bank::BankSelection;
use sarkit_engine::render::{self, RenderOptions};
use sarkit_engine::seq::note_mask_from_track_mask;
use sarkit_engine::{Allocation, Interpolation, MasterMode, PlatformProfile, Quality};
use sarkit_format::SoundArchive;

/// Engine settings shared by `render`, `testnote` and `play`.
#[derive(Debug, clap::Args)]
pub(crate) struct Engine {
    /// Preset of interpolation, limiter and voice count, which `--interp`, `--limiter` and `--voices` override.
    #[arg(long, value_enum, default_value_t = QualityArg::High)]
    quality: QualityArg,
    /// Gain applied to the mix before the master stage.
    #[arg(long, default_value_t = 1.1)]
    gain: f32,
    /// How waves are read between samples [default: from `--quality`].
    #[arg(long, value_enum)]
    interp: Option<Interp>,
    /// Size of the voice pool [default: from `--quality`].
    #[arg(long)]
    voices: Option<usize>,
    /// Load every bank the sequence lists. By default they are all loaded only for a sequence that has a
    /// `bank_select` command, and otherwise only the first.
    #[arg(long)]
    all_banks: bool,
    /// Stop a looping stream after it plays to the loop end this many times.
    #[arg(long)]
    loops: Option<u32>,
    /// Which voice gives way when every voice is in use.
    #[arg(long, value_enum, default_value_t = Steal::Priority)]
    steal: Steal,
    /// Console whose timing, filters and voice count to follow.
    #[arg(long, value_enum, default_value_t = Platform::Auto)]
    platform: Platform,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub(crate) enum Platform {
    /// From the archive: Wii U for big-endian `.bfsar`, Switch for little-endian `.bfsar`, 3DS otherwise.
    Auto,
    /// 3DS.
    Ctr,
    /// Wii U.
    Cafe,
    /// Switch.
    Nx,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub(crate) enum Steal {
    /// The console's rule: the lowest priority, oldest first, and a note that outranks none doesn't play.
    Priority,
    /// sarkit's earlier rule: the voice nearest silence, and every note plays.
    Legacy,
}

/// Output settings shared by `render` and `testnote`.
#[derive(Debug, clap::Args)]
pub(crate) struct Output {
    /// WAV file to write.
    #[arg(short, long)]
    out: PathBuf,
    /// Seconds to render at most.
    #[arg(long, default_value_t = 30.0)]
    secs: f64,
    #[command(flatten)]
    engine: Engine,
    /// How peaks are kept within full scale [default: from `--quality`].
    #[arg(long, value_enum)]
    limiter: Option<Limiter>,
    /// Add triangular dither before rounding to 16 bits.
    #[arg(long, conflicts_with = "float")]
    dither: bool,
    /// Write 32-bit float samples instead of 16-bit.
    #[arg(long)]
    float: bool,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub(crate) enum QualityArg {
    /// Windowed sinc, look-ahead limiter and 64 voices.
    High,
    /// The console's interpolation, hard clamp and voice count (24 on 3DS, 96 on Wii U), like the hardware.
    Hardware,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub(crate) enum Interp {
    /// Windowed sinc.
    Sinc,
    /// Two-point linear.
    Linear,
    /// The console DSP's 4-tap filter, or linear where a bank region asks for it.
    Hardware,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub(crate) enum Limiter {
    /// Look-ahead brickwall limiter.
    Limit,
    /// Clamp to full scale.
    Hard,
    /// Soft clip with `tanh`.
    Tanh,
}

/// Track selection for `render`.
#[derive(Debug, clap::Args)]
pub(crate) struct Tracks {
    /// Play only this track.
    #[arg(long, conflicts_with_all = ["tracks", "user_param_tracks"])]
    solo: Option<u8>,
    /// Play only these tracks, such as `0,1,2`.
    #[arg(long, value_delimiter = ',', conflicts_with = "user_param_tracks")]
    tracks: Option<Vec<u8>>,
    /// Play only the tracks set in the top 16 bits of the sound's user parameter, bit `15 - n` for track `n`.
    ///
    /// The runtime never does this, but some games mask tracks with the value themselves, such as 3DS System
    /// Settings with `BGM_CTR_MSET` and `BGM_CTR_MSET_NET`. A value of 0 there plays every track.
    #[arg(long)]
    user_param_tracks: bool,
    /// Mute these tracks, such as `3,4`.
    #[arg(long, value_delimiter = ',')]
    mute: Vec<u8>,
}

impl Tracks {
    /// The note mask, or `None` for every track; `user_param` is the sound's user parameter if it is a sequence.
    pub(crate) fn mask(&self, user_param: Option<u32>) -> Result<Option<u32>, String> {
        let bit = |t: u8| {
            if t < 16 {
                Ok(1u32 << t)
            } else {
                Err(format!("track {t} is not between 0 and 15"))
            }
        };
        let mut mask = if let Some(t) = self.solo {
            Some(bit(t)?)
        } else if let Some(list) = &self.tracks {
            Some(
                list.iter()
                    .try_fold(0, |m, &t| Ok::<_, String>(m | bit(t)?))?,
            )
        } else if let Some(p) = user_param.filter(|p| self.user_param_tracks && p >> 16 != 0) {
            Some(note_mask_from_track_mask((p >> 16) as u16))
        } else if !self.mute.is_empty() {
            Some(u32::MAX)
        } else {
            None
        };
        if let Some(m) = &mut mask {
            for &t in &self.mute {
                *m &= !bit(t)?;
            }
        }
        Ok(mask)
    }
}

/// The user parameter of sound `index`, if it is a sequence sound.
pub(crate) fn sequence_user_param(archive: &SoundArchive, index: u32) -> Option<u32> {
    archive
        .sound(index)
        .filter(|s| s.sequence().is_some())
        .map(|s| s.user_param())
}

fn parse_seed(s: &str) -> Result<u32, String> {
    if s == "time" {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?;
        return Ok(now.as_nanos() as u32);
    }
    let r = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => s.parse(),
    };
    r.map_err(|e| format!("`{s}` is not a seed: {e}"))
}

/// Seed of random arguments: a number such as `42` or `0x1234`, or `time`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Seed(pub(crate) u32);

impl std::str::FromStr for Seed {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        parse_seed(s).map(Seed)
    }
}

impl Engine {
    pub(crate) fn options(&self, archive: &SoundArchive) -> RenderOptions {
        let quality = match self.quality {
            QualityArg::High => Quality::High,
            QualityArg::Hardware => Quality::Hardware,
        };
        let mut options = RenderOptions::with_quality(quality);
        let platform = match self.platform {
            Platform::Auto => PlatformProfile::of(archive),
            Platform::Ctr => PlatformProfile::Ctr,
            Platform::Cafe => PlatformProfile::Cafe,
            Platform::Nx => PlatformProfile::Nx,
        };
        options.platform = Some(platform);
        options.master_gain = self.gain;
        options.voices = self.voices.unwrap_or(quality.voices_on(platform));
        options.interpolation = match self.interp {
            Some(Interp::Sinc) => Interpolation::Sinc,
            Some(Interp::Linear) => Interpolation::Linear,
            Some(Interp::Hardware) => Interpolation::Hardware,
            None => options.interpolation,
        };
        options.banks = if self.all_banks {
            BankSelection::All
        } else {
            BankSelection::Used
        };
        options.loops = self.loops;
        options.allocation = match self.steal {
            Steal::Priority => Allocation::Priority,
            Steal::Legacy => Allocation::Legacy,
        };
        options
    }
}

impl Output {
    fn options(&self, archive: &SoundArchive) -> RenderOptions {
        let mut options = self.engine.options(archive);
        options.seconds = self.secs;
        options.master = match self.limiter {
            Some(Limiter::Limit) => MasterMode::Limit,
            Some(Limiter::Hard) => MasterMode::Hard,
            Some(Limiter::Tanh) => MasterMode::Tanh,
            None => options.master,
        };
        options
    }

    fn write(&self, samples: &[f32], rate: u32) -> Result<(), String> {
        let format = if self.float {
            WavFormat::Float32
        } else if self.dither {
            WavFormat::Pcm16Dither
        } else {
            WavFormat::Pcm16
        };
        let bytes = wav::to_bytes(samples, rate, 2, format);
        std::fs::write(&self.out, bytes).map_err(|e| format!("{}: {e}", self.out.display()))
    }
}

/// Index of the sound named `sound`, of any kind.
pub(crate) fn sound_index(archive: &SoundArchive, sound: &str) -> Result<u32, String> {
    archive
        .sound_by_name(sound)
        .map(|(index, _)| index)
        .ok_or_else(|| format!("no sound named `{sound}`"))
}

pub(crate) fn sequence_index(archive: &SoundArchive, sound: &str) -> Result<u32, String> {
    let (index, _) = archive
        .sound_by_name(sound)
        .ok_or_else(|| format!("no sound named `{sound}`"))?;
    archive
        .sequence(index)
        .map(|_| index)
        .ok_or_else(|| format!("`{sound}` is not a sequence sound"))
}

fn peak_and_rms(samples: &[f32]) -> (f64, f64) {
    let peak = samples
        .iter()
        .fold(0.0f64, |m, &s| m.max(f64::from(s.abs())));
    let sum: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    let rms = if samples.is_empty() {
        0.0
    } else {
        (sum / samples.len() as f64).sqrt()
    };
    (peak, rms)
}

/// Renders `sound`, of any kind, to a WAV file.
pub(crate) fn run(
    archive: &SoundArchive,
    path: &Path,
    sound: &str,
    output: &Output,
    tracks: &Tracks,
    seed: Option<Seed>,
) -> Result<String, String> {
    let index = sound_index(archive, sound)?;
    let mut options = output.options(archive);
    options.note_mask = tracks.mask(sequence_user_param(archive, index))?;
    if let Some(Seed(s)) = seed {
        options.seed = s;
    }
    let files = Box::new(sarkit_output::DirSource::beside(path));
    let r = render::render_sound_with(archive, index, &options, Some(files))
        .map_err(|e| e.to_string())?;
    output.write(&r.samples, options.sample_rate)?;
    let (peak, rms) = peak_and_rms(&r.samples);
    let s = &r.stats;
    let per_track: Vec<String> = (0..16)
        .filter(|&t| s.track_notes[t] > 0)
        .map(|t| format!("t{t}={}", s.track_notes[t]))
        .collect();
    if archive.sequence(index).is_none() {
        return Ok(format!(
            "{}: {} frames ({:.1} s), peak {peak:.3}, rms {rms:.3}\n",
            output.out.display(),
            r.frames(),
            r.frames() as f64 / f64::from(options.sample_rate),
        ));
    }
    let mut text = format!(
        "{}: {} frames ({:.1} s), tempo {}, peak {peak:.3}, rms {rms:.3}, peak voices {}\n",
        output.out.display(),
        r.frames(),
        r.frames() as f64 / f64::from(options.sample_rate),
        r.tempo,
        r.peak_voices,
    );
    text += &format!("notes per track: {}\n", per_track.join(" "));
    text += &format!("notes: {} played, {} with no region", s.attempts, s.misses);
    if s.missing_programs != 0 {
        let missing: Vec<String> = (0..32)
            .filter(|p| s.missing_programs & (1 << p) != 0)
            .map(|p| p.to_string())
            .collect();
        text += &format!(" (programs {})", missing.join(" "));
    }
    text.push('\n');
    Ok(text)
}

/// Renders one held note of `program` at `key`, using the banks of sequence `sound`.
pub(crate) fn test_note(
    archive: &SoundArchive,
    sound: &str,
    program: usize,
    key: u8,
    output: &Output,
) -> Result<String, String> {
    let index = sequence_index(archive, sound)?;
    let options = output.options(archive);
    let bank = render::sound_bank(archive, index, options.banks).map_err(|e| e.to_string())?;
    let samples = render::render_test_note(&bank, program, key, &options)
        .ok_or_else(|| format!("program {program} has no region for key {key}"))?;
    output.write(&samples, options.sample_rate)?;
    Ok(format!("{}: one note\n", Path::new(&output.out).display()))
}
