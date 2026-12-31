//! Integration tests against a fake `flatpak` executable (no real Flatpak).

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use fbi_core::{AppId, FlatpakError, Installation, PermissionState, RiskTier, evaluate_preflight};
use fbi_flatpak::{
    CancelToken, CommandSpec, EngineEvent, FlatpakClient, OutputStream, run_preflight,
    run_streaming,
};
use fbi_test_support::{write_fake_flatpak, write_replay_flatpak};

fn write_script(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("fake-flatpak");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn fixture_dir(version: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(version)
}

fn fixture(version: &str, name: &str) -> String {
    std::fs::read_to_string(fixture_dir(version).join(name)).unwrap()
}

#[tokio::test]
async fn catalog_uses_explicit_scope_and_parses_rows() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("args.txt");
    let exe = write_script(
        dir.path(),
        &format!(
            "printf '%s\\n' \"$@\" > '{}'\n\
             case \" $* \" in\n\
               *\" remote-info --show-metadata \"*) printf '[Context]\\nsockets=wayland;\\n' ;;\n\
               *\" remote-info \"*) printf 'ID: org.gimp.GIMP\\n' ;;\n\
               *) printf 'org.gimp.GIMP\\tGIMP\\tImage editor\\n'\n\
                  printf '%s\\n' '--evil.Remote' ;;\n\
             esac",
            output.display()
        ),
    );
    let client = FlatpakClient::with_exe(exe).without_appstream();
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
async fn replay_fixtures_give_sizes_and_permission_tiers() {
    for version in ["1.14.6", "1.16.0"] {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("flatpak.log");
        let exe = write_replay_flatpak(dir.path(), &fixture_dir(version), &log).unwrap();
        let client = FlatpakClient::with_exe(exe);
        assert_eq!(client.version().await.unwrap(), version);

        let gimp = AppId::parse("org.gimp.GIMP").unwrap();
        let info = client
            .remote_info(&Installation::User, &gimp)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(info.version.as_deref(), Some("2.10.38"));
        assert_eq!(info.download_size, Some(35_400_000));
        assert_eq!(info.installed_size, Some(150_200_000));
        let PermissionState::Known(perms) = &info.permission_state else {
            panic!("expected known permissions for {version}");
        };
        assert_eq!(perms.sockets, vec!["x11", "session-bus"]);

        let report = run_preflight(&client, &Installation::User, std::slice::from_ref(&gimp))
            .await
            .unwrap();
        assert_eq!(report.totals.download_bytes, 35_400_000);
        assert_eq!(report.totals.installed_bytes, 150_200_000);
        assert!(!report.totals.sizes_unknown);
        // org.gnome.Platform 46 is not installed in the fixture, so its
        // 420 MB installed size is added to the required space.
        assert_eq!(report.totals.missing_runtime_bytes, 420_000_000);
        let app = &report.apps[0];
        let tier = |token: &str| {
            app.permission_risks
                .iter()
                .find(|r| r.token == token)
                .map(|r| r.tier)
        };
        assert_eq!(tier("sockets=session-bus"), Some(RiskTier::Critical));
        assert_eq!(tier("filesystems=host"), Some(RiskTier::Critical));
        assert_eq!(tier("devices=all"), Some(RiskTier::High));
        assert_eq!(tier("sockets=x11"), Some(RiskTier::High));
        assert_eq!(tier("shared=network"), Some(RiskTier::Medium));

        let called = std::fs::read_to_string(&log).unwrap();
        assert!(
            called
                .lines()
                .any(|line| line.contains("remote-info --show-metadata -- flathub org.gimp.GIMP")),
            "metadata call missing in {called}"
        );
        assert!(!called.contains("--show-permissions"));
    }
}

#[tokio::test]
async fn failing_metadata_call_is_unknown_not_none() {
    let dir = tempfile::tempdir().unwrap();
    let exe = write_script(
        dir.path(),
        "case \" $* \" in\n\
           *\" --version \"*) echo 'Flatpak 1.16.0' ;;\n\
           *\" remote-info --show-metadata \"*) printf 'error: metadata unavailable\\n' >&2; exit 1 ;;\n\
           *\" remote-info \"*) printf 'ID: org.gimp.GIMP\\nDownload: 1.0 MB\\nInstalled: 2.0 MB\\n' ;;\n\
           *\" remote-ls \"*|*\" list \"*|*\" remotes \"*) exit 0 ;;\n\
           *) exit 2 ;;\n\
         esac",
    );
    let client = FlatpakClient::with_exe(exe);
    let id = AppId::parse("org.gimp.GIMP").unwrap();
    let info = client
        .remote_info(&Installation::User, &id)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        info.permission_state,
        PermissionState::Unknown { .. }
    ));
    let report = run_preflight(&client, &Installation::User, &[id])
        .await
        .unwrap();
    let app = &report.apps[0];
    assert!(app.permission_risks.is_empty());
    assert!(
        app.findings
            .iter()
            .any(|f| f.message.contains("Permissions could not be read"))
    );
}

#[tokio::test]
async fn repair_of_custom_remote_never_deletes_or_adds_flathub() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("args.txt");
    let exe = write_script(
        dir.path(),
        &format!(
            "printf '%s\\n' \"$*\" >> '{}'\n\
             case \" $* \" in\n\
               *\" update --appstream \"*) printf 'error: network unreachable\\n' >&2; exit 1 ;;\n\
               *\" remotes --columns=name,title,url \"*) printf 'company\\tCompany\\thttps://company.example/repo/\\n' ;;\n\
               *\" remotes \"*) printf 'company\\n' ;;\n\
               *) exit 0 ;;\n\
             esac",
            log.display()
        ),
    );
    let client =
        FlatpakClient::with_exe(exe).with_remote(fbi_core::RemoteName::parse("company").unwrap());
    let error = client.repair_remote(&Installation::User).await.unwrap_err();
    assert!(matches!(error, FlatpakError::RepairManual { .. }));
    assert!(error.hint().unwrap().contains("remote-modify"));
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(!logged.contains("remote-delete"), "logged: {logged}");
    assert!(!logged.contains("remote-add"), "logged: {logged}");
    assert!(!logged.contains("remote-modify"), "logged: {logged}");
    assert!(!logged.contains("flathub"), "logged: {logged}");
}

#[tokio::test]
async fn repair_while_offline_leaves_remote_list_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("args.txt");
    let exe = write_script(
        dir.path(),
        &format!(
            "printf '%s\\n' \"$*\" >> '{}'\n\
             case \" $* \" in\n\
               *\" update --appstream \"*) printf 'error: network unreachable\\n' >&2; exit 1 ;;\n\
               *\" remotes --columns=name,title,url \"*) printf 'flathub\\tFlathub\\thttps://example.invalid/repo/\\n' ;;\n\
               *\" remotes \"*) printf 'flathub\\n' ;;\n\
               *) exit 0 ;;\n\
             esac",
            log.display()
        ),
    );
    // The configured URL does not match the built-in Flathub repo, so the
    // name alone must not trigger the built-in flow (and no download).
    let client = FlatpakClient::with_exe(exe);
    let error = client.repair_remote(&Installation::User).await.unwrap_err();
    assert!(matches!(error, FlatpakError::RepairManual { .. }));
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(!logged.contains("remote-delete"), "logged: {logged}");
    assert!(!logged.contains("remote-add"), "logged: {logged}");
    assert!(!logged.contains("remote-modify"), "logged: {logged}");
    let names = client.remotes(&Installation::User).await.unwrap();
    assert_eq!(names, vec!["flathub".to_owned()]);
}

#[tokio::test]
async fn missing_ref_returns_none_and_errors_are_classified() {
    let version = "1.14.6";
    let error_exe = |text: &str| {
        let dir = tempfile::tempdir().unwrap();
        let err_file = dir.path().join("stderr.txt");
        std::fs::write(&err_file, text).unwrap();
        let exe = write_script(
            dir.path(),
            &format!("cat '{}' >&2; exit 1", err_file.display()),
        );
        // Keep the temp dir alive for the whole test by leaking it here.
        std::mem::forget(dir);
        exe
    };
    let missing = fixture(version, "errors/missing-ref.txt");
    let client = FlatpakClient::with_exe(error_exe(&missing));
    let id = AppId::parse("org.example.Missing").unwrap();
    assert!(
        client
            .remote_info(&Installation::User, &id)
            .await
            .unwrap()
            .is_none()
    );

    let unknown = fixture(version, "errors/unknown-option.txt");
    let client = FlatpakClient::with_exe(error_exe(&unknown));
    let error = client.remotes(&Installation::User).await.unwrap_err();
    assert!(matches!(error, FlatpakError::Other(_)));

    let gpg = fixture(version, "errors/gpg-failure.txt");
    let client = FlatpakClient::with_exe(error_exe(&gpg));
    let error = client.catalog(&Installation::User).await.unwrap_err();
    assert!(matches!(error, FlatpakError::RemoteBroken { .. }));
    assert!(error.hint().unwrap().contains("not removed"));

    // Unknown argv in the replay fake fails non-zero.
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("flatpak.log");
    let exe = write_replay_flatpak(dir.path(), &fixture_dir(version), &log).unwrap();
    let captured = fbi_flatpak::run_capture(
        CommandSpec::new(exe).args(["--definitely-not-a-flatpak-option"]),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert_ne!(captured.exit_code, 0);
}

#[tokio::test]
async fn disk_blocker_fires_when_required_space_exceeds_free() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("flatpak.log");
    let exe = write_replay_flatpak(dir.path(), &fixture_dir("1.16.0"), &log).unwrap();
    let client = FlatpakClient::with_exe(exe);
    let ids: Vec<AppId> = ["org.gimp.GIMP", "org.videolan.VLC"]
        .iter()
        .map(|raw| AppId::parse(raw).unwrap())
        .collect();
    let report = run_preflight(&client, &Installation::User, &ids)
        .await
        .unwrap();
    // Run the pure disk check with the real totals but artificially small disk.
    let installed = client.installed(&Installation::User).await.unwrap();
    let input = fbi_core::PreflightInput {
        flatpak_present: true,
        remote_present: true,
        disk_free_bytes: Some(1_000),
        installed,
        infos: report
            .apps
            .iter()
            .map(|app| {
                (
                    app.app_id.clone(),
                    match &app.info {
                        Some(info) => fbi_core::RemoteCheck::Found(Box::new(info.clone())),
                        None => fbi_core::RemoteCheck::Missing,
                    },
                )
            })
            .collect(),
        missing_runtime_bytes: report.totals.missing_runtime_bytes,
        ..fbi_core::PreflightInput::default()
    };
    let blocked = evaluate_preflight(&input, Installation::User);
    assert!(
        blocked
            .global
            .iter()
            .any(|f| f.severity == fbi_core::Severity::Blocker
                && f.message.contains("Not enough disk space"))
    );
}
