//! Pure catalog filtering.

use std::collections::HashSet;

use crate::app_id::AppId;
use crate::model::AppEntry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusFilter {
    #[default]
    All,
    Installed,
    NotInstalled,
    Selected,
}

impl StatusFilter {
    pub fn parse(input: &str) -> Option<Self> {
        match input {
            "all" => Some(Self::All),
            "installed" => Some(Self::Installed),
            "not-installed" => Some(Self::NotInstalled),
            "selected" => Some(Self::Selected),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Installed => "installed",
            Self::NotInstalled => "not-installed",
            Self::Selected => "selected",
        }
    }
}

/// Filter catalog entries by query, install status, selection and category.
pub fn filter_entries<'a>(
    entries: &'a [AppEntry],
    query: &str,
    installed: &HashSet<AppId>,
    status: StatusFilter,
    selected: &HashSet<AppId>,
    category: Option<&str>,
) -> Vec<&'a AppEntry> {
    entries
        .iter()
        .filter(|app| match status {
            StatusFilter::All => true,
            StatusFilter::Installed => installed.contains(&app.app_id),
            StatusFilter::NotInstalled => !installed.contains(&app.app_id),
            StatusFilter::Selected => selected.contains(&app.app_id),
        })
        .filter(|app| match category {
            Some("Other") => app.category.is_none(),
            Some(cat) => app.category.as_deref() == Some(cat),
            None => true,
        })
        .filter(|app| app.matches(query))
        .collect()
}

/// Distinct categories present in the catalog, sorted, plus `"Other"` for
/// uncategorised entries if any exist.
pub fn categories(entries: &[AppEntry]) -> Vec<String> {
    let mut set: HashSet<String> = entries
        .iter()
        .filter_map(|app| app.category.clone())
        .collect();
    if entries.iter().any(|app| app.category.is_none()) {
        set.insert("Other".to_owned());
    }
    let mut cats: Vec<String> = set.into_iter().collect();
    cats.sort_by(|a, b| {
        category_display_name(a)
            .to_lowercase()
            .cmp(&category_display_name(b).to_lowercase())
            .then_with(|| a.cmp(b))
    });
    cats
}

/// Readable label for an AppStream category ID or known subcategory.
/// Unknown IDs are returned unchanged.
pub fn category_display_name(category: &str) -> &str {
    match category {
        "AudioVideo" | "Audio" | "Video" | "Music" | "Player" | "TV" | "Recorder" | "Mixer"
        | "Sequencer" | "MIDI" | "AudioVideoEditing" => "Audio & Video",
        "Development" | "IDE" | "Debugger" | "Building" | "Profiling" | "RevisionControl"
        | "WebDevelopment" => "Development",
        "Education" => "Education",
        "Game" | "Emulator" | "ArcadeGame" | "ActionGame" | "StrategyGame" | "LogicGame"
        | "Simulation" => "Games",
        "Graphics" | "2DGraphics" | "3DGraphics" | "RasterGraphics" | "VectorGraphics"
        | "Photography" => "Graphics",
        "Network" | "Chat" | "Email" | "InstantMessaging" | "Feed" | "News" | "WebBrowser"
        | "FileTransfer" | "RemoteAccess" | "P2P" => "Internet & Network",
        "Office" | "Finance" | "Spreadsheet" | "WordProcessor" | "Presentation" | "Calendar" => {
            "Office"
        }
        "Science" => "Science",
        "Settings" => "Settings",
        "System" | "Security" | "Monitor" | "FileTools" => "System",
        "Utility" => "Utilities",
        "Other" => "Other",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn entry(id: &str, name: &str, summary: &str, cat: Option<&str>) -> AppEntry {
        AppEntry {
            app_id: AppId::parse(id).unwrap(),
            name: name.to_owned(),
            summary: summary.to_owned(),
            category: cat.map(str::to_owned),
            version: None,
            download_size: None,
            icon: None,
            developer: None,
            license: None,
            homepage: None,
            screenshots: Vec::new(),
            remote: None,
        }
    }

    #[test]
    fn filters_by_query_status_and_category() {
        let entries = vec![
            entry("org.gimp.GIMP", "GIMP", "Image editor", Some("Graphics")),
            entry(
                "org.videolan.VLC",
                "VLC",
                "Video player",
                Some("AudioVideo"),
            ),
        ];
        let installed: HashSet<AppId> = [AppId::parse("org.gimp.GIMP").unwrap()]
            .into_iter()
            .collect();
        let selected: HashSet<AppId> = [AppId::parse("org.videolan.VLC").unwrap()]
            .into_iter()
            .collect();

        assert_eq!(
            filter_entries(
                &entries,
                "gimp",
                &installed,
                StatusFilter::All,
                &selected,
                None
            )
            .len(),
            1
        );
        assert_eq!(
            filter_entries(
                &entries,
                "",
                &installed,
                StatusFilter::Installed,
                &selected,
                None
            )[0]
            .app_id
            .as_str(),
            "org.gimp.GIMP"
        );
        assert_eq!(
            filter_entries(
                &entries,
                "",
                &installed,
                StatusFilter::NotInstalled,
                &selected,
                None
            )[0]
            .app_id
            .as_str(),
            "org.videolan.VLC"
        );
        assert_eq!(
            filter_entries(
                &entries,
                "",
                &installed,
                StatusFilter::Selected,
                &selected,
                None
            )[0]
            .app_id
            .as_str(),
            "org.videolan.VLC"
        );
        assert_eq!(
            filter_entries(
                &entries,
                "",
                &installed,
                StatusFilter::All,
                &selected,
                Some("Graphics")
            )
            .len(),
            1
        );
        assert_eq!(categories(&entries), vec!["AudioVideo", "Graphics"]);
        let other = vec![entry("org.a.B", "B", "", None)];
        assert_eq!(categories(&other), vec!["Other"]);
        let empty: HashSet<AppId> = HashSet::new();
        assert_eq!(
            filter_entries(&other, "", &empty, StatusFilter::All, &empty, Some("Other")).len(),
            1
        );
        assert_eq!(category_display_name("AudioVideo"), "Audio & Video");
        assert_eq!(category_display_name("Custom"), "Custom");
        assert!(entries[1].matches("video"));
        assert!(entries[1].matches("audio & video"));
        assert!(entries[0].matches("graphics"));
    }

    #[test]
    fn query_is_capped_applies_in_matches() {
        let app = entry("org.gimp.GIMP", "GIMP", "Image editor", None);
        assert!(app.matches(&"x".repeat(10_000)).eq(&false));
        assert!(app.matches("gimp"));
    }
}
