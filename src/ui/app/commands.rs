use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;

use super::AppController;
use crate::domain::magic_bar::{MagicBarAction, MagicBarItem};
use crate::domain::types::ShellCommand;
use crate::ui::magic_bar::open_magic_bar;

impl AppController {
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

    fn execute_magic_bar_item(ctrl: &Rc<RefCell<Self>>, item: MagicBarItem) {
        ctrl.borrow_mut().record_recent(item.id);
        match item.action {
            MagicBarAction::ActivateService(svc_id) => {
                let mut c = ctrl.borrow_mut();
                let _ = c.state.activate_service(&svc_id);
                if c.state.is_popped_out(&svc_id) {
                    c.pool.focus_popout(&svc_id);
                }
                c.save_and_render();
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
                    let _ = c.state.popout_service(&svc_id);
                    c.pool.popout(&s);
                    c.save_and_render();
                }
            }
            MagicBarAction::BringBackService(svc_id) => {
                let mut c = ctrl.borrow_mut();
                c.pool.bring_back(&svc_id);
                c.state.bring_back_service(&svc_id);
                c.save_and_render();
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
            MagicBarAction::ReloadService(svc_id) => ctrl.borrow().pool.reload(&svc_id),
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
                            .find(|s| s.id != active.id && !c.state.is_popped_out(&s.id))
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
                    } else {
                        let _ = c.state.popout_service(&active.id);
                        c.pool.popout(&active);
                    }
                    c.save_and_render();
                }
            }
            ShellCommand::ReloadActive => {
                let c = ctrl.borrow();
                if let Some(ref id) = c.state.active_service_id {
                    c.pool.reload(id);
                }
            }
            ShellCommand::SwitchIndex(index) => {
                let mut c = ctrl.borrow_mut();
                let target = c
                    .state
                    .services_in_workspace(&c.state.active_workspace_id)
                    .get(index)
                    .map(|s| s.id.clone());
                if let Some(svc_id) = target {
                    let _ = c.state.activate_service(&svc_id);
                    if c.state.is_popped_out(&svc_id) {
                        c.pool.focus_popout(&svc_id);
                    }
                    c.save_and_render();
                }
            }
        }
    }
}
