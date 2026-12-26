use std::collections::{HashMap, HashSet};

use super::quiet::QuietChoice;
use super::types::{
    hostname_of, normalize_service_url, AppState, BadgeCounts, PanelPage, ServiceRuntime, ThemeMode,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MagicBarMode {
    All,
    Actions,
    Services,
    Workspaces,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MagicBarGroup {
    Services,
    Workspaces,
    Actions,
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

const MAX_ITEMS: usize = 25;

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
        return 25u32.saturating_sub(gaps.min(17) as u32).max(8);
    }
    0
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

pub fn build_magic_bar_items(
    state: &AppState,
    runtime: &HashMap<String, ServiceRuntime>,
    recent_ids: &[String],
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

    if query.is_empty() {
        let mut by_id: HashMap<&str, &MagicBarItem> = HashMap::new();
        for item in service_items
            .iter()
            .chain(workspace_items.iter())
            .chain(action_items.iter())
        {
            by_id.insert(item.id.as_str(), item);
        }

        let single_active_id = if !state.split.enabled {
            state.active_service_id.as_ref().map(|id| format!("svc:{id}"))
        } else {
            None
        };

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut push_item = |item: &MagicBarItem| {
            if out.len() >= MAX_ITEMS || !seen.insert(item.id.clone()) {
                return;
            }
            let allowed = match item.group {
                MagicBarGroup::Services => allow_services,
                MagicBarGroup::Workspaces => allow_workspaces,
                MagicBarGroup::Actions => allow_actions,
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
        return MagicBarResult {
            mode,
            query,
            items: out,
        };
    }

    let recent_set: HashSet<&str> = recent_ids.iter().map(String::as_str).collect();
    let active_ws_ids: HashSet<&str> = ws_services.iter().map(|s| s.id.as_str()).collect();

    let mut scored: Vec<(u32, MagicBarItem)> = Vec::new();
    let candidates = service_items
        .into_iter()
        .filter(|_| allow_services)
        .chain(workspace_items.into_iter().filter(|_| allow_workspaces))
        .chain(action_items.into_iter().filter(|_| allow_actions));

    for item in candidates {
        let mut extras = Vec::with_capacity(item.keywords.len() + 1);
        extras.push(item.subtitle.clone());
        extras.extend(item.keywords.iter().cloned());
        let base = score_match(&query, &item.title, &extras);
        if base == 0 {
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
        scored.push((base + boost, item));
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.title.cmp(&b.1.title)));
    let mut items: Vec<MagicBarItem> = scored.into_iter().map(|(_, item)| item).collect();

    if allow_actions {
        if let Some(quick_add) = build_quick_add_item(state, &query) {
            items.push(quick_add);
        }
    }
    items.truncate(MAX_ITEMS);
    MagicBarResult { mode, query, items }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::types::ServiceRuntime;

    fn seq_id() -> impl FnMut() -> String {
        let mut n = 0usize;
        move || {
            n += 1;
            format!("id-{n}")
        }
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
        let res = build_magic_bar_items(&state, &runtime, &[format!("svc:{slack}")], "");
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
        let res = build_magic_bar_items(&state, &HashMap::new(), &[], ">");
        assert!(res.items.iter().any(|i| i.id == format!("act:split-with:{chat}")));
        assert!(!res.items.iter().any(|i| i.id == format!("act:split-with:{docs}")));
        assert!(res.items.iter().any(|i| i.id == "act:hibernate-inactive"));

        state.enable_split(&mail, &chat, None).unwrap();
        let split_res = build_magic_bar_items(&state, &HashMap::new(), &[], ">");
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
            let items = build_magic_bar_items(state, &runtime, &[], query).items;
            items.into_iter().map(|i| i.id).collect()
        };

        let services = build_magic_bar_items(&state, &runtime, &[], "@chat").items;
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
        let toggle = build_magic_bar_items(&state, &runtime, &[], ">enable").items;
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
            let items = build_magic_bar_items(state, &HashMap::new(), &[], ">mini window").items;
            items.into_iter().find(|i| i.action == MagicBarAction::ToggleMiniWindow(mail.clone()))
        };
        assert_eq!(found(&state).unwrap().title, "Open Mail in a mini window");
        state.popout_service(&mail).unwrap();
        assert!(found(&state).is_some());
        state.open_mini_window(&mail).unwrap();
        assert!(found(&state).is_none());
        let bring_back = MagicBarAction::BringBackService(mail.clone());
        let items = build_magic_bar_items(&state, &HashMap::new(), &[], ">bring back").items;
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

        let added = build_magic_bar_items(&state, &HashMap::new(), &[], "claude.ai");
        assert!(added.items.iter().any(|i| i.id == "act:quick-add-url"));

        let dup = build_magic_bar_items(&state, &HashMap::new(), &[], "linear.app");
        assert!(!dup.items.iter().any(|i| i.id == "act:quick-add-url"));

        let unsafe_js =
            build_magic_bar_items(&state, &HashMap::new(), &[], "javascript:alert(1)");
        assert!(!unsafe_js.items.iter().any(|i| i.id == "act:quick-add-url"));
    }

    #[test]
    fn sidebar_action_names_what_it_will_do() {
        let mut state = AppState::initial_with_id(seq_id());
        let found = |state: &AppState| {
            build_magic_bar_items(state, &HashMap::new(), &[], "> sidebar").items[0].clone()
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
            let res = build_magic_bar_items(&state, &HashMap::new(), &[], query);
            let found = res.items.iter().any(|i| i.action == MagicBarAction::OpenDownloads);
            assert!(found, "{query}");
        }
    }

    #[test]
    fn todos_are_found_by_name_and_with_the_key_of_the_panel() {
        let state = AppState::initial_with_id(seq_id());
        for query in ["todos", ">todos", "tasks", "side panel"] {
            let res = build_magic_bar_items(&state, &HashMap::new(), &[], query);
            let todos = MagicBarAction::OpenPanel(PanelPage::Todos);
            let found = res.items.iter().find(|item| item.action == todos).expect(query);
            assert_eq!(found.title, "Todos");
            assert_eq!(found.shortcut.as_deref(), Some("F9"));
        }
    }

    #[test]
    fn the_list_of_all_actions_has_room_for_every_action() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        let [mail, chat, ..] = ["Mail", "Chat", "Docs", "Code", "News"].map(|name| {
            state.create_service(name, "a.example", None, "", "", true, &mut make_id).unwrap()
        });
        state.activate_service(&mail).unwrap();
        let shown = |state: &AppState| -> Vec<String> {
            let res = build_magic_bar_items(state, &HashMap::new(), &[], ">");
            res.items.into_iter().map(|item| item.id).collect()
        };
        for split in [false, true] {
            if split {
                state.enable_split(&mail, &chat, None).unwrap();
            }
            let shown = shown(&state);
            assert!(shown.contains(&"act:panel:todos".to_string()), "{shown:?}");
            // The last action of the list.
            assert!(shown.contains(&"act:edit-workspace".to_string()), "{shown:?}");
        }
    }

    #[test]
    fn do_not_disturb_offers_its_durations_or_the_way_out() {
        let mut state = AppState::initial_with_id(seq_id());
        let offered = |state: &AppState| -> Vec<(String, MagicBarAction)> {
            build_magic_bar_items(state, &HashMap::new(), &[], ">do not disturb")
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
            let res = build_magic_bar_items(&state, &HashMap::new(), &[], query);
            assert!(
                res.items.iter().any(|i| i.action == MagicBarAction::OpenSettings),
                "{query}"
            );
        }
    }
}
