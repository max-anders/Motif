//! Sandbox slot round-trip against `motif-plugin-host --slot` (silent mock; no Wine).

#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use motif::engine::plugins::{CatalogEntry, EntryCategory, SandboxClient, MOCK_SILENT_UNIQUE_ID};
use motif::model::PluginFormat;

fn mock_entry() -> CatalogEntry {
    CatalogEntry {
        name: "Mock Silent".into(),
        vendor: "Motif".into(),
        unique_id: MOCK_SILENT_UNIQUE_ID.into(),
        format: PluginFormat::Clap,
        path: PathBuf::from("/tmp/motif-mock-silent"),
        accepts_midi: true,
        has_editor: false,
        category: EntryCategory::Instrument,
        version: 0,
        needs_sandbox: true,
    }
}

#[test]
fn motif_plugin_host_slot_mock_load_process_getstate() {
    std::env::set_var("MOTIF_PLUGIN_HOST", env!("CARGO_BIN_EXE_motif-plugin-host"));
    let state = b"RKST-host".to_vec();
    let mut client = SandboxClient::spawn(&mock_entry(), 48_000.0, Some(&state), false)
        .expect("spawn motif-plugin-host --slot");

    let mut handle = client.rt_handle();
    handle.push_note_on(64, 90, 0);
    let mut out_l = vec![0.0f32; 32];
    let mut out_r = vec![0.0f32; 32];
    handle.render_instrument(32, None, &mut out_l, &mut out_r);

    let deadline = Instant::now() + Duration::from_secs(2);
    while handle.child_complete_seq() < 1 {
        assert!(
            Instant::now() < deadline,
            "child never completed a process block"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    out_l.fill(0.0);
    out_r.fill(0.0);
    handle.render_instrument(32, None, &mut out_l, &mut out_r);

    let blob = client
        .save_state_blob(PluginFormat::Clap)
        .expect("GetState");
    assert_eq!(blob, state);
}

#[test]
fn killing_slot_child_is_detected() {
    std::env::set_var("MOTIF_PLUGIN_HOST", env!("CARGO_BIN_EXE_motif-plugin-host"));
    let mut client = SandboxClient::spawn(&mock_entry(), 48_000.0, None, false)
        .expect("spawn motif-plugin-host --slot");
    assert!(!client.child_exited());
    assert!(client.force_kill_child());
}

#[test]
fn motif_plugin_host_slot_open_editor_refused_for_silent_mock() {
    std::env::set_var("MOTIF_PLUGIN_HOST", env!("CARGO_BIN_EXE_motif-plugin-host"));
    let mut client = SandboxClient::spawn(&mock_entry(), 48_000.0, None, false)
        .expect("spawn motif-plugin-host --slot");
    assert!(!client.has_editor());
    let error = client
        .open_editor(
            "Mock",
            None,
            true,
            motif::engine::plugins::EditorCloseBinding::default(),
        )
        .expect_err("silent mock has no editor");
    assert!(
        error.to_ascii_lowercase().contains("no editor"),
        "unexpected error: {error}"
    );
}
