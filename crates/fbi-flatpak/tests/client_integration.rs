//! Integration tests against a fake `flatpak` executable (no real Flatpak).

#![allow(clippy::unwrap_used)]

use std::time::Duration;

use fbi_core::{AppId, FlatpakError, Installation};
use fbi_flatpak::{
    CancelToken, CommandSpec, EngineEvent, FlatpakClient, OutputStream, run_streaming,
};
use fbi_test_support::write_fake_flatpak;

fn write_script(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
    let path = dir.join("fake-flatpak");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[tokio::test]
async fn catalog_uses_explicit_scope_and_parses_rows() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("args.txt");
    let exe = write_script(
        dir.path(),
        &format!(
            "printf '%s\\n' \"$@\" > '{}'\n\
             printf 'org.gimp.GIMP\\tGIMP\\tImage editor\\n'\n\
             printf '%s\\n' '--evil.Remote'",
            output.display()
        ),
    );
    let client = FlatpakClient::with_exe(exe);
    let rows = client.catalog(&Installation::User).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].app_id.as_str(), "org.gimp.GIMP");
    assert_eq!(rows[0].name, "GIMP");
    let called = std::fs::read_to_string(&output).unwrap();
    let args: Vec<_> = called.lines().collect();
    assert_eq!(args[0], "--user");
    assert_eq!(args[1], "remote-ls");
    assert_eq!(args[2], "flathub");
    assert_eq!(args[3], "--app");
}

#[tokio::test]
async fn installed_rows_keep_installation_and_branch() {
    let dir = tempfile::tempdir().unwrap();
    let exe = write_script(
        dir.path(),
        "printf 'org.gimp.GIMP\\tGIMP\\t2.10\\tflathub\\tx86_64\\tstable\\n'",
    );
    let client = FlatpakClient::with_exe(exe);
    let rows = client.installed(&Installation::System).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].installation, Installation::System);
    assert_eq!(rows[0].arch, "x86_64");
    assert_eq!(rows[0].branch, "stable");
}

#[tokio::test]
async fn missing_remote_is_typed_error_with_hint() {
    let dir = tempfile::tempdir().unwrap();
    let exe = write_script(
        dir.path(),
        "printf 'error: remote flathub not found\\n' >&2\nexit 1",
    );
    let client = FlatpakClient::with_exe(exe);
    let error = client.catalog(&Installation::User).await.unwrap_err();
    assert!(matches!(error, FlatpakError::RemoteMissing { .. }));
    assert!(error.hint().unwrap().contains("remote-add"));
}

#[tokio::test]
async fn install_streams_output_and_builds_guarded_args() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("args.txt");
    let exe = write_script(
        dir.path(),
        &format!(
            "printf '%s\\n' \"$@\" > '{}'\n\
             printf 'Installing app\\n'\n\
             printf 'done\\n'",
            log.display()
        ),
    );
    let client = FlatpakClient::with_exe(exe);
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let ids = vec![AppId::parse("org.gimp.GIMP").unwrap()];
    let outcome = client
        .install(&Installation::User, &ids, Some(tx), CancelToken::new())
        .await
        .unwrap();
    let mut lines = Vec::new();
    while let Some(event) = rx.recv().await {
        if let EngineEvent::Line { text, stream } = event {
            assert_eq!(stream, OutputStream::Stdout);
            lines.push(text);
        }
    }
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(lines, vec!["Installing app", "done"]);
    let args = std::fs::read_to_string(&log).unwrap();
    let args: Vec<_> = args.lines().collect();
    assert_eq!(args[0], "--user");
    assert_eq!(args[1], "install");
    assert_eq!(args[2], "--assumeyes");
    assert_eq!(args[3], "--noninteractive");
    assert_eq!(args[4], "--");
    assert_eq!(args[5], "flathub");
    assert_eq!(args[6], "org.gimp.GIMP");
}

#[tokio::test]
async fn streaming_cancel_kills_child_promptly() {
    let dir = tempfile::tempdir().unwrap();
    let exe = write_fake_flatpak(dir.path(), "sleep 10").unwrap();
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        trigger.cancel();
    });
    let start = std::time::Instant::now();
    let outcome = run_streaming(
        CommandSpec::new(exe),
        None,
        cancel,
        None,
        Duration::from_millis(100),
    )
    .await
    .unwrap();
    assert!(outcome.cancelled);
    assert_eq!(outcome.exit_code, 130);
    assert!(start.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn missing_executable_catalog_errors_flatpak_missing() {
    let client = FlatpakClient::with_exe("/nonexistent/flatpak-binary");
    let error = client.catalog(&Installation::User).await.unwrap_err();
    assert!(matches!(error, FlatpakError::FlatpakMissing));
}

#[tokio::test]
async fn broken_signature_is_typed_and_repair_runs_delete_add_update() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("args.txt");
    let exe = write_script(
        dir.path(),
        &format!(
            "printf '%s\\n' \"$*\" >> '{}'\n\
             case \" $* \" in\n\
               *\" remotes \"*) printf 'flathub\\n' ;;\n\
               *\" remote-ls \"*) printf 'error: signature check failed: public key not found\\n' >&2; exit 1 ;;\n\
               *) exit 0 ;;\n\
             esac",
            log.display()
        ),
    );
    let client = FlatpakClient::with_exe(exe);
    let error = client.catalog(&Installation::User).await.unwrap_err();
    assert!(matches!(error, FlatpakError::RemoteBroken { .. }));
    assert!(error.hint().unwrap().contains("Repair remote"));

    client.repair_remote(&Installation::User).await.unwrap();
    let logged = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<_> = logged.lines().collect();
    let delete_idx = lines
        .iter()
        .position(|line| line.contains("remote-delete --force flathub"))
        .unwrap();
    let add_idx = lines
        .iter()
        .position(|line| line.contains("remote-add --if-not-exists flathub"))
        .unwrap();
    let update_idx = lines
        .iter()
        .position(|line| line.contains("update --appstream flathub"))
        .unwrap();
    assert!(delete_idx < add_idx && add_idx < update_idx);
}
