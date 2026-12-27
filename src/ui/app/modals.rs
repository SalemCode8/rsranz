use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::AppController;
use crate::domain::state::{new_id, ServiceUpdate};
use crate::domain::types::{
    AppSettings, BrowserTab, RailEntry, RailSeparator, ServiceItem, Workspace,
};
use crate::platform::uri::LINKED_APPS;
use crate::platform::{autostart, link_handlers};
use crate::ui::diagnostics::build_diagnostics_page;
use crate::ui::dialogs::{
    open_confirm_dialog, open_name_dialog, open_service_dialog, open_workspace_dialog,
    EditedService, ServiceDialogAction, WorkspaceDialogAction,
};
use crate::ui::settings::{open_settings_dialog, SettingChange};

const DIVIDER_LABEL: &str = "Label (optional)";

/// Opens at the pointer after a right click, and below the item otherwise.
fn popup_menu(menu: &gtk::Menu, anchor: &gtk::Widget) {
    menu.show_all();
    let event = gtk::current_event();
    if event.is_some_and(|event| event.event_type() == gdk::EventType::ButtonPress) {
        menu.popup_at_pointer(None);
    } else {
        let (below, top) = (gdk::Gravity::SouthWest, gdk::Gravity::NorthWest);
        menu.popup_at_widget(anchor, below, top, None);
    }
}

impl AppController {
    pub(super) fn show_service_context_menu(
        ctrl: &Rc<RefCell<Self>>,
        service: &ServiceItem,
        anchor: &gtk::Widget,
    ) {
        let menu = gtk::Menu::new();
        let (is_popped, is_mini, activity, is_hibernated, is_muted, enabled, other_workspaces) = {
            let c = ctrl.borrow();
            (
                c.state.is_popped_out(&service.id),
                c.state.is_in_mini_window(&service.id),
                c.activity(&service.id),
                c.state.is_hibernated(&service.id),
                service.muted,
                service.options.enabled,
                c.state.other_workspaces(&service.workspace_id),
            )
        };

        let add_item = |label: &str, handler: Box<dyn Fn()>| {
            let item = gtk::MenuItem::with_label(label);
            item.connect_activate(move |_| handler());
            menu.append(&item);
        };

        if enabled {
            let ctrl = Rc::clone(ctrl);
            let svc = service.clone();
            add_item(
                if is_popped { "Bring back" } else { "Pop out" },
                Box::new(move || {
                    let mut c = ctrl.borrow_mut();
                    if c.state.is_popped_out(&svc.id) {
                        c.pool.bring_back(&svc.id);
                        c.state.bring_back_service(&svc.id);
                    } else if c.state.popout_service(&svc.id).is_ok() {
                        c.pool.popout(&svc);
                    }
                    c.save_and_render();
                }),
            );
        }
        if enabled && !is_mini {
            let ctrl = Rc::clone(ctrl);
            let svc_id = service.id.clone();
            add_item(
                "Open in mini window",
                Box::new(move || ctrl.borrow_mut().toggle_mini_window(&svc_id)),
            );
        }
        if activity.is_capturing() {
            let ctrl = Rc::clone(ctrl);
            let svc_id = service.id.clone();
            add_item(
                &format!("Stop {}", activity.captured()),
                Box::new(move || ctrl.borrow().stop_capture(&svc_id)),
            );
        }
        if enabled {
            let ctrl = Rc::clone(ctrl);
            let svc_id = service.id.clone();
            add_item(
                if is_hibernated { "Wake" } else { "Hibernate" },
                Box::new(move || {
                    let mut c = ctrl.borrow_mut();
                    if c.state.is_hibernated(&svc_id) {
                        let _ = c.state.wake_service(&svc_id);
                    } else {
                        let _ = c.state.hibernate_service(&svc_id);
                        c.pool.hibernate(&svc_id);
                    }
                    c.save_and_render();
                }),
            );
        }
        {
            let ctrl = Rc::clone(ctrl);
            let svc_id = service.id.clone();
            add_item(
                if is_muted { "Unmute audio" } else { "Mute audio" },
                Box::new(move || {
                    let mut c = ctrl.borrow_mut();
                    if let Ok(muted) = c.state.toggle_service_muted(&svc_id) {
                        c.pool.set_muted(&svc_id, muted);
                        c.save_and_render();
                    }
                }),
            );
        }
        if enabled {
            let ctrl = Rc::clone(ctrl);
            let svc_id = service.id.clone();
            add_item(
                "Reload",
                Box::new(move || ctrl.borrow().pool.reload(&svc_id)),
            );
        }
        {
            let ctrl = Rc::clone(ctrl);
            let svc_id = service.id.clone();
            add_item(
                if enabled { "Disable" } else { "Enable" },
                Box::new(move || ctrl.borrow_mut().toggle_service_enabled(&svc_id)),
            );
        }
        menu.append(&gtk::SeparatorMenuItem::new());
        {
            let ctrl = Rc::clone(ctrl);
            let svc_id = service.id.clone();
            add_item(
                "Move up",
                Box::new(move || {
                    let mut c = ctrl.borrow_mut();
                    c.state.move_rail_entry(&RailEntry::Service(svc_id.clone()), -1);
                    c.save_and_render();
                }),
            );
        }
        {
            let ctrl = Rc::clone(ctrl);
            let svc_id = service.id.clone();
            add_item(
                "Move down",
                Box::new(move || {
                    let mut c = ctrl.borrow_mut();
                    c.state.move_rail_entry(&RailEntry::Service(svc_id.clone()), 1);
                    c.save_and_render();
                }),
            );
        }
        {
            let submenu = gtk::Menu::new();
            for workspace in &other_workspaces {
                let item = gtk::MenuItem::with_label(&workspace.name);
                let ctrl = Rc::clone(ctrl);
                let entry = RailEntry::Service(service.id.clone());
                let workspace_id = workspace.id.clone();
                item.connect_activate(move |_| {
                    let mut c = ctrl.borrow_mut();
                    c.state.place_in_rail(&entry, &workspace_id, None);
                    c.save_and_render();
                });
                submenu.append(&item);
            }
            let item = gtk::MenuItem::with_label("Move to workspace");
            item.set_submenu(Some(&submenu));
            item.set_sensitive(!other_workspaces.is_empty());
            menu.append(&item);
        }
        {
            let ctrl = Rc::clone(ctrl);
            let svc_id = service.id.clone();
            add_item(
                "Add divider above…",
                Box::new(move || {
                    let window = ctrl.borrow().window.clone();
                    let ctrl = Rc::clone(&ctrl);
                    let svc_id = svc_id.clone();
                    open_name_dialog(&window, "Add divider", DIVIDER_LABEL, None, move |label| {
                        let mut c = ctrl.borrow_mut();
                        c.state.add_separator(label, &svc_id, new_id);
                        c.save_and_render();
                    });
                }),
            );
        }
        menu.append(&gtk::SeparatorMenuItem::new());
        {
            let ctrl = Rc::clone(ctrl);
            let svc = service.clone();
            add_item(
                "Edit service",
                Box::new(move || AppController::open_edit_service_modal(&ctrl, svc.clone())),
            );
        }
        {
            let ctrl = Rc::clone(ctrl);
            let svc = service.clone();
            add_item(
                "Delete service…",
                Box::new(move || AppController::confirm_delete_service(&ctrl, &svc)),
            );
        }

        popup_menu(&menu, anchor);
    }

    pub(super) fn show_divider_context_menu(
        ctrl: &Rc<RefCell<Self>>,
        separator: &RailSeparator,
        anchor: &gtk::Widget,
    ) {
        let menu = gtk::Menu::new();
        let add_item = |label: &str, handler: Box<dyn Fn()>| {
            let item = gtk::MenuItem::with_label(label);
            item.connect_activate(move |_| handler());
            menu.append(&item);
        };
        {
            let ctrl = Rc::clone(ctrl);
            let separator = separator.clone();
            add_item(
                "Rename…",
                Box::new(move || {
                    let window = ctrl.borrow().window.clone();
                    let ctrl = Rc::clone(&ctrl);
                    let id = separator.id.clone();
                    let current = Some(separator.label.as_str());
                    open_name_dialog(&window, "Rename divider", DIVIDER_LABEL, current, move |label| {
                        let mut c = ctrl.borrow_mut();
                        c.state.rename_separator(&id, label);
                        c.save_and_render();
                    });
                }),
            );
        }
        for (label, delta) in [("Move up", -1), ("Move down", 1)] {
            let ctrl = Rc::clone(ctrl);
            let entry = RailEntry::Separator(separator.id.clone());
            add_item(
                label,
                Box::new(move || {
                    let mut c = ctrl.borrow_mut();
                    c.state.move_rail_entry(&entry, delta);
                    c.save_and_render();
                }),
            );
        }
        {
            let ctrl = Rc::clone(ctrl);
            let id = separator.id.clone();
            add_item(
                "Delete divider",
                Box::new(move || {
                    let mut c = ctrl.borrow_mut();
                    c.state.delete_separator(&id);
                    c.save_and_render();
                }),
            );
        }
        popup_menu(&menu, anchor);
    }

    pub(super) fn open_add_service_modal(
        ctrl: &Rc<RefCell<Self>>,
        prefill_name: Option<String>,
        prefill_url: Option<String>,
    ) {
        let (window, workspaces, active_ws_id) = {
            let c = ctrl.borrow();
            (
                c.window.clone(),
                c.state.workspaces.clone(),
                c.state.active_workspace_id.clone(),
            )
        };
        let ctrl = Rc::clone(ctrl);
        open_service_dialog(
            &window,
            None,
            prefill_name.as_deref(),
            prefill_url.as_deref(),
            &workspaces,
            &active_ws_id,
            move |action| {
                if let ServiceDialogAction::Save(form) = action {
                    let mut c = ctrl.borrow_mut();
                    if c.state
                        .create_service(
                            &form.name,
                            &form.url,
                            Some(&form.workspace_id),
                            &form.color,
                            &form.initials,
                            true,
                            new_id,
                        )
                        .is_ok()
                    {
                        c.save_and_render();
                    }
                }
            },
        );
    }

    pub(super) fn open_edit_service_modal(ctrl: &Rc<RefCell<Self>>, service: ServiceItem) {
        let (window, workspaces, active_ws_id, custom_icon) = {
            let c = ctrl.borrow();
            (
                c.window.clone(),
                c.state.workspaces.clone(),
                c.state.active_workspace_id.clone(),
                c.pool.custom_icon(&service.id),
            )
        };
        let svc_id = service.id.clone();
        let deletable = service.clone();
        let ctrl = Rc::clone(ctrl);
        open_service_dialog(
            &window,
            Some(EditedService {
                service: &service,
                custom_icon,
            }),
            None,
            None,
            &workspaces,
            &active_ws_id,
            move |action| {
                match action {
                    ServiceDialogAction::Save(form) => {
                        let mut c = ctrl.borrow_mut();
                        if let Ok(previous) = c.state.update_service(
                            &svc_id,
                            ServiceUpdate {
                                name: &form.name,
                                raw_url: &form.url,
                                workspace_id: &form.workspace_id,
                                color: &form.color,
                                initials: &form.initials,
                                muted: form.muted,
                                options: form.options,
                            },
                        ) {
                            if let Err(err) = c.pool.change_icon(&svc_id, form.icon) {
                                let _ = writeln!(
                                    std::io::stderr(),
                                    "Could not save the icon of a service: {err}"
                                );
                            }
                            if !c.state.is_enabled(&svc_id) {
                                c.stop_downloads_of(&svc_id);
                                c.pool.hibernate(&svc_id);
                            }
                            if let Some(updated) =
                                c.state.services.iter().find(|s| s.id == svc_id).cloned()
                            {
                                c.pool.apply_edit(&updated, &previous);
                            }
                            c.save_and_render();
                        }
                    }
                    ServiceDialogAction::Delete => {
                        // Once the edit dialog has closed: a second modal dialog would keep it open.
                        let ctrl = Rc::clone(&ctrl);
                        let service = deletable.clone();
                        glib::idle_add_local_once(move || {
                            AppController::confirm_delete_service(&ctrl, &service);
                        });
                    }
                }
            },
        );
    }

    fn confirm_delete_service(ctrl: &Rc<RefCell<Self>>, service: &ServiceItem) {
        let (window, has_tabs) = {
            let c = ctrl.borrow();
            let is_own = |tab: &BrowserTab| tab.service_id.as_ref() == Some(&service.id);
            (c.window.clone(), c.state.tabs.iter().any(is_own))
        };
        let mut message =
            "Its saved logins, site data and cache on this computer are deleted for good.".to_string();
        if has_tabs {
            message.push_str(" Its browser tabs are closed, too.");
        }
        let ctrl = Rc::clone(ctrl);
        let svc_id = service.id.clone();
        open_confirm_dialog(
            window.upcast_ref(),
            &format!("Delete {}?", service.name),
            &message,
            "Delete service",
            move || {
                let mut c = ctrl.borrow_mut();
                if c.state.delete_service(&svc_id).is_ok() {
                    // In this order a crash leaves the service whole or its deletion finished later.
                    let _ = c.store.note_deletion(&svc_id);
                    c.persist();
                    c.forget_downloads_of(&svc_id);
                    c.pool.destroy_service(&svc_id);
                    c.save_and_render();
                }
            },
        );
    }

    /// Returns the pages of the dialog.
    pub(super) fn open_settings_modal(ctrl: &Rc<RefCell<Self>>) -> gtk::Stack {
        let translation_page = Self::build_translation_setup(ctrl);
        let (window, settings, app_links, diagnostics_page) = {
            let c = ctrl.borrow();
            let live = Rc::clone(ctrl);
            let page = build_diagnostics_page(&c.store, &c.state, move |id| {
                live.borrow().pool.data_manager(id)
            });
            let apps = LINKED_APPS.iter().filter(|app| app.has_service(&c.state));
            let app_links: Vec<_> = apps.map(|app| (app, link_handlers::is_ours(app.scheme))).collect();
            (c.window.clone(), c.state.settings.clone(), app_links, page)
        };
        let launch_at_login = autostart::is_enabled().unwrap_or(false);
        let ctrl = Rc::clone(ctrl);
        open_settings_dialog(
            &window,
            launch_at_login,
            &settings,
            &app_links,
            &diagnostics_page,
            &translation_page,
            move |change| match change {
                SettingChange::LaunchAtLogin(true) => {
                    autostart::enable().map_err(|err| err.to_string())
                }
                SettingChange::LaunchAtLogin(false) => {
                    autostart::disable().map_err(|err| err.to_string())
                }
                SettingChange::StartMinimized(value) => {
                    ctrl.borrow_mut().save_setting(value, |s| &mut s.start_minimized)
                }
                SettingChange::CloseToTray(value) => {
                    ctrl.borrow_mut().save_setting(value, |s| &mut s.close_to_tray)
                }
                SettingChange::MinimizeToTray(value) => {
                    ctrl.borrow_mut().save_setting(value, |s| &mut s.minimize_to_tray)
                }
                SettingChange::RailOnRight(value) => {
                    let mut c = ctrl.borrow_mut();
                    c.save_setting(value, |s| &mut s.rail_on_right).map(|()| c.relayout())
                }
                SettingChange::CompactTiles(value) => {
                    let mut c = ctrl.borrow_mut();
                    c.save_setting(value, |s| &mut s.compact_tiles).map(|()| c.relayout())
                }
                SettingChange::AutoMiniWindow(value) => {
                    ctrl.borrow_mut().save_setting(value, |s| &mut s.auto_mini_window)
                }
                SettingChange::SnippetTrigger(value) => {
                    ctrl.borrow_mut().save_setting(value, |s| &mut s.snippet_trigger)
                }
                SettingChange::KeepAllWorkspacesLoaded(value) => {
                    let mut c = ctrl.borrow_mut();
                    c.save_setting(value, |s| &mut s.keep_all_workspaces_loaded)?;
                    c.load_in_background();
                    Ok(())
                }
                SettingChange::LinkTarget(value) => {
                    ctrl.borrow_mut().save_setting(value, |s| &mut s.link_target)
                }
                SettingChange::AppLinks(scheme, on) => {
                    let mut c = ctrl.borrow_mut();
                    let mut refused = c.state.settings.refused_links.clone();
                    refused.retain(|refused| refused != scheme);
                    if on {
                        link_handlers::claim(scheme)?;
                    } else {
                        link_handlers::release(scheme)?;
                        refused.push(scheme.to_string());
                    }
                    c.save_setting(refused, |s| &mut s.refused_links)
                }
                SettingChange::SearchEngine(value) => {
                    ctrl.borrow_mut().save_setting(value, |s| &mut s.search_engine)
                }
            },
        )
    }

    pub(super) fn save_setting<T>(
        &mut self,
        value: T,
        field: fn(&mut AppSettings) -> &mut T,
    ) -> Result<(), String> {
        let previous = std::mem::replace(field(&mut self.state.settings), value);
        let saved = self.store.save(&self.state);
        if saved.is_err() {
            *field(&mut self.state.settings) = previous;
        }
        saved.map_err(|err| format!("Cannot save this setting: {}", err.root_cause()))
    }

    pub(super) fn open_workspace_modal(ctrl: &Rc<RefCell<Self>>, existing: Option<Workspace>) {
        let (window, can_delete) = {
            let c = ctrl.borrow();
            (c.window.clone(), c.state.workspaces.len() > 1)
        };
        let existing_id = existing.as_ref().map(|ws| ws.id.clone());
        let ctrl = Rc::clone(ctrl);
        open_workspace_dialog(&window, existing.as_ref(), can_delete, move |action| {
            let mut c = ctrl.borrow_mut();
            match action {
                WorkspaceDialogAction::Save { name, color, icon } => {
                    let res = if let Some(ref id) = existing_id {
                        c.state.update_workspace(id, &name, &color, &icon)
                    } else {
                        c.state
                            .create_workspace(&name, &color, &icon, new_id)
                            .map(|_| ())
                    };
                    if res.is_ok() {
                        c.save_and_render();
                    }
                }
                WorkspaceDialogAction::Delete => {
                    if let Some(ref id) = existing_id {
                        if c.state.delete_workspace(id).is_ok() {
                            c.save_and_render();
                        }
                    }
                }
            }
        });
    }
}
