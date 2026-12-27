use std::collections::{HashMap, HashSet};

use super::quiet::QuietChoice;
use super::snippets::Snippet;
use super::todos::{clean_title, Todo, MAX_TITLE};
use super::translation::{destination, service_name};
use super::types::{
    hostname_of, normalize_service_url, AppState, BadgeCounts, PanelPage, ServiceRuntime, ThemeMode,
    TranslationSettings,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MagicBarMode {
    All,
    Actions,
    Services,
    Workspaces,
    Todos,
    Snippets,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MagicBarGroup {
    Services,
    Workspaces,
    Actions,
    Todos,
    Snippets,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MagicBarAction {
    ActivateService(String),
    ActivateWorkspace(String),
    OpenAddService {
        prefill_url: Option<String>,
        prefill_name: Option<String>,
    },
    OpenNewWorkspace,
    EditService(String),
    EditWorkspace(String),
    EnableSplit {
        primary_id: String,
        secondary_id: String,
    },
    DisableSplit,
    SwapSplit,
    PopoutService(String),
    BringBackService(String),
    FocusPopout(String),
    ToggleMiniWindow(String),
    HibernateService(String),
    WakeService(String),
    HibernateInactive,
    ToggleMute(String),
    ToggleEnabled(String),
    ReloadService(String),
    ToggleTheme,
    SetQuiet(QuietChoice),
    OpenSettings,
    OpenDownloads,
    OpenPanel(PanelPage),
    ToggleRail,
    NewTab,
    ShowTodo(i64),
    AddTodo {
        title: String,
        linked: bool,
    },
    /// Opens the bar for the text of a new todo.
    WriteTodo,
    InsertSnippet(String),
    /// Sends what the user selected in the page.
    Translate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MagicBarItem {
    pub id: String,
    pub group: MagicBarGroup,
    pub title: String,
    pub subtitle: String,
    pub keywords: Vec<String>,
    pub badge: Option<String>,
    pub dot_color: Option<String>,
    pub monogram: Option<String>,
    pub shortcut: Option<String>,
    pub status_tag: Option<String>,
    pub action: MagicBarAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MagicBarResult {
    pub mode: MagicBarMode,
    pub query: String,
    pub items: Vec<MagicBarItem>,
}

impl MagicBarResult {
    /// Whether nothing is chosen yet, so that no snippet goes into the page by mistake, and no
    /// selection out of it.
    pub fn needs_choice(&self) -> bool {
        let is_private = |item: &MagicBarItem| {
            item.group == MagicBarGroup::Snippets || item.action == MagicBarAction::Translate
        };
        self.query.is_empty() && self.items.first().is_some_and(is_private)
    }
}

/// What the user has saved, and the page to link it to.
#[derive(Debug, Clone, Default)]
pub struct Library {
    pub items: Vec<MagicBarItem>,
    /// Name of the page in use, "Slack" or a host.
    pub page: Option<String>,
    /// Only while text is selected in that page.
    pub translate: Option<MagicBarItem>,
}

const MAX_ITEMS: usize = 30;
/// The most that letters get which are not a part of a word. What the user saved needs more.
const MAX_FUZZY_SCORE: u32 = 25;
/// Below all that a part of a word gets elsewhere. Enter must not put a private text into a page when
/// the user means a service.
const MAX_SNIPPET_SCORE: u32 = 30;
/// Fewer letters are easy to type by mistake, and Enter then sends what is selected.
const MIN_TRANSLATE_QUERY: usize = 3;

pub fn parse_magic_bar_query(raw: &str) -> (MagicBarMode, String) {
    let trimmed = raw.trim_start();
    if let Some(rest) = trimmed.strip_prefix('>') {
        return (MagicBarMode::Actions, rest.trim().to_string());
    }
    if let Some(rest) = trimmed.strip_prefix('@') {
        return (MagicBarMode::Services, rest.trim().to_string());
    }
    if let Some(rest) = trimmed.strip_prefix('#') {
        return (MagicBarMode::Workspaces, rest.trim().to_string());
    }
    if let Some(rest) = trimmed.strip_prefix('+') {
        return (MagicBarMode::Todos, rest.trim().to_string());
    }
    if let Some(rest) = trimmed.strip_prefix('/') {
        return (MagicBarMode::Snippets, rest.trim().to_string());
    }
    (MagicBarMode::All, raw.trim().to_string())
}

fn is_word_boundary(ch: char) -> bool {
    matches!(ch, ' ' | '-' | '_' | '/' | '.' | ':')
}

fn score_single(query_lower: &str, target_raw: &str) -> u32 {
    let target = target_raw.to_lowercase();
    if target.is_empty() {
        return 0;
    }
    if target == query_lower {
        return 100;
    }
    if target.starts_with(query_lower) {
        return 80;
    }
    if let Some(idx) = target.find(query_lower) {
        let prev = target[..idx].chars().next_back();
        if prev.is_some_and(is_word_boundary) {
            return 65;
        }
        return 45;
    }

    let q_chars: Vec<char> = query_lower.chars().collect();
    let mut qi = 0usize;
    let mut last_match: Option<usize> = None;
    let mut gaps = 0usize;
    for (ti, ch) in target.chars().enumerate() {
        if qi < q_chars.len() && ch == q_chars[qi] {
            if let Some(prev) = last_match {
                gaps += ti.saturating_sub(prev + 1);
            }
            last_match = Some(ti);
            qi += 1;
        }
    }
    if qi == q_chars.len() {
        return MAX_FUZZY_SCORE.saturating_sub(gaps.min(17) as u32).max(8);
    }
    0
}

/// How well an item matches, before what the app knows about its use.
fn score_item(query: &str, item: &MagicBarItem) -> u32 {
    let mut extras = item.keywords.clone();
    // All snippets name the same page there, and a selection does as well.
    if item.group != MagicBarGroup::Snippets && item.action != MagicBarAction::Translate {
        extras.push(item.subtitle.clone());
    }
    score_match(query, &item.title, &extras)
}

pub fn score_match(query: &str, primary: &str, extras: &[String]) -> u32 {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return 1;
    }
    let primary_score = score_single(&q, primary);
    let extra_best = extras
        .iter()
        .map(|extra| score_single(&q, extra))
        .max()
        .unwrap_or(0);
    let weighted_extra = (extra_best * 7) / 10;
    primary_score.max(weighted_extra)
}

fn looks_like_url_candidate(query: &str) -> bool {
    if query.is_empty() || query.chars().any(char::is_whitespace) {
        return false;
    }
    let lower = query.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return true;
    }
    if lower.starts_with("localhost:") || lower == "localhost" || lower.starts_with("localhost/") {
        return true;
    }
    if query.contains(':') {
        return false;
    }
    let host_part = query.split('/').next().unwrap_or(query);
    let mut parts = host_part.split('.');
    let first = parts.next().unwrap_or_default();
    let rest: Vec<&str> = parts.collect();
    !first.is_empty()
        && !rest.is_empty()
        && std::iter::once(first)
            .chain(rest)
            .all(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

fn derive_host_label(host: &str) -> String {
    let base = host.split('.').next().unwrap_or(host);
    let mut chars = base.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => host.to_string(),
    }
}

fn build_quick_add_item(state: &AppState, query: &str) -> Option<MagicBarItem> {
    if !looks_like_url_candidate(query) {
        return None;
    }
    let normalized = normalize_service_url(query).ok()?;
    let exists = state
        .services
        .iter()
        .any(|s| s.url.eq_ignore_ascii_case(&normalized));
    if exists {
        return None;
    }
    let host = hostname_of(&normalized);
    Some(MagicBarItem {
        id: "act:quick-add-url".to_string(),
        group: MagicBarGroup::Actions,
        title: format!("Add {host} as service"),
        subtitle: normalized.clone(),
        keywords: vec![
            "add".to_string(),
            "url".to_string(),
            "website".to_string(),
            host.clone(),
        ],
        badge: None,
        dot_color: None,
        monogram: None,
        shortcut: None,
        status_tag: Some("URL".to_string()),
        action: MagicBarAction::OpenAddService {
            prefill_url: Some(normalized),
            prefill_name: Some(derive_host_label(&host)),
        },
    })
}

pub fn todo_item(todo: &Todo, list: &str) -> MagicBarItem {
    MagicBarItem {
        id: format!("todo:{}", todo.id),
        group: MagicBarGroup::Todos,
        title: todo.title.clone(),
        subtitle: list.to_string(),
        keywords: Vec::new(),
        badge: None,
        dot_color: None,
        monogram: None,
        shortcut: None,
        status_tag: None,
        action: MagicBarAction::ShowTodo(todo.id),
    }
}

/// `page` is the name of the one that gets the text.
pub fn snippet_item(snippet: &Snippet, page: &str) -> MagicBarItem {
    MagicBarItem {
        id: format!("snippet:{}", snippet.id),
        group: MagicBarGroup::Snippets,
        title: snippet.name.clone(),
        subtitle: format!("Insert into {page} · {}", snippet.first_line()),
        keywords: vec![snippet.body.clone()],
        badge: None,
        dot_color: None,
        monogram: None,
        shortcut: None,
        status_tag: None,
        action: MagicBarAction::InsertSnippet(snippet.id.clone()),
    }
}

/// `page` is the name of the one with the selection. `None` while no service is set up.
pub fn translate_item(settings: &TranslationSettings, page: &str) -> Option<MagicBarItem> {
    let (service, server) = (service_name(settings)?, destination(settings)?);
    Some(MagicBarItem {
        id: "act:translate-selection".to_string(),
        group: MagicBarGroup::Actions,
        title: format!("Translate selection with {service}"),
        subtitle: format!("Sends the selected text of {page} to {server}"),
        keywords: vec!["translation".to_string()],
        badge: None,
        dot_color: None,
        monogram: None,
        shortcut: None,
        status_tag: None,
        action: MagicBarAction::Translate,
    })
}

/// What `+` and a text offer.
fn build_add_todo_items(library: &Library, text: &str) -> Vec<MagicBarItem> {
    let Some(text) = clean_title(text) else {
        return Vec::new();
    };
    // A text that was cut has one more, which stands for the rest.
    let is_cut = text.chars().count() > MAX_TITLE;
    let note = is_cut.then(|| format!("Only {MAX_TITLE} characters are saved"));
    let item = |title: String, linked: bool| MagicBarItem {
        id: format!("act:add-todo:{linked}"),
        group: MagicBarGroup::Todos,
        title,
        subtitle: text.clone(),
        keywords: Vec::new(),
        badge: None,
        dot_color: None,
        monogram: None,
        shortcut: None,
        status_tag: note.clone(),
        action: MagicBarAction::AddTodo { title: text.clone(), linked },
    };
    let page = library.page.as_ref();
    let linked = page.map(|page| item(format!("Add todo with a link to {page}"), true));
    std::iter::once(item("Add todo".to_string(), false)).chain(linked).collect()
}

pub fn build_magic_bar_items(
    state: &AppState,
    runtime: &HashMap<String, ServiceRuntime>,
    recent_ids: &[String],
    library: &Library,
    raw_query: &str,
) -> MagicBarResult {
    let (mode, query) = parse_magic_bar_query(raw_query);
    let ws_by_id: HashMap<&str, &super::types::Workspace> = state
        .workspaces
        .iter()
        .map(|ws| (ws.id.as_str(), ws))
        .collect();
    let active_ws = state.active_workspace();
    let active_svc = state.active_service();
    let ws_services = state.services_in_workspace(&state.active_workspace_id);

    let service_items: Vec<MagicBarItem> = state
        .services
        .iter()
        .map(|service| {
            let ws_name = ws_by_id
                .get(service.workspace_id.as_str())
                .map_or("Workspace", |ws| ws.name.as_str());
            let meta = runtime.get(&service.id);
            let BadgeCounts { direct, indirect } = service
                .options
                .visible_badge(meta.map(|m| m.badge).unwrap_or_default());

            let status_tag = if !service.options.enabled {
                Some("Disabled".to_string())
            } else if state.is_popped_out(&service.id) {
                Some("Detached".to_string())
            } else if state.is_hibernated(&service.id) {
                Some("Hibernated".to_string())
            } else if state.split.enabled && state.split.primary_id.as_deref() == Some(&service.id)
            {
                Some("Split A".to_string())
            } else if state.split.enabled && state.split.secondary_id.as_deref() == Some(&service.id)
            {
                Some("Split B".to_string())
            } else if state.active_service_id.as_deref() == Some(&service.id) {
                Some("Active".to_string())
            } else {
                None
            };

            let display_url = meta
                .filter(|m| !m.current_url.is_empty())
                .map_or(service.url.as_str(), |m| m.current_url.as_str());
            let host = hostname_of(display_url);

            MagicBarItem {
                id: format!("svc:{}", service.id),
                group: MagicBarGroup::Services,
                title: service.name.clone(),
                subtitle: format!("{ws_name} · {host}"),
                keywords: vec![
                    ws_name.to_string(),
                    host,
                    service.url.clone(),
                    status_tag.clone().unwrap_or_default(),
                ],
                badge: if direct > 0 {
                    Some(if direct > 99 {
                        "99+".to_string()
                    } else {
                        direct.to_string()
                    })
                } else if indirect {
                    Some("•".to_string())
                } else {
                    None
                },
                dot_color: Some(service.color.clone()),
                monogram: Some(service.initials.clone()),
                shortcut: None,
                status_tag,
                action: MagicBarAction::ActivateService(service.id.clone()),
            }
        })
        .collect();

    let workspace_items: Vec<MagicBarItem> = state
        .workspaces
        .iter()
        .map(|ws| {
            let count = state
                .services
                .iter()
                .filter(|s| s.workspace_id == ws.id)
                .count();
            let noun = if count == 1 { "service" } else { "services" };
            MagicBarItem {
                id: format!("ws:{}", ws.id),
                group: MagicBarGroup::Workspaces,
                title: ws.name.clone(),
                subtitle: format!("{count} {noun}"),
                keywords: vec!["workspace".to_string(), ws.name.clone(), ws.icon.clone()],
                badge: None,
                dot_color: Some(ws.color.clone()),
                monogram: None,
                shortcut: None,
                status_tag: if ws.id == state.active_workspace_id {
                    Some("Active".to_string())
                } else {
                    None
                },
                action: MagicBarAction::ActivateWorkspace(ws.id.clone()),
            }
        })
        .collect();

    let mut action_items = vec![
        MagicBarItem {
            id: "act:add-service".to_string(),
            group: MagicBarGroup::Actions,
            title: "Add service".to_string(),
            subtitle: "Add a web app or custom URL".to_string(),
            keywords: vec![
                "new".to_string(),
                "create".to_string(),
                "service".to_string(),
                "app".to_string(),
                "url".to_string(),
            ],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: Some("Ctrl+N".to_string()),
            status_tag: None,
            action: MagicBarAction::OpenAddService {
                prefill_url: None,
                prefill_name: None,
            },
        },
        MagicBarItem {
            id: "act:new-tab".to_string(),
            group: MagicBarGroup::Actions,
            title: "New tab".to_string(),
            subtitle: "Open an address or search the web".to_string(),
            keywords: vec!["browser".to_string(), "page".to_string(), "website".to_string()],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: Some("Ctrl+T".to_string()),
            status_tag: None,
            action: MagicBarAction::NewTab,
        },
        MagicBarItem {
            id: "act:new-workspace".to_string(),
            group: MagicBarGroup::Actions,
            title: "New workspace".to_string(),
            subtitle: "Create a workspace to group services".to_string(),
            keywords: vec!["create".to_string(), "workspace".to_string()],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: None,
            status_tag: None,
            action: MagicBarAction::OpenNewWorkspace,
        },
        MagicBarItem {
            id: "act:toggle-theme".to_string(),
            group: MagicBarGroup::Actions,
            title: if state.theme == ThemeMode::Light {
                "Switch to dark theme".to_string()
            } else {
                "Switch to light theme".to_string()
            },
            subtitle: "Toggle between high-contrast light and dark appearance".to_string(),
            keywords: vec![
                "theme".to_string(),
                "dark".to_string(),
                "light".to_string(),
                "appearance".to_string(),
                "color".to_string(),
                "mode".to_string(),
            ],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: None,
            status_tag: None,
            action: MagicBarAction::ToggleTheme,
        },
        MagicBarItem {
            id: "act:toggle-rail".to_string(),
            group: MagicBarGroup::Actions,
            title: if state.settings.rail_collapsed {
                "Show sidebar".to_string()
            } else {
                "Hide sidebar".to_string()
            },
            subtitle: "The bar with your workspaces and services".to_string(),
            keywords: vec!["collapse".to_string(), "expand".to_string(), "rail".to_string()],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: Some("Ctrl+B".to_string()),
            status_tag: None,
            action: MagicBarAction::ToggleRail,
        },
        MagicBarItem {
            id: "act:downloads".to_string(),
            group: MagicBarGroup::Actions,
            title: "Downloads".to_string(),
            subtitle: "Files that you downloaded".to_string(),
            keywords: vec!["files".to_string(), "save".to_string(), "progress".to_string()],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: Some("Ctrl+J".to_string()),
            status_tag: None,
            action: MagicBarAction::OpenDownloads,
        },
        MagicBarItem {
            id: "act:panel:todos".to_string(),
            group: MagicBarGroup::Actions,
            title: PanelPage::Todos.title().to_string(),
            subtitle: "Your lists in the side panel".to_string(),
            keywords: vec!["tasks".to_string(), "reminders".to_string(), "side panel".to_string()],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: (state.settings.panel_page == PanelPage::Todos).then(|| "F9".to_string()),
            status_tag: None,
            action: MagicBarAction::OpenPanel(PanelPage::Todos),
        },
        MagicBarItem {
            id: "act:write-todo".to_string(),
            group: MagicBarGroup::Actions,
            title: "Add a todo".to_string(),
            subtitle: "Write it here after a +".to_string(),
            keywords: vec!["new task".to_string(), "create".to_string(), "reminder".to_string()],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: None,
            status_tag: None,
            action: MagicBarAction::WriteTodo,
        },
        MagicBarItem {
            id: "act:panel:snippets".to_string(),
            group: MagicBarGroup::Actions,
            title: PanelPage::Snippets.title().to_string(),
            subtitle: "Your saved texts in the side panel".to_string(),
            keywords: vec!["templates".to_string(), "replies".to_string(), "side panel".to_string()],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: (state.settings.panel_page == PanelPage::Snippets).then(|| "F9".to_string()),
            status_tag: None,
            action: MagicBarAction::OpenPanel(PanelPage::Snippets),
        },
        MagicBarItem {
            id: "act:panel:translate".to_string(),
            group: MagicBarGroup::Actions,
            title: PanelPage::Translate.title().to_string(),
            subtitle: "Your words in another language".to_string(),
            keywords: vec!["translation".to_string(), "side panel".to_string()],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: (state.settings.panel_page == PanelPage::Translate).then(|| "F9".to_string()),
            status_tag: None,
            action: MagicBarAction::OpenPanel(PanelPage::Translate),
        },
        MagicBarItem {
            id: "act:settings".to_string(),
            group: MagicBarGroup::Actions,
            title: "Settings".to_string(),
            subtitle: "Startup options, links, diagnostics and storage".to_string(),
            keywords: vec![
                "preferences".to_string(),
                "launch at login".to_string(),
                "start minimized".to_string(),
                "clear cache".to_string(),
                "search engine".to_string(),
            ],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: None,
            status_tag: None,
            action: MagicBarAction::OpenSettings,
        },
    ];
    action_items.extend(library.translate.clone());

    let quiet_choices: &[QuietChoice] = if state.settings.do_not_disturb {
        &[QuietChoice::Off]
    } else {
        &QuietChoice::ON
    };
    for &choice in quiet_choices {
        action_items.push(MagicBarItem {
            id: format!("act:quiet:{choice:?}"),
            group: MagicBarGroup::Actions,
            title: match choice {
                QuietChoice::Off => "Turn off do not disturb".to_string(),
                _ => format!("Do not disturb {}", choice.label().to_lowercase()),
            },
            subtitle: match choice {
                QuietChoice::Off => "Allow sound and notifications again".to_string(),
                _ => "Silence the sound and notifications of every service".to_string(),
            },
            keywords: vec![
                "dnd".to_string(),
                "quiet".to_string(),
                "mute all".to_string(),
                "pause notifications".to_string(),
            ],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: None,
            status_tag: None,
            action: MagicBarAction::SetQuiet(choice),
        });
    }

    if let Some(active) = active_svc {
        let is_popped = state.is_popped_out(&active.id);
        let is_hibernated = state.is_hibernated(&active.id);
        let enabled = active.options.enabled;

        action_items.push(MagicBarItem {
            id: "act:edit-service".to_string(),
            group: MagicBarGroup::Actions,
            title: format!("Edit {}", active.name),
            subtitle: "Rename, change URL, move workspace, or delete".to_string(),
            keywords: vec![
                "edit".to_string(),
                "rename".to_string(),
                "delete".to_string(),
                active.name.clone(),
            ],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: None,
            status_tag: None,
            action: MagicBarAction::EditService(active.id.clone()),
        });

        action_items.push(MagicBarItem {
            id: "act:toggle-enabled".to_string(),
            group: MagicBarGroup::Actions,
            title: if enabled {
                format!("Disable {}", active.name)
            } else {
                format!("Enable {}", active.name)
            },
            subtitle: if enabled {
                "Unload it and keep its data and logins".to_string()
            } else {
                "Load this service again".to_string()
            },
            keywords: vec![
                "enable".to_string(),
                "disable".to_string(),
                "turn off".to_string(),
                active.name.clone(),
            ],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: None,
            status_tag: None,
            action: MagicBarAction::ToggleEnabled(active.id.clone()),
        });

        if enabled && !is_hibernated {
            action_items.push(MagicBarItem {
                id: "act:reload-service".to_string(),
                group: MagicBarGroup::Actions,
                title: format!("Reload {}", active.name),
                subtitle: "Refresh the active service view".to_string(),
                keywords: vec![
                    "reload".to_string(),
                    "refresh".to_string(),
                    active.name.clone(),
                ],
                badge: None,
                dot_color: None,
                monogram: None,
                shortcut: Some("Ctrl+R".to_string()),
                status_tag: None,
                action: MagicBarAction::ReloadService(active.id.clone()),
            });
        }

        action_items.push(MagicBarItem {
            id: "act:toggle-mute".to_string(),
            group: MagicBarGroup::Actions,
            title: if active.muted {
                format!("Unmute {}", active.name)
            } else {
                format!("Mute {}", active.name)
            },
            subtitle: if active.muted {
                "Restore audio for this service".to_string()
            } else {
                "Silence audio from this service".to_string()
            },
            keywords: vec![
                "mute".to_string(),
                "unmute".to_string(),
                "audio".to_string(),
                active.name.clone(),
            ],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: None,
            status_tag: None,
            action: MagicBarAction::ToggleMute(active.id.clone()),
        });

        if is_popped {
            action_items.push(MagicBarItem {
                id: "act:focus-popout".to_string(),
                group: MagicBarGroup::Actions,
                title: format!("Focus detached {}", active.name),
                subtitle: "Raise standalone window".to_string(),
                keywords: vec!["focus".to_string(), "detached".to_string(), active.name.clone()],
                badge: None,
                dot_color: None,
                monogram: None,
                shortcut: None,
                status_tag: None,
                action: MagicBarAction::FocusPopout(active.id.clone()),
            });
            action_items.push(MagicBarItem {
                id: "act:bring-back".to_string(),
                group: MagicBarGroup::Actions,
                title: format!("Bring back {}", active.name),
                subtitle: "Reattach without reloading".to_string(),
                keywords: vec!["bring back".to_string(), "attach".to_string(), active.name.clone()],
                badge: None,
                dot_color: None,
                monogram: None,
                shortcut: None,
                status_tag: None,
                action: MagicBarAction::BringBackService(active.id.clone()),
            });
        } else if enabled {
            action_items.push(MagicBarItem {
                id: "act:popout".to_string(),
                group: MagicBarGroup::Actions,
                title: format!("Pop out {}", active.name),
                subtitle: "Detach into standalone window without reloading".to_string(),
                keywords: vec!["pop out".to_string(), "detach".to_string(), active.name.clone()],
                badge: None,
                dot_color: None,
                monogram: None,
                shortcut: Some("Ctrl+Shift+O".to_string()),
                status_tag: None,
                action: MagicBarAction::PopoutService(active.id.clone()),
            });
        }

        if enabled && !state.is_in_mini_window(&active.id) {
            action_items.push(MagicBarItem {
                id: "act:mini-window".to_string(),
                group: MagicBarGroup::Actions,
                title: format!("Open {} in a mini window", active.name),
                subtitle: "Keep a small live view on top".to_string(),
                keywords: vec![
                    "picture in picture".to_string(),
                    "pip".to_string(),
                    "always on top".to_string(),
                    active.name.clone(),
                ],
                badge: None,
                dot_color: None,
                monogram: None,
                shortcut: None,
                status_tag: None,
                action: MagicBarAction::ToggleMiniWindow(active.id.clone()),
            });
        }

        if is_hibernated {
            action_items.push(MagicBarItem {
                id: "act:wake-service".to_string(),
                group: MagicBarGroup::Actions,
                title: format!("Wake {}", active.name),
                subtitle: "Reload this hibernated service".to_string(),
                keywords: vec!["wake".to_string(), "resume".to_string(), active.name.clone()],
                badge: None,
                dot_color: None,
                monogram: None,
                shortcut: None,
                status_tag: None,
                action: MagicBarAction::WakeService(active.id.clone()),
            });
        } else if enabled {
            action_items.push(MagicBarItem {
                id: "act:hibernate-service".to_string(),
                group: MagicBarGroup::Actions,
                title: format!("Hibernate {}", active.name),
                subtitle: "Unload view to free memory".to_string(),
                keywords: vec![
                    "hibernate".to_string(),
                    "sleep".to_string(),
                    "memory".to_string(),
                    active.name.clone(),
                ],
                badge: None,
                dot_color: None,
                monogram: None,
                shortcut: None,
                status_tag: None,
                action: MagicBarAction::HibernateService(active.id.clone()),
            });
        }

        if enabled && !state.split.enabled && !is_popped {
            for partner in ws_services
                .iter()
                .filter(|c| {
                    c.id != active.id && c.options.enabled && !state.is_popped_out(&c.id)
                })
            {
                action_items.push(MagicBarItem {
                    id: format!("act:split-with:{}", partner.id),
                    group: MagicBarGroup::Actions,
                    title: format!("Split with {}", partner.name),
                    subtitle: format!("Show {} beside {}", active.name, partner.name),
                    keywords: vec![
                        "split".to_string(),
                        "side by side".to_string(),
                        active.name.clone(),
                        partner.name.clone(),
                    ],
                    badge: None,
                    dot_color: Some(partner.color.clone()),
                    monogram: Some(partner.initials.clone()),
                    shortcut: None,
                    status_tag: None,
                    action: MagicBarAction::EnableSplit {
                        primary_id: active.id.clone(),
                        secondary_id: partner.id.clone(),
                    },
                });
            }
        }
    }

    if state.split.enabled {
        action_items.push(MagicBarItem {
            id: "act:swap-split".to_string(),
            group: MagicBarGroup::Actions,
            title: "Swap split panes".to_string(),
            subtitle: "Flip left and right services".to_string(),
            keywords: vec!["split".to_string(), "swap".to_string(), "flip".to_string()],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: None,
            status_tag: None,
            action: MagicBarAction::SwapSplit,
        });
        action_items.push(MagicBarItem {
            id: "act:disable-split".to_string(),
            group: MagicBarGroup::Actions,
            title: "Exit split view".to_string(),
            subtitle: "Return to single-service view".to_string(),
            keywords: vec!["split".to_string(), "exit".to_string(), "single".to_string()],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: Some("Ctrl+\\".to_string()),
            status_tag: None,
            action: MagicBarAction::DisableSplit,
        });
    }

    let eligible_idle = ws_services
        .iter()
        .filter(|s| {
            s.options.enabled
                && state.active_service_id.as_deref() != Some(s.id.as_str())
                && !state.split_involves(&s.id)
                && !state.is_popped_out(&s.id)
                && !state.is_hibernated(&s.id)
        })
        .count();
    if eligible_idle > 0 {
        let ws_name = active_ws.map_or("workspace", |ws| ws.name.as_str());
        let noun = if eligible_idle == 1 {
            "service"
        } else {
            "services"
        };
        action_items.push(MagicBarItem {
            id: "act:hibernate-inactive".to_string(),
            group: MagicBarGroup::Actions,
            title: "Hibernate inactive services".to_string(),
            subtitle: format!("Unload {eligible_idle} idle {noun} in {ws_name}"),
            keywords: vec![
                "hibernate".to_string(),
                "sleep".to_string(),
                "idle".to_string(),
                "memory".to_string(),
            ],
            badge: None,
            dot_color: None,
            monogram: None,
            shortcut: None,
            status_tag: None,
            action: MagicBarAction::HibernateInactive,
        });
    }

    if let Some(ws) = active_ws {
        action_items.push(MagicBarItem {
            id: "act:edit-workspace".to_string(),
            group: MagicBarGroup::Actions,
            title: format!("Edit workspace: {}", ws.name),
            subtitle: "Rename, recolor, or delete workspace".to_string(),
            keywords: vec!["workspace".to_string(), "edit".to_string(), ws.name.clone()],
            badge: None,
            dot_color: Some(ws.color.clone()),
            monogram: None,
            shortcut: None,
            status_tag: None,
            action: MagicBarAction::EditWorkspace(ws.id.clone()),
        });
    }

    let allow_services = matches!(mode, MagicBarMode::All | MagicBarMode::Services);
    let allow_workspaces = matches!(mode, MagicBarMode::All | MagicBarMode::Workspaces);
    let allow_actions = matches!(mode, MagicBarMode::All | MagicBarMode::Actions);
    let allow_todos = matches!(mode, MagicBarMode::All | MagicBarMode::Todos);
    let allow_snippets = matches!(mode, MagicBarMode::All | MagicBarMode::Snippets);

    if query.is_empty() {
        let mut by_id: HashMap<&str, &MagicBarItem> = HashMap::new();
        for item in service_items
            .iter()
            .chain(workspace_items.iter())
            .chain(action_items.iter())
            .chain(library.items.iter())
        {
            by_id.insert(item.id.as_str(), item);
        }

        let single_active_id = if !state.split.enabled {
            state.active_service_id.as_ref().map(|id| format!("svc:{id}"))
        } else {
            None
        };

        // The lists of all actions and of all snippets have each of them.
        let is_complete = matches!(mode, MagicBarMode::Actions | MagicBarMode::Snippets);
        let max_items = if is_complete { usize::MAX } else { MAX_ITEMS };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut push_item = |item: &MagicBarItem| {
            if out.len() >= max_items || !seen.insert(item.id.clone()) {
                return;
            }
            let allowed = match item.group {
                MagicBarGroup::Services => allow_services,
                MagicBarGroup::Workspaces => allow_workspaces,
                MagicBarGroup::Actions => allow_actions,
                MagicBarGroup::Todos => mode == MagicBarMode::All,
                MagicBarGroup::Snippets => allow_snippets,
            };
            if allowed {
                out.push(item.clone());
            }
        };

        for recent in recent_ids {
            if single_active_id.as_deref() == Some(recent.as_str()) {
                continue;
            }
            if let Some(item) = by_id.get(recent.as_str()) {
                push_item(item);
            }
        }

        if allow_services {
            let active_ws_ids: HashSet<&str> = ws_services.iter().map(|s| s.id.as_str()).collect();
            for item in &service_items {
                if let MagicBarAction::ActivateService(ref svc_id) = item.action {
                    if active_ws_ids.contains(svc_id.as_str())
                        && single_active_id.as_deref() != Some(item.id.as_str())
                    {
                        push_item(item);
                    }
                }
            }
            for item in &service_items {
                if let MagicBarAction::ActivateService(ref svc_id) = item.action {
                    if !active_ws_ids.contains(svc_id.as_str()) {
                        push_item(item);
                    }
                }
            }
            if let Some(ref active_key) = single_active_id {
                if let Some(item) = by_id.get(active_key.as_str()) {
                    push_item(item);
                }
            }
        }

        if allow_workspaces {
            for item in &workspace_items {
                push_item(item);
            }
        }
        if allow_actions {
            for item in &action_items {
                push_item(item);
            }
        }
        if mode == MagicBarMode::Snippets {
            for item in &library.items {
                push_item(item);
            }
        }
        return MagicBarResult {
            mode,
            query,
            items: out,
        };
    }

    let recent_set: HashSet<&str> = recent_ids.iter().map(String::as_str).collect();
    let active_ws_ids: HashSet<&str> = ws_services.iter().map(|s| s.id.as_str()).collect();

    // The second number only counts among the snippets.
    let mut scored: Vec<((u32, u32), MagicBarItem)> = Vec::new();
    let candidates = service_items
        .into_iter()
        .filter(|_| allow_services)
        .chain(workspace_items.into_iter().filter(|_| allow_workspaces))
        .chain(action_items.into_iter().filter(|_| allow_actions));

    let translate = MagicBarAction::OpenPanel(PanelPage::Translate);
    let is_translate =
        |item: &MagicBarItem| item.action == translate || item.action == MagicBarAction::Translate;
    for item in candidates {
        let base = score_item(&query, &item);
        if base == 0 || (is_translate(&item) && base <= MAX_FUZZY_SCORE) {
            continue;
        }
        if item.action == MagicBarAction::Translate {
            if query.chars().count() >= MIN_TRANSLATE_QUERY {
                scored.push(((base.min(MAX_SNIPPET_SCORE), base), item));
            }
            continue;
        }
        let mut boost = 0u32;
        if recent_set.contains(item.id.as_str()) {
            boost += 5;
        }
        if let MagicBarAction::ActivateService(ref svc_id) = item.action {
            if active_ws_ids.contains(svc_id.as_str()) {
                boost += 4;
            }
            if runtime
                .get(svc_id)
                .zip(state.services.iter().find(|s| s.id == *svc_id))
                .is_some_and(|(m, s)| s.options.visible_badge(m.badge) != BadgeCounts::default())
            {
                boost += 6;
            }
        }
        scored.push(((base + boost, 0), item));
    }
    let is_allowed = |item: &&MagicBarItem| match item.group {
        MagicBarGroup::Snippets => allow_snippets,
        _ => allow_todos,
    };
    for item in library.items.iter().filter(is_allowed) {
        let base = score_item(&query, item);
        if base > MAX_FUZZY_SCORE {
            let boost = if recent_set.contains(item.id.as_str()) { 5 } else { 0 };
            // A service that matches as well comes first.
            let score = base * 7 / 10 + boost;
            let score = match item.group {
                MagicBarGroup::Snippets => (score.min(MAX_SNIPPET_SCORE), score),
                _ => (score, 0),
            };
            scored.push((score, item.clone()));
        }
    }

    let is_page = |item: &MagicBarItem| matches!(item.action, MagicBarAction::OpenPanel(_));
    let has_other = |page: bool| {
        let is_other = |item| is_page(item) == page && !is_translate(item);
        scored.iter().any(|((score, _), item)| *score > MAX_SNIPPET_SCORE && is_other(item))
    };
    // A service "Google Translate" stays before the page. "panel" means all the pages.
    if has_other(false) && !has_other(true) {
        for (score, _) in scored.iter_mut().filter(|(_, item)| item.action == translate) {
            *score = (score.0.min(MAX_SNIPPET_SCORE), score.0);
        }
    }

    let is_later = |item: &MagicBarItem| match item.action {
        // "add" and Enter goes on to add a service.
        MagicBarAction::WriteTodo => true,
        // "panel" and Enter opens the same page as F9.
        MagicBarAction::OpenPanel(page) => page != state.settings.panel_page,
        _ => false,
    };
    scored.sort_by(|(a_score, a), (b_score, b)| {
        (b_score, is_later(a), &a.title).cmp(&(a_score, is_later(b), &b.title))
    });
    let place = |action| scored.iter().position(|(_, item)| item.action == action);
    if let Some((page, selection)) = place(translate.clone()).zip(place(MagicBarAction::Translate)) {
        if page < selection {
            scored[page..=selection].rotate_right(1);
        }
    }
    let mut items: Vec<MagicBarItem> = scored.into_iter().map(|(_, item)| item).collect();
    items.truncate(MAX_ITEMS);

    if allow_actions {
        if let Some(quick_add) = build_quick_add_item(state, &query) {
            items.push(quick_add);
        }
    }
    if mode == MagicBarMode::Todos {
        items.splice(0..0, build_add_todo_items(library, &query));
    }
    MagicBarResult { mode, query, items }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::types::{Provider, ServiceRuntime};

    fn seq_id() -> impl FnMut() -> String {
        let mut n = 0usize;
        move || {
            n += 1;
            format!("id-{n}")
        }
    }

    fn build(
        state: &AppState,
        runtime: &HashMap<String, ServiceRuntime>,
        recent_ids: &[String],
        raw_query: &str,
    ) -> MagicBarResult {
        build_magic_bar_items(state, runtime, recent_ids, &Library::default(), raw_query)
    }

    /// A list "Home" with these todos, whose ids count from 1, and a page.
    fn library(titles: &[&str], page: Option<&str>) -> Library {
        let item = |(id, title): (i64, &&str)| {
            let title = title.to_string();
            todo_item(&Todo { id, list_id: 1, title, due: None, done: false, source: None }, "Home")
        };
        let items = (1..).zip(titles).map(item).collect();
        Library { items, page: page.map(str::to_string), translate: None }
    }

    fn actions(
        state: &AppState,
        library: &Library,
        recent: &[&str],
        query: &str,
    ) -> Vec<MagicBarAction> {
        let recent: Vec<String> = recent.iter().map(|id| id.to_string()).collect();
        let result = build_magic_bar_items(state, &HashMap::new(), &recent, library, query);
        result.items.into_iter().map(|item| item.action).collect()
    }

    fn is_todo(action: &MagicBarAction) -> bool {
        matches!(action, MagicBarAction::ShowTodo(_))
    }

    #[test]
    fn parse_magic_bar_query_recognizes_prefixes() {
        assert_eq!(
            parse_magic_bar_query("  > split "),
            (MagicBarMode::Actions, "split".to_string())
        );
        assert_eq!(
            parse_magic_bar_query("@mail"),
            (MagicBarMode::Services, "mail".to_string())
        );
        assert_eq!(
            parse_magic_bar_query("#ops"),
            (MagicBarMode::Workspaces, "ops".to_string())
        );
        assert_eq!(
            parse_magic_bar_query(" + buy milk "),
            (MagicBarMode::Todos, "buy milk".to_string())
        );
        assert_eq!(
            parse_magic_bar_query(" / my address "),
            (MagicBarMode::Snippets, "my address".to_string())
        );
    }

    #[test]
    fn a_plus_adds_the_text_and_offers_the_link_second() {
        let state = AppState::initial_with_id(seq_id());
        let add = |linked| MagicBarAction::AddTodo { title: "Buy milk".to_string(), linked };
        let todos = ["Call Ann", "Buy milk and bread"];
        let found = actions(&state, &library(&todos, Some("Slack")), &[], "+Buy milk");
        assert_eq!(found, [add(false), add(true), MagicBarAction::ShowTodo(2)]);
        let found = actions(&state, &library(&[], None), &[], " + Buy  milk\t\0");
        assert_eq!(found, [add(false)]);
        let found = actions(&state, &library(&todos, None), &["todo:2"], "+Buy milk");
        assert_eq!(found, [add(false), MagicBarAction::ShowTodo(2)]);

        let library = library(&["Call Ann"], Some("Slack"));
        let result = build_magic_bar_items(&state, &HashMap::new(), &[], &library, "+Buy milk");
        assert_eq!(result.mode, MagicBarMode::Todos);
        let shown = |at: usize| (&result.items[at].title[..], &result.items[at].subtitle[..]);
        assert_eq!(shown(0), ("Add todo", "Buy milk"));
        assert_eq!(shown(1), ("Add todo with a link to Slack", "Buy milk"));
    }

    #[test]
    fn a_text_that_is_too_long_for_a_todo_says_so() {
        let tags = |length: usize| {
            let query = format!("+{}", "w".repeat(length));
            let library = library(&[], Some("Slack"));
            let state = AppState::initial_with_id(seq_id());
            let res = build_magic_bar_items(&state, &HashMap::new(), &[], &library, &query);
            res.items.into_iter().map(|item| item.status_tag).collect::<Vec<_>>()
        };
        assert_eq!(tags(500), [None, None]);
        let note = Some("Only 500 characters are saved".to_string());
        assert_eq!(tags(501), [note.clone(), note]);
    }

    #[test]
    fn a_plus_alone_offers_nothing_that_enter_could_run() {
        let state = AppState::initial_with_id(seq_id());
        let library = library(&["Call Ann"], Some("Slack"));
        for query in ["+", " +  ", "+\0", "+\u{7}"] {
            assert_eq!(actions(&state, &library, &["todo:1"], query), [], "{query:?}");
        }
    }

    #[test]
    fn without_a_plus_no_text_becomes_a_todo() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        state.create_service("Slack", "app.slack.com", None, "", "", true, &mut make_id).unwrap();
        let library = library(&["Call Ann"], Some("Slack"));
        for query in ["slaxk", "Buy milk", "add buy milk", ">buy", "@+buy", "claude.ai"] {
            let found = actions(&state, &library, &[], query);
            let is_added = |action: &MagicBarAction| matches!(action, MagicBarAction::AddTodo { .. });
            assert!(!found.iter().any(is_added), "{query}: {found:?}");
        }
        assert_eq!(actions(&state, &library, &[], "slaxk"), []);
        for query in ["add a todo", ">todo", "new task", ">"] {
            let found = actions(&state, &library, &[], query);
            assert!(found.contains(&MagicBarAction::WriteTodo), "{query}: {found:?}");
        }
    }

    #[test]
    fn adding_a_service_comes_before_adding_a_todo() {
        let state = AppState::initial_with_id(seq_id());
        let first = |query: &str| build(&state, &HashMap::new(), &[], query).items.remove(0).action;
        let add_service = MagicBarAction::OpenAddService { prefill_url: None, prefill_name: None };
        for query in ["a", "ad", "add", "add ", "cr", "create", "dd", ">add", ">create"] {
            assert_eq!(first(query), add_service, "{query}");
        }
        for query in ["add a", "add a todo", "new task"] {
            assert_eq!(first(query), MagicBarAction::WriteTodo, "{query}");
        }
    }

    #[test]
    fn todos_are_found_by_a_part_of_a_word_and_by_their_list() {
        let state = AppState::initial_with_id(seq_id());
        let library = library(&["Call Ann about the invoice", "Order a chair"], None);
        for (query, ids) in [
            ("call", &[1][..]),
            ("voice", &[1]),
            ("ANN ABOUT", &[1]),
            ("chai", &[2]),
            ("home", &[1, 2]),
            // Only the letters are there, in this order.
            ("clnn", &[]),
            ("orch", &[]),
            ("milk", &[]),
        ] {
            let found = actions(&state, &library, &[], query);
            let found: Vec<_> = found.into_iter().filter(is_todo).collect();
            let expected: Vec<_> = ids.iter().map(|id| MagicBarAction::ShowTodo(*id)).collect();
            assert_eq!(found, expected, "{query}");
        }
    }

    #[test]
    fn todos_stay_out_of_the_other_lists() {
        let state = AppState::initial_with_id(seq_id());
        let library = library(&["Call Ann", "Settings"], Some("Slack"));
        for query in ["", ">", "@", "#", ">call", "@call", "#call", ">settings"] {
            let found = actions(&state, &library, &[], query);
            assert!(!found.iter().any(is_todo), "{query}");
        }
        // Only the one that was used is offered without a query.
        let found = actions(&state, &library, &["todo:1", "todo:7"], "");
        assert_eq!(found[0], MagicBarAction::ShowTodo(1));
        assert_eq!(found.iter().filter(|action| is_todo(action)).count(), 1);
        for query in [">", "@", "#"] {
            assert!(!actions(&state, &library, &["todo:1"], query).iter().any(is_todo), "{query}");
        }
    }

    fn snippets(names: &[(&str, &str)]) -> Library {
        let item = |(name, body): &(&str, &str)| {
            let snippet =
                Snippet { id: name.to_string(), name: name.to_string(), body: body.to_string() };
            snippet_item(&snippet, "Slack")
        };
        Library { items: names.iter().map(item).collect(), ..Library::default() }
    }

    fn insert(name: &str) -> MagicBarAction {
        MagicBarAction::InsertSnippet(name.to_string())
    }

    fn is_snippet(action: &MagicBarAction) -> bool {
        matches!(action, MagicBarAction::InsertSnippet(_))
    }

    #[test]
    fn a_slash_lists_all_snippets_and_nothing_else() {
        let state = AppState::initial_with_id(seq_id());
        let names: Vec<String> = (0..MAX_ITEMS + 5).map(|number| format!("n{number}")).collect();
        let pairs: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "text")).collect();
        let mut library = snippets(&pairs);
        library.items.extend(self::library(&["n1"], None).items);
        for query in ["/", " / "] {
            let found = actions(&state, &library, &[], query);
            assert!(found.into_iter().eq(names.iter().map(|name| insert(name))), "{query}");
        }
        assert_eq!(actions(&state, &library, &[], "/n1")[0], insert("n1"));
        assert!(!actions(&state, &library, &[], "/n1").iter().any(is_todo));
        assert_eq!(actions(&state, &library, &["snippet:n7"], "/")[0], insert("n7"));
        // Without a page there are none.
        for query in ["/", "/settings"] {
            assert_eq!(actions(&state, &Library::default(), &[], query), []);
        }
    }

    #[test]
    fn snippets_are_found_by_name_and_by_content() {
        let state = AppState::initial_with_id(seq_id());
        let library = snippets(&[("Greeting", "Dear Ann,\nMany thanks"), ("Address", "Main Street 1")]);
        for query in ["greet", "/greet", "/ Greeting", "many thanks", "/thanks"] {
            assert_eq!(actions(&state, &library, &[], query), [insert("Greeting")], "{query}");
        }
        assert_eq!(actions(&state, &library, &[], "main street"), [insert("Address")]);
        // Each of them goes into the same page.
        for query in ["slack", "/slack", "/insert into"] {
            assert!(!actions(&state, &library, &[], query).iter().any(is_snippet), "{query}");
        }
    }

    #[test]
    fn a_snippet_comes_after_all_that_opens_something() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        let mut service = |name: &str| {
            let id = state
                .create_service(name, "a.example", None, "", "", true, &mut make_id)
                .unwrap();
            MagicBarAction::ActivateService(id)
        };
        let (gmail, telegram) = (service("Gmail"), service("Telegram"));
        let library = snippets(&[
            ("Address", "Many greetings"),
            ("Greeting", "Hello"),
            ("Mailing address", "Main Street 1"),
        ]);
        let recent = ["snippet:Mailing address", "snippet:Greeting"];
        for (query, first, snippet) in [
            ("mail", &gmail, "Mailing address"),
            ("gr", &telegram, "Greeting"),
            ("todos", &MagicBarAction::OpenPanel(PanelPage::Todos), ""),
        ] {
            let found = actions(&state, &library, &recent, query);
            assert_eq!(&found[0], first, "{query}");
            assert!(snippet.is_empty() || found.contains(&insert(snippet)), "{query}");
        }
        // The letters of "Gmail" are not a part of a word there.
        for query in ["mailing", "/mail"] {
            assert_eq!(actions(&state, &library, &[], query)[0], insert("Mailing address"), "{query}");
        }
        // A name counts more than the text.
        for query in ["greeting", "/greet"] {
            assert_eq!(actions(&state, &library, &[], query)[0], insert("Greeting"), "{query}");
        }
    }

    #[test]
    fn snippets_stay_out_of_the_other_lists() {
        let state = AppState::initial_with_id(seq_id());
        let library = snippets(&[("Settings", "text"), ("Personal", "text")]);
        for query in ["", ">", "@", "#", "+", ">settings", "@personal", "#personal", "+settings"] {
            assert!(!actions(&state, &library, &[], query).iter().any(is_snippet), "{query}");
        }
        let recent = ["snippet:Settings"];
        assert_eq!(actions(&state, &library, &recent, "")[0], insert("Settings"));
        for query in [">", "@", "#", "+"] {
            assert!(!actions(&state, &library, &recent, query).iter().any(is_snippet), "{query}");
        }
    }

    #[test]
    fn enter_alone_inserts_no_snippet() {
        let state = AppState::initial_with_id(seq_id());
        let library = snippets(&[("Greeting", "text")]);
        let recent = ["snippet:Greeting".to_string()];
        for (query, recent, needs_choice) in [
            ("/", &recent[..0], true),
            ("/ ", &recent[..0], true),
            ("", &recent[..], true),
            ("/g", &recent[..], false),
            ("g", &recent[..], false),
            ("", &recent[..0], false),
            (">", &recent[..], false),
        ] {
            let result = build_magic_bar_items(&state, &HashMap::new(), recent, &library, query);
            assert_eq!(result.needs_choice(), needs_choice, "{query:?}");
        }
    }

    #[test]
    fn a_service_comes_before_a_todo_that_matches_as_well() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        let slack = state
            .create_service("Slack", "app.slack.com", None, "", "", true, &mut make_id)
            .unwrap();
        // The service of another workspace gets no bonus.
        let home = state.active_workspace_id.clone();
        let other = state.create_workspace("Other", "", "", &mut make_id).unwrap();
        for workspace in [home, other] {
            state.activate_workspace(&workspace).unwrap();
            let library = library(&["Slack", "Slack Bob"], None);
            for query in ["sla", "slack", "lac"] {
                let found = actions(&state, &library, &["todo:1", "todo:2"], query);
                let service = MagicBarAction::ActivateService(slack.clone());
                assert_eq!(found[0], service, "{query}");
                assert_eq!(found.iter().filter(|action| is_todo(action)).count(), 2, "{query}");
            }
        }
    }

    #[test]
    fn score_match_orders_exact_before_prefix_boundary_substring_fuzzy() {
        let exact = score_match("slack", "Slack", &[]);
        let prefix = score_match("sla", "Slack", &[]);
        let boundary = score_match("sla", "Team Slack", &[]);
        let substring = score_match("lac", "Slack", &[]);
        let fuzzy = score_match("slk", "Slack", &[]);
        assert!(exact > prefix);
        assert!(prefix > boundary);
        assert!(boundary > substring);
        assert!(substring > fuzzy);
        assert_eq!(score_match("zzz", "Slack", &[]), 0);
    }

    #[test]
    fn empty_query_places_previous_service_first_with_badge() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        let slack = state
            .create_service("Slack", "app.slack.com", None, "", "", true, &mut make_id)
            .unwrap();
        let gmail = state
            .create_service("Gmail", "mail.google.com", None, "", "", true, &mut make_id)
            .unwrap();

        let mut runtime = HashMap::new();
        runtime.insert(
            slack.clone(),
            ServiceRuntime {
                loading: false,
                current_url: "https://app.slack.com".to_string(),
                landing: Default::default(),
                badge: BadgeCounts {
                    direct: 5,
                    indirect: false,
                },
            },
        );
        let res = build(&state, &runtime, &[format!("svc:{slack}")], "");
        assert_eq!(res.items[0].id, format!("svc:{slack}"));
        assert_eq!(res.items[0].badge.as_deref(), Some("5"));
        let gmail_pos = res
            .items
            .iter()
            .position(|item| item.id == format!("svc:{gmail}"))
            .unwrap();
        assert!(gmail_pos > 0);
    }

    #[test]
    fn contextual_split_and_hibernate_inactive_actions_follow_state() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        let mail = state
            .create_service("Mail", "mail.example.com", None, "", "", true, &mut make_id)
            .unwrap();
        let chat = state
            .create_service("Chat", "chat.example.com", None, "", "", true, &mut make_id)
            .unwrap();
        let docs = state
            .create_service("Docs", "docs.example.com", None, "", "", true, &mut make_id)
            .unwrap();

        state.popout_service(&docs).unwrap();
        state.activate_service(&mail).unwrap();
        let res = build(&state, &HashMap::new(), &[], ">");
        assert!(res.items.iter().any(|i| i.id == format!("act:split-with:{chat}")));
        assert!(!res.items.iter().any(|i| i.id == format!("act:split-with:{docs}")));
        assert!(res.items.iter().any(|i| i.id == "act:hibernate-inactive"));

        state.enable_split(&mail, &chat, None).unwrap();
        let split_res = build(&state, &HashMap::new(), &[], ">");
        assert!(split_res.items.iter().any(|i| i.id == "act:swap-split"));
        assert!(split_res.items.iter().any(|i| i.id == "act:disable-split"));
        assert!(!split_res.items.iter().any(|i| i.id == "act:hibernate-inactive"));
    }

    #[test]
    fn a_disabled_service_offers_enabling_and_nothing_that_would_load_it() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        let mail = state
            .create_service("Mail", "mail.example.com", None, "", "", true, &mut make_id)
            .unwrap();
        let chat = state
            .create_service("Chat", "chat.example.com", None, "", "", false, &mut make_id)
            .unwrap();
        state.set_service_enabled(&chat, false).unwrap();
        let unread = ServiceRuntime {
            badge: BadgeCounts { direct: 5, indirect: false },
            ..ServiceRuntime::default()
        };
        let runtime = HashMap::from([(chat.clone(), unread)]);
        let ids = |state: &AppState, query: &str| -> Vec<String> {
            let items = build(state, &runtime, &[], query).items;
            items.into_iter().map(|i| i.id).collect()
        };

        let services = build(&state, &runtime, &[], "@chat").items;
        assert_eq!(services[0].status_tag.as_deref(), Some("Disabled"));
        assert_eq!(services[0].badge, None);
        let actions = ids(&state, ">");
        assert!(!actions.contains(&format!("act:split-with:{chat}")));
        assert!(!actions.contains(&"act:hibernate-inactive".to_string()));

        state.activate_service(&chat).unwrap();
        let actions = ids(&state, ">");
        for hidden in ["reload-service", "popout", "hibernate-service", "wake-service"] {
            assert!(!actions.contains(&format!("act:{hidden}")), "{hidden}");
        }
        assert!(!actions.contains(&format!("act:split-with:{mail}")));
        let toggle = build(&state, &runtime, &[], ">enable").items;
        assert_eq!(toggle[0].title, "Enable Chat");
        assert_eq!(toggle[0].action, MagicBarAction::ToggleEnabled(chat));
    }

    #[test]
    fn the_mini_window_is_offered_while_the_service_is_not_in_it() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        let mail = state
            .create_service("Mail", "mail.example.com", None, "", "", true, &mut make_id)
            .unwrap();
        let found = |state: &AppState| {
            let items = build(state, &HashMap::new(), &[], ">mini window").items;
            items.into_iter().find(|i| i.action == MagicBarAction::ToggleMiniWindow(mail.clone()))
        };
        assert_eq!(found(&state).unwrap().title, "Open Mail in a mini window");
        state.popout_service(&mail).unwrap();
        assert!(found(&state).is_some());
        state.open_mini_window(&mail).unwrap();
        assert!(found(&state).is_none());
        let bring_back = MagicBarAction::BringBackService(mail.clone());
        let items = build(&state, &HashMap::new(), &[], ">bring back").items;
        assert_eq!(items[0].action, bring_back);
        state.set_service_enabled(&mail, false).unwrap();
        assert!(found(&state).is_none());
    }

    #[test]
    fn quick_add_url_suggests_new_valid_domains_only() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        state
            .create_service("Linear", "https://linear.app", None, "", "", true, &mut make_id)
            .unwrap();

        let added = build(&state, &HashMap::new(), &[], "claude.ai");
        assert!(added.items.iter().any(|i| i.id == "act:quick-add-url"));

        let dup = build(&state, &HashMap::new(), &[], "linear.app");
        assert!(!dup.items.iter().any(|i| i.id == "act:quick-add-url"));

        let unsafe_js = build(&state, &HashMap::new(), &[], "javascript:alert(1)");
        assert!(!unsafe_js.items.iter().any(|i| i.id == "act:quick-add-url"));
    }

    #[test]
    fn sidebar_action_names_what_it_will_do() {
        let mut state = AppState::initial_with_id(seq_id());
        let found = |state: &AppState| {
            build(state, &HashMap::new(), &[], "> sidebar").items[0].clone()
        };
        let item = found(&state);
        assert_eq!(item.title, "Hide sidebar");
        assert_eq!(item.shortcut.as_deref(), Some("Ctrl+B"));
        assert_eq!(item.action, MagicBarAction::ToggleRail);
        state.settings.rail_collapsed = true;
        assert_eq!(found(&state).title, "Show sidebar");
    }

    #[test]
    fn downloads_are_found_by_name_and_among_all_actions() {
        let state = AppState::initial_with_id(seq_id());
        for query in [">", "downloads", ">files"] {
            let res = build(&state, &HashMap::new(), &[], query);
            let found = res.items.iter().any(|i| i.action == MagicBarAction::OpenDownloads);
            assert!(found, "{query}");
        }
    }

    #[test]
    fn the_pages_of_the_panel_are_found_and_its_key_is_at_the_one_that_it_opens() {
        let mut state = AppState::initial_with_id(seq_id());
        for (page, queries) in [
            (PanelPage::Todos, ["todos", ">todos", "tasks", "side panel"]),
            (PanelPage::Snippets, ["snippets", ">snippets", "templates", "side panel"]),
            (PanelPage::Translate, ["translate", ">trans", "translation", "side panel"]),
        ] {
            for query in queries {
                for last_page in PanelPage::ALL {
                    state.settings.panel_page = last_page;
                    let res = build(&state, &HashMap::new(), &[], query);
                    let opens = MagicBarAction::OpenPanel(page);
                    let found = res.items.iter().find(|item| item.action == opens).expect(query);
                    assert_eq!(found.title, page.title());
                    assert_eq!(found.shortcut.as_deref(), (page == last_page).then_some("F9"));
                }
            }
        }
    }

    #[test]
    fn what_all_pages_of_the_panel_match_opens_the_one_of_its_key() {
        let mut state = AppState::initial_with_id(seq_id());
        for page in PanelPage::ALL {
            state.settings.panel_page = page;
            for query in ["panel", ">panel", "side p", "side panel", "your"] {
                let res = build(&state, &HashMap::new(), &[], query);
                assert_eq!(res.items[0].action, MagicBarAction::OpenPanel(page), "{query}");
            }
            for (query, named) in [("to", PanelPage::Todos), ("sn", PanelPage::Snippets)] {
                let res = build(&state, &HashMap::new(), &[], query);
                assert_eq!(res.items[0].action, MagicBarAction::OpenPanel(named), "{query}");
            }
        }
    }

    #[test]
    fn what_already_has_the_word_translate_in_it_stays_first() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        let opens = MagicBarAction::OpenPanel(PanelPage::Translate);
        let snippet = snippets(&[("Translate", "Please translate this")]);
        for query in ["tran", "translate", ">translate"] {
            assert_eq!(actions(&state, &snippet, &[], query)[0], opens, "{query}");
        }
        let todo = library(&["Translate the letter"], None);
        let found = actions(&state, &todo, &[], "translate");
        assert_eq!(found[..2], [MagicBarAction::ShowTodo(1), opens.clone()]);

        let service = "Google Translate";
        let id = state.create_service(service, "a.example", None, "", "", true, &mut make_id).unwrap();
        for page in PanelPage::ALL {
            state.settings.panel_page = page;
            let found = actions(&state, &snippet, &[], "translate");
            assert_eq!(found[0], MagicBarAction::ActivateService(id.clone()));
            assert_eq!(found[found.len() - 2..], [opens.clone(), insert("Translate")]);
        }
    }

    /// Text is selected in Slack, and DeepL is set up.
    fn with_selection(library: Library) -> Library {
        let settings = TranslationSettings {
            provider: Some(Provider::DeepL),
            address: "https://api-free.deepl.com".to_string(),
            has_key: true,
            ..TranslationSettings::default()
        };
        Library { translate: translate_item(&settings, "Slack"), ..library }
    }

    #[test]
    fn the_item_for_a_selection_names_its_page_and_who_gets_it() {
        let item = with_selection(Library::default()).translate.unwrap();
        assert_eq!(item.title, "Translate selection with DeepL");
        assert_eq!(item.subtitle, "Sends the selected text of Slack to api-free.deepl.com");
        assert_eq!(translate_item(&TranslationSettings::default(), "Slack"), None);
    }

    #[test]
    fn translate_and_enter_sends_the_selection_or_opens_the_page() {
        let mut state = AppState::initial_with_id(seq_id());
        let [selection, none] = [with_selection(Library::default()), Library::default()];
        let opens = MagicBarAction::OpenPanel(PanelPage::Translate);
        for page in PanelPage::ALL {
            state.settings.panel_page = page;
            for query in ["tran", "translate", ">translate", "translation"] {
                let found = actions(&state, &selection, &[], query);
                assert_eq!(found[..2], [MagicBarAction::Translate, opens.clone()], "{query}");
                assert_eq!(actions(&state, &none, &[], query)[0], opens, "{query}");
            }
        }
        for query in ["selection", "deepl"] {
            assert_eq!(actions(&state, &selection, &[], query)[0], MagicBarAction::Translate);
        }
    }

    #[test]
    fn a_selection_is_not_sent_by_a_query_that_means_something_else() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        let selection = with_selection(library(&["Translate the letter"], None));
        let is_found = |state: &AppState, query: &str| {
            actions(state, &selection, &[], query).contains(&MagicBarAction::Translate)
        };
        assert_eq!(actions(&state, &selection, &[], "translate")[0], MagicBarAction::ShowTodo(1));
        for query in ["t", "tr", "se", "slack", "sends", "text", "api-free", "panel", "trseldpl"] {
            assert!(!is_found(&state, query), "{query}");
        }
        for query in ["@", "@translate", "#translate", "+translate", "/translate"] {
            assert!(!is_found(&state, query), "{query}");
        }
        for service in ["Google Translate", "DeepL"] {
            let id =
                state.create_service(service, "a.example", None, "", "", true, &mut make_id).unwrap();
            let query = service.split(' ').next_back().unwrap();
            let found = actions(&state, &selection, &[], query);
            assert_eq!(found[0], MagicBarAction::ActivateService(id), "{query}");
            assert!(found.contains(&MagicBarAction::Translate), "{query}");
        }
    }

    #[test]
    fn enter_alone_sends_no_selection() {
        let state = AppState::initial_with_id(seq_id());
        let library = with_selection(Library::default());
        let recent = ["act:translate-selection".to_string()];
        for (query, needs_choice) in [("", true), (">", true), ("translate", false)] {
            let result = build_magic_bar_items(&state, &HashMap::new(), &recent, &library, query);
            assert_eq!(result.items[0].action, MagicBarAction::Translate, "{query}");
            assert_eq!(result.needs_choice(), needs_choice, "{query}");
        }
    }

    #[test]
    fn the_list_of_all_actions_has_room_for_every_action() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        let [mail, chat, ..] = std::array::from_fn::<_, 15, _>(|number| {
            let name = number.to_string();
            state.create_service(&name, "a.example", None, "", "", true, &mut make_id).unwrap()
        });
        state.activate_service(&mail).unwrap();
        let shown = |state: &AppState| -> Vec<String> {
            let library = with_selection(Library::default());
            let res = build_magic_bar_items(state, &HashMap::new(), &[], &library, ">");
            res.items.into_iter().map(|item| item.id).collect()
        };
        for split in [false, true] {
            if split {
                state.enable_split(&mail, &chat, None).unwrap();
            }
            let shown = shown(&state);
            assert!(shown.contains(&"act:panel:todos".to_string()), "{shown:?}");
            assert!(shown.contains(&"act:panel:snippets".to_string()), "{shown:?}");
            assert!(shown.contains(&"act:panel:translate".to_string()), "{shown:?}");
            assert!(shown.contains(&"act:translate-selection".to_string()), "{shown:?}");
            assert!(shown.contains(&"act:write-todo".to_string()), "{shown:?}");
            // The last action of the list.
            assert!(shown.contains(&"act:edit-workspace".to_string()), "{shown:?}");
        }
    }

    #[test]
    fn do_not_disturb_offers_its_durations_or_the_way_out() {
        let mut state = AppState::initial_with_id(seq_id());
        let offered = |state: &AppState| -> Vec<(String, MagicBarAction)> {
            build(state, &HashMap::new(), &[], ">do not disturb")
                .items
                .into_iter()
                .filter(|item| matches!(item.action, MagicBarAction::SetQuiet(_)))
                .map(|item| (item.title, item.action))
                .collect()
        };
        let choices = offered(&state);
        assert_eq!(choices.len(), QuietChoice::ON.len());
        let half_hour = MagicBarAction::SetQuiet(QuietChoice::HalfHour);
        assert!(choices.contains(&("Do not disturb for 30 minutes".to_string(), half_hour)));

        state.settings.do_not_disturb = true;
        let off = MagicBarAction::SetQuiet(QuietChoice::Off);
        assert_eq!(offered(&state), [("Turn off do not disturb".to_string(), off)]);
    }

    #[test]
    fn settings_action_is_found_by_name_and_by_what_it_contains() {
        let mut make_id = seq_id();
        let state = AppState::initial_with_id(&mut make_id);
        for query in [">", "settings", ">preferences", ">diagnostics"] {
            let res = build(&state, &HashMap::new(), &[], query);
            assert!(
                res.items.iter().any(|i| i.action == MagicBarAction::OpenSettings),
                "{query}"
            );
        }
    }
}
