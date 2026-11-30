//! `bank`: a bank file as TOML text, TOML text as a bank file, or a SoundMaker XML bank or a
//! SoundFont as a bank file and its wave archive.

use std::path::Path;

use sarkit_convert::bank_toml::{from_toml, to_toml};
use sarkit_convert::bank_xml::{WaveTable, read_bank};
use sarkit_convert::sf2_import::{ImportOptions, import};
use sarkit_format::bnk::Bank;
use sarkit_format::common::ItemId;
use sarkit_format::wav::Codec;

/// Runs `bank` and returns a summary line.
pub(crate) fn run(
    file: &Path,
    out: &Path,
    waves: Option<&Path>,
    archive: u32,
    codec: Codec,
) -> Result<String, String> {
    let to_text = out
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"));
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let at = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
    let text = std::str::from_utf8(&bytes)
        .ok()
        .map(|t| t.trim_start_matches('\u{feff}'));
    let mut summary = String::new();
    let write_waves = |path: &Path, data: &[u8], count: usize| -> Result<String, String> {
        std::fs::write(path, data).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(format!(
            "{}: {} bytes, {count} waves\n",
            path.display(),
            data.len()
        ))
    };
    let soundfont = bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"sfbk";
    let bank = match text {
        _ if soundfont => {
            let mut options = ImportOptions::default();
            options.archive = ItemId(archive);
            options.codec = codec;
            let imported = import(&bytes, &options).map_err(|e| at(&e))?;
            for w in &imported.warnings {
                eprintln!("warning: {w}");
            }
            if let Some(path) = waves {
                let data = imported.waves.to_bytes().map_err(|e| at(&e))?;
                summary = write_waves(path, &data, imported.waves.waves.len())?;
            }
            imported.bank
        }
        Some(t) if t.trim_start().starts_with('<') => {
            let mut table = WaveTable::new(ItemId(archive));
            let dir = file.parent().unwrap_or(Path::new("."));
            let bank = read_bank(t, dir, &mut table).map_err(|e| at(&e))?;
            if let Some(path) = waves {
                let archive = table.build().map_err(|e| at(&e))?;
                let data = archive.to_bytes().map_err(|e| at(&e))?;
                summary = write_waves(path, &data, table.sources.len())?;
            }
            bank
        }
        _ if waves.is_some() => {
            return Err("--waves needs a SoundMaker XML bank or a SoundFont".into());
        }
        _ if to_text => Bank::from_bytes(&bytes).map_err(|e| at(&e))?,
        Some(t) => from_toml(t).map_err(|e| at(&e))?,
        None => return Err(format!("{}: the text is not UTF-8", file.display())),
    };
    let data = if to_text {
        to_toml(&bank).into_bytes()
    } else {
        bank.to_bytes()
            .map_err(|e| format!("{}: {e}", out.display()))?
    };
    std::fs::write(out, &data).map_err(|e| format!("{}: {e}", out.display()))?;
    let instruments = bank.instruments.items.len();
    Ok(format!(
        "{}: {} bytes, {instruments} instrument{}, {} wave{}\n{summary}",
        out.display(),
        data.len(),
        if instruments == 1 { "" } else { "s" },
        bank.waves.len(),
        if bank.waves.len() == 1 { "" } else { "s" },
    ))
}
