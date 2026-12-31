//! Flatpak Batch Installer GUI binary (single binary, egui/eframe + glow).

#![forbid(unsafe_code)]

mod app;
mod ops;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use app::FbiApp;
use directories::BaseDirs;

fn state_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("fbi");
    }
    if let Some(base) = BaseDirs::new() {
        return base.home_dir().join(".local/state/fbi");
    }
    PathBuf::from(".")
}

fn setup_logging(state: &Path) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let log_dir = state.join("logs");
    if fs::create_dir_all(&log_dir).is_err() {
        return None;
    }
    let appender = tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("fbi.log")
        .max_log_files(7)
        .build(&log_dir)
        .ok()?;
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(false)
        .try_init();
    Some(guard)
}

fn install_panic_hook(state: &Path) {
    let crash_dir = state.join("crashes");
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = fs::create_dir_all(&crash_dir);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let path = crash_dir.join(format!("crash-{stamp}.txt"));
        let payload = if let Some(text) = info.payload().downcast_ref::<&str>() {
            (*text).to_owned()
        } else if let Some(text) = info.payload().downcast_ref::<String>() {
            text.clone()
        } else {
            "non-string panic payload".to_owned()
        };
        let location = info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| "unknown location".to_owned());
        let backtrace = std::backtrace::Backtrace::force_capture();
        let report = format!(
            "Flatpak Batch Installer crash report\nversion: {}\ntime: {stamp}\nlocation: {location}\nmessage: {payload}\n\n{backtrace}\n",
            env!("CARGO_PKG_VERSION")
        );
        let _ = fbi_core::atomic_write(&path, report.as_bytes());
        previous(info);
        let _ = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Flatpak Batch Installer crashed")
            .set_description(format!(
                "The application hit an unexpected error.\n\nCrash report saved to:\n{}",
                path.display()
            ))
            .show();
    }));
}

fn main() -> eframe::Result {
    let state = state_dir();
    let _log_guard = setup_logging(&state);
    install_panic_hook(&state);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 780.0])
            .with_min_inner_size([860.0, 560.0])
            .with_app_id("io.github.flatpak-batch-installer")
            .with_title("Flatpak Batch Installer"),
        ..Default::default()
    };
    eframe::run_native(
        "Flatpak Batch Installer",
        options,
        Box::new(|cc| Ok(Box::new(FbiApp::new(cc)))),
    )
}
