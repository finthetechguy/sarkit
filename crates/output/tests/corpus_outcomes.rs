//! Every sound of every corpus archive renders, or fails for a known reason.

use std::collections::BTreeMap;

use sarkit_engine::render::{RenderOptions, render_sound_with};
use sarkit_format::{SoundArchive, SoundKind};
use sarkit_output::DirSource;
use sarkit_testkit::{archives, require_corpus};

/// Why a sound did not render, from its error text, or `None` for an unknown reason.
fn reason(error: &str) -> Option<&'static str> {
    if error.starts_with("missing external file") {
        Some("external file missing")
    } else if error.contains("has no data in the archive") {
        Some("no data in the archive")
    } else if error.contains("AAC streams are not supported") {
        Some("AAC not supported")
    } else {
        None
    }
}

#[test]
fn every_sound_renders_or_gives_a_reason() {
    let dir = require_corpus!();
    let mut options = RenderOptions::default();
    options.seconds = 0.05;
    let mut counts: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    let mut unknown = Vec::new();
    for path in archives(&dir) {
        let Ok(ar) = SoundArchive::from_bytes(&std::fs::read(&path).unwrap()) else {
            continue;
        };
        for index in 0..ar.info().sounds.len() as u32 {
            let kind = match ar.sound(index).unwrap().kind() {
                SoundKind::Sequence => "sequence",
                SoundKind::Stream => "stream",
                SoundKind::Wave => "wave",
            };
            let files = Box::new(DirSource::beside(&path));
            let outcome = match render_sound_with(&ar, index, &options, Some(files)) {
                Ok(_) => "rendered",
                Err(e) => {
                    let text = e.to_string();
                    reason(&text).unwrap_or_else(|| {
                        unknown.push(format!("{} sound {index}: {text}", path.display()));
                        "other"
                    })
                }
            };
            *counts.entry((kind, outcome)).or_default() += 1;
        }
    }
    for ((kind, outcome), n) in &counts {
        eprintln!("{kind:>8} {outcome:<24} {n}");
    }
    for u in &unknown {
        eprintln!("  {u}");
    }
    assert!(
        unknown.is_empty(),
        "{} sounds failed for another reason",
        unknown.len()
    );
    assert!(
        counts
            .keys()
            .any(|&(k, o)| k == "stream" && o == "external file missing")
    );
}
