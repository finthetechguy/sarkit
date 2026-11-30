//! C and Rust files that name the item IDs of an archive, so game code can use constants.

use sarkit_format::ItemId;
use sarkit_format::common::item_type;
use sarkit_format::sar::ArchiveItems;

use crate::compile::{BuildError, err};

/// A named item: its name, kind and item ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdEntry {
    /// The item's name.
    pub name: String,
    /// What kind of item it is, such as `"sound"`.
    pub kind: &'static str,
    /// The item ID: the item type in the top 8 bits and the index below.
    pub id: ItemId,
}

/// Every named item of `items`, table by table.
pub fn entries(items: &ArchiveItems) -> Vec<IdEntry> {
    let mut out = Vec::new();
    let mut add = |kind: &'static str, ty: u8, names: Vec<Option<&String>>| {
        for (i, name) in names.into_iter().enumerate() {
            if let Some(name) = name {
                out.push(IdEntry {
                    name: name.clone(),
                    kind,
                    id: ItemId::new(ty, i as u32),
                });
            }
        }
    };
    add(
        "sound",
        item_type::SOUND,
        items.sounds.iter().map(|n| n.name.as_ref()).collect(),
    );
    add(
        "sound set",
        item_type::SOUND_GROUP,
        items.sound_groups.iter().map(|n| n.name.as_ref()).collect(),
    );
    add(
        "bank",
        item_type::BANK,
        items.banks.iter().map(|n| n.name.as_ref()).collect(),
    );
    add(
        "wave archive",
        item_type::WAVE_ARCHIVE,
        items
            .wave_archives
            .iter()
            .map(|n| n.name.as_ref())
            .collect(),
    );
    add(
        "group",
        item_type::GROUP,
        items.groups.iter().map(|n| n.name.as_ref()).collect(),
    );
    add(
        "player",
        item_type::PLAYER,
        items.players.iter().map(|n| n.name.as_ref()).collect(),
    );
    out
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn check_names(entries: &[IdEntry]) -> Result<(), String> {
    let bad: Vec<&str> = entries
        .iter()
        .filter(|e| !is_identifier(&e.name))
        .map(|e| e.name.as_str())
        .collect();
    match bad.is_empty() {
        true => Ok(()),
        false => Err(format!(
            "these names cannot be used as constants, as they are not letters, digits and `_` with no digit first: {}",
            bad.join(", ")
        )),
    }
}

fn guard(archive: &str) -> String {
    let name: String = archive
        .chars()
        .map(|c| match c.is_ascii_alphanumeric() {
            true => c.to_ascii_uppercase(),
            false => '_',
        })
        .collect();
    format!("SARKIT_IDS_{name}_H")
}

/// A C header with a `#define` for each named item of `items`; `archive` names the archive in the comment.
pub fn c_header(items: &ArchiveItems, archive: &str) -> Result<String, BuildError> {
    let entries = entries(items);
    check_names(&entries).map_err(err)?;
    let guard = guard(archive);
    let mut out = format!(
        "/* Item IDs of {archive}, written by sarkit. The index of an item is its lowest 24 bits. */\n\n#ifndef {guard}\n#define {guard}\n"
    );
    let mut last = "";
    for e in &entries {
        if e.kind != last {
            out.push_str(&format!("\n/* {}s */\n", e.kind));
            last = e.kind;
        }
        out.push_str(&format!("#define {} 0x{:08x}u\n", e.name, e.id.0));
    }
    out.push_str(&format!("\n#endif /* {guard} */\n"));
    Ok(out)
}

/// A Rust file with a `pub const` for each named item of `items`; `archive` names the archive in the comment.
pub fn rust_consts(items: &ArchiveItems, archive: &str) -> Result<String, BuildError> {
    let entries = entries(items);
    check_names(&entries).map_err(err)?;
    let mut out = format!(
        "// Item IDs of {archive}, written by sarkit. The index of an item is its lowest 24 bits.\n"
    );
    let mut last = "";
    for e in &entries {
        if e.kind != last {
            out.push_str(&format!("\n// {}s\n", e.kind));
            last = e.kind;
        }
        if e.name.chars().any(|c| c.is_ascii_lowercase()) {
            out.push_str("#[allow(non_upper_case_globals)]\n");
        }
        let hex = format!("{:08x}", e.id.0);
        out.push_str(&format!(
            "pub const {}: u32 = 0x{}_{};\n",
            e.name,
            &hex[..4],
            &hex[4..]
        ));
    }
    Ok(out)
}
