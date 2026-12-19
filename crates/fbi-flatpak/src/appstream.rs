//! AppStream metadata enrichment: categories, cached icon paths and details.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use fbi_core::{AppEntry, Installation, RemoteName};
use flate2::read::GzDecoder;
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppstreamMeta {
    pub category: Option<String>,
    /// Icon path relative to the active AppStream directory.
    pub icon: Option<String>,
    pub developer: Option<String>,
    pub license: Option<String>,
    pub homepage: Option<String>,
    pub screenshots: Vec<String>,
}

const MAX_SCREENSHOTS: usize = 4;

const TOP_LEVEL_CATEGORIES: [&str; 11] = [
    "AudioVideo",
    "Development",
    "Education",
    "Game",
    "Graphics",
    "Network",
    "Office",
    "Science",
    "Settings",
    "System",
    "Utility",
];

/// Directory with the active AppStream metadata for one installation/remote.
pub fn appstream_active_dir(installation: &Installation, remote: &RemoteName) -> Option<PathBuf> {
    let base = match installation {
        Installation::User => directories::BaseDirs::new()?.data_dir().join("flatpak"),
        Installation::System => PathBuf::from("/var/lib/flatpak"),
        Installation::Named(_) => return None,
    };
    let root = base.join("appstream").join(remote.as_str());
    let arch_dir = root.join(std::env::consts::ARCH).join("active");
    if has_metadata(&arch_dir) {
        return Some(arch_dir);
    }
    let entries = std::fs::read_dir(&root).ok()?;
    for entry in entries.flatten() {
        let active = entry.path().join("active");
        if has_metadata(&active) {
            return Some(active);
        }
    }
    None
}

fn has_metadata(dir: &Path) -> bool {
    dir.join("appstream.xml").is_file() || dir.join("appstream.xml.gz").is_file()
}

/// Add categories, icons and details from the local AppStream XML to catalog
/// rows. Missing or corrupt metadata is ignored; rows keep existing values.
pub fn enrich_catalog(apps: &mut [AppEntry], installation: &Installation, remote: &RemoteName) {
    let Some(dir) = appstream_active_dir(installation, remote) else {
        return;
    };
    let Some(metadata) = load_metadata(&dir) else {
        return;
    };
    for app in apps {
        if let Some(meta) = metadata.get(app.app_id.as_str()) {
            if let Some(category) = &meta.category {
                app.category = Some(category.clone());
            }
            if let Some(icon) = &meta.icon {
                app.icon = Some(icon.clone());
            }
            if let Some(developer) = &meta.developer {
                app.developer = Some(developer.clone());
            }
            if let Some(license) = &meta.license {
                app.license = Some(license.clone());
            }
            if let Some(homepage) = &meta.homepage {
                app.homepage = Some(homepage.clone());
            }
            if !meta.screenshots.is_empty() {
                app.screenshots = meta.screenshots.clone();
            }
        }
    }
}

fn load_metadata(dir: &Path) -> Option<HashMap<String, AppstreamMeta>> {
    let plain = dir.join("appstream.xml");
    if let Ok(file) = File::open(&plain) {
        return Some(parse_appstream(BufReader::new(file)));
    }
    let gz = dir.join("appstream.xml.gz");
    let file = File::open(gz).ok()?;
    Some(parse_appstream(BufReader::new(GzDecoder::new(file))))
}

#[derive(Default)]
struct Draft {
    id: Option<String>,
    categories: Vec<String>,
    icon: Option<(u32, String)>,
    developer: Option<String>,
    license: Option<String>,
    homepage: Option<String>,
    screenshots: Vec<String>,
}

#[derive(Clone, Copy)]
enum Capture {
    None,
    Id,
    Category,
    Icon { width: u32 },
    DeveloperName,
    License,
    Homepage,
    Screenshot,
}

fn url_type_is_homepage(start: &BytesStart<'_>) -> bool {
    for attr in start.attributes().flatten() {
        if attr.key.as_ref() == b"type" {
            return attr.value.as_ref() == b"homepage";
        }
    }
    false
}

fn icon_capture(start: &BytesStart<'_>) -> Capture {
    let mut cached = false;
    let mut width = 0u32;
    for attr in start.attributes().flatten() {
        match attr.key.as_ref() {
            b"type" => cached = attr.value.as_ref() == b"cached",
            b"width" => {
                width = std::str::from_utf8(attr.value.as_ref())
                    .ok()
                    .and_then(|raw| raw.parse().ok())
                    .unwrap_or(0);
            }
            _ => {}
        }
    }
    if cached {
        Capture::Icon { width }
    } else {
        Capture::None
    }
}

fn valid_http_url(value: &str) -> bool {
    value.starts_with("https://") || value.starts_with("http://")
}

fn set_once(slot: &mut Option<String>, value: &str) {
    if slot.is_none() && !value.is_empty() {
        *slot = Some(value.to_owned());
    }
}

/// Parse the parts of AppStream XML that the catalog needs.
pub fn parse_appstream<R: BufRead>(reader: R) -> HashMap<String, AppstreamMeta> {
    let mut result = HashMap::new();
    let mut reader = Reader::from_reader(reader);
    let mut buf = Vec::new();
    let mut depth = 0usize;
    let mut component_depth: Option<usize> = None;
    let mut in_categories = false;
    let mut developer_depth: Option<usize> = None;
    let mut screenshots_depth: Option<usize> = None;
    let mut draft = Draft::default();
    let mut capture = Capture::None;

    loop {
        let event = match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) | Err(_) => break,
            Ok(event) => event,
        };
        match event {
            Event::Start(start) => {
                depth += 1;
                let name = start.name();
                let name = name.as_ref();
                let parent_is_component =
                    component_depth.is_some_and(|component| depth == component + 1);
                match name {
                    b"component" => {
                        component_depth = Some(depth);
                        draft = Draft::default();
                        in_categories = false;
                        developer_depth = None;
                        screenshots_depth = None;
                        capture = Capture::None;
                    }
                    b"id" if parent_is_component => capture = Capture::Id,
                    b"categories" if parent_is_component => in_categories = true,
                    b"category" if in_categories => capture = Capture::Category,
                    b"icon" if parent_is_component => capture = icon_capture(&start),
                    b"developer" if parent_is_component => developer_depth = Some(depth),
                    b"developer_name" if parent_is_component => capture = Capture::DeveloperName,
                    b"project_license" if parent_is_component => capture = Capture::License,
                    b"url" if parent_is_component && url_type_is_homepage(&start) => {
                        capture = Capture::Homepage;
                    }
                    b"screenshots" if parent_is_component => screenshots_depth = Some(depth),
                    b"name" if developer_depth.is_some_and(|d| depth == d + 1) => {
                        capture = Capture::DeveloperName;
                    }
                    b"image" if screenshots_depth.is_some_and(|d| depth > d) => {
                        capture = Capture::Screenshot;
                    }
                    _ => {}
                }
            }
            Event::Text(text) => {
                let Ok(decoded) = text.decode() else {
                    continue;
                };
                let value = decoded.trim();
                if value.is_empty() {
                    continue;
                }
                match capture {
                    Capture::Id => set_once(&mut draft.id, value),
                    Capture::Category => draft.categories.push(value.to_owned()),
                    Capture::Icon { width } => {
                        if value.ends_with(".png")
                            && draft.icon.as_ref().is_none_or(|(best, _)| width >= *best)
                        {
                            draft.icon = Some((width, value.to_owned()));
                        }
                    }
                    Capture::DeveloperName => set_once(&mut draft.developer, value),
                    Capture::License => set_once(&mut draft.license, value),
                    Capture::Homepage => {
                        if valid_http_url(value) {
                            set_once(&mut draft.homepage, value);
                        }
                    }
                    Capture::Screenshot => {
                        if valid_http_url(value)
                            && draft.screenshots.len() < MAX_SCREENSHOTS
                            && !draft.screenshots.iter().any(|url| url == value)
                        {
                            draft.screenshots.push(value.to_owned());
                        }
                    }
                    Capture::None => {}
                }
            }
            Event::End(end) => {
                let name = end.name();
                match name.as_ref() {
                    b"developer" => developer_depth = None,
                    b"screenshots" => screenshots_depth = None,
                    b"component" => {
                        if let Some(id) = draft.id.take() {
                            let meta = AppstreamMeta {
                                category: pick_category(&draft.categories),
                                icon: draft.icon.take().map(|(width, filename)| {
                                    let size = if width >= 128 { "128x128" } else { "64x64" };
                                    format!("icons/{size}/{filename}")
                                }),
                                developer: draft.developer.take(),
                                license: draft.license.take(),
                                homepage: draft.homepage.take(),
                                screenshots: std::mem::take(&mut draft.screenshots),
                            };
                            merge_meta(&mut result, id, meta);
                        }
                        component_depth = None;
                        in_categories = false;
                        developer_depth = None;
                        screenshots_depth = None;
                        capture = Capture::None;
                        draft = Draft::default();
                    }
                    _ => {
                        capture = Capture::None;
                        if name.as_ref() == b"categories" {
                            in_categories = false;
                        }
                    }
                }
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
        buf.clear();
    }
    result
}

fn merge_meta(result: &mut HashMap<String, AppstreamMeta>, id: String, meta: AppstreamMeta) {
    if let Some(existing) = result.get_mut(&id) {
        if existing.category.is_none() {
            existing.category = meta.category;
        }
        if existing.icon.is_none() {
            existing.icon = meta.icon;
        }
        if existing.developer.is_none() {
            existing.developer = meta.developer;
        }
        if existing.license.is_none() {
            existing.license = meta.license;
        }
        if existing.homepage.is_none() {
            existing.homepage = meta.homepage;
        }
        if existing.screenshots.is_empty() {
            existing.screenshots = meta.screenshots;
        }
    } else {
        result.insert(id, meta);
    }
}

fn pick_category(categories: &[String]) -> Option<String> {
    if let Some(top) = categories
        .iter()
        .find(|category| TOP_LEVEL_CATEGORIES.contains(&category.as_str()))
    {
        return Some(top.clone());
    }
    if let Some(parent) = categories
        .iter()
        .find_map(|category| parent_category(category))
    {
        return Some(parent.to_owned());
    }
    categories.first().cloned()
}

fn parent_category(category: &str) -> Option<&'static str> {
    match category {
        "Audio" | "Video" | "Music" | "Player" | "TV" | "Recorder" | "Mixer" | "Sequencer"
        | "MIDI" | "AudioVideoEditing" => Some("AudioVideo"),
        "IDE" | "Debugger" | "Building" | "Profiling" | "RevisionControl" | "WebDevelopment" => {
            Some("Development")
        }
        "Chat" | "Email" | "InstantMessaging" | "Feed" | "News" | "WebBrowser" | "FileTransfer"
        | "RemoteAccess" | "P2P" => Some("Network"),
        "2DGraphics" | "3DGraphics" | "RasterGraphics" | "VectorGraphics" | "Photography" => {
            Some("Graphics")
        }
        "Finance" | "Spreadsheet" | "WordProcessor" | "Presentation" | "Calendar" => Some("Office"),
        "Emulator" | "ArcadeGame" | "ActionGame" | "StrategyGame" | "LogicGame" | "Simulation" => {
            Some("Game")
        }
        "Security" | "Monitor" | "FileTools" => Some("System"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::io::Cursor;

    #[test]
    fn parses_categories_and_prefers_cached_128_icon() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<components version="0.8" origin="flatpak">
  <component type="desktop-application">
    <id>org.example.App</id>
    <developer id="org.example"><name>Example Team</name></developer>
    <project_license>GPL-3.0-or-later</project_license>
    <url type="homepage">https://example.org/app</url>
    <url type="bugtracker">https://example.org/bugs</url>
    <screenshots>
      <screenshot type="default">
        <image>https://example.org/shot1.png</image>
        <caption>Main window</caption>
      </screenshot>
      <screenshot>
        <image>https://example.org/shot2.png</image>
      </screenshot>
    </screenshots>
    <icon width="64" type="cached">org.example.App.png</icon>
    <icon width="128" type="remote">https://example.invalid/icon.png</icon>
    <icon width="128" type="cached">org.example.App.png</icon>
    <categories>
      <category>Player</category>
      <category>AudioVideo</category>
      <category>Music</category>
    </categories>
  </component>
  <component type="desktop-application">
    <id>org.example.NoCat</id>
    <categories/>
  </component>
</components>"#;
        let parsed = parse_appstream(Cursor::new(xml));
        let app = parsed.get("org.example.App").unwrap();
        assert_eq!(app.category.as_deref(), Some("AudioVideo"));
        assert_eq!(
            app.icon.as_deref(),
            Some("icons/128x128/org.example.App.png")
        );
        assert_eq!(app.developer.as_deref(), Some("Example Team"));
        assert_eq!(app.license.as_deref(), Some("GPL-3.0-or-later"));
        assert_eq!(app.homepage.as_deref(), Some("https://example.org/app"));
        assert_eq!(
            app.screenshots,
            vec![
                "https://example.org/shot1.png",
                "https://example.org/shot2.png"
            ]
        );
        let no_cat = parsed.get("org.example.NoCat").unwrap();
        assert_eq!(no_cat.category, None);
        assert_eq!(no_cat.icon, None);
        assert_eq!(no_cat.developer, None);
        assert!(no_cat.screenshots.is_empty());
    }

    #[test]
    fn falls_back_to_subcategory_parent_and_64_icon() {
        let xml = r#"<components>
  <component type="desktop-application">
    <id>org.example.Music</id>
    <developer_name>Legacy Dev</developer_name>
    <icon type="cached" width="64">org.example.Music.png</icon>
    <categories><category>Audio</category><category>Music</category></categories>
  </component>
</components>"#;
        let parsed = parse_appstream(Cursor::new(xml));
        let app = parsed.get("org.example.Music").unwrap();
        assert_eq!(app.category.as_deref(), Some("AudioVideo"));
        assert_eq!(
            app.icon.as_deref(),
            Some("icons/64x64/org.example.Music.png")
        );
        assert_eq!(app.developer.as_deref(), Some("Legacy Dev"));
    }
}
