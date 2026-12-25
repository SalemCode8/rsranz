use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use super::types::{
    derive_initials, normalize_service_url, normalize_workspace_icon, AppSettings, AppState,
    DomainError, RailSeparator, ServiceItem, ServiceOptions, SplitState, ThemeMode, WindowGeometry, Workspace,
    ZoomStep, DEFAULT_WORKSPACE_ICON, SPLIT_MAX_RATIO, SPLIT_MIN_RATIO, WINDOW_MIN_HEIGHT,
    WINDOW_MIN_WIDTH, WORKSPACE_COLORS,
};

pub fn new_id() -> String {
    Uuid::new_v4().to_string()
}

pub fn clamp_split_ratio(ratio: f64) -> f64 {
    if !ratio.is_finite() {
        return 0.5;
    }
    ratio.clamp(SPLIT_MIN_RATIO, SPLIT_MAX_RATIO)
}

fn push_unique(list: &mut Vec<String>, id: &str) {
    if !list.iter().any(|existing| existing == id) {
        list.push(id.to_string());
    }
}

fn remove_id(list: &mut Vec<String>, id: &str) {
    list.retain(|existing| existing != id);
}

fn first_service_in_workspace(services: &[ServiceItem], workspace_id: &str) -> Option<String> {
    services
        .iter()
        .find(|s| s.workspace_id == workspace_id)
        .map(|s| s.id.clone())
}

fn pick_color(index: usize) -> String {
    WORKSPACE_COLORS[index % WORKSPACE_COLORS.len()].to_string()
}

pub struct ServiceUpdate<'a> {
    pub name: &'a str,
    pub raw_url: &'a str,
    pub workspace_id: &'a str,
    pub color: &'a str,
    pub initials: &'a str,
    pub muted: bool,
    /// The zoom is not edited with the rest, so the current one stays.
    pub options: ServiceOptions,
}

impl AppState {
    pub fn initial() -> Self {
        Self::initial_with_id(new_id)
    }

    pub fn initial_with_id(mut make_id: impl FnMut() -> String) -> Self {
        let main = Workspace {
            id: make_id(),
            name: "Main".to_string(),
            color: WORKSPACE_COLORS[0].to_string(),
            icon: DEFAULT_WORKSPACE_ICON.to_string(),
        };
        let active_workspace_id = main.id.clone();
        Self {
            version: 1,
            workspaces: vec![main],
            services: Vec::new(),
            active_workspace_id,
            active_service_id: None,
            split: SplitState::default(),
            popped_out_ids: Vec::new(),
            hibernated_ids: Vec::new(),
            theme: ThemeMode::default(),
            window: WindowGeometry::default(),
            settings: AppSettings::default(),
            separators: Vec::new(),
        }
    }

    pub fn active_workspace(&self) -> Option<&Workspace> {
        self.workspaces
            .iter()
            .find(|ws| ws.id == self.active_workspace_id)
            .or_else(|| self.workspaces.first())
    }

    pub fn active_service(&self) -> Option<&ServiceItem> {
        let id = self.active_service_id.as_deref()?;
        self.services.iter().find(|s| s.id == id)
    }

    pub fn services_in_workspace(&self, workspace_id: &str) -> Vec<&ServiceItem> {
        self.services
            .iter()
            .filter(|s| s.workspace_id == workspace_id)
            .collect()
    }

    pub fn is_popped_out(&self, service_id: &str) -> bool {
        self.popped_out_ids.iter().any(|id| id == service_id)
    }

    pub fn is_hibernated(&self, service_id: &str) -> bool {
        self.hibernated_ids.iter().any(|id| id == service_id)
    }

    pub fn is_enabled(&self, service_id: &str) -> bool {
        self.services.iter().any(|s| s.id == service_id && s.options.enabled)
    }

    /// The service to load next in the background, from the active workspace if it has one left.
    pub fn next_to_load(&self, is_loaded: impl Fn(&str) -> bool) -> Option<&ServiceItem> {
        self.services
            .iter()
            .filter(|s| {
                s.options.enabled && !self.is_hibernated(&s.id) && !is_loaded(&s.id)
            })
            .min_by_key(|s| s.workspace_id != self.active_workspace_id)
            .filter(|s| {
                self.settings.keep_all_workspaces_loaded
                    || s.workspace_id == self.active_workspace_id
            })
    }

    pub fn split_involves(&self, service_id: &str) -> bool {
        self.split.enabled
            && (self.split.primary_id.as_deref() == Some(service_id)
                || self.split.secondary_id.as_deref() == Some(service_id))
    }

    pub fn create_workspace(
        &mut self,
        name: &str,
        color: &str,
        icon: &str,
        make_id: impl FnOnce() -> String,
    ) -> Result<String, DomainError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DomainError::EmptyWorkspaceName);
        }
        let id = make_id();
        let chosen_color = if color.trim().is_empty() {
            pick_color(self.workspaces.len())
        } else {
            color.trim().to_string()
        };
        self.workspaces.push(Workspace {
            id: id.clone(),
            name: trimmed.to_string(),
            color: chosen_color,
            icon: normalize_workspace_icon(icon),
        });
        self.active_workspace_id = id.clone();
        self.active_service_id = None;
        self.disable_split();
        Ok(id)
    }

    pub fn update_workspace(
        &mut self,
        workspace_id: &str,
        name: &str,
        color: &str,
        icon: &str,
    ) -> Result<(), DomainError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DomainError::EmptyWorkspaceName);
        }
        let workspace = self
            .workspaces
            .iter_mut()
            .find(|ws| ws.id == workspace_id)
            .ok_or(DomainError::WorkspaceNotFound)?;
        workspace.name = trimmed.to_string();
        if !color.trim().is_empty() {
            workspace.color = color.trim().to_string();
        }
        workspace.icon = normalize_workspace_icon(icon);
        Ok(())
    }

    pub fn delete_workspace(&mut self, workspace_id: &str) -> Result<(), DomainError> {
        if self.workspaces.len() <= 1 {
            return Err(DomainError::LastWorkspace);
        }
        let Some(pos) = self.workspaces.iter().position(|ws| ws.id == workspace_id) else {
            return Err(DomainError::WorkspaceNotFound);
        };
        self.workspaces.remove(pos);
        let fallback_id = self.workspaces[0].id.clone();

        for service in &mut self.services {
            if service.workspace_id == workspace_id {
                service.workspace_id = fallback_id.clone();
            }
        }
        if self.active_workspace_id == workspace_id {
            self.active_workspace_id = fallback_id;
        }
        let active_valid = self.active_service_id.as_deref().is_some_and(|id| {
            self.services
                .iter()
                .any(|s| s.id == id && s.workspace_id == self.active_workspace_id)
        });
        if !active_valid {
            self.active_service_id =
                first_service_in_workspace(&self.services, &self.active_workspace_id);
        }
        if !self.split_is_valid() {
            self.disable_split();
        }
        Ok(())
    }

    pub fn activate_workspace(&mut self, workspace_id: &str) -> Result<(), DomainError> {
        if !self.workspaces.iter().any(|ws| ws.id == workspace_id) {
            return Err(DomainError::WorkspaceNotFound);
        }
        if self.active_workspace_id == workspace_id {
            return Ok(());
        }
        self.active_workspace_id = workspace_id.to_string();
        self.active_service_id = first_service_in_workspace(&self.services, workspace_id);
        self.disable_split();
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_service(
        &mut self,
        name: &str,
        raw_url: &str,
        workspace_id: Option<&str>,
        color: &str,
        initials: &str,
        activate: bool,
        make_id: impl FnOnce() -> String,
    ) -> Result<String, DomainError> {
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            return Err(DomainError::EmptyServiceName);
        }
        let url = normalize_service_url(raw_url)?;
        let target_ws = workspace_id.unwrap_or(&self.active_workspace_id);
        if !self.workspaces.iter().any(|ws| ws.id == target_ws) {
            return Err(DomainError::WorkspaceNotFound);
        }

        let id = make_id();
        let chosen_color = if color.trim().is_empty() {
            pick_color(self.services.len())
        } else {
            color.trim().to_string()
        };
        let chosen_initials = if initials.trim().is_empty() {
            derive_initials(trimmed_name)
        } else {
            initials
                .trim()
                .chars()
                .take(2)
                .collect::<String>()
                .to_uppercase()
        };

        self.services.push(ServiceItem {
            id: id.clone(),
            name: trimmed_name.to_string(),
            url,
            workspace_id: target_ws.to_string(),
            color: chosen_color,
            initials: chosen_initials,
            muted: false,
            options: ServiceOptions::default(),
        });

        if activate && target_ws == self.active_workspace_id {
            self.active_service_id = Some(id.clone());
        }
        Ok(id)
    }

    pub fn update_service(
        &mut self,
        service_id: &str,
        update: ServiceUpdate<'_>,
    ) -> Result<ServiceItem, DomainError> {
        let trimmed_name = update.name.trim();
        if trimmed_name.is_empty() {
            return Err(DomainError::EmptyServiceName);
        }
        let url = normalize_service_url(update.raw_url)?;
        if !self.workspaces.iter().any(|ws| ws.id == update.workspace_id) {
            return Err(DomainError::WorkspaceNotFound);
        }

        let enabled = update.options.enabled;
        let previous: ServiceItem;
        let moved_workspace: bool;
        {
            let service = self
                .services
                .iter_mut()
                .find(|s| s.id == service_id)
                .ok_or(DomainError::ServiceNotFound)?;
            previous = service.clone();
            moved_workspace = service.workspace_id != update.workspace_id;
            service.name = trimmed_name.to_string();
            service.url = url;
            service.workspace_id = update.workspace_id.to_string();
            if !update.color.trim().is_empty() {
                service.color = update.color.trim().to_string();
            }
            service.initials = if update.initials.trim().is_empty() {
                derive_initials(trimmed_name)
            } else {
                update
                    .initials
                    .trim()
                    .chars()
                    .take(2)
                    .collect::<String>()
                    .to_uppercase()
            };
            service.muted = update.muted;
            service.options = ServiceOptions {
                zoom_percent: service.options.zoom_percent,
                ..update.options.sanitized()
            };
        }
        self.set_service_enabled(service_id, enabled)?;

        if moved_workspace {
            if self.active_service_id.as_deref() == Some(service_id)
                && update.workspace_id != self.active_workspace_id
            {
                self.active_service_id =
                    first_service_in_workspace(&self.services, &self.active_workspace_id);
            }
            if self.split_involves(service_id) {
                self.disable_split();
            }
        }
        Ok(previous)
    }

    pub fn delete_service(&mut self, service_id: &str) -> Result<(), DomainError> {
        let Some(pos) = self.services.iter().position(|s| s.id == service_id) else {
            return Err(DomainError::ServiceNotFound);
        };
        self.services.remove(pos);
        remove_id(&mut self.popped_out_ids, service_id);
        remove_id(&mut self.hibernated_ids, service_id);
        if self.active_service_id.as_deref() == Some(service_id) {
            self.active_service_id =
                first_service_in_workspace(&self.services, &self.active_workspace_id);
        }
        if self.split_involves(service_id)
            || self.split.primary_id.as_deref() == Some(service_id)
            || self.split.secondary_id.as_deref() == Some(service_id)
        {
            self.disable_split();
        }
        Ok(())
    }

    pub fn reorder_services(&mut self, workspace_id: &str, ordered_ids: &[String]) {
        let ws_items: Vec<ServiceItem> = self
            .services
            .iter()
            .filter(|s| s.workspace_id == workspace_id)
            .cloned()
            .collect();
        if ws_items.len() <= 1 {
            return;
        }

        let by_id: HashMap<&str, ServiceItem> =
            ws_items.iter().map(|s| (s.id.as_str(), s.clone())).collect();
        let mut reordered = Vec::with_capacity(ws_items.len());
        let mut seen = HashSet::new();
        for id in ordered_ids {
            if let Some(item) = by_id.get(id.as_str()) {
                if seen.insert(id.as_str()) {
                    reordered.push(item.clone());
                }
            }
        }
        for item in &ws_items {
            if seen.insert(item.id.as_str()) {
                reordered.push(item.clone());
            }
        }

        let mut cursor = 0;
        for service in &mut self.services {
            if service.workspace_id == workspace_id {
                service.clone_from(&reordered[cursor]);
                cursor += 1;
            }
        }
    }

    pub fn move_service_relative(&mut self, service_id: &str, delta: isize) {
        let Some(workspace_id) = self
            .services
            .iter()
            .find(|s| s.id == service_id)
            .map(|s| s.workspace_id.clone())
        else {
            return;
        };
        let mut ids: Vec<String> = self
            .services
            .iter()
            .filter(|s| s.workspace_id == workspace_id)
            .map(|s| s.id.clone())
            .collect();
        let Some(index) = ids.iter().position(|id| id == service_id) else {
            return;
        };
        let target = index as isize + delta;
        if target < 0 || target >= ids.len() as isize {
            return;
        }
        ids.swap(index, target as usize);
        self.reorder_services(&workspace_id, &ids);
    }

    pub fn activate_service(&mut self, service_id: &str) -> Result<(), DomainError> {
        let workspace_id = self
            .services
            .iter()
            .find(|s| s.id == service_id)
            .map(|s| s.workspace_id.clone())
            .ok_or(DomainError::ServiceNotFound)?;
        let changed_ws = workspace_id != self.active_workspace_id;
        self.active_workspace_id = workspace_id;
        self.active_service_id = Some(service_id.to_string());
        remove_id(&mut self.hibernated_ids, service_id);
        if changed_ws {
            self.disable_split();
        }
        Ok(())
    }

    pub fn enable_split(
        &mut self,
        primary_id: &str,
        secondary_id: &str,
        ratio: Option<f64>,
    ) -> Result<(), DomainError> {
        if primary_id == secondary_id {
            return Err(DomainError::SplitSameService);
        }
        let primary = self
            .services
            .iter()
            .find(|s| s.id == primary_id)
            .ok_or(DomainError::ServiceNotFound)?;
        let secondary = self
            .services
            .iter()
            .find(|s| s.id == secondary_id)
            .ok_or(DomainError::ServiceNotFound)?;
        if primary.workspace_id != self.active_workspace_id
            || secondary.workspace_id != self.active_workspace_id
        {
            return Err(DomainError::SplitWorkspaceMismatch);
        }
        if !primary.options.enabled || !secondary.options.enabled {
            return Err(DomainError::ServiceDisabled);
        }
        if self.is_popped_out(primary_id) || self.is_popped_out(secondary_id) {
            return Err(DomainError::SplitPoppedOut);
        }

        self.active_service_id = Some(primary_id.to_string());
        remove_id(&mut self.hibernated_ids, primary_id);
        remove_id(&mut self.hibernated_ids, secondary_id);
        self.split = SplitState {
            enabled: true,
            primary_id: Some(primary_id.to_string()),
            secondary_id: Some(secondary_id.to_string()),
            ratio: clamp_split_ratio(ratio.unwrap_or(self.split.ratio)),
        };
        Ok(())
    }

    pub fn disable_split(&mut self) {
        self.split.enabled = false;
        self.split.primary_id = None;
        self.split.secondary_id = None;
    }

    pub fn swap_split(&mut self) {
        if !self.split.enabled {
            return;
        }
        std::mem::swap(&mut self.split.primary_id, &mut self.split.secondary_id);
        self.split.ratio = clamp_split_ratio(1.0 - self.split.ratio);
        if let Some(ref primary) = self.split.primary_id {
            self.active_service_id = Some(primary.clone());
        }
    }

    pub fn set_split_ratio(&mut self, ratio: f64) {
        self.split.ratio = clamp_split_ratio(ratio);
    }

    /// A disabled service has no page, so it leaves the split view, its window and hibernation.
    pub fn set_service_enabled(
        &mut self,
        service_id: &str,
        enabled: bool,
    ) -> Result<(), DomainError> {
        let service = self
            .services
            .iter_mut()
            .find(|s| s.id == service_id)
            .ok_or(DomainError::ServiceNotFound)?;
        service.options.enabled = enabled;
        if !enabled {
            remove_id(&mut self.popped_out_ids, service_id);
            remove_id(&mut self.hibernated_ids, service_id);
            if self.split_involves(service_id) {
                self.disable_split();
            }
        }
        Ok(())
    }

    fn require_enabled(&self, service_id: &str) -> Result<(), DomainError> {
        match self.services.iter().find(|s| s.id == service_id) {
            None => Err(DomainError::ServiceNotFound),
            Some(service) if !service.options.enabled => Err(DomainError::ServiceDisabled),
            Some(_) => Ok(()),
        }
    }

    pub fn popout_service(&mut self, service_id: &str) -> Result<(), DomainError> {
        self.require_enabled(service_id)?;
        push_unique(&mut self.popped_out_ids, service_id);
        remove_id(&mut self.hibernated_ids, service_id);
        if self.split_involves(service_id) {
            self.disable_split();
        }
        Ok(())
    }

    pub fn bring_back_service(&mut self, service_id: &str) {
        remove_id(&mut self.popped_out_ids, service_id);
    }

    pub fn hibernate_service(&mut self, service_id: &str) -> Result<(), DomainError> {
        self.require_enabled(service_id)?;
        push_unique(&mut self.hibernated_ids, service_id);
        remove_id(&mut self.popped_out_ids, service_id);
        if self.split_involves(service_id) {
            self.disable_split();
        }
        Ok(())
    }

    pub fn wake_service(&mut self, service_id: &str) -> Result<(), DomainError> {
        if !self.services.iter().any(|s| s.id == service_id) {
            return Err(DomainError::ServiceNotFound);
        }
        remove_id(&mut self.hibernated_ids, service_id);
        Ok(())
    }

    pub fn hibernate_inactive_in_active_workspace(&mut self) -> Vec<String> {
        let targets: Vec<String> = self
            .services
            .iter()
            .filter(|s| {
                s.workspace_id == self.active_workspace_id
                    && s.options.enabled
                    && self.active_service_id.as_deref() != Some(s.id.as_str())
                    && !self.split_involves(&s.id)
                    && !self.is_popped_out(&s.id)
                    && !self.is_hibernated(&s.id)
            })
            .map(|s| s.id.clone())
            .collect();
        for id in &targets {
            push_unique(&mut self.hibernated_ids, id);
        }
        targets
    }

    pub fn toggle_service_muted(&mut self, service_id: &str) -> Result<bool, DomainError> {
        let service = self
            .services
            .iter_mut()
            .find(|s| s.id == service_id)
            .ok_or(DomainError::ServiceNotFound)?;
        service.muted = !service.muted;
        Ok(service.muted)
    }

    /// Returns the new zoom in percent.
    pub fn zoom_service(&mut self, service_id: &str, step: ZoomStep) -> Result<u16, DomainError> {
        let service = self
            .services
            .iter_mut()
            .find(|s| s.id == service_id)
            .ok_or(DomainError::ServiceNotFound)?;
        service.options.zoom_percent = service.options.zoomed(step);
        Ok(service.options.zoom_percent)
    }

    pub fn toggle_theme(&mut self) -> ThemeMode {
        self.theme = match self.theme {
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::Light,
        };
        self.theme
    }

    fn split_is_valid(&self) -> bool {
        if !self.split.enabled {
            return false;
        }
        let (Some(primary_id), Some(secondary_id)) = (
            self.split.primary_id.as_deref(),
            self.split.secondary_id.as_deref(),
        ) else {
            return false;
        };
        primary_id != secondary_id
            && self.is_enabled(primary_id)
            && self.is_enabled(secondary_id)
            && !self.is_popped_out(primary_id)
            && !self.is_popped_out(secondary_id)
            && self
                .services
                .iter()
                .any(|s| s.id == primary_id && s.workspace_id == self.active_workspace_id)
            && self
                .services
                .iter()
                .any(|s| s.id == secondary_id && s.workspace_id == self.active_workspace_id)
    }
}

pub fn sanitize_loaded_state(raw: AppState) -> Option<AppState> {
    if raw.version != 1 || raw.workspaces.is_empty() {
        return None;
    }

    let mut workspaces = Vec::new();
    let mut ws_ids = HashSet::new();
    for ws in raw.workspaces {
        if ws.id.trim().is_empty() || ws.name.trim().is_empty() || !ws_ids.insert(ws.id.clone()) {
            continue;
        }
        workspaces.push(Workspace {
            id: ws.id,
            name: ws.name.trim().to_string(),
            color: if ws.color.trim().is_empty() {
                WORKSPACE_COLORS[0].to_string()
            } else {
                ws.color.trim().to_string()
            },
            icon: normalize_workspace_icon(&ws.icon),
        });
    }
    if workspaces.is_empty() {
        return None;
    }

    let default_ws = workspaces[0].id.clone();
    let mut services = Vec::new();
    let mut svc_ids = HashSet::new();
    for svc in raw.services {
        if svc.id.trim().is_empty() || !svc_ids.insert(svc.id.clone()) {
            continue;
        }
        let Ok(url) = normalize_service_url(&svc.url) else {
            continue;
        };
        let workspace_id = if ws_ids.contains(&svc.workspace_id) {
            svc.workspace_id
        } else {
            default_ws.clone()
        };
        let name = if svc.name.trim().is_empty() {
            "Service".to_string()
        } else {
            svc.name.trim().to_string()
        };
        let initials = if svc.initials.trim().is_empty() {
            derive_initials(&name)
        } else {
            svc.initials
                .trim()
                .chars()
                .take(2)
                .collect::<String>()
                .to_uppercase()
        };
        services.push(ServiceItem {
            id: svc.id,
            name,
            url,
            workspace_id,
            color: if svc.color.trim().is_empty() {
                pick_color(services.len())
            } else {
                svc.color.trim().to_string()
            },
            initials,
            muted: svc.muted,
            options: svc.options.sanitized(),
        });
    }

    let mut separators: Vec<RailSeparator> = Vec::new();
    for sep in raw.separators {
        let duplicate = separators.iter().any(|kept| kept.id == sep.id);
        if sep.id.trim().is_empty() || duplicate || !ws_ids.contains(&sep.workspace_id) {
            continue;
        }
        let in_workspace = services.iter().filter(|s| s.workspace_id == sep.workspace_id).count();
        separators.push(RailSeparator {
            position: sep.position.min(in_workspace),
            ..sep
        });
    }

    let active_workspace_id = if ws_ids.contains(&raw.active_workspace_id) {
        raw.active_workspace_id
    } else {
        default_ws
    };
    let active_service_id = raw
        .active_service_id
        .filter(|id| {
            services
                .iter()
                .any(|s| &s.id == id && s.workspace_id == active_workspace_id)
        })
        .or_else(|| first_service_in_workspace(&services, &active_workspace_id));

    let has_page = |id: &str| services.iter().any(|s| s.id == id && s.options.enabled);
    let mut popped_out_ids = Vec::new();
    for id in raw.popped_out_ids {
        if has_page(&id) {
            push_unique(&mut popped_out_ids, &id);
        }
    }
    let mut hibernated_ids = Vec::new();
    for id in raw.hibernated_ids {
        if has_page(&id) && !popped_out_ids.iter().any(|p| p == &id) {
            push_unique(&mut hibernated_ids, &id);
        }
    }

    let mut state = AppState {
        version: 1,
        workspaces,
        services,
        active_workspace_id,
        active_service_id,
        split: SplitState {
            ratio: clamp_split_ratio(raw.split.ratio),
            ..raw.split
        },
        popped_out_ids,
        hibernated_ids,
        theme: raw.theme,
        window: WindowGeometry {
            width: raw.window.width.max(WINDOW_MIN_WIDTH),
            height: raw.window.height.max(WINDOW_MIN_HEIGHT),
            ..raw.window
        },
        settings: raw.settings,
        separators,
    };
    if !state.split_is_valid() {
        state.disable_split();
    }
    Some(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::types::ZOOM_MAX_PERCENT;

    fn seq_id() -> impl FnMut() -> String {
        let mut n = 0usize;
        move || {
            n += 1;
            format!("id-{n}")
        }
    }

    #[test]
    fn supports_unlimited_services_without_cap() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        for i in 1..=6 {
            state
                .create_service(
                    &format!("Service {i}"),
                    &format!("https://example.com/{i}"),
                    None,
                    "",
                    "",
                    true,
                    &mut make_id,
                )
                .unwrap();
        }
        assert_eq!(state.services.len(), 6);
    }

    #[test]
    fn delete_workspace_guards_last_and_migrates_services() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        let main_id = state.workspaces[0].id.clone();
        assert_eq!(
            state.delete_workspace(&main_id),
            Err(DomainError::LastWorkspace)
        );

        let work_id = state
            .create_workspace("Work", "#5E5CE6", "briefcase", &mut make_id)
            .unwrap();
        assert_eq!(state.workspaces[1].icon, "briefcase");
        state
            .update_workspace(&work_id, "Work", "#5E5CE6", "code")
            .unwrap();
        assert_eq!(state.workspaces[1].icon, "code");
        let svc_id = state
            .create_service("Slack", "app.slack.com", None, "", "", true, &mut make_id)
            .unwrap();
        state.delete_workspace(&work_id).unwrap();

        assert_eq!(state.workspaces.len(), 1);
        assert_eq!(state.active_workspace_id, main_id);
        assert_eq!(state.services[0].workspace_id, main_id);
        assert_eq!(state.active_service_id, Some(svc_id));
    }

    #[test]
    fn split_validates_clamps_swaps_and_cleans_up_on_popout_and_hibernate() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        let mail = state
            .create_service("Mail", "mail.example.com", None, "", "", true, &mut make_id)
            .unwrap();
        let chat = state
            .create_service("Chat", "chat.example.com", None, "", "", true, &mut make_id)
            .unwrap();
        let docs = state
            .create_service("Docs", "docs.example.com", None, "", "", false, &mut make_id)
            .unwrap();

        assert_eq!(
            state.enable_split(&mail, &mail, None),
            Err(DomainError::SplitSameService)
        );

        state.enable_split(&mail, &chat, Some(0.95)).unwrap();
        assert_eq!(state.split.ratio, SPLIT_MAX_RATIO);

        state.swap_split();
        assert_eq!(state.split.primary_id.as_deref(), Some(chat.as_str()));
        assert!((state.split.ratio - SPLIT_MIN_RATIO).abs() < 1e-6);

        let hibernated = state.hibernate_inactive_in_active_workspace();
        assert_eq!(hibernated, vec![docs.clone()]);

        state.popout_service(&chat).unwrap();
        assert!(!state.split.enabled);
        assert_eq!(
            state.enable_split(&mail, &chat, None),
            Err(DomainError::SplitPoppedOut)
        );

        state.bring_back_service(&chat);
        state.activate_service(&docs).unwrap();
        assert!(!state.is_hibernated(&docs));
    }

    #[test]
    fn background_loading_starts_with_the_active_workspace_and_skips_hibernated_services() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        let mail = state
            .create_service("Mail", "mail.example.com", None, "", "", true, &mut make_id)
            .unwrap();
        let chat = state
            .create_service("Chat", "chat.example.com", None, "", "", true, &mut make_id)
            .unwrap();
        state
            .create_workspace("Other", "#30B0C7", "code", &mut make_id)
            .unwrap();
        let docs = state
            .create_service("Docs", "docs.example.com", None, "", "", true, &mut make_id)
            .unwrap();
        state.hibernate_service(&chat).unwrap();

        let mut loaded: Vec<String> = Vec::new();
        while let Some(next) = state.next_to_load(|id| loaded.iter().any(|l| l == id)) {
            loaded.push(next.id.clone());
        }
        assert_eq!(loaded, [docs, mail]);
    }

    fn two_services(make_id: &mut impl FnMut() -> String) -> (AppState, String, String) {
        let mut state = AppState::initial_with_id(&mut *make_id);
        let mail = state
            .create_service("Mail", "mail.example.com", None, "", "", true, &mut *make_id)
            .unwrap();
        let chat = state
            .create_service("Chat", "chat.example.com", None, "", "", false, &mut *make_id)
            .unwrap();
        (state, mail, chat)
    }

    #[test]
    fn a_disabled_service_is_never_loaded_but_can_be_selected() {
        let (mut state, mail, chat) = two_services(&mut seq_id());
        state.set_service_enabled(&chat, false).unwrap();
        assert_eq!(state.next_to_load(|id| id == mail), None);

        state.activate_service(&chat).unwrap();
        assert_eq!(state.active_service_id.as_ref(), Some(&chat));
        assert!(!state.is_enabled(&chat));

        let disabled = Err(DomainError::ServiceDisabled);
        assert_eq!(state.popout_service(&chat), disabled);
        assert_eq!(state.hibernate_service(&chat), disabled);
        assert_eq!(state.enable_split(&mail, &chat, None), disabled);
        assert_eq!(state.enable_split(&chat, &mail, None), disabled);
        assert!(state.popped_out_ids.is_empty() && state.hibernated_ids.is_empty());
        assert!(!state.split.enabled);

        state.activate_service(&mail).unwrap();
        assert!(state.hibernate_inactive_in_active_workspace().is_empty());

        state.set_service_enabled(&chat, true).unwrap();
        assert_eq!(state.next_to_load(|id| id == mail).map(|s| &s.id), Some(&chat));
    }

    #[test]
    fn disabling_ends_split_popout_and_hibernation() {
        let (mut state, mail, chat) = two_services(&mut seq_id());
        state.enable_split(&mail, &chat, None).unwrap();
        state.set_service_enabled(&chat, false).unwrap();
        assert!(!state.split.enabled);
        assert_eq!(state.active_service_id.as_ref(), Some(&mail));

        state.set_service_enabled(&chat, true).unwrap();
        state.popout_service(&chat).unwrap();
        state.hibernate_service(&mail).unwrap();
        state.set_service_enabled(&chat, false).unwrap();
        state.set_service_enabled(&mail, false).unwrap();
        assert!(state.popped_out_ids.is_empty() && state.hibernated_ids.is_empty());
    }

    #[test]
    fn a_loaded_file_cannot_show_a_disabled_service() {
        let (mut state, mail, chat) = two_services(&mut seq_id());
        state.enable_split(&mail, &chat, None).unwrap();
        state.services[1].options.enabled = false;
        state.popped_out_ids = vec![chat.clone()];
        state.hibernated_ids = vec![chat];
        let kept = sanitize_loaded_state(state).unwrap();
        assert!(!kept.split.enabled);
        assert!(kept.popped_out_ids.is_empty() && kept.hibernated_ids.is_empty());
    }

    #[test]
    fn editing_a_service_cleans_its_options_and_keeps_its_zoom() {
        let (mut state, mail, chat) = two_services(&mut seq_id());
        state.enable_split(&mail, &chat, None).unwrap();
        state.zoom_service(&chat, ZoomStep::In).unwrap();
        let ws = state.active_workspace_id.clone();
        let previous = state
            .update_service(
                &chat,
                ServiceUpdate {
                    name: "Talk",
                    raw_url: "talk.example.com",
                    workspace_id: &ws,
                    color: "",
                    initials: "",
                    muted: true,
                    options: ServiceOptions {
                        enabled: false,
                        user_agent: " Agent\r\n/1\u{7f} ".to_string(),
                        ..ServiceOptions::default()
                    },
                },
            )
            .unwrap();
        assert_eq!(previous.name, "Chat");
        assert!(previous.options.enabled);
        let updated = &state.services[1];
        assert_eq!(updated.name, "Talk");
        assert_eq!(updated.options.user_agent, "Agent/1");
        assert_eq!(updated.options.zoom_percent, 110);
        assert!(!state.split.enabled);
    }

    #[test]
    fn background_loading_can_be_limited_to_the_open_workspace() {
        let mut make_id = seq_id();
        let (mut state, mail, chat) = two_services(&mut make_id);
        let main = state.active_workspace_id.clone();
        state
            .create_workspace("Other", "#30B0C7", "code", &mut make_id)
            .unwrap();
        let docs = state
            .create_service("Docs", "docs.example.com", None, "", "", true, &mut make_id)
            .unwrap();
        state.settings.keep_all_workspaces_loaded = false;

        let mut loaded: Vec<String> = Vec::new();
        while let Some(next) = state.next_to_load(|id| loaded.iter().any(|l| l == id)) {
            loaded.push(next.id.clone());
        }
        assert_eq!(loaded, [docs]);
        state.activate_workspace(&main).unwrap();
        while let Some(next) = state.next_to_load(|id| loaded.iter().any(|l| l == id)) {
            loaded.push(next.id.clone());
        }
        assert_eq!(loaded[1..], [mail, chat]);
    }

    #[test]
    fn reorder_only_changes_target_workspace() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        let ws1 = state.active_workspace_id.clone();
        let a = state
            .create_service("A", "a.example.com", None, "", "", true, &mut make_id)
            .unwrap();
        let b = state
            .create_service("B", "b.example.com", None, "", "", true, &mut make_id)
            .unwrap();
        let c = state
            .create_service("C", "c.example.com", None, "", "", true, &mut make_id)
            .unwrap();
        state
            .create_workspace("Other", "#30B0C7", "code", &mut make_id)
            .unwrap();
        let d = state
            .create_service("D", "d.example.com", None, "", "", true, &mut make_id)
            .unwrap();

        state.reorder_services(&ws1, &[c.clone(), a.clone(), b.clone()]);
        let ids: Vec<&str> = state.services.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec![c.as_str(), a.as_str(), b.as_str(), d.as_str()]);
    }

    #[test]
    fn toggle_theme_flips_and_sanitize_preserves_dark_mode() {
        let mut make_id = seq_id();
        let mut state = AppState::initial_with_id(&mut make_id);
        assert_eq!(state.theme, ThemeMode::Light);
        assert_eq!(state.toggle_theme(), ThemeMode::Dark);
        assert_eq!(sanitize_loaded_state(state.clone()).unwrap().theme, ThemeMode::Dark);
        assert_eq!(state.toggle_theme(), ThemeMode::Light);
        state.workspaces[0].icon = "unknown-icon".to_string();
        assert_eq!(
            sanitize_loaded_state(state).unwrap().workspaces[0].icon,
            DEFAULT_WORKSPACE_ICON
        );
    }

    #[test]
    fn window_and_settings_default_for_older_files_and_survive_sanitize() {
        let mut state = AppState::initial();
        state.window = WindowGeometry { width: 1500, height: 910, maximized: true };
        state.settings = AppSettings {
            start_minimized: true,
            close_to_tray: true,
            minimize_to_tray: true,
            keep_all_workspaces_loaded: false,
            do_not_disturb_until: Some(1_800_000_000),
            ..AppSettings::default()
        };
        let kept = sanitize_loaded_state(state.clone()).unwrap();
        assert_eq!(kept.window, state.window);
        assert_eq!(kept.settings, state.settings);

        let mut older = serde_json::to_value(&state).unwrap();
        older.as_object_mut().unwrap().retain(|key, _| key != "window" && key != "settings");
        let loaded = sanitize_loaded_state(serde_json::from_value(older).unwrap()).unwrap();
        assert_eq!(loaded.window, WindowGeometry { width: 1280, height: 820, maximized: false });
        assert_eq!(loaded.settings, AppSettings::default());

        let mut previous = serde_json::to_value(&state).unwrap();
        previous["settings"] = serde_json::json!({ "start_minimized": true });
        let loaded: AppState = serde_json::from_value(previous).unwrap();
        assert!(loaded.settings.start_minimized);
        assert!(!loaded.settings.close_to_tray && !loaded.settings.minimize_to_tray);
    }

    #[test]
    fn service_options_and_separators_default_for_older_files_and_survive_sanitize() {
        let mut state = AppState::initial_with_id(seq_id());
        let ws = state.active_workspace_id.clone();
        state.create_service("Mail", "mail.test", None, "", "", true, || "svc".to_string()).unwrap();
        state.services[0].options = ServiceOptions {
            enabled: false,
            notifications: false,
            show_unread_count: false,
            show_activity_dot: false,
            zoom_percent: 120,
            user_agent: "Agent/1".to_string(),
            custom_css: "a{}".to_string(),
            custom_js: "1".to_string(),
        };
        let separator = |id: &str, workspace_id: &str, position| RailSeparator {
            id: id.to_string(),
            workspace_id: workspace_id.to_string(),
            label: "Work".to_string(),
            position,
        };
        state.separators = vec![separator("sep", &ws, 1)];
        assert_eq!(sanitize_loaded_state(state.clone()).unwrap(), state);

        let mut older = serde_json::to_value(&state).unwrap();
        older.as_object_mut().unwrap().remove("separators");
        older["services"][0].as_object_mut().unwrap().remove("options");
        let loaded = sanitize_loaded_state(serde_json::from_value(older).unwrap()).unwrap();
        assert_eq!(loaded.services[0].options, ServiceOptions::default());
        assert!(loaded.separators.is_empty());

        state.services[0].options.zoom_percent = 9000;
        state.services[0].options.user_agent = "Agent/1\u{0}\n".to_string();
        state.services[0].options.custom_js = "a\u{0}\nb".to_string();
        state.separators = vec![
            separator("sep", &ws, 99),
            separator("sep", &ws, 0),
            separator("", &ws, 0),
            separator("lost", "no-such-workspace", 0),
        ];
        let kept = sanitize_loaded_state(state).unwrap();
        assert_eq!(kept.services[0].options.zoom_percent, ZOOM_MAX_PERCENT);
        assert_eq!(kept.services[0].options.user_agent, "Agent/1");
        assert_eq!(kept.services[0].options.custom_js, "a\nb");
        assert_eq!(kept.separators, [separator("sep", &ws, 1)]);
    }

    #[test]
    fn sanitize_raises_window_size_to_the_minimum() {
        let mut state = AppState::initial();
        state.window = WindowGeometry { width: -5, height: 10, maximized: false };
        let kept = sanitize_loaded_state(state).unwrap();
        assert_eq!((kept.window.width, kept.window.height), (900, 600));
    }
}
