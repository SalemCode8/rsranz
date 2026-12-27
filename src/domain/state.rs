use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use super::tabs::TABS_SESSION;
use super::types::{
    derive_initials, is_safe_external_url, normalize_service_url, normalize_workspace_icon,
    AppSettings, AppState, BrowserTab, DomainError, RailEntry, RailSeparator, ServiceItem, ServiceOptions, SplitState, ThemeMode,
    WindowGeometry, Workspace, ZoomStep, DEFAULT_WORKSPACE_ICON, SPLIT_MAX_RATIO, SPLIT_MIN_RATIO,
    WINDOW_MIN_HEIGHT, WINDOW_MIN_WIDTH, WORKSPACE_COLORS,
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
            mini_window: None,
            hibernated_ids: Vec::new(),
            theme: ThemeMode::default(),
            window: WindowGeometry::default(),
            settings: AppSettings::default(),
            separators: Vec::new(),
            tabs: Vec::new(),
            active_tab_id: None,
        }
    }

    pub fn active_workspace(&self) -> Option<&Workspace> {
        self.workspaces
            .iter()
            .find(|ws| ws.id == self.active_workspace_id)
            .or_else(|| self.workspaces.first())
    }

    pub fn other_workspaces(&self, workspace_id: &str) -> Vec<Workspace> {
        self.workspaces.iter().filter(|ws| ws.id != workspace_id).cloned().collect()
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

    /// The services and dividers of a workspace from top to bottom.
    pub fn rail_entries(&self, workspace_id: &str) -> Vec<RailEntry> {
        let services = self.services_in_workspace(workspace_id);
        let end = services.len();
        let mut entries = Vec::new();
        for index in 0..=end {
            entries.extend(
                self.separators
                    .iter()
                    .filter(|s| s.workspace_id == workspace_id && s.position.min(end) == index)
                    .map(|s| RailEntry::Separator(s.id.clone())),
            );
            entries.extend(services.get(index).map(|s| RailEntry::Service(s.id.clone())));
        }
        entries
    }

    /// Saves the order of a rail. Its services must already belong to the workspace.
    fn set_rail_entries(&mut self, workspace_id: &str, entries: &[RailEntry]) {
        let mut service_ids = Vec::new();
        for entry in entries {
            match entry {
                RailEntry::Service(id) => service_ids.push(id.clone()),
                RailEntry::Separator(id) => {
                    if let Some(index) = self.separators.iter().position(|s| &s.id == id) {
                        // Dividers at the same position are in the order of the list.
                        let mut separator = self.separators.remove(index);
                        separator.workspace_id = workspace_id.to_string();
                        separator.position = service_ids.len();
                        self.separators.push(separator);
                    }
                }
            }
        }
        self.reorder_services(workspace_id, &service_ids);
    }

    fn workspace_of(&self, entry: &RailEntry) -> Option<String> {
        match entry {
            RailEntry::Service(id) => self
                .services
                .iter()
                .find(|s| &s.id == id)
                .map(|s| s.workspace_id.clone()),
            RailEntry::Separator(id) => self
                .separators
                .iter()
                .find(|s| &s.id == id)
                .map(|s| s.workspace_id.clone()),
        }
    }

    pub fn move_rail_entry(&mut self, entry: &RailEntry, delta: isize) {
        let Some(workspace_id) = self.workspace_of(entry) else {
            return;
        };
        let mut entries = self.rail_entries(&workspace_id);
        let Some(index) = entries.iter().position(|e| e == entry) else {
            return;
        };
        let Some(target) = index.checked_add_signed(delta).filter(|t| *t < entries.len()) else {
            return;
        };
        entries.swap(index, target);
        self.set_rail_entries(&workspace_id, &entries);
    }

    /// Moves an item before another one of the workspace, or to its end.
    pub fn place_in_rail(
        &mut self,
        entry: &RailEntry,
        workspace_id: &str,
        before: Option<&RailEntry>,
    ) {
        let Some(source_id) = self.workspace_of(entry) else {
            return;
        };
        if before == Some(entry) || !self.workspaces.iter().any(|ws| ws.id == workspace_id) {
            return;
        }
        let mut source = self.rail_entries(&source_id);
        source.retain(|e| e != entry);
        let mut target = if source_id == workspace_id {
            source.clone()
        } else {
            self.rail_entries(workspace_id)
        };
        let index = before
            .and_then(|before| target.iter().position(|e| e == before))
            .unwrap_or(target.len());
        target.insert(index, entry.clone());

        if source_id != workspace_id {
            if let RailEntry::Service(id) = entry {
                if let Some(service) = self.services.iter_mut().find(|s| &s.id == id) {
                    service.workspace_id = workspace_id.to_string();
                }
            }
            self.set_rail_entries(&source_id, &source);
        }
        self.set_rail_entries(workspace_id, &target);

        if let RailEntry::Service(id) = entry {
            if self.active_service_id.as_ref() == Some(id)
                && workspace_id != self.active_workspace_id
            {
                self.active_service_id =
                    first_service_in_workspace(&self.services, &self.active_workspace_id);
            }
            if source_id != workspace_id && self.split_involves(id) {
                self.disable_split();
            }
        }
    }

    pub fn add_separator(
        &mut self,
        label: &str,
        above_service_id: &str,
        make_id: impl FnOnce() -> String,
    ) {
        let above = RailEntry::Service(above_service_id.to_string());
        let Some(workspace_id) = self.workspace_of(&above) else {
            return;
        };
        let position = self
            .services_in_workspace(&workspace_id)
            .iter()
            .take_while(|s| s.id != above_service_id)
            .count();
        self.separators.push(RailSeparator {
            id: make_id(),
            workspace_id,
            label: label.trim().to_string(),
            position,
        });
    }

    pub fn rename_separator(&mut self, separator_id: &str, label: &str) {
        if let Some(separator) = self.separators.iter_mut().find(|s| s.id == separator_id) {
            separator.label = label.trim().to_string();
        }
    }

    pub fn delete_separator(&mut self, separator_id: &str) {
        self.separators.retain(|s| s.id != separator_id);
    }

    /// Whether the page is in a window of its own, of either size.
    pub fn is_popped_out(&self, service_id: &str) -> bool {
        self.popped_out_ids.iter().any(|id| id == service_id) || self.is_in_mini_window(service_id)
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
        self.active_tab_id = None;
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
        let mut entries = self.rail_entries(&fallback_id);
        entries.extend(self.rail_entries(workspace_id));

        for service in &mut self.services {
            if service.workspace_id == workspace_id {
                service.workspace_id = fallback_id.clone();
            }
        }
        self.set_rail_entries(&fallback_id, &entries);
        self.move_tabs(workspace_id, &fallback_id);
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
        self.active_tab_id = None;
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
            self.active_tab_id = None;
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
        self.separate_foreign_tabs();
        self.set_service_enabled(service_id, enabled)?;

        if moved_workspace {
            let entry = RailEntry::Service(service_id.to_string());
            self.place_in_rail(&entry, update.workspace_id, None);
        }
        Ok(previous)
    }

    pub fn delete_service(&mut self, service_id: &str) -> Result<(), DomainError> {
        let Some(pos) = self.services.iter().position(|s| s.id == service_id) else {
            return Err(DomainError::ServiceNotFound);
        };
        let workspace_id = self.services[pos].workspace_id.clone();
        let mut entries = self.rail_entries(&workspace_id);
        entries.retain(|e| !matches!(e, RailEntry::Service(id) if id == service_id));
        self.services.remove(pos);
        self.set_rail_entries(&workspace_id, &entries);
        self.bring_back_service(service_id);
        remove_id(&mut self.hibernated_ids, service_id);
        self.tabs.retain(|tab| tab.service_id.as_deref() != Some(service_id));
        self.active_tab_id = self.active_tab().map(|tab| tab.id.clone());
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

    fn reorder_services(&mut self, workspace_id: &str, ordered_ids: &[String]) {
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
        self.active_tab_id = None;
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
        self.active_tab_id = None;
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
            self.bring_back_service(service_id);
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
        self.bring_back_service(service_id);
        push_unique(&mut self.popped_out_ids, service_id);
        remove_id(&mut self.hibernated_ids, service_id);
        if self.split_involves(service_id) {
            self.disable_split();
        }
        Ok(())
    }

    pub fn bring_back_service(&mut self, service_id: &str) {
        self.mini_window.take_if(|mini| mini.service_id == service_id);
        remove_id(&mut self.popped_out_ids, service_id);
    }

    pub fn hibernate_service(&mut self, service_id: &str) -> Result<(), DomainError> {
        self.require_enabled(service_id)?;
        push_unique(&mut self.hibernated_ids, service_id);
        self.bring_back_service(service_id);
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
            // The folder of the browser tabs, or a way around to it.
            id: if svc.id.split('/').any(|part| part == TABS_SESSION) { new_id() } else { svc.id },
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
            // GTK takes it as a C string.
            label: sep.label.replace('\0', ""),
            ..sep
        });
    }

    let mut tabs: Vec<BrowserTab> = Vec::new();
    for tab in raw.tabs {
        // Without its service a tab must not open with the logins of the other tabs.
        let has_logins =
            tab.service_id.as_ref().is_none_or(|id| services.iter().any(|s| &s.id == id));
        let duplicate = tabs.iter().any(|kept| kept.id == tab.id);
        if tab.id.trim().is_empty()
            || duplicate
            || !has_logins
            || !ws_ids.contains(&tab.workspace_id)
            || !(tab.url.is_empty() || is_safe_external_url(&tab.url))
        {
            continue;
        }
        tabs.push(BrowserTab {
            title: tab.title.replace('\0', ""),
            ..tab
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

    let active_tab_id = raw.active_tab_id.filter(|id| {
        tabs.iter().any(|t| &t.id == id && t.workspace_id == active_workspace_id)
    });

    let has_page = |id: &str| services.iter().any(|s| s.id == id && s.options.enabled);
    let mut hibernated_ids = Vec::new();
    for id in raw.hibernated_ids {
        if has_page(&id) {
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
        popped_out_ids: Vec::new(),
        mini_window: None,
        hibernated_ids,
        theme: raw.theme,
        window: WindowGeometry {
            width: raw.window.width.max(WINDOW_MIN_WIDTH),
            height: raw.window.height.max(WINDOW_MIN_HEIGHT),
            ..raw.window
        },
        settings: raw.settings,
        separators,
        tabs,
        active_tab_id,
    };
    if !state.split_is_valid() {
        state.disable_split();
    }
    state.separate_foreign_tabs();
    Some(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::types::{
        BrowserTab, LinkTarget, PanelPage, PermissionKind, Provider, SitePermission,
        TranslationSettings, ZOOM_MAX_PERCENT,
    };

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
    fn a_service_in_its_own_window_is_back_after_a_restart() {
        let (mut state, _, chat) = two_services(&mut seq_id());
        state.popout_service(&chat).unwrap();
        assert!(!sanitize_loaded_state(state).unwrap().is_popped_out(&chat));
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

    fn service(id: &str) -> RailEntry {
        RailEntry::Service(id.to_string())
    }

    fn divider(id: &str) -> RailEntry {
        RailEntry::Separator(id.to_string())
    }

    /// Workspace `w` with the services a, b, c and a divider `-` above b, then workspace `x`
    /// with the service d. `w` is active.
    fn state_with_divider() -> AppState {
        let mut state = AppState::initial_with_id(|| "w".to_string());
        for id in ["a", "b", "c"] {
            state.create_service(id, "a.test", None, "", "", false, || id.to_string()).unwrap();
        }
        state.create_workspace("X", "", "", || "x".to_string()).unwrap();
        state.create_service("d", "a.test", None, "", "", false, || "d".to_string()).unwrap();
        state.activate_workspace("w").unwrap();
        state.add_separator(" Work ", "b", || "-".to_string());
        state
    }

    #[test]
    fn a_new_divider_sits_right_above_its_service() {
        let mut state = state_with_divider();
        state.add_separator("", "b", || "=".to_string());
        let expected = [service("a"), divider("-"), divider("="), service("b"), service("c")];
        assert_eq!(state.rail_entries("w"), expected);
        assert_eq!(state.rail_entries("x"), [service("d")]);
        assert_eq!(state.separators[0].label, "Work");

        state.rename_separator("-", " Home ");
        assert_eq!(state.separators[0].label, "Home");
        state.delete_separator("-");
        state.add_separator("", "no-such-service", || "lost".to_string());
        assert_eq!(state.rail_entries("w"), [service("a"), divider("="), service("b"), service("c")]);
    }

    #[test]
    fn moving_up_and_down_goes_through_dividers_and_stops_at_the_ends() {
        let mut state = state_with_divider();
        state.move_rail_entry(&service("b"), -1);
        assert_eq!(
            state.rail_entries("w"),
            [service("a"), service("b"), divider("-"), service("c")]
        );
        state.move_rail_entry(&divider("-"), 1);
        state.move_rail_entry(&divider("-"), 1);
        state.move_rail_entry(&service("a"), -1);
        assert_eq!(
            state.rail_entries("w"),
            [service("a"), service("b"), service("c"), divider("-")]
        );
    }

    #[test]
    fn a_dropped_item_lands_before_its_target_or_at_the_end() {
        let mut state = state_with_divider();
        state.place_in_rail(&service("c"), "w", Some(&divider("-")));
        assert_eq!(
            state.rail_entries("w"),
            [service("a"), service("c"), divider("-"), service("b")]
        );
        state.place_in_rail(&divider("-"), "w", Some(&service("a")));
        state.place_in_rail(&service("a"), "w", None);
        let expected = [divider("-"), service("c"), service("b"), service("a")];
        assert_eq!(state.rail_entries("w"), expected);

        state.place_in_rail(&service("c"), "w", Some(&service("c")));
        state.place_in_rail(&service("c"), "no-such-workspace", None);
        state.place_in_rail(&service("gone"), "w", None);
        assert_eq!(state.rail_entries("w"), expected);
    }

    #[test]
    fn moving_the_active_service_to_another_workspace_activates_the_next_one() {
        let mut state = state_with_divider();
        state.enable_split("a", "b", None).unwrap();
        state.place_in_rail(&service("a"), "x", Some(&service("d")));
        assert_eq!(state.rail_entries("w"), [divider("-"), service("b"), service("c")]);
        assert_eq!(state.rail_entries("x"), [service("a"), service("d")]);
        assert_eq!(state.active_workspace_id, "w");
        assert_eq!(state.active_service_id.as_deref(), Some("b"));
        assert!(!state.split.enabled);
    }

    #[test]
    fn dividers_follow_the_services_of_a_deleted_workspace() {
        let mut state = state_with_divider();
        state.add_separator("", "d", || "=".to_string());
        state.delete_workspace("w").unwrap();
        assert_eq!(
            state.rail_entries("x"),
            [divider("="), service("d"), service("a"), divider("-"), service("b"), service("c")]
        );
    }

    /// Compares every operation with a plain list per workspace.
    #[test]
    fn no_operation_loses_duplicates_or_misplaces_a_rail_item() {
        for seed in 1..=60u64 {
            let mut random = seed;
            let mut pick = |bound: usize| {
                random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695);
                (random >> 33) as usize % bound
            };
            let mut make_id = seq_id();
            let mut state = AppState::initial_with_id(&mut make_id);
            let mut model = vec![(state.active_workspace_id.clone(), Vec::<RailEntry>::new())];

            for step in 0..300 {
                let ws = pick(model.len());
                let ws_id = model[ws].0.clone();
                let target = pick(model.len());
                let target_id = model[target].0.clone();
                let length = model[ws].1.len();
                let chosen = (length > 0).then(|| pick(length));
                let entry = chosen.map(|index| model[ws].1[index].clone());
                match (pick(10), entry) {
                    (0, _) => {
                        let id = state
                            .create_service("S", "s.test", Some(&ws_id), "", "", true, &mut make_id)
                            .unwrap();
                        model[ws].1.push(RailEntry::Service(id));
                    }
                    (1, _) if model.len() < 4 => {
                        let id = state.create_workspace("W", "", "", &mut make_id).unwrap();
                        model.push((id, Vec::new()));
                    }
                    (2, _) if model.len() > 1 && pick(4) == 0 => {
                        state.delete_workspace(&ws_id).unwrap();
                        let (_, orphans) = model.remove(ws);
                        model[0].1.extend(orphans);
                    }
                    (3, Some(entry)) => {
                        let index = model[ws].1.iter().position(|e| e == &entry).unwrap();
                        match &entry {
                            RailEntry::Service(id) if pick(3) == 0 => {
                                state.delete_service(id).unwrap();
                                model[ws].1.remove(index);
                            }
                            RailEntry::Service(id) => {
                                let sep = make_id();
                                state.add_separator("", id, || sep.clone());
                                model[ws].1.insert(index, RailEntry::Separator(sep));
                            }
                            RailEntry::Separator(id) => {
                                state.delete_separator(id);
                                model[ws].1.remove(index);
                            }
                        }
                    }
                    (4, Some(entry)) => {
                        let index = model[ws].1.iter().position(|e| e == &entry).unwrap();
                        let delta = if pick(2) == 0 { -1 } else { 1 };
                        state.move_rail_entry(&entry, delta);
                        if let Some(other) = index.checked_add_signed(delta).filter(|i| *i < length) {
                            model[ws].1.swap(index, other);
                        }
                    }
                    (5, Some(RailEntry::Service(id))) => {
                        let update = ServiceUpdate {
                            name: "S",
                            raw_url: "s.test",
                            workspace_id: &target_id,
                            color: "",
                            initials: "",
                            muted: false,
                            options: ServiceOptions { enabled: pick(2) == 0, ..Default::default() },
                        };
                        state.update_service(&id, update).unwrap();
                        if target != ws {
                            let entry = RailEntry::Service(id);
                            model[ws].1.retain(|e| e != &entry);
                            model[target].1.push(entry);
                        }
                    }
                    (6, _) => state = sanitize_loaded_state(state).unwrap(),
                    (7 | 8, Some(entry)) => {
                        let others: Vec<RailEntry> =
                            model[target].1.iter().filter(|e| *e != &entry).cloned().collect();
                        let at = pick(others.len() + 1);
                        state.place_in_rail(&entry, &target_id, others.get(at));
                        model[ws].1.retain(|e| e != &entry);
                        model[target].1.insert(at, entry);
                    }
                    (9, Some(RailEntry::Service(id))) => match pick(5) {
                        0 => state.set_service_enabled(&id, pick(2) == 0).unwrap(),
                        1 => drop(state.zoom_service(&id, ZoomStep::In).unwrap()),
                        2 => drop(state.popout_service(&id)),
                        3 => drop(state.hibernate_service(&id)),
                        _ => state.activate_service(&id).unwrap(),
                    },
                    _ => {}
                }

                let mut total = 0;
                for (id, expected) in &model {
                    assert_eq!(&state.rail_entries(id), expected, "seed {seed}, step {step}");
                    total += expected.len();
                }
                assert_eq!(state.services.len() + state.separators.len(), total);
                if let Some(active) = &state.active_service_id {
                    let owner = state.services.iter().find(|s| &s.id == active);
                    assert_eq!(owner.unwrap().workspace_id, state.active_workspace_id);
                }
            }
        }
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
            refused_links: vec!["tg".to_string()],
            panel_open: true,
            panel_page: PanelPage::Snippets,
            show_done_todos: true,
            snippet_trigger: false,
            translation: TranslationSettings {
                provider: Some(Provider::OpenAi),
                address: "http://localhost:11434/v1".to_string(),
                model: "a-model".to_string(),
                language: "fr".to_string(),
                has_key: true,
            },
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
        assert!(loaded.settings.snippet_trigger);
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
            permissions: Vec::new(),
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
    fn tabs_survive_a_reload_unless_their_place_is_gone() {
        let mut state = AppState::initial_with_id(seq_id());
        let ws = state.active_workspace_id.clone();
        state.create_service("Mail", "mail.test", None, "", "", true, || "svc".to_string()).unwrap();
        state.services[0].options.permissions = vec![SitePermission {
            origin: "https://mail.test".to_string(),
            kind: PermissionKind::Camera,
            allowed: true,
        }];
        let tab = |id: &str, workspace_id: &str, service_id: Option<&str>, url: &str| BrowserTab {
            id: id.to_string(),
            workspace_id: workspace_id.to_string(),
            service_id: service_id.map(str::to_string),
            url: url.to_string(),
            title: "Page".to_string(),
        };
        let page = "https://mail.test/page";
        state.tabs = vec![tab("one", &ws, None, page), tab("two", &ws, Some("svc"), page)];
        state.active_tab_id = Some("two".to_string());
        assert_eq!(sanitize_loaded_state(state.clone()).unwrap(), state);

        let mut older = serde_json::to_value(&state).unwrap();
        for field in ["tabs", "active_tab_id"] {
            older.as_object_mut().unwrap().remove(field);
        }
        let loaded = sanitize_loaded_state(serde_json::from_value(older).unwrap()).unwrap();
        assert_eq!((loaded.tabs.len(), loaded.active_tab_id), (0, None));

        state.tabs[0].title = "a\0b".to_string();
        state.tabs.extend([
            tab("one", &ws, None, page),
            tab("", &ws, None, page),
            tab("no-workspace", "gone", None, page),
            tab("no-service", &ws, Some("gone"), page),
            tab("file", &ws, None, "file:///etc/passwd"),
            tab("script", &ws, None, "javascript:alert(1)"),
        ]);
        state.active_tab_id = Some("file".to_string());
        let kept = sanitize_loaded_state(state.clone()).unwrap();
        assert_eq!(kept.tabs.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["one", "two"]);
        assert_eq!(kept.tabs[0].title, "ab");
        assert_eq!(kept.active_tab_id, None);

        let mut damaged = serde_json::to_value(&state).unwrap();
        damaged["active_tab_id"] = serde_json::json!(5);
        damaged["settings"]["link_target"] = serde_json::json!("moon");
        damaged["services"][0]["options"]["permissions"][0]["kind"] = serde_json::json!("moon");
        let loaded = sanitize_loaded_state(serde_json::from_value(damaged).unwrap()).unwrap();
        assert_eq!(loaded.services.len(), 1);
        assert_eq!(loaded.settings.link_target, LinkTarget::Browser);
        assert!(loaded.services[0].options.permissions.is_empty());
    }

    #[test]
    fn a_damaged_setting_falls_back_alone_and_keeps_every_service() {
        let mut state = AppState::initial_with_id(seq_id());
        let ws = state.active_workspace_id.clone();
        state.create_service("Mail", "mail.test", None, "", "", true, || "svc".to_string()).unwrap();
        state.services[0].options.notifications = false;
        state.settings.close_to_tray = true;
        state.settings.translation.language = "fr".to_string();
        state.separators = vec![RailSeparator {
            id: "sep".to_string(),
            workspace_id: ws,
            label: "Work".to_string(),
            position: 1,
        }];
        let saved = serde_json::to_value(&state).unwrap();

        for (path, bad) in [
            ("/services/0/options/zoom_percent", serde_json::json!(100_000)),
            ("/services/0/options/zoom_percent", serde_json::json!("110")),
            ("/services/0/options/enabled", serde_json::json!("yes")),
            ("/services/0/options/custom_css", serde_json::json!(null)),
            ("/settings/do_not_disturb_until", serde_json::json!(-1)),
            ("/settings/compact_tiles", serde_json::json!(1)),
            ("/settings/panel_page", serde_json::json!("x")),
            ("/settings/panel_open", serde_json::json!("yes")),
            ("/settings/translation/provider", serde_json::json!("moon")),
            ("/settings/translation/address", serde_json::json!(5)),
        ] {
            let mut damaged = saved.clone();
            *damaged.pointer_mut(path).unwrap() = bad;
            let loaded = sanitize_loaded_state(serde_json::from_value(damaged).unwrap());
            assert_eq!(loaded.as_ref(), Some(&state), "{path}");
        }

        let mut damaged = saved.clone();
        damaged["services"][0]["options"] = serde_json::json!(null);
        damaged["settings"] = serde_json::json!([]);
        damaged["separators"][0]["label"] = serde_json::json!("a\0b");
        let lost = serde_json::json!({"id": "lost", "workspace_id": "x", "position": -1});
        damaged["separators"].as_array_mut().unwrap().push(lost);
        let loaded = sanitize_loaded_state(serde_json::from_value(damaged).unwrap()).unwrap();
        assert_eq!(loaded.services.len(), 1);
        assert_eq!(loaded.services[0].options, ServiceOptions::default());
        assert_eq!(loaded.settings, AppSettings::default());
        assert_eq!(loaded.separators.len(), 1);
        assert_eq!(loaded.separators[0].label, "ab");

        let mut damaged = saved;
        damaged["separators"] = serde_json::json!({});
        let loaded = sanitize_loaded_state(serde_json::from_value(damaged).unwrap()).unwrap();
        assert_eq!((loaded.services.len(), loaded.separators.len()), (1, 0));
    }

    #[test]
    fn sanitize_raises_window_size_to_the_minimum() {
        let mut state = AppState::initial();
        state.window = WindowGeometry { width: -5, height: 10, maximized: false };
        let kept = sanitize_loaded_state(state).unwrap();
        assert_eq!((kept.window.width, kept.window.height), (900, 600));
    }
}
