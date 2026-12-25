use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use gtk::prelude::*;

use super::{show_window, AppController};
use crate::domain::magic_bar::{MagicBarAction, MagicBarItem};
use crate::domain::types::{ShellCommand, ZoomStep};
use crate::platform::uri::{parse_link, LinkRequest};
use crate::ui::magic_bar::open_magic_bar;

fn open_dialog() -> Option<gtk::Window> {
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|top| top.downcast::<gtk::Window>().ok())
        .find(|win| win.is_modal() && win.is_visible())
}

impl AppController {
    pub(super) fn open_link(ctrl: &Rc<RefCell<Self>>, link: &str) {
        if let Err(reason) = Self::follow_link(ctrl, link) {
            let _ = writeln!(std::io::stderr(), "Ignored a switchboard:// link: {reason}");
        }
    }

    fn follow_link(ctrl: &Rc<RefCell<Self>>, link: &str) -> Result<(), String> {
        let request = parse_link(link).map_err(|err| err.to_string())?;
        let window = ctrl.borrow().window.clone();
        match request {
            LinkRequest::Open(target) => {
                let id = target.resolve(&ctrl.borrow().state).map(|s| s.id.clone());
                let id = id.ok_or("no such service")?;
                show_window(&window);
                let mut c = ctrl.borrow_mut();
                c.state.activate_service(&id).map_err(|err| err.to_string())?;
                c.save_and_render();
                if c.state.is_popped_out(&id) {
                    c.pool.focus_popout(&id);
                }
            }
            LinkRequest::Add { url, name } => {
                if open_dialog().is_some() {
                    return Err("another dialog is open".to_string());
                }
                show_window(&window);
                AppController::open_add_service_modal(ctrl, name, Some(url));
                // Nothing focused: an Enter typed elsewhere must not confirm the dialog.
                if let Some(dialog) = open_dialog() {
                    dialog.set_focus(None::<&gtk::Widget>);
                }
            }
        }
        Ok(())
    }

    pub(super) fn toggle_magic_bar(ctrl: &Rc<RefCell<Self>>) {
        let existing = ctrl.borrow_mut().magic_bar_win.take();
        if let Some(win) = existing {
            win.close();
            return;
        }
        let (parent, state, runtime, favicons, recent) = {
            let c = ctrl.borrow();
            (
                c.window.clone(),
                c.state.clone(),
                c.pool.runtime_snapshot(),
                c.pool.favicons_snapshot(),
                c.recent_ids.clone(),
            )
        };
        let ctrl_exec = Rc::clone(ctrl);
        let mb_win = open_magic_bar(&parent, state, runtime, favicons, recent, move |item| {
            AppController::execute_magic_bar_item(&ctrl_exec, item);
        });
        let ctrl_close = Rc::clone(ctrl);
        mb_win.connect_destroy(move |_| {
            if let Ok(mut c) = ctrl_close.try_borrow_mut() {
                c.magic_bar_win = None;
            }
        });
        ctrl.borrow_mut().magic_bar_win = Some(mb_win);
    }

    pub(super) fn toggle_service_enabled(&mut self, service_id: &str) {
        let enabled = !self.state.is_enabled(service_id);
        if self.state.set_service_enabled(service_id, enabled).is_ok() {
            if !enabled {
                self.stop_downloads_of(service_id);
                self.pool.hibernate(service_id);
            }
            self.save_and_render();
        }
    }

    /// Zooms the page that has the focus, or the active one while the shell has it.
    fn zoom_focused(&mut self, step: ZoomStep) {
        let focused = self.pool.focused_service();
        let tab = self.state.active_tab().filter(|_| focused.is_none());
        let focused = match tab {
            // It has the zoom of its service.
            Some(tab) if tab.service_id.is_some() => tab.service_id.clone(),
            Some(tab) => return self.pool.zoom_page(&tab.id, step),
            None => focused
                .or_else(|| self.state.active_service_id.clone())
                .filter(|id| self.pool.is_loaded(id)),
        };
        let Some(id) = focused else {
            return;
        };
        if self.state.zoom_service(&id, step).is_err() {
            return;
        }
        if let Some(service) = self.state.services.iter().find(|s| s.id == id) {
            self.pool.set_zoom(service);
        }
        self.persist();
        self.render_header();
    }

    fn execute_magic_bar_item(ctrl: &Rc<RefCell<Self>>, item: MagicBarItem) {
        ctrl.borrow_mut().record_recent(item.id);
        match item.action {
            MagicBarAction::ActivateService(svc_id) => {
                let mut c = ctrl.borrow_mut();
                let _ = c.state.activate_service(&svc_id);
                c.save_and_render();
                if c.state.is_popped_out(&svc_id) {
                    c.pool.focus_popout(&svc_id);
                }
            }
            MagicBarAction::ActivateWorkspace(ws_id) => {
                let mut c = ctrl.borrow_mut();
                let _ = c.state.activate_workspace(&ws_id);
                c.save_and_render();
            }
            MagicBarAction::OpenAddService {
                prefill_url,
                prefill_name,
            } => AppController::open_add_service_modal(ctrl, prefill_name, prefill_url),
            MagicBarAction::OpenNewWorkspace => AppController::open_workspace_modal(ctrl, None),
            MagicBarAction::EditService(svc_id) => {
                let svc = ctrl
                    .borrow()
                    .state
                    .services
                    .iter()
                    .find(|s| s.id == svc_id)
                    .cloned();
                if let Some(s) = svc {
                    AppController::open_edit_service_modal(ctrl, s);
                }
            }
            MagicBarAction::EditWorkspace(ws_id) => {
                let ws = ctrl
                    .borrow()
                    .state
                    .workspaces
                    .iter()
                    .find(|w| w.id == ws_id)
                    .cloned();
                if let Some(w) = ws {
                    AppController::open_workspace_modal(ctrl, Some(w));
                }
            }
            MagicBarAction::EnableSplit {
                primary_id,
                secondary_id,
            } => {
                let mut c = ctrl.borrow_mut();
                let _ = c.state.enable_split(&primary_id, &secondary_id, None);
                c.save_and_render();
            }
            MagicBarAction::DisableSplit => {
                let mut c = ctrl.borrow_mut();
                c.state.disable_split();
                c.save_and_render();
            }
            MagicBarAction::SwapSplit => {
                let mut c = ctrl.borrow_mut();
                c.state.swap_split();
                c.save_and_render();
            }
            MagicBarAction::PopoutService(svc_id) => {
                let mut c = ctrl.borrow_mut();
                let svc = c.state.services.iter().find(|s| s.id == svc_id).cloned();
                if let Some(s) = svc {
                    if c.state.popout_service(&svc_id).is_ok() {
                        c.pool.popout(&s);
                        c.save_and_render();
                    }
                }
            }
            MagicBarAction::BringBackService(svc_id) => {
                let mut c = ctrl.borrow_mut();
                c.pool.bring_back(&svc_id);
                c.state.bring_back_service(&svc_id);
                c.save_and_render();
            }
            MagicBarAction::ToggleMiniWindow(svc_id) => {
                ctrl.borrow_mut().toggle_mini_window(&svc_id);
            }
            MagicBarAction::FocusPopout(svc_id) => ctrl.borrow().pool.focus_popout(&svc_id),
            MagicBarAction::HibernateService(svc_id) => {
                let mut c = ctrl.borrow_mut();
                let _ = c.state.hibernate_service(&svc_id);
                c.pool.hibernate(&svc_id);
                c.save_and_render();
            }
            MagicBarAction::WakeService(svc_id) => {
                let mut c = ctrl.borrow_mut();
                let _ = c.state.wake_service(&svc_id);
                c.save_and_render();
            }
            MagicBarAction::HibernateInactive => {
                let mut c = ctrl.borrow_mut();
                let targets = c.state.hibernate_inactive_in_active_workspace();
                for id in targets {
                    c.pool.hibernate(&id);
                }
                c.save_and_render();
            }
            MagicBarAction::ToggleMute(svc_id) => {
                let mut c = ctrl.borrow_mut();
                if let Ok(muted) = c.state.toggle_service_muted(&svc_id) {
                    c.pool.set_muted(&svc_id, muted);
                    c.save_and_render();
                }
            }
            MagicBarAction::ToggleEnabled(svc_id) => {
                ctrl.borrow_mut().toggle_service_enabled(&svc_id);
            }
            MagicBarAction::ReloadService(svc_id) => ctrl.borrow().pool.reload(&svc_id),
            MagicBarAction::SetQuiet(choice) => ctrl.borrow_mut().set_quiet(choice),
            MagicBarAction::OpenSettings => AppController::open_settings_modal(ctrl),
            MagicBarAction::OpenDownloads => ctrl.borrow_mut().open_downloads(),
            MagicBarAction::ToggleRail => {
                AppController::dispatch_command(ctrl, ShellCommand::ToggleRail);
            }
            MagicBarAction::NewTab => AppController::open_tab(ctrl, "", None),
            MagicBarAction::ToggleTheme => {
                let mut c = ctrl.borrow_mut();
                c.state.toggle_theme();
                c.save_and_render();
            }
        }
    }

    pub(super) fn dispatch_command(ctrl: &Rc<RefCell<Self>>, cmd: ShellCommand) {
        match cmd {
            ShellCommand::ToggleMagicBar => AppController::toggle_magic_bar(ctrl),
            ShellCommand::AddService => AppController::open_add_service_modal(ctrl, None, None),
            ShellCommand::ToggleSplit => {
                let mut c = ctrl.borrow_mut();
                if c.state.split.enabled {
                    c.state.disable_split();
                    c.save_and_render();
                    return;
                }
                if let Some(active) = c.state.active_service().cloned() {
                    if !c.state.is_popped_out(&active.id) {
                        let partner = c
                            .state
                            .services_in_workspace(&c.state.active_workspace_id)
                            .into_iter()
                            .find(|s| {
                                s.id != active.id
                                    && s.options.enabled
                                    && !c.state.is_popped_out(&s.id)
                            })
                            .map(|s| s.id.clone());
                        if let Some(partner_id) = partner {
                            let _ = c.state.enable_split(&active.id, &partner_id, None);
                            c.save_and_render();
                        }
                    }
                }
            }
            ShellCommand::PopoutActive => {
                let mut c = ctrl.borrow_mut();
                if let Some(active) = c.state.active_service().cloned() {
                    if c.state.is_popped_out(&active.id) {
                        c.pool.bring_back(&active.id);
                        c.state.bring_back_service(&active.id);
                    } else if c.state.popout_service(&active.id).is_ok() {
                        c.pool.popout(&active);
                    }
                    c.save_and_render();
                }
            }
            ShellCommand::ReloadActive => {
                let c = ctrl.borrow();
                let tab = c.state.active_tab_id.as_ref();
                if let Some(id) = tab.filter(|_| c.pool.focused_service().is_none()) {
                    c.pool.reload_page(id);
                } else if let Some(ref id) = c.state.active_service_id {
                    c.pool.reload(id);
                }
            }
            ShellCommand::ToggleRail => {
                let mut c = ctrl.borrow_mut();
                c.state.settings.rail_collapsed = !c.state.settings.rail_collapsed;
                c.persist();
                c.relayout();
            }
            ShellCommand::Find => AppController::open_find(ctrl),
            ShellCommand::NewTab => AppController::open_tab(ctrl, "", None),
            ShellCommand::CloseTab => {
                let id = ctrl.borrow().state.active_tab_id.clone();
                if let Some(id) = id {
                    AppController::close_tab(ctrl, &id);
                }
            }
            ShellCommand::FocusAddress => {
                let entry = ctrl.borrow().tab_bar.address_entry();
                entry.grab_focus();
            }
            ShellCommand::ToggleDownloads => ctrl.borrow_mut().toggle_downloads(),
            ShellCommand::Zoom(step) => ctrl.borrow_mut().zoom_focused(step),
            ShellCommand::SwitchIndex(index) => {
                let mut c = ctrl.borrow_mut();
                let target = c
                    .state
                    .services_in_workspace(&c.state.active_workspace_id)
                    .get(index)
                    .map(|s| s.id.clone());
                if let Some(svc_id) = target {
                    let _ = c.state.activate_service(&svc_id);
                    c.save_and_render();
                    if c.state.is_popped_out(&svc_id) {
                        c.pool.focus_popout(&svc_id);
                    }
                }
            }
        }
    }
}
