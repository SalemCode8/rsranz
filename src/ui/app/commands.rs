use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use gtk::prelude::*;

use super::permissions::ANSWER_DELAY;
use super::snippets::SnippetTarget;
use super::{show_window, AppController};
use crate::domain::magic_bar::{translate_item, Library, MagicBarAction, MagicBarItem};
use crate::domain::state::new_id;
use crate::domain::types::{PanelPage, ShellCommand, ZoomStep};
use crate::platform::link_handlers::follow_services;
use crate::platform::uri::{parse_link, LinkRequest, LINKED_APPS};
use crate::ui::dialogs::open_question_dialog;
use crate::ui::magic_bar::{open_magic_bar, MagicBarInput};
use crate::ui::todos::PageLink;
use crate::ui::webviews::{note_frame, ViewId};

fn open_dialog() -> Option<gtk::Window> {
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|top| top.downcast::<gtk::Window>().ok())
        .find(|win| win.is_modal() && win.is_visible())
}

/// The page that was in use before the Magic Bar opened.
#[derive(Clone)]
struct PageBefore {
    link: Option<PageLink>,
    target: Option<SnippetTarget>,
}

impl AppController {
    /// The link was clicked in `source`, or comes from another program.
    pub(super) fn open_link(ctrl: &Rc<RefCell<Self>>, link: &str, source: Option<&ViewId>) {
        if let Err(reason) = Self::follow_link(ctrl, link, source) {
            let _ = writeln!(std::io::stderr(), "Ignored a link: {reason}");
        }
    }

    fn follow_link(
        ctrl: &Rc<RefCell<Self>>,
        link: &str,
        source: Option<&ViewId>,
    ) -> Result<(), String> {
        let request = parse_link(link).map_err(|err| err.to_string())?;
        let window = ctrl.borrow().window.clone();
        match request {
            LinkRequest::Open(target) => {
                let id = target.resolve(&ctrl.borrow().state).map(|s| s.id.clone());
                Self::show_service(ctrl, &id.ok_or("no such service")?)?;
            }
            LinkRequest::App(link) => {
                let (service, address, activity) = {
                    let c = ctrl.borrow();
                    let origin = source.and_then(|view| c.service_behind(view));
                    let service =
                        link.service(&c.state, origin.as_deref(), |id| c.pool.current_url(id));
                    let service = service.ok_or("no such service")?.clone();
                    let shown = c.pool.current_url(&service.id);
                    let address = link.address(shown.as_deref().unwrap_or(&service.url), &new_id());
                    let activity = c.activity_with_peeks(&service.id);
                    (service, address, activity)
                };
                let ends_call = address.is_some() && activity.is_capturing();
                let asker = source.filter(|view| **view != ViewId::Service(service.id.clone()));
                if !ends_call && asker.is_none() {
                    return Self::open_in_service(ctrl, &service.id, address.as_deref());
                }
                show_window(&window);
                if let Some(dialog) = open_dialog() {
                    dialog.present();
                    return Err("another dialog is open".to_string());
                }
                let title = format!("Open this link in {}?", service.name);
                // Without a question, a key that is held on the page would go on in the service.
                let message = if ends_call {
                    let captured = activity.captured();
                    format!("{} uses your {captured} now. Opening the link ends that.", service.name)
                } else {
                    let site = asker.and_then(|view| ctrl.borrow().site_of(view));
                    let site = site.unwrap_or_else(|| "another page".to_string());
                    format!("The link is on {site}. It opens in {} with your login.", service.name)
                };
                let labels = ["Open link", "Not now"];
                let ctrl = Rc::clone(ctrl);
                let on_answer = move |yes| {
                    if yes {
                        let _ = Self::open_in_service(&ctrl, &service.id, address.as_deref());
                    }
                };
                let class = if ends_call { "btn-danger" } else { "btn-primary" };
                let window = window.upcast_ref();
                open_question_dialog(window, &title, &message, labels, class, ANSWER_DELAY, on_answer);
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

    pub(super) fn show_service(ctrl: &Rc<RefCell<Self>>, id: &str) -> Result<(), String> {
        let window = ctrl.borrow().window.clone();
        show_window(&window);
        let mut c = ctrl.borrow_mut();
        c.state.activate_service(id).map_err(|err| err.to_string())?;
        if c.state.is_in_mini_window(id) {
            // Takes it out if it is there for a call.
            c.follow_call();
        }
        let is_in_split = c.state.split_involves(id) && !c.is_covered_by_another(id);
        if !is_in_split && !c.state.is_popped_out(id) {
            c.state.disable_split();
        }
        c.save_and_render();
        if c.state.is_popped_out(id) {
            c.pool.focus_popout(id);
        }
        Ok(())
    }

    /// Without an address, it only shows the service.
    fn open_in_service(
        ctrl: &Rc<RefCell<Self>>,
        id: &str,
        url: Option<&str>,
    ) -> Result<(), String> {
        let Some(url) = url else {
            return Self::show_service(ctrl, id);
        };
        // They would hide the new page.
        ctrl.borrow_mut().remove_peeks_over(id);
        Self::show_service(ctrl, id)?;
        ctrl.borrow().pool.load_in_service(id, url);
        Self::focus_stage(ctrl);
        Ok(())
    }

    /// Tells the system which links open here, after a change of the services.
    pub(super) fn follow_linked_apps(&mut self) {
        let with_service = LINKED_APPS.iter().filter(|app| app.has_service(&self.state));
        let schemes: Vec<_> = with_service.map(|app| app.scheme).collect();
        if self.linked_schemes.as_ref() == Some(&schemes) {
            return;
        }
        for scheme in LINKED_APPS.iter().map(|app| app.scheme) {
            let is_refused = self.state.settings.refused_links.iter().any(|refused| refused == scheme);
            if let Err(err) = follow_services(scheme, schemes.contains(&scheme), is_refused) {
                let _ = writeln!(std::io::stderr(), "{err}");
            }
        }
        self.linked_schemes = Some(schemes);
    }

    pub(super) fn toggle_magic_bar(ctrl: &Rc<RefCell<Self>>) {
        let existing = ctrl.borrow_mut().magic_bar_win.take();
        match existing {
            Some(win) => win.close(),
            None => {
                let page = {
                    let c = ctrl.borrow();
                    PageBefore { link: c.page_to_link(), target: c.snippet_target() }
                };
                Self::show_magic_bar(ctrl, "", page);
            }
        }
    }

    /// The user typed `;;` into the page of a service.
    fn pick_snippet(ctrl: &Rc<RefCell<Self>>) {
        let page = {
            let mut c = ctrl.borrow_mut();
            let is_on = c.state.settings.snippet_trigger;
            let Some(mut target) = c.snippet_target().filter(|_| is_on) else {
                return;
            };
            if c.snippet_items(&target).is_empty() {
                return;
            }
            // The snippet takes the place of the semicolons.
            target.typed = 2;
            target.had_selection = false;
            target.frame = target.view().map(|view| note_frame(&view)).unwrap_or_default();
            PageBefore { link: c.page_to_link(), target: Some(target) }
        };
        Self::show_magic_bar(ctrl, "/", page);
    }

    fn show_magic_bar(ctrl: &Rc<RefCell<Self>>, query: &str, page: PageBefore) {
        let own_window = page.target.as_ref().and_then(SnippetTarget::own_window);
        let (parent, input) = {
            let mut c = ctrl.borrow_mut();
            let mut items = c.todo_items();
            if let Some(target) = &page.target {
                items.extend(c.snippet_items(target));
            }
            let translate = page.target.as_ref().and_then(|target| {
                c.prepare_translation(&target.view()?)?;
                translate_item(&c.state.settings.translation, &target.name)
            });
            let page = page.link.as_ref().map(|link| link.name.clone());
            let input = MagicBarInput {
                state: c.state.clone(),
                runtime: c.pool.runtime_snapshot(),
                favicons: c.pool.favicons_snapshot(),
                recent_ids: c.recent_ids.clone(),
                library: Library { items, page, translate },
                query: query.to_string(),
            };
            (own_window.unwrap_or_else(|| c.window.clone().upcast()), input)
        };
        let ctrl_exec = Rc::clone(ctrl);
        let mb_win = open_magic_bar(&parent, input, move |item| {
            AppController::execute_magic_bar_item(&ctrl_exec, item, &page);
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

    fn execute_magic_bar_item(ctrl: &Rc<RefCell<Self>>, item: MagicBarItem, page: &PageBefore) {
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
            MagicBarAction::OpenSettings => {
                AppController::open_settings_modal(ctrl);
            }
            MagicBarAction::OpenDownloads => {
                AppController::close_panel(ctrl);
                AppController::open_downloads(ctrl);
            }
            MagicBarAction::OpenPanel(page) => AppController::open_panel(ctrl, page),
            MagicBarAction::ToggleRail => {
                AppController::dispatch_command(ctrl, ShellCommand::ToggleRail);
            }
            MagicBarAction::ShowTodo(id) => AppController::show_todo(ctrl, id),
            MagicBarAction::AddTodo { title, linked } => {
                let link = page.link.as_ref().filter(|_| linked).map(|link| &link.source);
                if !AppController::add_todo(ctrl, &title, link) {
                    // For another try. The entry of the panel may hold a different text.
                    AppController::show_magic_bar(ctrl, &format!("+{title}"), page.clone());
                }
            }
            MagicBarAction::WriteTodo => AppController::show_magic_bar(ctrl, "+", page.clone()),
            MagicBarAction::InsertSnippet(id) => {
                if let Some(target) = page.target.clone() {
                    AppController::insert_snippet(ctrl, &id, target);
                }
            }
            MagicBarAction::Translate => match page.target.as_ref().and_then(SnippetTarget::view) {
                Some(view) => AppController::translate_selection(ctrl, &view),
                None => AppController::open_panel(ctrl, PanelPage::Translate),
            },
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
            ShellCommand::ToggleDownloads => {
                AppController::close_panel(ctrl);
                AppController::toggle_downloads(ctrl);
            }
            ShellCommand::TogglePanel => AppController::toggle_panel(ctrl),
            ShellCommand::PickSnippet => AppController::pick_snippet(ctrl),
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
