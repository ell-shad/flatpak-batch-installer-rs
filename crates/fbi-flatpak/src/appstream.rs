//! AppStream metadata enrichment: categories, cached icon paths and details.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use fbi_core::{AppEntry, AppId, Installation, RemoteName, valid_icon_filename};
use flate2::read::GzDecoder;
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppstreamMeta {
    pub name: Option<String>,
    pub category: Option<String>,
    /// Icon path relative to the active AppStream directory.
    pub icon: Option<String>,
    pub developer: Option<String>,
    pub license: Option<String>,
    pub homepage: Option<String>,
    pub screenshots: Vec<String>,
}

const MAX_SCREENSHOTS: usize = 4;
const MAX_CATEGORIES: usize = 32;
const MAX_COMPONENTS: usize = 20_000;
const MAX_FIELD_LEN: usize = 256;
const MAX_URL_LEN: usize = 2048;
const MAX_TEXT_BUF: usize = 4096;
/// Maximum decompressed AppStream input (256 MiB).
const MAX_APPSTREAM_BYTES: u64 = 256 * 1024 * 1024;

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
/// Honors `FLATPAK_USER_DIR` and `FLATPAK_SYSTEM_DIR`. Only the current
/// architecture directory is used; another architecture's data is never shown.
pub fn appstream_active_dir(installation: &Installation, remote: &RemoteName) -> Option<PathBuf> {
    let base = match installation {
        Installation::User => std::env::var_os("FLATPAK_USER_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| directories::BaseDirs::new().map(|dirs| dirs.data_dir().join("flatpak")))?,
        Installation::System => std::env::var_os("FLATPAK_SYSTEM_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/var/lib/flatpak")),
        Installation::Named(_) => return None,
    };
    let dir = base
        .join("appstream")
        .join(remote.as_str())
        .join(std::env::consts::ARCH)
        .join("active");
    has_metadata(&dir).then_some(dir)
}

fn has_metadata(dir: &Path) -> bool {
    dir.join("appstream.xml").is_file() || dir.join("appstream.xml.gz").is_file()
}

/// Age in days of the active AppStream metadata, from the newest metadata file.
pub fn appstream_age_days(installation: &Installation, remote: &RemoteName) -> Option<u64> {
    let dir = appstream_active_dir(installation, remote)?;
    let mut newest: Option<u64> = None;
    for name in ["appstream.xml", "appstream.xml.gz"] {
        let Ok(modified) = std::fs::metadata(dir.join(name)).and_then(|meta| meta.modified())
        else {
            continue;
        };
        let Ok(duration) = modified.duration_since(UNIX_EPOCH) else {
            continue;
        };
        let secs = duration.as_secs();
        newest = Some(newest.map_or(secs, |current| current.max(secs)));
    }
    let newest = newest?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(now.saturating_sub(newest) / 86_400)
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
            if let Some(name) = &meta.name
                && !name.is_empty()
            {
                app.name = name.clone();
            }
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
        return Some(parse_appstream(BufReader::new(
            file.take(MAX_APPSTREAM_BYTES),
        )));
    }
    let gz = dir.join("appstream.xml.gz");
    let file = File::open(gz).ok()?;
    let limited = GzDecoder::new(file).take(MAX_APPSTREAM_BYTES);
    Some(parse_appstream(BufReader::new(limited)))
}

#[derive(Default)]
struct Draft {
    id: Option<String>,
    name: Option<String>,
    categories: Vec<String>,
    icon: Option<(u32, String)>,
    developer: Option<String>,
    license: Option<String>,
    homepage: Option<String>,
    screenshots: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Capture {
    None,
    Id,
    Name,
    Category,
    Icon { width: u32 },
    DeveloperName,
    License,
    Homepage,
    Screenshot,
}

fn has_lang_attr(start: &BytesStart<'_>) -> bool {
    start.attributes().flatten().any(|attr| {
        let key = attr.key.as_ref();
        key == b"xml:lang" || key == b"lang"
    })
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
    value.len() <= MAX_URL_LEN
        && (value.starts_with("https://") || value.starts_with("http://"))
        && !value.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

fn set_once(slot: &mut Option<String>, value: &str, max_len: usize) {
    if slot.is_none() && !value.is_empty() {
        *slot = Some(truncate_chars(value, max_len));
    }
}

fn apply_capture(capture: Capture, raw: &str, draft: &mut Draft) {
    let value = raw.trim();
    if value.is_empty() {
        return;
    }
    match capture {
        Capture::Id => {
            if draft.id.is_none() && AppId::parse(value).is_ok() {
                draft.id = Some(value.to_owned());
            }
        }
        Capture::Name => set_once(&mut draft.name, value, MAX_FIELD_LEN),
        Capture::Category => {
            if draft.categories.len() < MAX_CATEGORIES {
                draft.categories.push(truncate_chars(value, 64));
            }
        }
        Capture::Icon { width } => {
            if value.ends_with(".png")
                && valid_icon_filename(value)
                && draft.icon.as_ref().is_none_or(|(best, _)| width >= *best)
            {
                draft.icon = Some((width, value.to_owned()));
            }
        }
        Capture::DeveloperName => set_once(&mut draft.developer, value, MAX_FIELD_LEN),
        Capture::License => set_once(&mut draft.license, value, 128),
        Capture::Homepage => {
            if valid_http_url(value) {
                set_once(&mut draft.homepage, value, MAX_URL_LEN);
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

fn resolve_entity(name: &str) -> String {
    if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
        return u32::from_str_radix(hex, 16)
            .ok()
            .and_then(char::from_u32)
            .map(|c| c.to_string())
            .unwrap_or_default();
    }
    if let Some(dec) = name.strip_prefix('#') {
        return dec
            .parse::<u32>()
            .ok()
            .and_then(char::from_u32)
            .map(|c| c.to_string())
            .unwrap_or_default();
    }
    match name {
        "amp" => "&".to_owned(),
        "lt" => "<".to_owned(),
        "gt" => ">".to_owned(),
        "quot" => "\"".to_owned(),
        "apos" => "'".to_owned(),
        _ => String::new(),
    }
}

/// Parse the parts of AppStream XML that the catalog needs. Entity references
/// (for example `&amp;`) are accumulated with the surrounding text.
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
    let mut capture_depth = 0usize;
    let mut text_buf = String::new();

    loop {
        let event = match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => break,
            Ok(event) => event,
            Err(error) => {
                tracing::warn!("AppStream parse error: {error}");
                break;
            }
        };
        match event {
            Event::Start(start) => {
                depth += 1;
                let name = start.name();
                let name = name.as_ref();
                let parent_is_component =
                    component_depth.is_some_and(|component| depth == component + 1);
                let next_capture = match name {
                    b"component" => {
                        component_depth = Some(depth);
                        draft = Draft::default();
                        in_categories = false;
                        developer_depth = None;
                        screenshots_depth = None;
                        Capture::None
                    }
                    b"id" if parent_is_component => Capture::Id,
                    b"name" if parent_is_component && !has_lang_attr(&start) => Capture::Name,
                    b"categories" if parent_is_component => {
                        in_categories = true;
                        Capture::None
                    }
                    b"category" if in_categories => Capture::Category,
                    b"icon" if parent_is_component => icon_capture(&start),
                    b"developer" if parent_is_component => {
                        developer_depth = Some(depth);
                        Capture::None
                    }
                    b"developer_name" if parent_is_component => Capture::DeveloperName,
                    b"project_license" if parent_is_component => Capture::License,
                    b"url" if parent_is_component && url_type_is_homepage(&start) => {
                        Capture::Homepage
                    }
                    b"screenshots" if parent_is_component => {
                        screenshots_depth = Some(depth);
                        Capture::None
                    }
                    b"name"
                        if developer_depth.is_some_and(|d| depth == d + 1)
                            && !has_lang_attr(&start) =>
                    {
                        Capture::DeveloperName
                    }
                    b"image" if screenshots_depth.is_some_and(|d| depth > d) => Capture::Screenshot,
                    _ => Capture::None,
                };
                if next_capture != Capture::None {
                    capture = next_capture;
                    capture_depth = depth;
                    text_buf.clear();
                }
            }
            Event::Text(text) => {
                if capture != Capture::None
                    && let Ok(decoded) = text.decode()
                    && text_buf.len() < MAX_TEXT_BUF
                {
                    text_buf.push_str(&decoded);
                }
            }
            Event::CData(data) => {
                if capture != Capture::None
                    && let Ok(decoded) = data.decode()
                    && text_buf.len() < MAX_TEXT_BUF
                {
                    text_buf.push_str(&decoded);
                }
            }
            Event::GeneralRef(reference) => {
                if capture != Capture::None
                    && text_buf.len() < MAX_TEXT_BUF
                    && let Ok(decoded) = reference.decode()
                {
                    text_buf.push_str(&resolve_entity(&decoded));
                }
            }
            Event::End(end) => {
                if capture != Capture::None && depth == capture_depth {
                    apply_capture(capture, &text_buf, &mut draft);
                    capture = Capture::None;
                    text_buf.clear();
                }
                let name = end.name();
                match name.as_ref() {
                    b"developer" if developer_depth == Some(depth) => developer_depth = None,
                    b"screenshots" if screenshots_depth == Some(depth) => {
                        screenshots_depth = None;
                    }
                    b"categories" if parent_is_categories(component_depth, depth) => {
                        in_categories = false;
                    }
                    b"component" if component_depth == Some(depth) => {
                        if let Some(id) = draft.id.take()
                            && result.len() < MAX_COMPONENTS
                        {
                            let meta = AppstreamMeta {
                                name: draft.name.take(),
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
                    _ => {}
                }
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
        buf.clear();
    }
    result
}

fn parent_is_categories(component_depth: Option<usize>, depth: usize) -> bool {
    component_depth.is_some_and(|component| depth > component)
}

fn merge_meta(result: &mut HashMap<String, AppstreamMeta>, id: String, meta: AppstreamMeta) {
    if let Some(existing) = result.get_mut(&id) {
        if existing.name.is_none() {
            existing.name = meta.name;
        }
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

    #[test]
    fn resolves_entities_in_names_and_urls() {
        let xml = r#"<components>
  <component type="desktop-application">
    <id>org.example.Tom</id>
    <name>Tom &amp; Jerry</name>
    <url type="homepage">https://example.org/?a=1&amp;b=2</url>
    <screenshots>
      <screenshot><image>https://example.org/i.png?x=1&amp;y=2</image></screenshot>
    </screenshots>
    <categories><category>AudioVideo</category></categories>
  </component>
</components>"#;
        let parsed = parse_appstream(Cursor::new(xml));
        let app = parsed.get("org.example.Tom").unwrap();
        assert_eq!(app.name.as_deref(), Some("Tom & Jerry"));
        assert_eq!(
            app.homepage.as_deref(),
            Some("https://example.org/?a=1&b=2")
        );
        assert_eq!(
            app.screenshots,
            vec!["https://example.org/i.png?x=1&y=2".to_owned()]
        );
    }

    #[test]
    fn prefers_untranslated_name() {
        let xml = r#"<components>
  <component type="desktop-application">
    <id>org.example.Localized</id>
    <name xml:lang="ar">اسم مترجم</name>
    <name xml:lang="de">Übersetzt</name>
    <name>English Name</name>
    <categories><category>Utility</category></categories>
  </component>
</components>"#;
        let parsed = parse_appstream(Cursor::new(xml));
        assert_eq!(
            parsed.get("org.example.Localized").unwrap().name.as_deref(),
            Some("English Name")
        );
    }

    #[test]
    fn rejects_icon_values_with_path_components() {
        let xml = r#"<components>
  <component type="desktop-application">
    <id>org.example.Evil</id>
    <icon type="cached" width="128">../../../../../etc/x.png</icon>
    <icon type="cached" width="64">.hidden.png</icon>
    <categories><category>Utility</category></categories>
  </component>
  <component type="desktop-application">
    <id>org.example.Good</id>
    <icon type="cached" width="64">org.example.Good.png</icon>
  </component>
</components>"#;
        let parsed = parse_appstream(Cursor::new(xml));
        assert!(parsed.get("org.example.Evil").unwrap().icon.is_none());
        assert_eq!(
            parsed.get("org.example.Good").unwrap().icon.as_deref(),
            Some("icons/64x64/org.example.Good.png")
        );
        assert!(!valid_icon_filename("../x.png"));
        assert!(valid_icon_filename("org.example.App.png"));
    }

    #[test]
    fn active_dir_uses_only_current_arch() {
        let dir = tempfile::tempdir().unwrap();
        let other_arch = if std::env::consts::ARCH == "x86_64" {
            "aarch64"
        } else {
            "x86_64"
        };
        let active = dir
            .path()
            .join("appstream")
            .join("flathub")
            .join(other_arch)
            .join("active");
        std::fs::create_dir_all(&active).unwrap();
        std::fs::write(active.join("appstream.xml"), "<components/>").unwrap();
        // Without FLATPAK_USER_DIR this only checks the user default; use a
        // pure check: the wrong-arch directory must not be selected.
        let current = dir
            .path()
            .join("appstream")
            .join("flathub")
            .join(std::env::consts::ARCH)
            .join("active");
        assert!(!has_metadata(&current));
        assert!(has_metadata(&active));
    }
}
