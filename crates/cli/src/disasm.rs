//! `disasm`: a sequence sound as text MML.

use sarkit_convert::mml::disassemble;
use sarkit_format::{Sequence, SoundArchive};

/// Runs `disasm` and returns the listing.
pub(crate) fn run(archive: &SoundArchive, name: &str, from: Option<u32>) -> Result<String, String> {
    let (_, sound) = archive
        .sound_by_name(name)
        .ok_or_else(|| format!("no sound named `{name}`"))?;
    let info = sound
        .sequence()
        .ok_or_else(|| format!("`{name}` is not a sequence sound"))?;
    let data = archive
        .file_data(sound.file_id)
        .map_err(|e| format!("file {} of `{name}`: {e}", sound.file_id))?;
    let seq = Sequence::from_bytes(data).map_err(|e| format!("file {}: {e}", sound.file_id))?;
    let labels: Vec<(u32, &str)> = seq
        .labels
        .iter()
        .filter_map(|l| Some((l.offset, l.name_str()?)))
        .collect();
    let start = from.unwrap_or_else(|| info.start_offset());
    if start as usize >= seq.data().len() {
        return Err(format!(
            "offset 0x{start:x} is past the end of the sequence data"
        ));
    }
    let listing = disassemble(seq.data(), seq.data_endian(), start, name, &labels);
    for p in &listing.problems {
        eprintln!("warning: {p}");
    }
    Ok(listing.text)
}
