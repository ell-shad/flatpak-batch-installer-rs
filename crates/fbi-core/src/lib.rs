//! Core domain types for Flatpak Batch Installer.
//!
//! Pure data and pure functions only: no processes, no GUI, no system I/O
//! beyond reading/writing explicitly supplied paths.

#![forbid(unsafe_code)]

pub mod app_id;
pub mod cache;
pub mod error;
pub mod filters;
pub mod model;
pub mod preflight;
pub mod remote;
pub mod scope;
pub mod selection;
pub mod version;

pub use app_id::{AppId, AppIdError};
pub use cache::{CACHE_TTL_SECS, CachedCatalog, load_cache, save_cache};
pub use error::FlatpakError;
pub use model::{AppEntry, InstalledRef, Ref, RefKind};
pub use preflight::{
    Action, AppPreflight, Finding, PermissionRisk, PreflightInput, PreflightReport, RemoteInfo,
    Severity, Totals, evaluate_preflight, format_bytes, permission_risks,
};
pub use remote::{RemoteName, RemoteNameError};
pub use scope::{Installation, Scope};
pub use version::{Version, is_newer};
