//! The `play` command.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sarkit_format::SoundArchive;
use sarkit_output::Output;

use crate::render::{Engine, Seed, Tracks, sequence_index};

/// Plays sequence `sound` on the default output device until it ends or Ctrl-C is pressed.
pub(crate) fn run(
    archive: &SoundArchive,
    sound: &str,
    engine: &Engine,
    tracks: &Tracks,
    seed: Option<Seed>,
) -> Result<String, String> {
    let index = sequence_index(archive, sound)?;
    let mut options = engine.options();
    options.note_mask = tracks.mask()?;
    if let Some(Seed(s)) = seed {
        options.seed = s;
    }
    options.sample_rate = sarkit_output::device_rate().map_err(|e| e.to_string())?;
    let live = sarkit_engine::live_sound(archive, index, &options).map_err(|e| e.to_string())?;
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
