//! The `play` command.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sarkit_format::SoundArchive;
use sarkit_output::Output;

use crate::render::{Engine, Seed, Tracks, sequence_user_param, sound_index};

/// Plays `sound`, of any kind, on the default output device until it ends or Ctrl-C is pressed.
pub(crate) fn run(
    archive: &SoundArchive,
    path: &Path,
    sound: &str,
    engine: &Engine,
    tracks: &Tracks,
    seed: Option<Seed>,
) -> Result<String, String> {
    let index = sound_index(archive, sound)?;
    let mut options = engine.options(archive);
    options.note_mask = tracks.mask(sequence_user_param(archive, index))?;
    if let Some(Seed(s)) = seed {
        options.seed = s;
    }
    options.sample_rate = sarkit_output::device_rate().map_err(|e| e.to_string())?;
    let files = Box::new(sarkit_output::DirSource::beside(path));
    let live = sarkit_engine::render::live_sound_with(archive, index, &options, Some(files))
        .map_err(|e| e.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed)).map_err(|e| e.to_string())?;
    let output = Output::start(|_| live).map_err(|e| e.to_string())?;
    eprintln!(
        "playing {sound} at {} Hz, Ctrl-C to stop",
        output.sample_rate()
    );
    while !output.ended() && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let interrupted = stop.load(Ordering::Relaxed);
    if interrupted {
        drop(output);
    } else {
        output.finish();
    }
    Ok(if interrupted {
        "stopped\n"
    } else {
        "finished\n"
    }
    .to_string())
}
