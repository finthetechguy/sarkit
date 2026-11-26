//! Wave sounds: notes of decoded waves started at set times on the shared voice pool.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::fmt;

use sarkit_format::sar::info::SoundDetail;
use sarkit_format::{SoundArchive, Wave, WaveArchive, WaveSoundSet};

use crate::bank::{DecodedWave, Envelope, Region, ResolvedBank};
use crate::mixer::Mixer;
use crate::source::{FileSource, LoadError, load_file, reborrow};
use crate::voice::Note;

/// Key that every wave sound note plays, which is also each region's base note.
const KEY: u8 = 60;

/// Why a wave sound cannot be played.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaveSoundError {
    /// The sound is not a wave sound.
    NotWaveSound,
    /// The wave sound set file could not be loaded or read.
    File(LoadError),
    /// The set has no wave sound at the sound's index.
    NoSuchEntry(u32),
}

impl fmt::Display for WaveSoundError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WaveSoundError::NotWaveSound => f.write_str("not a wave sound"),
            WaveSoundError::File(e) => write!(f, "wave sound set: {e}"),
            WaveSoundError::NoSuchEntry(i) => write!(f, "wave sound set has no sound {i}"),
        }
    }
}

impl core::error::Error for WaveSoundError {}

/// One note event: when it starts and ends, and a region for each channel of its wave.
#[derive(Debug, Clone, PartialEq)]
struct Event {
    start: u64,
    end: Option<u64>,
    track: usize,
    regions: Vec<Region>,
    started: bool,
    released: bool,
}

/// A wave sound being played.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WavePlayer {
    bank: ResolvedBank,
    events: Vec<Event>,
    clock: u64,
    pitch: f32,
    /// Priority of every note: the sound's channel priority + 64.
    priority: u8,
    release_priority_fix: bool,
}

impl WavePlayer {
    /// Loads wave sound `index` of `archive` for an output rate of `sample_rate`.
    pub(crate) fn load(
        archive: &SoundArchive,
        index: u32,
        mut files: Option<&mut dyn FileSource>,
        sample_rate: u32,
    ) -> Result<Self, WaveSoundError> {
        let sound = archive.sound(index).ok_or(WaveSoundError::NotWaveSound)?;
        let SoundDetail::Wave(info) = &sound.detail else {
            return Err(WaveSoundError::NotWaveSound);
        };
        let data = load_file(archive, reborrow(&mut files), sound.file_id)
            .map_err(WaveSoundError::File)?;
        let set = WaveSoundSet::from_bytes(&data)
            .map_err(|e| WaveSoundError::File(LoadError::Format(e)))?;
        let ws = set
            .sounds
            .get(info.index as usize)
            .ok_or(WaveSoundError::NoSuchEntry(info.index))?;

        let pan = i32::from(ws.info.pan().unwrap_or(64)) - 64;
        let envelope = ws.info.envelope.as_ref().map_or(
            Envelope {
                hold: 0,
                ..Envelope::default()
            },
            |e| Envelope {
                attack: e.attack,
                decay: e.decay,
                sustain: e.sustain,
                hold: e.hold,
                release: e.release,
            },
        );

        let mut bank = ResolvedBank::default();
        let mut archives: BTreeMap<u32, Option<WaveArchive>> = BTreeMap::new();
        // Regions for each note, one per channel of its wave.
        let mut notes: Vec<Vec<Region>> = Vec::new();
        for note in &ws.notes {
            let mut regions = Vec::new();
            let bytes = set.waves.get(note.wave as usize).and_then(|w| {
                let war = archives.entry(w.archive.index()).or_insert_with(|| {
                    let file = archive.wave_archive_file(w.archive)?;
                    let data = load_file(archive, reborrow(&mut files), file).ok()?;
                    WaveArchive::from_bytes(&data).ok()
                });
                war.as_ref()?.waves.get(w.index as usize)?.clone()
            });
            if let Some(bytes) = bytes {
                let channels = Wave::from_bytes(&bytes).map_or(0, |w| w.channels.len().min(2));
                for ch in 0..channels {
                    let Some(wave) = DecodedWave::decode_channel(&bytes, ch) else {
                        continue;
                    };
                    let side = match (channels, ch) {
                        (1, _) => 64,
                        (_, 0) => 0,
                        _ => 127,
                    };
                    regions.push(Region {
                        wave: Some(bank.waves.len()),
                        base_note: KEY,
                        pan: (side + pan).clamp(0, 127) as u8,
                        envelope,
                        ..Region::silent(0, 127)
                    });
                    bank.waves.push(Some(wave));
                    bank.wave_names.push(None);
                }
            }
            notes.push(regions);
        }

        let rate = f64::from(sample_rate);
        let frames = |seconds: f32| (f64::from(seconds.max(0.0)) * rate) as u64;
        let mut events = Vec::new();
        for (track, t) in ws.tracks.iter().enumerate() {
            for e in &t.events {
                let Some(regions) = notes.get(e.note as usize) else {
                    continue;
                };
                let start = frames(e.position);
                events.push(Event {
                    start,
                    end: (e.length > 0.0).then(|| start + frames(e.length).max(1)),
                    track,
                    regions: regions.clone(),
                    started: false,
                    released: false,
                });
            }
        }
        events.sort_by_key(|e| e.start);
        Ok(Self {
            bank,
            events,
            clock: 0,
            pitch: ws.info.pitch().unwrap_or(1.0),
            priority: info.channel_priority().saturating_add(64),
            release_priority_fix: info.release_priority_fix(),
        })
    }

    /// The decoded waves the notes play.
    pub(crate) fn bank(&self) -> &ResolvedBank {
        &self.bank
    }

    /// Pitch ratio of the wave sound itself.
    pub(crate) fn pitch(&self) -> f32 {
        self.pitch
    }

    /// Starts and releases the notes that are due; the mixer's owner must be this sound.
    pub(crate) fn step(&mut self, mixer: &mut Mixer) {
        for e in &mut self.events {
            if !e.started && e.start <= self.clock {
                e.started = true;
                let note = Note {
                    track: e.track,
                    key: i32::from(KEY),
                    velocity: 127,
                    priority: self.priority,
                    release_priority_fix: self.release_priority_fix,
                    ..Note::default()
                };
                for r in &e.regions {
                    mixer.note_on(&self.bank, r, &note);
                }
            }
            if e.started && !e.released && e.end.is_some_and(|end| end <= self.clock) {
                e.released = true;
                mixer.note_off(e.track, i32::from(KEY));
            }
        }
    }

    /// True once every note has started.
    pub(crate) fn all_started(&self) -> bool {
        self.events.iter().all(|e| e.started)
    }

    /// Frames until the next note starts or ends, or `usize::MAX` if none is due.
    pub(crate) fn frames_to_next(&self) -> usize {
        let next = self
            .events
            .iter()
            .filter_map(|e| match (e.started, e.released, e.end) {
                (false, _, _) => Some(e.start),
                (true, false, Some(end)) => Some(end),
                _ => None,
            })
            .min();
        next.map_or(usize::MAX, |t| {
            usize::try_from(t.saturating_sub(self.clock)).unwrap_or(usize::MAX)
        })
    }

    /// Moves the clock on by `frames`.
    pub(crate) fn advance(&mut self, frames: usize) {
        self.clock += frames as u64;
    }
}
