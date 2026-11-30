//! C interface to the sound archive playback engine.
//!
//! Every pointer passed in must be null or valid for the access its function describes.
//!
//! The header is `include/sarkit.h`. A call returns a [`SarkitStatus`], and [`sarkit_last_error`] gives the
//! message of the last failure on the calling thread.
//!
//! # Example
//!
//! ```c
//! SarkitArchive *archive = NULL;
//! SarkitEngine *engine = NULL;
//! SarkitHandle handle = 0;
//! uint32_t index = 0;
//! float block[2 * 1024];
//!
//! sarkit_archive_load(data, len, &archive);
//! sarkit_archive_find_sound(archive, "BGM_TITLE", &index);
//! sarkit_engine_new(archive, NULL, &engine);
//! sarkit_archive_free(archive); /* the engine keeps its own reference */
//! sarkit_engine_play(engine, index, &handle);
//! sarkit_engine_render(engine, block, 1024);
//! sarkit_engine_free(engine);
//! ```
//!
//! `examples/c/render.c` in the repository is a full program that checks every status.

#![deny(missing_docs)]
#![allow(clippy::missing_safety_doc)]

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char};
use std::fmt::Display;
use std::ptr;
use std::sync::Arc;

use sarkit_engine::{Engine, EngineConfig, Handle, Interpolation, MasterMode, SoundState};
use sarkit_format::common::item_type;
use sarkit_format::{ItemId, SoundArchive, SoundKind};

/// Result of a call; `SARKIT_OK` is zero and every other value is an error.
pub type SarkitStatus = i32;
/// The call worked.
pub const SARKIT_OK: SarkitStatus = 0;
/// A pointer that must be set was null.
pub const SARKIT_ERROR_NULL_POINTER: SarkitStatus = 1;
/// An argument was out of range.
pub const SARKIT_ERROR_INVALID_ARGUMENT: SarkitStatus = 2;
/// The bytes are not a valid sound archive.
pub const SARKIT_ERROR_INVALID_ARCHIVE: SarkitStatus = 3;
/// No sound, variable or handle matches.
pub const SARKIT_ERROR_NOT_FOUND: SarkitStatus = 4;
/// The sound could not start.
pub const SARKIT_ERROR_PLAY_FAILED: SarkitStatus = 5;

/// Refers to a playing sound, and to nothing once that sound has stopped.
pub type SarkitHandle = u32;

/// Kind of sound in an archive.
pub type SarkitSoundKind = u32;
/// A sequence played through banks.
pub const SARKIT_SOUND_SEQUENCE: SarkitSoundKind = 0;
/// A streamed sound.
pub const SARKIT_SOUND_STREAM: SarkitSoundKind = 1;
/// A wave sound.
pub const SARKIT_SOUND_WAVE: SarkitSoundKind = 2;

/// What a sound is doing.
pub type SarkitSoundState = u32;
/// Making sound.
pub const SARKIT_STATE_PLAYING: SarkitSoundState = 0;
/// Held where it was by `sarkit_engine_pause`.
pub const SARKIT_STATE_PAUSED: SarkitSoundState = 1;
/// Finished or stopped; the handle refers to nothing now.
pub const SARKIT_STATE_STOPPED: SarkitSoundState = 2;

/// How waves are read between samples.
pub type SarkitInterpolation = u32;
/// The windowed sinc.
pub const SARKIT_INTERPOLATION_SINC: SarkitInterpolation = 0;
/// Two-point linear interpolation.
pub const SARKIT_INTERPOLATION_LINEAR: SarkitInterpolation = 1;
/// The 4-tap filter of the console DSP.
pub const SARKIT_INTERPOLATION_HARDWARE: SarkitInterpolation = 2;

/// Master stage applied to each rendered buffer.
pub type SarkitMaster = u32;
/// Leaves the mix as it is.
pub const SARKIT_MASTER_NONE: SarkitMaster = 0;
/// A look-ahead limiter that leaves quieter audio untouched.
pub const SARKIT_MASTER_LIMIT: SarkitMaster = 1;
/// Clamp each sample to -1..1.
pub const SARKIT_MASTER_HARD: SarkitMaster = 2;
/// Pass each sample through `tanh`.
pub const SARKIT_MASTER_TANH: SarkitMaster = 3;

/// Settings of an engine; get the defaults from `sarkit_config_default`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SarkitConfig {
    /// Output sample rate in Hz, above zero.
    pub sample_rate: u32,
    /// Size of the voice pool shared by all sounds, above zero.
    pub voices: u32,
    /// Most sounds that can play at once.
    pub sounds: u32,
    /// Gain applied to the mix.
    pub master_gain: f32,
    /// A `SARKIT_INTERPOLATION_*` value.
    pub interpolation: SarkitInterpolation,
    /// A `SARKIT_MASTER_*` value.
    pub master: SarkitMaster,
    /// Seed of random arguments.
    pub seed: u32,
}

/// A parsed sound archive.
#[derive(Debug)]
pub struct SarkitArchive {
    archive: Arc<SoundArchive>,
    names: Vec<Option<CString>>,
}

/// Plays sounds of one archive into an interleaved stereo buffer.
#[derive(Debug)]
pub struct SarkitEngine {
    engine: Engine<Arc<SoundArchive>>,
}

thread_local! {
    static LAST_ERROR: RefCell<Option<CString>> = const { RefCell::new(None) };
}

fn fail(status: SarkitStatus, message: impl Display) -> SarkitStatus {
    let text = CString::new(message.to_string().replace('\0', " ")).unwrap_or_default();
    LAST_ERROR.with(|e| *e.borrow_mut() = Some(text));
    status
}

fn null() -> SarkitStatus {
    fail(SARKIT_ERROR_NULL_POINTER, "null pointer")
}

/// Text of the last error on this thread, or null; it stays valid until the next failing call on this thread.
#[unsafe(no_mangle)]
pub extern "C" fn sarkit_last_error() -> *const c_char {
    LAST_ERROR.with(|e| e.borrow().as_ref().map_or(ptr::null(), |s| s.as_ptr()))
}

/// Short fixed text for `status`.
#[unsafe(no_mangle)]
pub extern "C" fn sarkit_status_string(status: SarkitStatus) -> *const c_char {
    let text: &CStr = match status {
        SARKIT_OK => c"ok",
        SARKIT_ERROR_NULL_POINTER => c"null pointer",
        SARKIT_ERROR_INVALID_ARGUMENT => c"invalid argument",
        SARKIT_ERROR_INVALID_ARCHIVE => c"invalid archive",
        SARKIT_ERROR_NOT_FOUND => c"not found",
        SARKIT_ERROR_PLAY_FAILED => c"play failed",
        _ => c"unknown status",
    };
    text.as_ptr()
}

/// Parses `len` bytes at `data` into a new archive stored in `*out`; the bytes are copied.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_archive_load(
    data: *const u8,
    len: usize,
    out: *mut *mut SarkitArchive,
) -> SarkitStatus {
    if out.is_null() || (data.is_null() && len > 0) {
        return null();
    }
    let bytes = if len == 0 {
        &[][..]
    } else {
        // SAFETY: the caller gives `len` readable bytes at `data`.
        unsafe { std::slice::from_raw_parts(data, len) }
    };
    let archive = match SoundArchive::from_bytes(bytes) {
        Ok(a) => a,
        Err(e) => return fail(SARKIT_ERROR_INVALID_ARCHIVE, e),
    };
    let names = (0..archive.info().sounds.len())
        .map(|i| {
            let name = archive.name(ItemId::new(item_type::SOUND, i as u32))?;
            CString::new(name).ok()
        })
        .collect();
    let handle = Box::new(SarkitArchive {
        archive: Arc::new(archive),
        names,
    });
    // SAFETY: `out` is non-null and writable.
    unsafe { *out = Box::into_raw(handle) };
    SARKIT_OK
}

/// Frees an archive from `sarkit_archive_load`; engines made from it keep working.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_archive_free(archive: *mut SarkitArchive) {
    if !archive.is_null() {
        // SAFETY: the pointer came from `sarkit_archive_load` and is freed once.
        drop(unsafe { Box::from_raw(archive) });
    }
}

/// Number of sounds in the archive, or zero for null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_archive_sound_count(archive: *const SarkitArchive) -> u32 {
    // SAFETY: the caller gives a null or live archive.
    unsafe { archive.as_ref() }.map_or(0, |a| a.names.len() as u32)
}

/// Name of sound `index`, or null if it has none; the text lives as long as the archive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_archive_sound_name(
    archive: *const SarkitArchive,
    index: u32,
) -> *const c_char {
    // SAFETY: the caller gives a null or live archive.
    let Some(a) = (unsafe { archive.as_ref() }) else {
        return ptr::null();
    };
    match a.names.get(index as usize) {
        Some(Some(name)) => name.as_ptr(),
        _ => ptr::null(),
    }
}

/// Stores the kind of sound `index` in `*out`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_archive_sound_kind(
    archive: *const SarkitArchive,
    index: u32,
    out: *mut SarkitSoundKind,
) -> SarkitStatus {
    // SAFETY: the caller gives a null or live archive.
    let Some(a) = (unsafe { archive.as_ref() }) else {
        return null();
    };
    if out.is_null() {
        return null();
    }
    let Some(sound) = a.archive.sound(index) else {
        return fail(
            SARKIT_ERROR_NOT_FOUND,
            format!("no sound with index {index}"),
        );
    };
    let kind = match sound.kind() {
        SoundKind::Sequence => SARKIT_SOUND_SEQUENCE,
        SoundKind::Stream => SARKIT_SOUND_STREAM,
        SoundKind::Wave => SARKIT_SOUND_WAVE,
    };
    // SAFETY: `out` is non-null and writable.
    unsafe { *out = kind };
    SARKIT_OK
}

/// Stores the index of the sound called `name` in `*out`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_archive_find_sound(
    archive: *const SarkitArchive,
    name: *const c_char,
    out: *mut u32,
) -> SarkitStatus {
    // SAFETY: the caller gives a null or live archive.
    let Some(a) = (unsafe { archive.as_ref() }) else {
        return null();
    };
    if name.is_null() || out.is_null() {
        return null();
    }
    // SAFETY: `name` is a NUL-terminated string.
    let name = unsafe { CStr::from_ptr(name) };
    let found = name.to_str().ok().and_then(|n| a.archive.sound_by_name(n));
    let Some((index, _)) = found else {
        return fail(
            SARKIT_ERROR_NOT_FOUND,
            format!("no sound called {}", name.to_string_lossy()),
        );
    };
    // SAFETY: `out` is non-null and writable.
    unsafe { *out = index };
    SARKIT_OK
}

/// Default engine settings: 48 kHz, sinc interpolation and a hard clamp.
#[unsafe(no_mangle)]
pub extern "C" fn sarkit_config_default() -> SarkitConfig {
    let c = EngineConfig::default();
    SarkitConfig {
        sample_rate: c.sample_rate,
        voices: c.voices as u32,
        sounds: c.sounds as u32,
        master_gain: c.master_gain,
        interpolation: match c.interpolation {
            Interpolation::Sinc => SARKIT_INTERPOLATION_SINC,
            Interpolation::Linear => SARKIT_INTERPOLATION_LINEAR,
            Interpolation::Hardware => SARKIT_INTERPOLATION_HARDWARE,
            _ => SARKIT_INTERPOLATION_SINC,
        },
        master: match c.master {
            None => SARKIT_MASTER_NONE,
            Some(MasterMode::Limit) => SARKIT_MASTER_LIMIT,
            Some(MasterMode::Hard) => SARKIT_MASTER_HARD,
            Some(MasterMode::Tanh) => SARKIT_MASTER_TANH,
            Some(_) => SARKIT_MASTER_HARD,
        },
        seed: c.seed,
    }
}

fn engine_config(c: &SarkitConfig) -> Result<EngineConfig, SarkitStatus> {
    let interpolation = match c.interpolation {
        SARKIT_INTERPOLATION_SINC => Interpolation::Sinc,
        SARKIT_INTERPOLATION_LINEAR => Interpolation::Linear,
        SARKIT_INTERPOLATION_HARDWARE => Interpolation::Hardware,
        other => {
            return Err(fail(
                SARKIT_ERROR_INVALID_ARGUMENT,
                format!("unknown interpolation {other}"),
            ));
        }
    };
    let master = match c.master {
        SARKIT_MASTER_NONE => None,
        SARKIT_MASTER_LIMIT => Some(MasterMode::Limit),
        SARKIT_MASTER_HARD => Some(MasterMode::Hard),
        SARKIT_MASTER_TANH => Some(MasterMode::Tanh),
        other => {
            return Err(fail(
                SARKIT_ERROR_INVALID_ARGUMENT,
                format!("unknown master mode {other}"),
            ));
        }
    };
    if c.sample_rate == 0 || c.voices == 0 {
        return Err(fail(
            SARKIT_ERROR_INVALID_ARGUMENT,
            "sample rate and voices must be above zero",
        ));
    }
    let mut config = EngineConfig::default();
    config.sample_rate = c.sample_rate;
    config.voices = c.voices as usize;
    config.sounds = c.sounds as usize;
    config.master_gain = c.master_gain;
    config.interpolation = interpolation;
    config.master = master;
    config.seed = c.seed;
    Ok(config)
}

/// Makes a new engine for `archive` in `*out`; a null `config` means the defaults.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_new(
    archive: *const SarkitArchive,
    config: *const SarkitConfig,
    out: *mut *mut SarkitEngine,
) -> SarkitStatus {
    // SAFETY: the caller gives a null or live archive.
    let Some(a) = (unsafe { archive.as_ref() }) else {
        return null();
    };
    if out.is_null() {
        return null();
    }
    // SAFETY: the caller gives a null or readable config.
    let config = unsafe { config.as_ref() }
        .copied()
        .unwrap_or_else(|| sarkit_config_default());
    let config = match engine_config(&config) {
        Ok(c) => c,
        Err(status) => return status,
    };
    let engine = Box::new(SarkitEngine {
        engine: Engine::new(Arc::clone(&a.archive), config),
    });
    // SAFETY: `out` is non-null and writable.
    unsafe { *out = Box::into_raw(engine) };
    SARKIT_OK
}

/// Frees an engine from `sarkit_engine_new`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_free(engine: *mut SarkitEngine) {
    if !engine.is_null() {
        // SAFETY: the pointer came from `sarkit_engine_new` and is freed once.
        drop(unsafe { Box::from_raw(engine) });
    }
}

/// Runs `f` on a live engine, or does nothing for null.
unsafe fn with<R>(
    engine: *mut SarkitEngine,
    f: impl FnOnce(&mut Engine<Arc<SoundArchive>>) -> R,
) -> Option<R> {
    // SAFETY: the caller gives a null or live engine that no other call is using.
    unsafe { engine.as_mut() }.map(|e| f(&mut e.engine))
}

/// Starts sound `index` and stores its handle in `*out`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_play(
    engine: *mut SarkitEngine,
    index: u32,
    out: *mut SarkitHandle,
) -> SarkitStatus {
    if out.is_null() {
        return null();
    }
    // SAFETY: passed on from the caller.
    match unsafe { with(engine, |e| e.play(index)) } {
        None => null(),
        Some(Err(e)) => fail(SARKIT_ERROR_PLAY_FAILED, e),
        Some(Ok(h)) => {
            // SAFETY: `out` is non-null and writable.
            unsafe { *out = h.to_raw() };
            SARKIT_OK
        }
    }
}

/// Stops a sound, fading out over `fade_ms` milliseconds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_stop(
    engine: *mut SarkitEngine,
    handle: SarkitHandle,
    fade_ms: u32,
) {
    // SAFETY: passed on from the caller.
    unsafe { with(engine, |e| e.stop(Handle::from_raw(handle), fade_ms)) };
}

/// Stops every sound at once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_stop_all(engine: *mut SarkitEngine) {
    // SAFETY: passed on from the caller.
    unsafe { with(engine, |e| e.stop_all()) };
}

/// Holds a sound where it is.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_pause(engine: *mut SarkitEngine, handle: SarkitHandle) {
    // SAFETY: passed on from the caller.
    unsafe { with(engine, |e| e.pause(Handle::from_raw(handle))) };
}

/// Carries on a paused sound.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_resume(engine: *mut SarkitEngine, handle: SarkitHandle) {
    // SAFETY: passed on from the caller.
    unsafe { with(engine, |e| e.resume(Handle::from_raw(handle))) };
}

/// What the sound behind `handle` is doing; null engines report stopped.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_state(
    engine: *mut SarkitEngine,
    handle: SarkitHandle,
) -> SarkitSoundState {
    // SAFETY: passed on from the caller.
    match unsafe { with(engine, |e| e.state(Handle::from_raw(handle))) } {
        Some(SoundState::Playing) => SARKIT_STATE_PLAYING,
        Some(SoundState::Paused) => SARKIT_STATE_PAUSED,
        Some(SoundState::Stopped) | None => SARKIT_STATE_STOPPED,
    }
}

/// Sets the linear volume of a sound, where 1 is unchanged.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_set_volume(
    engine: *mut SarkitEngine,
    handle: SarkitHandle,
    volume: f32,
) {
    // SAFETY: passed on from the caller.
    unsafe { with(engine, |e| e.set_volume(Handle::from_raw(handle), volume)) };
}

/// Sets the pitch ratio of a sound, where 2 is an octave up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_set_pitch(
    engine: *mut SarkitEngine,
    handle: SarkitHandle,
    pitch: f32,
) {
    // SAFETY: passed on from the caller.
    unsafe { with(engine, |e| e.set_pitch(Handle::from_raw(handle), pitch)) };
}

/// Sets the pan of a sound from -1 (left) to 1 (right).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_set_pan(
    engine: *mut SarkitEngine,
    handle: SarkitHandle,
    pan: f32,
) {
    // SAFETY: passed on from the caller.
    unsafe { with(engine, |e| e.set_pan(Handle::from_raw(handle), pan)) };
}

/// Sets how fast a sequence runs, where 2 is twice as fast.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_set_tempo_ratio(
    engine: *mut SarkitEngine,
    handle: SarkitHandle,
    ratio: f32,
) {
    // SAFETY: passed on from the caller.
    unsafe {
        with(engine, |e| {
            e.set_tempo_ratio(Handle::from_raw(handle), ratio)
        })
    };
}

/// Sets a linear volume on the tracks of a sequence whose bits are set in `tracks`, where bit `n` is track `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_set_track_volume(
    engine: *mut SarkitEngine,
    handle: SarkitHandle,
    tracks: u32,
    volume: f32,
) {
    // SAFETY: passed on from the caller.
    unsafe {
        with(engine, |e| {
            e.set_track_volume(Handle::from_raw(handle), tracks, volume)
        })
    };
}

/// Sets how many sounds player `player` may play at once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_set_player_limit(
    engine: *mut SarkitEngine,
    player: u32,
    limit: u32,
) {
    // SAFETY: passed on from the caller.
    unsafe { with(engine, |e| e.set_player_limit(player as usize, limit)) };
}

fn stored(found: Option<Option<i16>>, out: *mut i16) -> SarkitStatus {
    match found {
        None => null(),
        Some(None) => fail(SARKIT_ERROR_NOT_FOUND, "no such variable"),
        Some(Some(v)) => {
            // SAFETY: the callers check that `out` is non-null and writable.
            unsafe { *out = v };
            SARKIT_OK
        }
    }
}

fn written(done: Option<bool>) -> SarkitStatus {
    match done {
        None => null(),
        Some(false) => fail(SARKIT_ERROR_NOT_FOUND, "no such variable"),
        Some(true) => SARKIT_OK,
    }
}

/// Stores player variable `index` (0 to 15) of a sequence in `*out`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_variable(
    engine: *mut SarkitEngine,
    handle: SarkitHandle,
    index: u32,
    out: *mut i16,
) -> SarkitStatus {
    if out.is_null() {
        return null();
    }
    // SAFETY: passed on from the caller.
    let found = unsafe {
        with(engine, |e| {
            e.variable(Handle::from_raw(handle), index as usize)
        })
    };
    stored(found, out)
}

/// Sets player variable `index` (0 to 15) of a sequence.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_set_variable(
    engine: *mut SarkitEngine,
    handle: SarkitHandle,
    index: u32,
    value: i16,
) -> SarkitStatus {
    // SAFETY: passed on from the caller.
    written(unsafe {
        with(engine, |e| {
            e.set_variable(Handle::from_raw(handle), index as usize, value)
        })
    })
}

/// Stores global variable `index` (0 to 15) in `*out`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_global_variable(
    engine: *mut SarkitEngine,
    index: u32,
    out: *mut i16,
) -> SarkitStatus {
    if out.is_null() {
        return null();
    }
    // SAFETY: passed on from the caller.
    let found = unsafe { with(engine, |e| e.global_variable(index as usize)) };
    stored(found, out)
}

/// Sets global variable `index` (0 to 15), shared by every sequence.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_set_global_variable(
    engine: *mut SarkitEngine,
    index: u32,
    value: i16,
) -> SarkitStatus {
    // SAFETY: passed on from the caller.
    written(unsafe { with(engine, |e| e.set_global_variable(index as usize, value)) })
}

/// Fills `out` with the next `frames` frames of interleaved stereo audio, which is `2 * frames` floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sarkit_engine_render(
    engine: *mut SarkitEngine,
    out: *mut f32,
    frames: usize,
) -> SarkitStatus {
    let Some(len) = frames.checked_mul(2) else {
        return fail(SARKIT_ERROR_INVALID_ARGUMENT, "too many frames");
    };
    if engine.is_null() || (out.is_null() && len > 0) {
        return null();
    }
    if len == 0 {
        return SARKIT_OK;
    }
    // SAFETY: the caller gives `2 * frames` writable floats at `out`.
    let buf = unsafe { std::slice::from_raw_parts_mut(out, len) };
    // SAFETY: passed on from the caller.
    unsafe { with(engine, |e| e.render(buf)) };
    SARKIT_OK
}
