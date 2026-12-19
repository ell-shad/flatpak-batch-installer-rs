//! The only crate that spawns Flatpak processes.

#![forbid(unsafe_code)]

pub mod appstream;
pub mod client;
pub mod errors;
pub mod parser;
pub mod preflight;
pub mod process;
pub mod remote_info;

pub use appstream::{AppstreamMeta, appstream_active_dir, enrich_catalog, parse_appstream};
pub use client::{
    FlatpakClient, MAX_BATCH, add_remote_args, catalog_args, install_args, installed_args,
    remove_remote_args, runtimes_args, uninstall_args, update_appstream_args, update_args,
    updates_args,
};
pub use errors::{classify_flatpak_error, is_missing_ref, is_unknown_option};
pub use parser::{parse_catalog, parse_installed, parse_remotes, parse_runtimes, parse_updates};
pub use preflight::run_preflight;
pub use process::{
    CancelToken, Captured, CommandSpec, EngineEvent, OutputStream, RefState, StreamOutcome,
    run_capture, run_streaming,
};
pub use remote_info::{parse_remote_info, parse_size};
