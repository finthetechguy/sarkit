//! The runtime engine: plays many sounds of one archive at once, pulled by the host one buffer at a time.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::borrow::Borrow;
use core::fmt;

use sarkit_format::sar::info::{SoundInfo, option_bit};
use sarkit_format::seq::Sequence;
use sarkit_format::{Endian, ItemId, SoundArchive, SoundKind, Stream};

use crate::bank::{BankSelection, ResolvedBank, sequence_banks};
use crate::master::{Master, MasterMode};
use crate::math;
use crate::mixer::{Allocation, DEFAULT_MASTER_GAIN, Mixer, SoundMix};
use crate::platform::PlatformProfile;
use crate::quality::Quality;
use crate::render::RenderError;
use crate::resample::Interpolation;
use crate::seq::{DEFAULT_SEED, Sequencer, Stats, TrackMute, note_mask_from_track_mask};
use crate::source::{FileSource, LoadError, external_path, load_file};
use crate::stream::{FileStream, MemoryStream, StreamError, StreamSource, StreamVoice};
use crate::wave::WavePlayer;

/// Default number of sounds that can play at once.
pub const DEFAULT_SOUNDS: usize = 16;

/// The most ticks one sequence plays in one 3DS sound frame.
const MAX_TICKS_PER_FRAME: u32 = 768;

/// A guard against a runaway tempo on Wii U and Switch, which have no limit of their own.
const MAX_TICKS_PER_FRAME_CAFE: u32 = 1 << 20;

/// Settings of an [`Engine`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct EngineConfig {
    /// Output sample rate in Hz.
    pub sample_rate: u32,
    /// Size of the voice pool shared by all sounds.
    pub voices: usize,
    /// Most sounds that can play at once.
    pub sounds: usize,
    /// Gain applied to the mix.
    pub master_gain: f32,
    /// How waves are read between samples.
    pub interpolation: Interpolation,
    /// Master stage applied to each rendered buffer, or `None` to leave the mix as it is.
    pub master: Option<MasterMode>,
    /// Seed of random arguments, used by every sound.
    pub seed: u32,
    /// Which of a sequence's banks to load.
    pub banks: BankSelection,
    /// How notes take voices when every voice is in use.
    pub allocation: Allocation,
    /// The console to follow, or `None` to pick it from the archive's file family.
    pub platform: Option<PlatformProfile>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self::with_quality(Quality::High)
    }
}

impl EngineConfig {
    /// Default settings with the interpolation and voices of `quality`, keeping a hard clamp since the limiter needs a whole render to look ahead.
    pub fn with_quality(quality: Quality) -> Self {
        Self {
            sample_rate: 48000,
            voices: quality.voices(),
            sounds: DEFAULT_SOUNDS,
            master_gain: DEFAULT_MASTER_GAIN,
            interpolation: quality.interpolation(),
            master: Some(MasterMode::Hard),
            seed: DEFAULT_SEED,
            banks: BankSelection::Used,
            allocation: Allocation::default(),
            platform: None,
        }
    }
}

/// Refers to a playing sound, and to nothing once that sound has stopped.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Handle(u32);

impl Handle {
    fn new(slot: usize, generation: u16) -> Self {
        Self((u32::from(generation) << 16) | slot as u32)
    }

    fn slot(self) -> usize {
        (self.0 & 0xffff) as usize
    }

    fn generation(self) -> u16 {
        (self.0 >> 16) as u16
    }

    /// The handle as a plain number.
    pub fn to_raw(self) -> u32 {
        self.0
    }

    /// A handle from [`Handle::to_raw`].
    pub fn from_raw(raw: u32) -> Self {
        Self(raw)
    }
}

/// What a sound is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundState {
    /// Making sound.
    Playing,
    /// Held where it was by [`Engine::pause`].
    Paused,
    /// Finished or stopped; the handle refers to nothing now.
    Stopped,
}

/// Options of one [`Engine::play_with`] call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PlayOptions {
    /// Tracks allowed to play, where bit `n` is track `n`, or `None` for the sound's own track mask.
    pub note_mask: Option<u32>,
    /// Fade-in length in milliseconds.
    pub fade_in_ms: u32,
    /// For a looping stream, how many times it plays to the loop end before stopping; `None` loops forever.
    pub loops: Option<u32>,
    /// Player priority from 0 to 127 in place of the sound's own.
    pub priority: Option<u8>,
    /// A hold start, as for a sound restarted every frame while a button is held: it competes with one less than its priority.
    pub hold: bool,
}

/// The sound settings that decide whether a sound may start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ticket {
    player: usize,
    pool: usize,
    priority: u8,
    /// Priority the start competes with.
    compete: u8,
}

/// A sound's place on its player and among the sounds of its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Admission {
    player: usize,
    pool: usize,
    priority: u8,
    /// When the sound took its priority, which orders sounds of equal priority, oldest first.
    order: u64,
    /// Priority and order when the sound started, which order the sounds of one kind.
    start: (u8, u64),
}

/// Per-sound settings from the archive.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Settings {
    volume: f32,
    pan_curve: u8,
    pan_mode: u8,
}

impl Settings {
    const PLAIN: Self = Self {
        volume: 1.0,
        pan_curve: 0,
        pan_mode: 0,
    };

    fn of(sound: &SoundInfo) -> Self {
        Self {
            volume: f32::from(sound.volume) / 127.0,
            pan_curve: sound.pan_curve(),
            pan_mode: sound.pan_mode(),
        }
    }
}

/// A volume ramp moved once per sound frame.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fade {
    value: f32,
    step: f32,
    frames_left: u32,
    stop_at_end: bool,
}

impl Fade {
    const NONE: Self = Self {
        value: 1.0,
        step: 0.0,
        frames_left: 0,
        stop_at_end: false,
    };

    fn to(&mut self, target: f32, ms: u32, stop_at_end: bool, frame_ms: u32) {
        let frames = (ms / frame_ms).max(1);
        self.step = (target - self.value) / frames as f32;
        self.frames_left = frames;
        self.stop_at_end = stop_at_end;
    }
}

type Seq = Sequencer<Vec<u8>, Arc<ResolvedBank>>;

/// What a sound plays.
#[derive(Debug)]
enum Body {
    Seq(Seq),
    Stream(StreamVoice),
    Wave(WavePlayer),
}

#[derive(Debug)]
struct Active {
    body: Body,
    paused: bool,
    /// How far into the next tick the sequence is, as a fraction of a tick.
    tick_phase: f64,
    started: bool,
    last_any: bool,
    idle: u32,
    volume: f32,
    pitch: f32,
    pan: f32,
    tempo_ratio: f64,
    fade: Fade,
    settings: Settings,
    admission: Option<Admission>,
}

impl Active {
    fn new(body: Body, fade_in_ms: u32, frame_ms: u32) -> Self {
        let mut fade = Fade::NONE;
        if fade_in_ms > 0 {
            fade.value = 0.0;
            fade.to(1.0, fade_in_ms, false, frame_ms);
        }
        Self {
            body,
            paused: false,
            tick_phase: 0.0,
            started: false,
            last_any: false,
            idle: 0,
            volume: 1.0,
            pitch: 1.0,
            pan: 0.0,
            tempo_ratio: 1.0,
            fade,
            settings: Settings::PLAIN,
            admission: None,
        }
    }

    fn seq(&self) -> Option<&Seq> {
        match &self.body {
            Body::Seq(s) => Some(s),
            Body::Stream(_) | Body::Wave(_) => None,
        }
    }

    /// The bank the sound's voices read waves from.
    fn bank(&self) -> Option<&ResolvedBank> {
        match &self.body {
            Body::Seq(s) => Some(s.bank()),
            Body::Wave(w) => Some(w.bank()),
            Body::Stream(_) => None,
        }
    }

    fn seq_mut(&mut self) -> Option<&mut Seq> {
        match &mut self.body {
            Body::Seq(s) => Some(s),
            Body::Stream(_) | Body::Wave(_) => None,
        }
    }

    /// Tempo and statistics of a sequence.
    fn summary(&self) -> Option<(i32, Stats)> {
        self.seq().map(|s| (s.tempo(), *s.stats()))
    }

    /// Pitch ratio of the sound itself, before the handle's pitch.
    fn base_pitch(&self) -> f64 {
        match &self.body {
            Body::Wave(w) => f64::from(w.pitch()),
            Body::Seq(_) | Body::Stream(_) => 1.0,
        }
    }

    fn mix(&self) -> SoundMix {
        SoundMix {
            gain: self.settings.volume * self.volume * self.fade.value,
            pitch: f64::from(self.pitch) * self.base_pitch(),
            pan: math::roundf(self.pan.clamp(-1.0, 1.0) * 64.0) as i32,
            paused: self.paused,
            pan_curve: self.settings.pan_curve,
            pan_mode: self.settings.pan_mode,
        }
    }
}

#[derive(Debug)]
struct Slot {
    generation: u16,
    sound: Option<Active>,
    stopped: Option<(i32, Stats)>,
}

/// Plays sounds of one archive, owned or borrowed, into an interleaved stereo buffer.
#[derive(Debug)]
pub struct Engine<A = SoundArchive> {
    archive: A,
    config: EngineConfig,
    platform: PlatformProfile,
    mixer: Mixer,
    slots: Vec<Slot>,
    banks: Vec<(Vec<ItemId>, Arc<ResolvedBank>)>,
    globals: [i16; 16],
    peak_voices: usize,
    files: Files,
    master: Master,
    /// Limits set at run time, by player.
    player_limits: Vec<Option<u32>>,
    /// Clock that orders sound starts and priority changes.
    clock: u64,
    /// The last sound frame whose ticks, note starts and fade steps have run.
    frame_done: Option<u64>,
}

/// The engine's file source, shown by [`fmt::Debug`] only as present or not.
#[derive(Default)]
struct Files(Option<Box<dyn FileSource>>);

impl fmt::Debug for Files {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() { "Some(..)" } else { "None" })
    }
}

impl<A: Borrow<SoundArchive>> Engine<A> {
    /// An engine for `archive` with nothing playing.
    pub fn new(archive: A, config: EngineConfig) -> Self {
        let sounds = config.sounds.clamp(1, 0xffff);
        let platform = config
            .platform
            .unwrap_or_else(|| PlatformProfile::of(archive.borrow()));
        let mut mixer = Mixer::new(config.sample_rate, config.voices);
        mixer.set_platform(platform);
        mixer.set_master_gain(config.master_gain);
        mixer.set_interpolation(config.interpolation);
        mixer.set_allocation(config.allocation);
        mixer.set_sounds(sounds);
        let slots = (0..sounds)
            .map(|_| Slot {
                generation: 0,
                sound: None,
                stopped: None,
            })
            .collect();
        Self {
            archive,
            config,
            platform,
            mixer,
            slots,
            banks: Vec::new(),
            globals: [-1; 16],
            peak_voices: 0,
            files: Files::default(),
            master: Master::default(),
            player_limits: Vec::new(),
            clock: 0,
            frame_done: None,
        }
    }

    /// Sets where files stored outside the archive are read from.
    pub fn set_file_source(&mut self, files: Box<dyn FileSource>) {
        self.files = Files(Some(files));
        self.banks.clear();
    }

    /// The archive sounds are played from.
    pub fn archive(&self) -> &SoundArchive {
        self.archive.borrow()
    }

    /// The settings the engine was made with.
    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    /// The console the engine follows.
    pub fn platform(&self) -> PlatformProfile {
        self.platform
    }

    fn frame_ms(&self) -> u32 {
        self.platform.frame_ms() as u32
    }

    /// Starts sound `index` of the archive.
    pub fn play(&mut self, index: u32) -> Result<Handle, RenderError> {
        self.play_with(index, PlayOptions::default())
    }

    /// Starts sound `index` of the archive with `options`.
    pub fn play_with(&mut self, index: u32, options: PlayOptions) -> Result<Handle, RenderError> {
        let archive = self.archive.borrow();
        let sound = archive
            .sound(index)
            .ok_or(RenderError::NoSuchSound(index))?;
        let priority = options
            .priority
            .unwrap_or_else(|| sound.player_priority())
            .min(127);
        let entry = Some((
            Ticket {
                player: sound.player_id.index() as usize,
                pool: match sound.kind() {
                    SoundKind::Sequence => 0,
                    SoundKind::Stream => 1,
                    SoundKind::Wave => 2,
                },
                priority,
                compete: if options.hold {
                    priority.saturating_sub(1)
                } else {
                    priority
                },
            },
            Settings::of(sound),
        ));
        match sound.kind() {
            SoundKind::Sequence => {}
            SoundKind::Stream => {
                let file_id = sound.file_id;
                let default_mask = stream_track_mask(sound, archive.header().endian);
                let path = external_path(archive, file_id);
                // Some Wii U archives name AAC files, which are not stream files.
                let aac = path.as_deref().is_some_and(|p| {
                    p.rsplit('.')
                        .next()
                        .is_some_and(|e| e.eq_ignore_ascii_case("aac"))
                });
                if aac {
                    return Err(RenderError::Stream(StreamError::Aac));
                }
                let own = path.and_then(|path| {
                    let files = self.files.0.as_deref_mut()?.open(&path)?;
                    Some(FileStream::open(files, path))
                });
                if let Some(source) = own {
                    let source = source.map_err(|e| match e {
                        LoadError::Format(e) => RenderError::StreamFile(e),
                        e => RenderError::External(e),
                    })?;
                    let options = PlayOptions {
                        note_mask: Some(options.note_mask.unwrap_or(default_mask)),
                        ..options
                    };
                    return self.stream_from(Box::new(source), options, entry);
                }
                let files = self
                    .files
                    .0
                    .as_deref_mut()
                    .map(|f| f as &mut dyn FileSource);
                let bytes = match load_file(archive, files, file_id) {
                    Ok(b) => b,
                    Err(LoadError::Format(e)) => return Err(RenderError::StreamFile(e)),
                    Err(e) => return Err(RenderError::External(e)),
                };
                let stream = Stream::from_bytes(&bytes).map_err(RenderError::StreamFile)?;
                let mask = options.note_mask.unwrap_or(default_mask);
                let options = PlayOptions {
                    note_mask: Some(mask),
                    ..options
                };
                return self.stream_from(Box::new(MemoryStream::new(stream)), options, entry);
            }
            SoundKind::Wave => {
                let files = self
                    .files
                    .0
                    .as_deref_mut()
                    .map(|f| f as &mut dyn FileSource);
                let rate = self.config.sample_rate;
                let player = WavePlayer::load(archive, index, files, rate)
                    .map_err(RenderError::WaveSound)?;
                return self.start(Body::Wave(player), options, entry);
            }
        }
        let info = archive
            .sequence(index)
            .ok_or(RenderError::NotSequence(index))?;
        let start = info.start_offset();
        let priority = (info.channel_priority(), info.release_priority_fix());
        let mask = options
            .note_mask
            .unwrap_or_else(|| note_mask_from_track_mask(sound.track_mask()));
        let files = self
            .files
            .0
            .as_deref_mut()
            .map(|f| f as &mut dyn FileSource);
        let bytes = match load_file(archive, files, sound.file_id) {
            Ok(b) => b,
            Err(LoadError::Format(e)) => return Err(RenderError::Sequence(e)),
            Err(e) => return Err(RenderError::External(e)),
        };
        let file = Sequence::from_bytes(&bytes).map_err(RenderError::Sequence)?;
        let (data, endian) = (file.data().to_vec(), file.data_endian());
        let selection = self
            .config
            .banks
            .for_sequence(&data, start as usize, endian);
        let bank = self.bank(sequence_banks(info, selection), index)?;
        let mut seq = Sequencer::new(data, endian, bank);
        seq.set_note_mask(mask);
        seq.set_priority(priority.0, priority.1);
        seq.set_seed(self.config.seed);
        seq.start(start);
        self.start(Body::Seq(seq), options, entry)
    }

    /// Plays a stream file from `source`, which need not belong to the archive; every track plays unless `options` gives a mask.
    pub fn play_stream(
        &mut self,
        source: Box<dyn StreamSource>,
        options: PlayOptions,
    ) -> Result<Handle, RenderError> {
        self.stream_from(source, options, None)
    }

    fn stream_from(
        &mut self,
        source: Box<dyn StreamSource>,
        options: PlayOptions,
        entry: Option<(Ticket, Settings)>,
    ) -> Result<Handle, RenderError> {
        let mask = options.note_mask.unwrap_or(u32::MAX);
        let mut voice =
            StreamVoice::new(source, mask, self.config.sample_rate).map_err(RenderError::Stream)?;
        voice.set_loop_limit(options.loops);
        self.start(Body::Stream(voice), options, entry)
    }

    /// Starts `body`; a sound of the archive, with its `entry`, must first pass its player's and its kind's limits.
    fn start(
        &mut self,
        body: Body,
        options: PlayOptions,
        entry: Option<(Ticket, Settings)>,
    ) -> Result<Handle, RenderError> {
        if let Some((ticket, _)) = &entry {
            self.admit(ticket)?;
        }
        let slot = self.free_slot().ok_or(RenderError::NoFreeSound)?;
        let mut active = Active::new(body, options.fade_in_ms, self.frame_ms());
        if let Some((t, settings)) = entry {
            let order = self.tick();
            active.settings = settings;
            active.admission = Some(Admission {
                player: t.player,
                pool: t.pool,
                priority: t.priority,
                order,
                start: (t.priority, order),
            });
        }
        self.mixer.kill(slot);
        apply_mix(&mut self.mixer, slot, &mut active);
        let s = &mut self.slots[slot];
        s.generation = s.generation.wrapping_add(1);
        s.sound = Some(active);
        s.stopped = None;
        Ok(Handle::new(slot, s.generation))
    }

    /// The next value of the clock that orders starts and priority changes.
    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    /// Admissions of the playing sounds, by slot.
    fn admissions(&self) -> impl Iterator<Item = (usize, Admission)> + '_ {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| Some((i, s.sound.as_ref()?.admission?)))
    }

    /// The sound on `player` that gives way first: the lowest priority, oldest first.
    fn lowest_on(&self, player: usize) -> Option<(usize, u8)> {
        self.admissions()
            .filter(|(_, a)| a.player == player)
            .min_by_key(|(_, a)| (a.priority, a.order))
            .map(|(i, a)| (i, a.priority))
    }

    /// Runs the start checks for `t`, stopping the sounds that give way; fails if one of higher priority is in the way.
    fn admit(&mut self, t: &Ticket) -> Result<(), RenderError> {
        let limit = self.player_limit(t.player);
        let on_player = |e: &Self| e.admissions().filter(|(_, a)| a.player == t.player).count();
        // 1. The player's limit; nothing is stopped yet.
        if limit == 0 {
            return Err(RenderError::Refused);
        }
        if on_player(self) >= limit as usize {
            match self.lowest_on(t.player) {
                Some((_, p)) if p > t.compete => return Err(RenderError::Refused),
                _ => {}
            }
        }
        // 2. A sound object of its kind, ordered by priority at start.
        if let Some(max) = self.pool_size(t.pool) {
            while self.admissions().filter(|(_, a)| a.pool == t.pool).count() >= max {
                let first = self
                    .admissions()
                    .filter(|(_, a)| a.pool == t.pool)
                    .min_by_key(|(_, a)| a.start);
                match first {
                    Some((slot, a)) if a.start.0 <= t.compete => self.end(slot),
                    _ => return Err(RenderError::Refused),
                }
            }
        }
        // 3. A place on the player.
        while on_player(self) >= limit as usize {
            match self.lowest_on(t.player) {
                Some((slot, p)) if p <= t.compete => self.end(slot),
                _ => return Err(RenderError::Refused),
            }
        }
        Ok(())
    }

    /// Most sounds `player` plays at once: a limit set at run time, or else the archive's.
    pub fn player_limit(&self, player: usize) -> u32 {
        self.player_limits
            .get(player)
            .copied()
            .flatten()
            .or_else(|| {
                let p = self.archive().info().players.get(player)?;
                Some(p.fields[0])
            })
            .unwrap_or(u32::MAX)
    }

    /// Sets how many sounds `player` plays at once, and stops its lowest-priority sounds at once until they fit.
    ///
    /// A player with a heap can't go above the archive's count.
    pub fn set_player_limit(&mut self, player: usize, limit: u32) {
        let mut limit = limit;
        if let Some(p) = self.archive().info().players.get(player) {
            if p.options.get(option_bit::PLAYER_HEAP_SIZE).unwrap_or(0) > 0 {
                limit = limit.min(p.fields[0]);
            }
        }
        if self.player_limits.len() <= player {
            self.player_limits.resize(player + 1, None);
        }
        self.player_limits[player] = Some(limit);
        while self
            .admissions()
            .filter(|(_, a)| a.player == player)
            .count()
            > limit as usize
        {
            let Some((slot, _)) = self.lowest_on(player) else {
                break;
            };
            self.end(slot);
        }
    }

    /// How many sounds of kind `pool` (sequence, stream, wave) can exist at once, from the archive.
    fn pool_size(&self, pool: usize) -> Option<usize> {
        let c = self.archive().sound_counts()?;
        Some(usize::from([c.sequences, c.streams, c.waves][pool]))
    }

    /// Sets the player priority of the sound of `h`, from 0 to 127; it moves after the sounds of its player with the same priority.
    pub fn set_priority(&mut self, h: Handle, priority: u8) {
        let order = self.tick();
        if let Some(a) = self.active_mut(h).and_then(|a| a.admission.as_mut()) {
            a.priority = priority.min(127);
            a.order = order;
        }
    }

    /// The shared, resolved banks `ids`, loading them on first use.
    fn bank(&mut self, ids: Vec<ItemId>, index: u32) -> Result<Arc<ResolvedBank>, RenderError> {
        if ids.is_empty() {
            return Err(RenderError::NoBank(index));
        }
        if let Some((_, b)) = self.banks.iter().find(|(k, _)| *k == ids) {
            return Ok(Arc::clone(b));
        }
        let files = self
            .files
            .0
            .as_deref_mut()
            .map(|f| f as &mut dyn FileSource);
        let bank = ResolvedBank::resolve_with(self.archive.borrow(), &ids, files);
        let bank = Arc::new(bank.map_err(RenderError::Bank)?);
        self.banks.push((ids, Arc::clone(&bank)));
        Ok(bank)
    }

    /// A slot with nothing playing, the oldest stopped sound being reused last.
    fn free_slot(&self) -> Option<usize> {
        let free = |s: &&Slot| s.sound.is_none();
        let index = self
            .slots
            .iter()
            .position(|s| free(&s) && s.stopped.is_none());
        index.or_else(|| self.slots.iter().position(|s| free(&s)))
    }

    fn active(&self, h: Handle) -> Option<&Active> {
        let s = self.slots.get(h.slot())?;
        (s.generation == h.generation()).then_some(s.sound.as_ref())?
    }

    fn active_mut(&mut self, h: Handle) -> Option<&mut Active> {
        let s = self.slots.get_mut(h.slot())?;
        (s.generation == h.generation()).then_some(s.sound.as_mut())?
    }

    /// Runs `f` on the sound of `h` and applies its new mix; returns false if `h` refers to nothing.
    fn update(&mut self, h: Handle, f: impl FnOnce(&mut Active)) -> bool {
        let s = self.slots.get_mut(h.slot());
        let Some(a) = s
            .filter(|s| s.generation == h.generation())
            .and_then(|s| s.sound.as_mut())
        else {
            return false;
        };
        f(a);
        apply_mix(&mut self.mixer, h.slot(), a);
        true
    }

    /// What the sound of `h` is doing.
    pub fn state(&self, h: Handle) -> SoundState {
        match self.active(h) {
            Some(a) if a.paused => SoundState::Paused,
            Some(_) => SoundState::Playing,
            None => SoundState::Stopped,
        }
    }

    /// True while the sound of `h` is playing or paused.
    pub fn is_active(&self, h: Handle) -> bool {
        self.active(h).is_some()
    }

    /// Number of sounds playing or paused.
    pub fn active_sounds(&self) -> usize {
        self.slots.iter().filter(|s| s.sound.is_some()).count()
    }

    /// Stops the sound of `h`, at once when `fade_ms` is 0.
    pub fn stop(&mut self, h: Handle, fade_ms: u32) {
        if fade_ms == 0 {
            if self.active(h).is_some() {
                self.end(h.slot());
            }
            return;
        }
        let order = self.tick();
        let frame_ms = self.frame_ms();
        self.update(h, |a| {
            a.fade.to(0.0, fade_ms, true, frame_ms);
            // A fading sound goes to priority 0 on its player, though not among the sounds of its kind.
            if let Some(ad) = a.admission.as_mut() {
                ad.priority = 0;
                ad.order = order;
            }
        });
    }

    /// Stops every sound at once.
    pub fn stop_all(&mut self) {
        for i in 0..self.slots.len() {
            if self.slots[i].sound.is_some() {
                self.end(i);
            }
        }
    }

    /// Holds the sound of `h` where it is.
    pub fn pause(&mut self, h: Handle) {
        self.update(h, |a| a.paused = true);
    }

    /// Carries on a paused sound.
    pub fn resume(&mut self, h: Handle) {
        self.update(h, |a| a.paused = false);
    }

    /// Fades the sound of `h` to full volume over `ms` milliseconds.
    pub fn fade_in(&mut self, h: Handle, ms: u32) {
        let frame_ms = self.frame_ms();
        self.update(h, |a| a.fade.to(1.0, ms, false, frame_ms));
    }

    /// Fades the sound of `h` out over `ms` milliseconds, then stops it.
    pub fn fade_out(&mut self, h: Handle, ms: u32) {
        self.stop(h, ms.max(1));
    }

    /// Sets the linear volume of the sound of `h`, where 1 is unchanged.
    pub fn set_volume(&mut self, h: Handle, volume: f32) {
        self.update(h, |a| a.volume = volume.max(0.0));
    }

    /// Sets the pitch ratio of the sound of `h`, where 2 is an octave up.
    pub fn set_pitch(&mut self, h: Handle, pitch: f32) {
        self.update(h, |a| a.pitch = pitch.max(0.0));
    }

    /// Sets the pan of the sound of `h` from -1 (left) to 1 (right).
    pub fn set_pan(&mut self, h: Handle, pan: f32) {
        self.update(h, |a| a.pan = pan);
    }

    /// Moves the stream of `h` to `sample`; other sounds are left as they are.
    pub fn seek(&mut self, h: Handle, sample: u32) {
        if let Some(Body::Stream(v)) = self.active_mut(h).map(|a| &mut a.body) {
            v.seek(sample);
        }
    }

    /// The next sample the stream of `h` reads.
    pub fn stream_position(&self, h: Handle) -> Option<u32> {
        match &self.active(h)?.body {
            Body::Stream(v) => Some(v.reader().position()),
            Body::Seq(_) | Body::Wave(_) => None,
        }
    }

    /// Ticks the sequence of `h` has played so far.
    pub fn ticks(&self, h: Handle) -> Option<i64> {
        Some(self.active(h)?.seq()?.ticks())
    }

    /// Sets how fast the sequence of `h` runs, where 2 is twice as fast.
    pub fn set_tempo_ratio(&mut self, h: Handle, ratio: f32) {
        self.update(h, |a| a.tempo_ratio = f64::from(ratio.max(0.01)));
    }

    /// Mutes or unmutes the tracks of `h` whose bits are set in `tracks`, where bit `n` is track `n`.
    pub fn set_track_mute(&mut self, h: Handle, tracks: u32, mute: TrackMute) {
        let mixer = &mut self.mixer;
        mixer.set_owner(h.slot());
        let s = self.slots.get_mut(h.slot());
        if let Some(a) = s
            .filter(|s| s.generation == h.generation())
            .and_then(|s| s.sound.as_mut())
        {
            match &mut a.body {
                Body::Seq(seq) => seq.set_track_mute(tracks, mute, mixer),
                Body::Stream(v) => {
                    let level = if mute == TrackMute::Off { 1.0 } else { 0.0 };
                    v.set_track_volume(tracks, level);
                }
                Body::Wave(_) => {}
            }
        }
    }

    /// Sets a linear volume on the tracks of `h` whose bits are set in `tracks`.
    pub fn set_track_volume(&mut self, h: Handle, tracks: u32, volume: f32) {
        match self.active_mut(h).map(|a| &mut a.body) {
            Some(Body::Seq(seq)) => seq.set_track_volume(tracks, volume),
            Some(Body::Stream(v)) => v.set_track_volume(tracks, volume),
            Some(Body::Wave(_)) | None => {}
        }
    }

    /// Player variable `index` (0 to 15) of the sequence of `h`.
    pub fn variable(&self, h: Handle, index: usize) -> Option<i16> {
        self.active(h)?.seq()?.variable(index)
    }

    /// Sets player variable `index` (0 to 15) of the sequence of `h`; returns false if there is no such variable.
    pub fn set_variable(&mut self, h: Handle, index: usize, value: i16) -> bool {
        self.active_mut(h)
            .and_then(Active::seq_mut)
            .is_some_and(|s| s.set_variable(index, value))
    }

    /// Variable `index` (0 to 15) of `track` in the sequence of `h`.
    pub fn track_variable(&self, h: Handle, track: usize, index: usize) -> Option<i16> {
        self.active(h)?.seq()?.track_variable(track, index)
    }

    /// Sets variable `index` (0 to 15) of `track` in the sequence of `h`; returns false if there is no such variable.
    pub fn set_track_variable(
        &mut self,
        h: Handle,
        track: usize,
        index: usize,
        value: i16,
    ) -> bool {
        self.active_mut(h)
            .and_then(Active::seq_mut)
            .is_some_and(|s| s.set_track_variable(track, index, value))
    }

    /// Global variable `index` (0 to 15), shared by every sequence.
    pub fn global_variable(&self, index: usize) -> Option<i16> {
        self.globals.get(index).copied()
    }

    /// Sets global variable `index` (0 to 15); returns false if there is no such variable.
    pub fn set_global_variable(&mut self, index: usize, value: i16) -> bool {
        self.globals.get_mut(index).map(|v| *v = value).is_some()
    }

    /// Tempo of the sequence of `h` in beats per minute, also after it has stopped until its slot is reused.
    pub fn tempo(&self, h: Handle) -> Option<i32> {
        self.sequence_info(h).map(|(t, _)| t)
    }

    /// Note statistics of the sequence of `h`, also after it has stopped until its slot is reused.
    pub fn stats(&self, h: Handle) -> Option<Stats> {
        self.sequence_info(h).map(|(_, s)| s)
    }

    fn sequence_info(&self, h: Handle) -> Option<(i32, Stats)> {
        let s = self.slots.get(h.slot())?;
        if s.generation != h.generation() {
            return None;
        }
        match &s.sound {
            Some(a) => a.summary(),
            None => s.stopped,
        }
    }

    /// Most voices sounding at once so far.
    pub fn peak_voices(&self) -> usize {
        self.peak_voices
    }

    /// Number of sounding voices.
    pub fn active_voices(&self) -> usize {
        self.mixer.active_voices()
    }

    fn end(&mut self, slot: usize) {
        self.mixer.kill(slot);
        let s = &mut self.slots[slot];
        if let Some(a) = s.sound.take() {
            s.stopped = a.summary();
        }
    }

    /// At the start of each sound frame, plays the ticks, note starts and fade steps it holds; returns the output frames
    /// until the next sound frame starts.
    ///
    /// Like the console, every tick due within a sound frame runs at the frame's start.
    pub(crate) fn advance(&mut self) -> usize {
        let Some(frame) = self.mixer.frame_starting() else {
            return self.mixer.frame_left();
        };
        if self.frame_done == Some(frame) {
            return self.mixer.frame_left();
        }
        self.frame_done = Some(frame);
        for i in 0..self.slots.len() {
            let Some(a) = self.slots[i].sound.as_mut() else {
                continue;
            };
            if a.paused {
                continue;
            }
            let mut ended = false;
            match &mut a.body {
                Body::Stream(v) => ended = v.ended(),
                Body::Wave(w) => {
                    self.mixer.set_owner(i);
                    w.step(&mut self.mixer);
                    self.peak_voices = self.peak_voices.max(self.mixer.active_voices());
                    ended = w.all_started() && self.mixer.owner_voices(i) == 0;
                }
                Body::Seq(seq) => {
                    // Ticks per millisecond; a tempo of 0 stops the sequence.
                    let ratio = a.tempo_ratio;
                    let rate = |seq: &Seq| {
                        f64::from(seq.tempo().clamp(0, 1023)) * f64::from(seq.timebase()) * ratio
                            / 60_000.0
                    };
                    let frame_ms = self.platform.frame_ms_real();
                    // On Wii U and Switch the tick length is worked out again after each tick, with no 768-tick limit.
                    let (recompute, cap) = match self.platform {
                        PlatformProfile::Ctr => (false, MAX_TICKS_PER_FRAME),
                        PlatformProfile::Cafe | PlatformProfile::Nx => {
                            (true, MAX_TICKS_PER_FRAME_CAFE)
                        }
                    };
                    let mut per_tick = 1.0 / rate(seq);
                    if per_tick.is_finite() {
                        let mut due = a.tick_phase * per_tick;
                        let mut ticks = 0;
                        while due < frame_ms && ticks < cap {
                            if a.started {
                                if !a.last_any && self.mixer.owner_voices(i) == 0 {
                                    a.idle += 1;
                                    if a.idle > 4 {
                                        ended = true;
                                        break;
                                    }
                                } else {
                                    a.idle = 0;
                                }
                            }
                            self.mixer.set_owner(i);
                            *seq.globals_mut() = self.globals;
                            a.last_any = seq.tick(&mut self.mixer);
                            self.globals = *seq.globals();
                            a.started = true;
                            self.peak_voices = self.peak_voices.max(self.mixer.active_voices());
                            if recompute {
                                per_tick = 1.0 / rate(seq);
                                if !per_tick.is_finite() {
                                    break;
                                }
                            }
                            due += per_tick;
                            ticks += 1;
                        }
                        a.tick_phase = if per_tick.is_finite() {
                            ((due - frame_ms) / per_tick).max(0.0)
                        } else {
                            0.0
                        };
                    }
                }
            }
            if !ended && a.fade.frames_left > 0 {
                a.fade.value += a.fade.step;
                a.fade.frames_left -= 1;
                if a.fade.frames_left == 0 {
                    a.fade.value = if a.fade.step < 0.0 { 0.0 } else { 1.0 };
                    ended = a.fade.stop_at_end;
                }
                apply_mix(&mut self.mixer, i, a);
            }
            if ended {
                self.end(i);
            }
        }
        self.mixer.frame_left()
    }

    /// Mixes `out` without running ticks; `out` must not reach past the start of the next sound frame.
    pub(crate) fn mix(&mut self, out: &mut [f32]) {
        let n = out.len() / 2;
        for a in self.slots.iter_mut().filter_map(|s| s.sound.as_mut()) {
            if let (Body::Stream(v), false) = (&mut a.body, a.paused) {
                v.render(out);
            }
        }
        let slots = &self.slots;
        self.mixer
            .render_with(|owner| slots[owner].sound.as_ref()?.bank(), out);
        for a in self.slots.iter_mut().filter_map(|s| s.sound.as_mut()) {
            if !a.paused {
                if let Body::Wave(w) = &mut a.body {
                    w.advance(n);
                }
            }
        }
    }

    /// Fills interleaved stereo `out` with the next stretch of audio.
    pub fn render(&mut self, out: &mut [f32]) {
        out.fill(0.0);
        let frames = out.len() / 2;
        let mut pos = 0;
        while pos < frames {
            let n = self.advance().min(frames - pos);
            self.mix(&mut out[pos * 2..(pos + n) * 2]);
            pos += n;
        }
        self.reap();
        if let Some(mode) = self.config.master {
            self.master.apply(out, mode, self.config.sample_rate);
        }
    }

    /// Ends wave sounds and streams that have finished, so their state is current between renders.
    fn reap(&mut self) {
        for i in 0..self.slots.len() {
            let done = match self.slots[i].sound.as_ref().map(|a| &a.body) {
                Some(Body::Stream(v)) => v.ended(),
                Some(Body::Wave(w)) => w.all_started() && self.mixer.owner_voices(i) == 0,
                Some(Body::Seq(_)) | None => false,
            };
            if done {
                self.end(i);
            }
        }
    }
}

/// Applies the mix of sound `slot` to its voices or its stream.
fn apply_mix(mixer: &mut Mixer, slot: usize, a: &mut Active) {
    let mix = a.mix();
    mixer.set_mix(slot, mix);
    if let Body::Stream(v) = &mut a.body {
        v.apply(&mix);
    }
}

/// The tracks a stream sound plays, from its archive settings; every track if they are missing.
fn stream_track_mask(sound: &SoundInfo, endian: Endian) -> u32 {
    sound.stream_track_mask(endian).map_or(u32::MAX, u32::from)
}
