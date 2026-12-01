//! Quality profiles, each a preset of interpolation, master stage and voice count.

use crate::master::MasterMode;
use crate::mixer::DEFAULT_VOICES;
use crate::platform::PlatformProfile;
use crate::resample::Interpolation;

/// Voices the 3DS DSP mixes at once.
pub const HARDWARE_VOICES: usize = 24;

/// A preset of the settings that trade sound quality for speed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Quality {
    /// Windowed sinc, the look-ahead limiter and 64 voices.
    #[default]
    High,
    /// The console DSP's interpolation, a hard clamp and the hardware voice count, cheap enough for console CPUs.
    Hardware,
}

impl Quality {
    /// How waves are read between samples.
    pub fn interpolation(self) -> Interpolation {
        match self {
            Self::High => Interpolation::Sinc,
            Self::Hardware => Interpolation::Hardware,
        }
    }

    /// How peaks of an offline render are kept within full scale.
    pub fn master(self) -> MasterMode {
        match self {
            Self::High => MasterMode::Limit,
            Self::Hardware => MasterMode::Hard,
        }
    }

    /// Size of the voice pool, with the 3DS voice count for [`Quality::Hardware`].
    pub fn voices(self) -> usize {
        self.voices_on(PlatformProfile::Ctr)
    }

    /// Size of the voice pool, with the voice count of `platform` for [`Quality::Hardware`].
    pub fn voices_on(self, platform: PlatformProfile) -> usize {
        match self {
            Self::High => DEFAULT_VOICES,
            Self::Hardware => platform.hardware_voices(),
        }
    }
}
