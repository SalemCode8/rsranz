use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use thiserror::Error;
use url::Url;

use super::tabs::Landing;

pub const SPLIT_MIN_RATIO: f64 = 0.2;
pub const SPLIT_MAX_RATIO: f64 = 0.8;

pub const WINDOW_MIN_WIDTH: i32 = 900;
pub const WINDOW_MIN_HEIGHT: i32 = 600;

pub const WORKSPACE_COLORS: &[&str] = &[
    "#0A84FF", // macOS blue
    "#5E5CE6", // indigo
    "#30B0C7", // teal
    "#34C759", // green
    "#FF9500", // orange
    "#FF3B30", // coral red
    "#8E8E93", // slate gray
];

pub const DEFAULT_WORKSPACE_ICON: &str = "home";

pub const WORKSPACE_ICONS: &[(&str, &str)] = &[
    ("home", "Home"),
    ("briefcase", "Work"),
    ("code", "Dev"),
    ("chat", "Chat"),
    ("mail", "Mail"),
    ("globe", "Web"),
    ("star", "Star"),
    ("bolt", "Focus"),
    ("layers", "Apps"),
    ("user", "Personal"),
];

fn default_workspace_icon() -> String {
    DEFAULT_WORKSPACE_ICON.to_string()
}

pub fn normalize_workspace_icon(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if WORKSPACE_ICONS.iter().any(|(id, _)| *id == lower) {
        lower
    } else {
        DEFAULT_WORKSPACE_ICON.to_string()
    }
}

/// Gives an unreadable field its default. An error would make the whole state file unreadable, and
/// the app would start without any service.
fn readable_fields<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Serialize + DeserializeOwned,
{
    let mut kept = T::default();
    if let Value::Object(fields) = Value::deserialize(deserializer)? {
        for (name, value) in fields {
            let mut candidate = serde_json::to_value(&kept).map_err(serde::de::Error::custom)?;
            candidate[name] = value;
            if let Ok(readable) = serde_json::from_value(candidate) {
                kept = readable;
            }
        }
    }
    Ok(kept)
}

fn readable_value<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + DeserializeOwned,
{
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).unwrap_or_default())
}

/// Leaves out unreadable items, for the same reason.
fn readable_items<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let Value::Array(items) = Value::deserialize(deserializer)? else {
        return Ok(Vec::new());
    };
    Ok(items.into_iter().filter_map(|item| serde_json::from_value(item).ok()).collect())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub color: String,
    #[serde(default = "default_workspace_icon")]
    pub icon: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceItem {
    pub id: String,
    pub name: String,
    pub url: String,
    pub workspace_id: String,
    pub color: String,
    pub initials: String,
    #[serde(default)]
    pub muted: bool,
    #[serde(default, deserialize_with = "readable_fields")]
    pub options: ServiceOptions,
}

pub const ZOOM_MIN_PERCENT: u16 = 30;
pub const ZOOM_MAX_PERCENT: u16 = 300;
const ZOOM_STEP_PERCENT: u16 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoomStep {
    In,
    Out,
    Reset,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServiceOptions {
    /// A disabled service keeps its data but is never loaded.
    pub enabled: bool,
    pub notifications: bool,
    pub show_unread_count: bool,
    pub show_activity_dot: bool,
    pub zoom_percent: u16,
    /// Empty for the browser engine's own.
    pub user_agent: String,
    pub custom_css: String,
    pub custom_js: String,
    /// What the user decided to remember. Anything else is asked for.
    pub permissions: Vec<SitePermission>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionKind {
    Camera,
    Microphone,
    Screen,
    Location,
    Clipboard,
}

/// The answer for one site within a service, because a service can show pages of other sites.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SitePermission {
    /// Scheme, host and port.
    pub origin: String,
    pub kind: PermissionKind,
    pub allowed: bool,
}

impl Default for ServiceOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            notifications: true,
            show_unread_count: true,
            show_activity_dot: true,
            zoom_percent: 100,
            user_agent: String::new(),
            custom_css: String::new(),
            custom_js: String::new(),
            permissions: Vec::new(),
        }
    }
}

impl ServiceOptions {
    pub fn sanitized(self) -> Self {
        Self {
            zoom_percent: self.zoom_percent.clamp(ZOOM_MIN_PERCENT, ZOOM_MAX_PERCENT),
            user_agent: self.user_agent.replace(char::is_control, "").trim().to_string(),
            // WebKit takes both as C strings.
            custom_css: self.custom_css.replace('\0', ""),
            custom_js: self.custom_js.replace('\0', ""),
            permissions: self
                .permissions
                .into_iter()
                .filter(SitePermission::is_valid)
                .collect(),
            ..self
        }
    }

    /// The badge to show for what a page reports. Hidden counts still light the activity dot.
    pub fn visible_badge(&self, badge: BadgeCounts) -> BadgeCounts {
        if !self.enabled {
            return BadgeCounts::default();
        }
        let direct = if self.show_unread_count { badge.direct } else { 0 };
        BadgeCounts {
            direct,
            indirect: self.show_activity_dot
                && (badge.indirect || (badge.direct > 0 && direct == 0)),
        }
    }

    pub fn zoomed(&self, step: ZoomStep) -> u16 {
        match step {
            ZoomStep::In => self.zoom_percent.saturating_add(ZOOM_STEP_PERCENT),
            ZoomStep::Out => self.zoom_percent.saturating_sub(ZOOM_STEP_PERCENT),
            ZoomStep::Reset => 100,
        }
        .clamp(ZOOM_MIN_PERCENT, ZOOM_MAX_PERCENT)
    }

    pub fn needs_reload(&self, previous: &Self) -> bool {
        (&self.user_agent, &self.custom_css, &self.custom_js)
            != (&previous.user_agent, &previous.custom_css, &previous.custom_js)
    }
}

/// A divider in the rail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RailSeparator {
    pub id: String,
    pub workspace_id: String,
    #[serde(default)]
    pub label: String,
    /// How many services of the workspace come before it.
    pub position: usize,
}

/// One item of the rail, by its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailEntry {
    Service(String),
    Separator(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SplitState {
    pub enabled: bool,
    pub primary_id: Option<String>,
    pub secondary_id: Option<String>,
    pub ratio: f64,
}

impl Default for SplitState {
    fn default() -> Self {
        Self {
            enabled: false,
            primary_id: None,
            secondary_id: None,
            ratio: 0.5,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BadgeCounts {
    pub direct: u32,
    pub indirect: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceRuntime {
    pub loading: bool,
    pub current_url: String,
    pub landing: Landing,
    pub badge: BadgeCounts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowGeometry {
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

impl Default for WindowGeometry {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 820,
            maximized: false,
        }
    }
}

impl WindowGeometry {
    /// The geometry to save after the window went from `before` to `now`. A window may open with
    /// another size than the saved one, for example on a small screen, so only changes count.
    pub fn after_change(&self, before: &Self, now: &Self) -> Self {
        let mut saved = self.clone();
        if now.maximized != before.maximized {
            saved.maximized = now.maximized;
        }
        if (now.width, now.height) != (before.width, before.height) {
            (saved.width, saved.height) = (now.width, now.height);
        }
        saved
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub start_minimized: bool,
    pub close_to_tray: bool,
    pub minimize_to_tray: bool,
    pub rail_on_right: bool,
    pub rail_collapsed: bool,
    pub compact_tiles: bool,
    pub keep_all_workspaces_loaded: bool,
    /// Silences the sound and the notifications of every service.
    pub do_not_disturb: bool,
    /// Unix time in seconds at which do not disturb ends by itself.
    pub do_not_disturb_until: Option<u64>,
    pub link_target: LinkTarget,
    /// Schemes such as `whatsapp` whose links the user does not want to open here.
    pub refused_links: Vec<String>,
    pub search_engine: SearchEngine,
    /// Shows a service with a running call in a small window when the user leaves it.
    pub auto_mini_window: bool,
    pub panel_open: bool,
    pub panel_page: PanelPage,
    pub show_done_todos: bool,
    /// Typing `;;` in a service opens the list of snippets.
    pub snippet_trigger: bool,
    #[serde(deserialize_with = "readable_fields")]
    pub translation: TranslationSettings,
}

/// The service that translates text. Its key is only in the password store of the desktop.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranslationSettings {
    pub provider: Option<Provider>,
    pub address: String,
    pub model: String,
    /// The code of the language to translate into. Empty for that of the system.
    pub language: String,
    /// Without a key the password store is never opened.
    pub has_key: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    LibreTranslate,
    DeepL,
    Anthropic,
    /// Any server with the same requests as OpenAI.
    OpenAi,
}

/// What the side panel shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelPage {
    #[default]
    Todos,
    Snippets,
    Translate,
}

impl PanelPage {
    pub const ALL: [Self; 3] = [Self::Todos, Self::Snippets, Self::Translate];

    pub fn title(self) -> &'static str {
        match self {
            Self::Todos => "Todos",
            Self::Snippets => "Snippets",
            Self::Translate => "Translate",
        }
    }
}

/// Where links that would open a new window go.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkTarget {
    #[default]
    Browser,
    Tab,
    Peek,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchEngine {
    #[default]
    DuckDuckGo,
    Google,
    Kagi,
    Brave,
    Startpage,
    Ecosia,
    Bing,
}

/// A browser tab in a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserTab {
    pub id: String,
    pub workspace_id: String,
    /// The service whose logins the tab uses. `None` for the logins shared by all other tabs.
    #[serde(default)]
    pub service_id: Option<String>,
    pub url: String,
    #[serde(default)]
    pub title: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            start_minimized: false,
            close_to_tray: false,
            minimize_to_tray: false,
            rail_on_right: false,
            rail_collapsed: false,
            compact_tiles: false,
            keep_all_workspaces_loaded: true,
            do_not_disturb: false,
            do_not_disturb_until: None,
            link_target: LinkTarget::default(),
            refused_links: Vec::new(),
            search_engine: SearchEngine::default(),
            auto_mini_window: false,
            panel_open: false,
            panel_page: PanelPage::default(),
            show_done_todos: false,
            snippet_trigger: true,
            translation: TranslationSettings::default(),
        }
    }
}

/// The one small window that stays on top with the page of a service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MiniWindow {
    pub service_id: String,
    /// Opened because the user left a call, and closed when they come back to it.
    pub follows_call: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppState {
    pub version: u32,
    pub workspaces: Vec<Workspace>,
    pub services: Vec<ServiceItem>,
    pub active_workspace_id: String,
    pub active_service_id: Option<String>,
    #[serde(default)]
    pub split: SplitState,
    /// Not saved, because the windows do not outlive the app.
    #[serde(skip)]
    pub popped_out_ids: Vec<String>,
    /// Not saved, for the same reason.
    #[serde(skip)]
    pub mini_window: Option<MiniWindow>,
    #[serde(default)]
    pub hibernated_ids: Vec<String>,
    #[serde(default)]
    pub theme: ThemeMode,
    #[serde(default)]
    pub window: WindowGeometry,
    #[serde(default, deserialize_with = "readable_fields")]
    pub settings: AppSettings,
    #[serde(default, deserialize_with = "readable_items")]
    pub separators: Vec<RailSeparator>,
    #[serde(default, deserialize_with = "readable_items")]
    pub tabs: Vec<BrowserTab>,
    /// The tab on screen, instead of the active service.
    #[serde(default, deserialize_with = "readable_value")]
    pub active_tab_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServicePreset {
    pub id: &'static str,
    pub name: &'static str,
    pub url: &'static str,
    pub color: &'static str,
    pub initials: &'static str,
    pub custom: bool,
}

impl ServicePreset {
    /// Everyone runs their own server, so the template has no address.
    pub fn is_self_hosted(&self) -> bool {
        self.url.is_empty() && !self.custom
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellCommand {
    ToggleMagicBar,
    AddService,
    ToggleSplit,
    PopoutActive,
    ReloadActive,
    ToggleRail,
    ToggleDownloads,
    TogglePanel,
    Zoom(ZoomStep),
    SwitchIndex(usize),
    Find,
    NewTab,
    CloseTab,
    FocusAddress,
    PickSnippet,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DomainError {
    #[error("Enter a website URL.")]
    EmptyUrl,
    #[error("Only http:// and https:// URLs are supported.")]
    DisallowedScheme,
    #[error("Enter a valid website address (for example, app.slack.com).")]
    InvalidUrl,
    #[error("Workspace name cannot be empty.")]
    EmptyWorkspaceName,
    #[error("Service name cannot be empty.")]
    EmptyServiceName,
    #[error("Workspace not found.")]
    WorkspaceNotFound,
    #[error("Service not found.")]
    ServiceNotFound,
    #[error("At least one workspace must remain.")]
    LastWorkspace,
    #[error("Choose two different services for split view.")]
    SplitSameService,
    #[error("Both split-view services must belong to the active workspace.")]
    SplitWorkspaceMismatch,
    #[error("Bring back popped-out services before using split view.")]
    SplitPoppedOut,
    #[error("Enable this service first.")]
    ServiceDisabled,
}

fn looks_like_host_port(value: &str) -> bool {
    let Some((host, rest)) = value.split_once(':') else {
        return false;
    };
    let is_localhost = host.eq_ignore_ascii_case("localhost");
    let is_ipv4 = host
        .split('.')
        .count()
        == 4
        && host.split('.').all(|part| part.parse::<u8>().is_ok());
    let starts_with_digit = rest.chars().next().is_some_and(|c| c.is_ascii_digit());
    (is_localhost || is_ipv4) && starts_with_digit
}

fn has_non_http_scheme_prefix(value: &str) -> bool {
    let Some((scheme, _)) = value.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

pub fn normalize_service_url(raw: &str) -> Result<String, DomainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DomainError::EmptyUrl);
    }

    let lower = trimmed.to_ascii_lowercase();
    let candidate = if lower.starts_with("http://") || lower.starts_with("https://") {
        trimmed.to_string()
    } else if has_non_http_scheme_prefix(trimmed) && !looks_like_host_port(trimmed) {
        return Err(DomainError::DisallowedScheme);
    } else {
        format!("https://{trimmed}")
    };

    let parsed = Url::parse(&candidate).map_err(|_| DomainError::InvalidUrl)?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(DomainError::DisallowedScheme);
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(DomainError::InvalidUrl);
    }
    Ok(parsed.to_string())
}

pub fn is_safe_external_url(raw: &str) -> bool {
    Url::parse(raw)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
}

pub fn is_allowed_webview_uri(raw: &str) -> bool {
    // Pages keep the files they make in these. WebKit opens no `data:` address as a page of its own.
    if raw == "about:blank" || raw.starts_with("blob:") || raw.starts_with("data:") {
        return true;
    }
    is_safe_external_url(raw)
}

pub fn derive_initials(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    match words.as_slice() {
        [] => "SV".to_string(),
        [single] => single.chars().take(2).collect::<String>().to_uppercase(),
        [first, second, ..] => {
            let mut out = String::new();
            if let Some(c) = first.chars().next() {
                out.push(c);
            }
            if let Some(c) = second.chars().next() {
                out.push(c);
            }
            out.to_uppercase()
        }
    }
}

pub fn hostname_of(raw_url: &str) -> String {
    Url::parse(raw_url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .map(|host| {
            host.strip_prefix("www.")
                .or_else(|| host.strip_prefix("WWW."))
                .unwrap_or(&host)
                .to_string()
        })
        .unwrap_or_else(|| raw_url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_service_url_prepends_https_for_bare_hosts() {
        assert_eq!(
            normalize_service_url("app.slack.com"),
            Ok("https://app.slack.com/".to_string())
        );
    }

    #[test]
    fn normalize_service_url_accepts_localhost_with_port() {
        assert_eq!(
            normalize_service_url("localhost:3000"),
            Ok("https://localhost:3000/".to_string())
        );
    }

    #[test]
    fn normalize_service_url_preserves_http_url() {
        assert_eq!(
            normalize_service_url("http://127.0.0.1:8080/chat"),
            Ok("http://127.0.0.1:8080/chat".to_string())
        );
    }

    #[test]
    fn normalize_service_url_rejects_javascript_scheme() {
        assert_eq!(
            normalize_service_url("javascript:alert(1)"),
            Err(DomainError::DisallowedScheme)
        );
    }

    #[test]
    fn normalize_service_url_rejects_file_scheme() {
        assert_eq!(
            normalize_service_url("file:///etc/passwd"),
            Err(DomainError::DisallowedScheme)
        );
    }

    #[test]
    fn a_page_may_open_the_files_it_makes_but_no_local_ones() {
        for uri in ["https://a.example/", "about:blank", "blob:https://a.example/1", "data:,x"] {
            assert!(is_allowed_webview_uri(uri), "{uri}");
        }
        for uri in ["file:///etc/passwd", "javascript:1", "mailto:a@b.example", "x:blob:"] {
            assert!(!is_allowed_webview_uri(uri), "{uri}");
        }
    }

    #[test]
    fn normalize_service_url_rejects_empty_input() {
        assert_eq!(normalize_service_url("   "), Err(DomainError::EmptyUrl));
    }

    #[test]
    fn derive_initials_handles_multiword_and_single_names() {
        assert_eq!(derive_initials("WhatsApp Web"), "WW");
        assert_eq!(derive_initials("Slack"), "SL");
        assert_eq!(derive_initials("  "), "SV");
    }

    #[test]
    fn normalize_workspace_icon_lowercases_valid_and_falls_back_on_unknown() {
        assert_eq!(normalize_workspace_icon(" Code "), "code");
        assert_eq!(normalize_workspace_icon("invalid"), DEFAULT_WORKSPACE_ICON);
    }

    #[test]
    fn badges_follow_the_switches_of_a_service() {
        let badge = |direct, indirect| BadgeCounts { direct, indirect };
        let options = |show_unread_count, show_activity_dot| ServiceOptions {
            show_unread_count,
            show_activity_dot,
            ..ServiceOptions::default()
        };
        for (shown, unread, activity) in [
            (options(true, true), badge(3, false), badge(0, true)),
            (options(true, false), badge(3, false), badge(0, false)),
            (options(false, true), badge(0, true), badge(0, true)),
            (options(false, false), badge(0, false), badge(0, false)),
        ] {
            assert_eq!(shown.visible_badge(badge(3, false)), unread);
            assert_eq!(shown.visible_badge(badge(0, true)), activity);
            assert_eq!(shown.visible_badge(badge(0, false)), badge(0, false));
        }
        let disabled = ServiceOptions { enabled: false, ..options(true, true) };
        assert_eq!(disabled.visible_badge(badge(3, true)), badge(0, false));
    }

    #[test]
    fn zoom_moves_in_steps_within_its_limits() {
        let at = |zoom_percent| ServiceOptions { zoom_percent, ..ServiceOptions::default() };
        assert_eq!(at(100).zoomed(ZoomStep::In), 110);
        assert_eq!(at(100).zoomed(ZoomStep::Out), 90);
        assert_eq!(at(250).zoomed(ZoomStep::Reset), 100);
        assert_eq!(at(295).zoomed(ZoomStep::In), ZOOM_MAX_PERCENT);
        assert_eq!(at(ZOOM_MIN_PERCENT).zoomed(ZoomStep::Out), ZOOM_MIN_PERCENT);
    }

    #[test]
    fn only_page_options_need_a_reload() {
        let before = ServiceOptions::default();
        let quiet = ServiceOptions { notifications: false, zoom_percent: 50, ..before.clone() };
        assert!(!quiet.needs_reload(&before));
        let styled = ServiceOptions { custom_css: "a{}".to_string(), ..before.clone() };
        assert!(styled.needs_reload(&before) && before.needs_reload(&styled));
    }

    fn geometry(width: i32, height: i32, maximized: bool) -> WindowGeometry {
        WindowGeometry {
            width,
            height,
            maximized,
        }
    }

    #[test]
    fn saved_geometry_ignores_a_window_that_only_opened_differently() {
        let saved = geometry(3000, 2000, true);
        let opened = geometry(1024, 660, false);
        assert_eq!(saved.after_change(&opened, &opened), saved);
    }

    #[test]
    fn saved_geometry_follows_a_resize() {
        let saved = geometry(3000, 2000, false);
        let resized = geometry(950, 660, false);
        assert_eq!(saved.after_change(&geometry(1024, 660, false), &resized), resized);
    }

    #[test]
    fn saved_geometry_keeps_its_size_when_only_maximized_changes() {
        let (normal, maximized) = (geometry(1024, 660, false), geometry(1024, 660, true));
        let saved = geometry(3000, 2000, false);
        let saved_maximized = saved.after_change(&normal, &maximized);
        assert_eq!(saved_maximized, geometry(3000, 2000, true));
        assert_eq!(saved_maximized.after_change(&maximized, &normal), saved);
    }
}
