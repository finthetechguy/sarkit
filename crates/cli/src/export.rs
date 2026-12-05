//! The `export` command: a sequence as MIDI, and its banks as a matching SoundFont.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use sarkit_convert::midi::{self, MidiOptions};
use sarkit_convert::sf2::{self, Sf2Meta};
use sarkit_engine::bank::{BankSelection, ResolvedBank, sequence_banks};
use sarkit_engine::seq::{DEFAULT_SEED, note_mask_from_track_mask};
use sarkit_format::SoundArchive;
use sarkit_format::seq::Sequence;

use crate::render::{Seed, Tracks, sequence_index};

/// Options of `export`.
#[derive(Debug, clap::Args)]
pub(crate) struct Options {
    /// MIDI file to write.
    #[arg(long)]
    midi: Option<PathBuf>,
    /// SoundFont file to write.
    #[arg(long)]
    sf2: Option<PathBuf>,
    /// Write both `BASE.mid` and `BASE.sf2`.
    #[arg(short = 'o', long = "out", value_name = "BASE")]
    base: Option<PathBuf>,
    /// 1 marks the loop with `[` and `]`; more unrolls it that many times.
    #[arg(long, default_value_t = 1)]
    loops: u32,
    /// Keep plain programs only, with track envelope and LFO settings written as controls and text.
    #[arg(long)]
    pure: bool,
    /// SMF format, 0 or 1.
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u16).range(0..=1))]
    midi_format: u16,
    /// Ticks per quarter note, a multiple of the sequence timebase.
    #[arg(long)]
    ppq: Option<u32>,
    /// Also write surround pan commands as text.
    #[arg(long)]
    midi_verbose: bool,
    /// Longest capture in seconds for a sequence that does not loop.
    #[arg(long, default_value_t = 600.0)]
    secs: f64,
    /// Load every bank the sequence lists. By default they are all loaded only for a sequence that has a
    /// `bank_select` command, and otherwise only the first.
    #[arg(long)]
    all_banks: bool,
    /// Size of the voice pool.
    #[arg(long, default_value_t = 64)]
    voices: usize,
    #[command(flatten)]
    tracks: Tracks,
    /// Seed of random arguments, such as `42` or `0x1234`, or `time`.
    #[arg(long)]
    seed: Option<Seed>,
}

fn with_extension(base: &Path, ext: &str) -> PathBuf {
    let mut s = base.as_os_str().to_os_string();
    s.push(ext);
    PathBuf::from(s)
}

/// Exports sequence `sound` of the archive at `path`.
pub(crate) fn run(
    archive: &SoundArchive,
    path: &Path,
    sound: &str,
    o: &Options,
) -> Result<String, String> {
    let (mut midi_path, mut sf2_path) = (o.midi.clone(), o.sf2.clone());
    if let Some(base) = &o.base {
        midi_path = Some(with_extension(base, ".mid"));
        sf2_path = Some(with_extension(base, ".sf2"));
    }
    if midi_path.is_none() && sf2_path.is_none() {
        return Err("nothing to write: pass `--midi`, `--sf2` or `-o`".into());
    }
    let index = sequence_index(archive, sound)?;
    let (_, info) = archive
        .sound_by_name(sound)
        .ok_or_else(|| format!("no sound named `{sound}`"))?;
    let seq_info = archive
        .sequence(index)
        .ok_or_else(|| format!("`{sound}` is not a sequence sound"))?;
    let bytes = archive
        .stored_file(info.file_id)
        .map_err(|e| format!("sequence file: {e}"))?;
    let seq = Sequence::from_bytes(bytes).map_err(|e| format!("sequence file: {e}"))?;
    let selection = if o.all_banks {
        BankSelection::All
    } else {
        BankSelection::Used.for_sequence(
            seq.data(),
            seq_info.start_offset() as usize,
            seq.data_endian(),
        )
    };
    let ids = sequence_banks(seq_info, selection);
    if ids.is_empty() {
        return Err(format!("`{sound}` references no bank"));
    }
    let bank = ResolvedBank::resolve(archive, &ids).map_err(|e| e.to_string())?;
    let mut options = MidiOptions::default();
    options.loops = o.loops.max(1);
    options.max_seconds = o.secs;
    options.seed = o.seed.map_or(DEFAULT_SEED, |Seed(s)| s);
    options.note_mask = o
        .tracks
        .mask()?
        .unwrap_or_else(|| note_mask_from_track_mask(info.track_mask()));
    options.voices = o.voices;
    options.format = o.midi_format;
    options.ppq = o.ppq.unwrap_or(0);
    options.variants = !o.pure;
    options.verbose_text = o.midi_verbose;
    options.name = sound.to_string();
    // The sequence is captured even for a SoundFont alone, so files written separately still match.
    let m = midi::export(
        seq.data(),
        seq.data_endian(),
        &bank,
        seq_info.start_offset(),
        &options,
    )
    .map_err(|e| e.to_string())?;
    let mut out = String::new();
    for (preset, versions) in &m.drum_conflicts {
        eprintln!(
            "warning: channel 10 plays {versions} versions of preset {preset}; GM players use the most frequent one for all"
        );
    }
    if m.variant_overflow {
        eprintln!(
            "warning: too many envelope and LFO variants for MIDI bank numbers; some notes use the plain program"
        );
    }
    if let Some(p) = &midi_path {
        std::fs::write(p, &m.bytes).map_err(|e| format!("{}: {e}", p.display()))?;
        let _ = write!(
            out,
            "{}: format {}, {} tracks, {} notes, {} ticks, ppq {}",
            p.display(),
            m.format,
            m.tracks,
            m.notes,
            m.ticks,
            m.division
        );
        if let Some((s, e)) = m.loop_marks {
            let _ = write!(out, ", loop {s}..{e}");
        } else if let Some(n) = m.unrolled {
            let _ = write!(out, ", {n} loops unrolled");
        }
        if !m.plan.variants.is_empty() {
            let _ = write!(out, ", {} preset variants", m.plan.variants.len());
        }
        if m.text_events > 0 {
            let _ = write!(out, ", {} MML text events", m.text_events);
        }
        out.push('\n');
        if m.omitted_surround > 0 {
            let _ = writeln!(
                out,
                "  {} surround pan 0xD7 commands left out; `--midi-verbose` keeps them as text",
                m.omitted_surround
            );
        }
    }
    if let Some(p) = &sf2_path {
        let names: Vec<&str> = ids.iter().filter_map(|&id| archive.name(id)).collect();
        let name = if names.is_empty() {
            sound.to_string()
        } else {
            names.join("+")
        };
        let meta = Sf2Meta {
            comment: format!("Exported by sarkit from {} ({name})", path.display()),
            name,
            software: "sarkit".into(),
        };
        let s = sf2::write(&bank, &meta, Some(&m.plan)).map_err(|e| e.to_string())?;
        std::fs::write(p, &s.bytes).map_err(|e| format!("{}: {e}", p.display()))?;
        let _ = write!(
            out,
            "{}: {} presets, {} instruments, {} samples",
            p.display(),
            s.presets,
            s.instruments,
            s.samples
        );
        if s.variants > 0 {
            let _ = write!(out, ", {} override variants", s.variants);
        }
        if s.aliases > 0 {
            let _ = write!(out, ", {} GM drum aliases", s.aliases);
        }
        if s.dropped_regions > 0 {
            let _ = write!(
                out,
                ", {} regions without a sample left out",
                s.dropped_regions
            );
        }
        out.push('\n');
    }
    Ok(out)
}
