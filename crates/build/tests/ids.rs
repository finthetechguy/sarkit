//! ID headers: the C and Rust files compile and give the archive's item IDs.

use std::fs;
use std::path::Path;
use std::process::Command;

use sarkit_build::ids::{c_header, entries, rust_consts};
use sarkit_build::{Cache, Project, build};
use sarkit_format::SoundArchive;
use sarkit_format::sar::ArchiveItems;

fn built() -> ArchiveItems {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/project");
    let project = Project::load(&dir.join("project.toml")).unwrap();
    let built = build(&project, &dir, &Cache::none()).unwrap();
    ArchiveItems::from_archive(&SoundArchive::from_bytes(&built.archive).unwrap()).unwrap()
}

/// Checks that each name has the ID the archive gives it, as one line per item.
fn checks(items: &ArchiveItems, line: impl Fn(&str, u32) -> String) -> String {
    let archive = SoundArchive::from_bytes(&items.build().unwrap().to_bytes().unwrap()).unwrap();
    let mut out = String::new();
    let all = entries(items);
    assert_eq!(all.len(), 12);
    for e in all {
        let id = archive.find(&e.name).expect("name in the string table");
        out.push_str(&line(&e.name, id.0));
        out.push('\n');
    }
    out
}

#[test]
fn c_header_compiles_and_matches() {
    let items = built();
    let header = c_header(&items, "demo.bcsar").unwrap();
    let dir = std::env::temp_dir().join(format!("sarkit-ids-c-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("ids.h"), &header).unwrap();
    let test = format!(
        "#include \"ids.h\"\n#include \"ids.h\"\n{}",
        checks(&items, |name, id| format!(
            "_Static_assert({name} == {id}u, \"{name}\");"
        ))
    );
    fs::write(dir.join("check.c"), test).unwrap();
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let Ok(out) = Command::new(&cc)
        .args(["-std=c11", "-Wall", "-Werror", "-fsyntax-only", "check.c"])
        .current_dir(&dir)
        .output()
    else {
        eprintln!("no C compiler `{cc}`, so the header was not compiled");
        return;
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rust_consts_compile_and_match() {
    let items = built();
    let consts = rust_consts(&items, "demo.bcsar").unwrap();
    let dir = std::env::temp_dir().join(format!("sarkit-ids-rs-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let test = format!(
        "#![deny(warnings)]\n{consts}\n{}",
        checks(&items, |name, id| format!(
            "const _: () = assert!({name} == {id});"
        ))
    );
    fs::write(dir.join("ids.rs"), test).unwrap();
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let out = Command::new(rustc)
        .args([
            "--edition",
            "2021",
            "--crate-type",
            "lib",
            "--emit",
            "metadata",
        ])
        .arg("-o")
        .arg(dir.join("ids.rmeta"))
        .arg(dir.join("ids.rs"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn names_that_are_not_identifiers_are_reported() {
    let mut items = built();
    items.sounds[1].name = Some("SE-BEEP".into());
    items.banks[0].name = Some("1BANK".into());
    let e = c_header(&items, "demo.bcsar").unwrap_err();
    assert!(e.message().ends_with("SE-BEEP, 1BANK"), "{e}");
    assert!(rust_consts(&items, "demo.bcsar").is_err());
}

#[test]
fn lower_case_names_still_compile_in_rust() {
    let mut items = built();
    items.sounds[1].name = Some("se_beep".into());
    let consts = rust_consts(&items, "demo.bcsar").unwrap();
    assert!(
        consts.contains("#[allow(non_upper_case_globals)]\npub const se_beep: u32 = 0x0100_0001;")
    );
}
