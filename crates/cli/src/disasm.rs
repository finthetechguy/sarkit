//! `disasm`: a sequence as text MML, and `asm`: text MML as a sequence file.

use std::path::{Path, PathBuf};

use sarkit_convert::asm::{assemble as assemble_text, decode_text};
use sarkit_convert::mml::{disassemble, listing};
use sarkit_format::{FileKind, Sequence, SoundArchive};

/// Runs `disasm` and returns the listing.
pub(crate) fn run(
    path: &Path,
    groups: &[PathBuf],
    name: Option<&str>,
    from: Option<u32>,
    whole: bool,
) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let magic = bytes.get(..4).and_then(|m| <[u8; 4]>::try_from(m).ok());
    if magic.and_then(FileKind::from_magic) == Some(FileKind::Sequence) {
        if name.is_some() || from.is_some() {
            return Err("a `.bcseq` file is always listed whole, with no sound or `--from`".into());
        }
        let seq = Sequence::from_bytes(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        return Ok(listing(&seq));
    }
    let mut archive =
        SoundArchive::from_bytes(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    for g in groups {
        sarkit_build::groups::load_file(&mut archive, g).map_err(|e| e.to_string())?;
    }
    let dir = path.parent().unwrap_or(Path::new("."));
    sarkit_build::groups::load_dir(&mut archive, dir).map_err(|e| e.to_string())?;
    let name = name.ok_or("name a sequence sound of the archive")?;
    let (_, sound) = archive
        .sound_by_name(name)
        .ok_or_else(|| format!("no sound named `{name}`"))?;
    let info = sound
        .sequence()
        .ok_or_else(|| format!("`{name}` is not a sequence sound"))?;
    let data = archive
        .stored_file(sound.file_id)
        .map_err(|e| format!("file {} of `{name}`: {e}", sound.file_id))?;
    let seq = Sequence::from_bytes(data).map_err(|e| format!("file {}: {e}", sound.file_id))?;
    if whole {
        return Ok(listing(&seq));
    }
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

/// Runs `asm` and returns a summary line.
pub(crate) fn assemble(file: &Path, out: &Path) -> Result<String, String> {
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let assembled =
        assemble_text(&decode_text(&bytes)).map_err(|e| format!("{}: {e}", file.display()))?;
    let data = assembled
        .to_sequence()
        .to_bytes()
        .map_err(|e| format!("{}: {e}", out.display()))?;
    std::fs::write(out, &data).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(format!(
        "{}: {} bytes, {} bytes of code, {} label{}\n",
        out.display(),
        data.len(),
        assembled.data.len(),
        assembled.labels.len(),
        if assembled.labels.len() == 1 { "" } else { "s" }
    ))
}
