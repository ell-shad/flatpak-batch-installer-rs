//! The only crate that spawns Flatpak processes.

#![forbid(unsafe_code)]

pub mod appstream;
pub mod client;
pub mod errors;
pub mod flatpakrepo;
pub mod http;
pub mod metadata;
pub mod parser;
pub mod preflight;
pub mod process;
pub mod remote_info;
pub use appstream::{
    AppstreamMeta, appstream_active_dir, appstream_age_days, enrich_catalog, parse_appstream,
};
pub use client::{
    BUILTIN_REMOTES, BuiltinRemote, FlatpakClient, MAX_BATCH, add_remote_args,
    add_remote_file_args, add_remote_with_key_args, app_sizes_args, builtin_remote, catalog_args,
    command_preview, extract_gpg_key, install_args, install_command_preview, installed_args,
    remote_enabled_args, remote_modify_args, remove_remote_args, runtime_sizes_args, runtimes_args,
    uninstall_args, update_appstream_args, update_args, updates_args, verify_remote_args,
};
pub use errors::{classify_flatpak_error, is_missing_ref, is_unknown_option};
pub use flatpakrepo::{
    FlatpakrefInfo, FlatpakrepoInfo, MAX_FLATPAKREF_BYTES, MAX_FLATPAKREPO_BYTES, parse_flatpakref,
    parse_flatpakrepo,
};
pub use metadata::{parse_metadata, parse_metadata_state};
pub use parser::{
    RemoteAppSize, RemoteRuntimeSize, parse_catalog, parse_installed, parse_remote_app_sizes,
    parse_remote_runtime_sizes, parse_remotes, parse_runtimes, parse_updates,
};
pub use preflight::{PreflightProgress, run_preflight, run_preflight_controlled};
pub use process::{
    CancelToken, Captured, CommandSpec, EngineEvent, OutputStream, RefState, StreamOutcome,
    run_capture, run_streaming,
};
pub use remote_info::{merge_metadata, parse_remote_info, parse_size};
