//! `census` reads every corpus archive and follows every sequence without problems.

use std::process::Command;

use sarkit_testkit::{files_with_ext, require_corpus};

#[test]
fn corpus_census() {
    let dir = require_corpus!();
    let out = Command::new(env!("CARGO_BIN_EXE_sarkit"))
        .args(["census", "--json"])
        .arg(&dir)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && stderr.is_empty(), "{stderr}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        v["archives"],
        files_with_ext(&dir, &["bcsar", "bfsar"]).len()
    );
    let rows = v["commands"].as_array().unwrap();
    for r in rows {
        assert!(!r["name"].as_str().unwrap().starts_with("cmd_"), "{r}");
        assert!(r["sites"].as_u64().unwrap() > 0);
    }
    let porta = rows.iter().find(|r| r["code"] == "0xc9").unwrap();
    eprintln!("{} sequences; porta {porta}", v["sequences"]);
}
