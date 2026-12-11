//! CLI smoke for `motif-plugin-host --scan` (empty dir; no Wine / no real plugins).

use std::fs;
use std::process::Command;

#[test]
fn motif_plugin_host_scan_empty_dir_prints_json() {
    let exe = env!("CARGO_BIN_EXE_motif-plugin-host");
    let dir = std::env::temp_dir().join(format!("motif-plugin-host-scan-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("temp scan dir");

    let output = Command::new(exe)
        .arg("--scan")
        .arg(&dir)
        .output()
        .expect("spawn motif-plugin-host");
    let _ = fs::remove_dir_all(&dir);

    assert!(
        output.status.success(),
        "helper failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("utf-8 stdout");
    let report =
        motif::engine::plugins::parse_scan_helper_json(stdout.trim()).expect("parse helper json");
    assert!(report.entries.is_empty());
    assert!(report.errors.is_empty());
}

#[test]
fn motif_plugin_host_scan_requires_a_path() {
    let exe = env!("CARGO_BIN_EXE_motif-plugin-host");
    let output = Command::new(exe)
        .arg("--scan")
        .output()
        .expect("spawn motif-plugin-host");
    assert!(!output.status.success());
}
