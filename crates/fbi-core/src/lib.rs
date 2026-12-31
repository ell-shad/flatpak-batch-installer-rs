//! Core domain types for Flatpak Batch Installer.
//!
//! Pure data and pure functions only: no processes, no GUI, no system I/O
//! beyond reading/writing explicitly supplied paths.

#![forbid(unsafe_code)]

pub mod app_id;
pub mod cache;
pub mod error;
pub mod filters;
pub mod fsutil;
pub mod full_ref;
pub mod model;
pub mod preflight;
pub mod remote;
pub mod scope;
pub mod selection;
pub mod version;

pub use app_id::{AppId, AppIdError};
pub use cache::{CACHE_TTL_SECS, CachedCatalog, cache_path_for, load_cache, save_cache};
pub use error::FlatpakError;
pub use filters::category_display_name;
pub use fsutil::atomic_write;
pub use full_ref::{FullRef, valid_arch, valid_branch};
pub use model::{
    AppEntry, InstalledRef, Ref, RefKind, RemoteSummary, UpdateCandidate, valid_cached_icon_path,
    valid_icon_filename,
};
pub use preflight::{
    Action, AppPreflight, Finding, PermissionRisk, PermissionState, Permissions, PreflightInput,
    PreflightReport, RemoteCheck, RemoteInfo, RiskTier, Severity, Totals, evaluate_preflight,
    format_bytes, permission_risks,
};
pub use remote::{RemoteName, RemoteNameError, RemoteUrlScheme, validate_remote_url};
pub use scope::{Installation, Scope};
pub use selection::SelectedApp;
pub use version::{Version, is_newer};
