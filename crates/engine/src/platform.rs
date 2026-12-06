//! Platform profiles: the mixer rate, frame length and voice count of each console family.

use sarkit_format::{Flavor, SoundArchive};

/// The console whose sound runtime the engine follows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PlatformProfile {
    /// 3DS: 160-sample frames at 32728.5 Hz that count as 5 ms, and 24 voices.
    #[default]
    Ctr,
    /// Wii U: 96-sample frames at 32000 Hz, exactly 3 ms, and 96 voices.
    Cafe,
    /// Switch: 240-sample frames at 48000 Hz, exactly 5 ms, and 96 voices.
    Nx,
}

impl PlatformProfile {
    /// The profile for the archive's file family; an unknown family plays as 3DS.
    pub fn of(archive: &SoundArchive) -> Self {
        match archive.header().flavor() {
            Some(Flavor::Cafe) => Self::Cafe,
            Some(Flavor::Nx) => Self::Nx,
            _ => Self::Ctr,
        }
    }

    /// Voices the console's mixer plays at once.
    pub fn hardware_voices(self) -> usize {
        match self {
            Self::Ctr => 24,
            Self::Cafe | Self::Nx => 96,
        }
    }

    /// Rate the console's mixer runs at, in Hz.
    pub fn mixer_rate(self) -> f64 {
        match self {
            Self::Ctr => 32_728.5,
            Self::Cafe => 32_000.0,
            Self::Nx => 48_000.0,
        }
    }

    /// Milliseconds each sound frame counts as for envelopes, LFOs and glides.
    pub fn frame_ms(self) -> i64 {
        match self {
            Self::Ctr | Self::Nx => 5,
            Self::Cafe => 3,
        }
    }

    /// Real length of one sound frame in milliseconds.
    pub fn frame_ms_real(self) -> f64 {
        match self {
            Self::Ctr => 160_000.0 / 32_728.5,
            Self::Cafe => 3.0,
            Self::Nx => 5.0,
        }
    }

    /// The read speed that picks the 4-tap filter for a frame, from `step` input samples per output sample;
    /// `None` keeps the speed already picked, or `step` itself if none was.
    pub(crate) fn dsp_speed(self, picked: Option<f64>, step: f64, sample_rate: u32) -> Option<f64> {
        let speed = step * f64::from(sample_rate) / self.mixer_rate();
        match self {
            Self::Ctr => None,
            Self::Cafe => Some(picked.unwrap_or(speed)),
            // The Switch mixer reads the speed in whole 32768ths.
            Self::Nx => Some(f64::from((speed * 32768.0) as i32) / 32768.0),
        }
    }

    /// Output position where sound frame `k` starts at `sample_rate`.
    pub(crate) fn frame_start(self, k: u64, sample_rate: u32) -> u64 {
        let k = u128::from(k) * u128::from(sample_rate);
        match self {
            Self::Ctr => (k * 320 / 65457) as u64,
            Self::Cafe => (k * 3 / 1000) as u64,
            Self::Nx => (k / 200) as u64,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_line_up_with_the_mixer() {
        assert_eq!(PlatformProfile::Cafe.frame_start(1000, 48000), 144_000);
        assert_eq!(PlatformProfile::Ctr.frame_start(65457, 48000), 48000 * 320);
        assert_eq!(PlatformProfile::Nx.frame_start(1, 48000), 240);
        for p in [
            PlatformProfile::Ctr,
            PlatformProfile::Cafe,
            PlatformProfile::Nx,
        ] {
            let ms = p.frame_ms_real();
            let real = p.frame_start(1_000_000, 32000) as f64 / 32.0;
            assert!((real / 1_000_000.0 - ms).abs() < 1e-6, "{p:?}");
        }
    }
}
