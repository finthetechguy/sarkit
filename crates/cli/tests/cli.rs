//! Runs the `sarkit` binary on the synthetic archive.

use std::path::PathBuf;
use std::process::Command;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/synthetic/synthetic.bcsar")
}

fn run(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_sarkit"))
        .args(args)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

fn json(args: &[&str]) -> serde_json::Value {
    let (ok, out, err) = run(args);
    assert!(ok, "{err}");
    serde_json::from_str(&out).unwrap()
}

#[test]
fn info() {
    let path = fixture();
    let path = path.to_str().unwrap();
    let v = json(&["info", "--json", path]);
    assert_eq!(v["format"], "CSAR");
    assert_eq!(v["version"], "2.0.0");
    assert_eq!(v["sounds"]["sequence"], 1);
    assert_eq!(v["files"]["internal"], 3);
    let (ok, text, _) = run(&["info", path]);
    assert!(ok && text.contains("sounds         1 (1 sequence, 0 wave, 0 stream)"));
}

#[test]
fn list() {
    let path = fixture();
    let path = path.to_str().unwrap();
    let v = json(&["list", "--json", path]);
    let s = &v["sounds"][0];
    assert_eq!(s["name"], "SEQ_SHORT");
    assert_eq!(s["kind"], "sequence");
    assert_eq!(s["file_id"], 0);
    assert_eq!(s["start_offset"], 0);
    assert_eq!(s["banks"], serde_json::json!([0]));
    assert_eq!(v["counts"]["files"], 3);
    let (ok, text, _) = run(&["list", path]);
    assert!(ok && text.contains("SEQ_SHORT"));
}

#[test]
fn tree() {
    let path = fixture();
    let path = path.to_str().unwrap();
    let v = json(&["tree", "--json", "--sound", "SEQ_SHORT", path]);
    let bank = &v[0]["banks"][0];
    assert_eq!(bank["name"], "BANK_SINE");
    assert_eq!(bank["file"]["id"], 1);
    assert_eq!(bank["wave_archives"][0]["file"]["id"], 2);
    let (ok, text, _) = run(&["tree", path]);
    assert!(ok);
    assert_eq!(
        text,
        "0 SEQ_SHORT  sequence  file 0\n  bank 0 BANK_SINE  file 1\n    wave archive 0 -  file 2\n"
    );
}

#[test]
fn errors() {
    let (ok, _, err) = run(&["list", "no-such-file.bcsar"]);
    assert!(!ok && err.starts_with("error: no-such-file.bcsar"));
    let path = fixture();
    let (ok, _, err) = run(&["tree", "--sound", "NOPE", path.to_str().unwrap()]);
    assert!(!ok && err.contains("no sound named `NOPE`"));
}
