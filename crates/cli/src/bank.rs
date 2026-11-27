//! `bank`: a bank file as TOML text, or TOML text as a bank file.

use std::path::Path;

use sarkit_convert::bank_toml::{from_toml, to_toml};
use sarkit_format::bnk::Bank;

/// Runs `bank` and returns a summary line.
pub(crate) fn run(file: &Path, out: &Path) -> Result<String, String> {
    let to_text = out
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"));
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let (bank, data) = if to_text {
        let bank = Bank::from_bytes(&bytes).map_err(|e| format!("{}: {e}", file.display()))?;
        let text = to_toml(&bank);
        (bank, text.into_bytes())
    } else {
        let text = String::from_utf8(bytes)
            .map_err(|_| format!("{}: the text is not UTF-8", file.display()))?;
        let bank = from_toml(&text).map_err(|e| format!("{}: {e}", file.display()))?;
        let data = bank
            .to_bytes()
            .map_err(|e| format!("{}: {e}", out.display()))?;
        (bank, data)
    };
    std::fs::write(out, &data).map_err(|e| format!("{}: {e}", out.display()))?;
    let instruments = bank.instruments.items.len();
    Ok(format!(
        "{}: {} bytes, {instruments} instrument{}, {} wave{}\n",
        out.display(),
        data.len(),
        if instruments == 1 { "" } else { "s" },
        bank.waves.len(),
        if bank.waves.len() == 1 { "" } else { "s" },
    ))
}
