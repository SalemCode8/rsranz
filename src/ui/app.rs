use std::cell::RefCell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

use crate::domain::magic_bar::{MagicBarAction, MagicBarItem};
use crate::domain::state::{new_id, ServiceUpdate};
use crate::domain::types::{AppState, ServiceItem, ShellCommand, ThemeMode, Workspace};
use crate::persistence::StateStore;
use crate::ui::dialogs::{
    open_service_dialog, open_workspace_dialog, ServiceDialogAction, WorkspaceDialogAction,
};
use crate::ui::favicon::{
    apply_inline_css, build_color_dot, build_favicon_area, sanitize_css_color,
};
use crate::ui::icons::{
    build_colored_icon, build_icon, build_workspace_badge, icon_button, icon_row_button,
    workspace_icon, Icon,
};
use crate::ui::magic_bar::open_magic_bar;
use crate::ui::webviews::{match_shell_shortcut, WebViewCallbacks, WebViewPool};

const MAX_RECENT: usize = 12;

pub struct AppController {
    store: StateStore,
    state: AppState,
    recent_ids: Vec<String>,
    window: gtk::ApplicationWindow,
    workspace_btn_box: gtk::Box,
    services_box: gtk::Box,
    theme_btn: gtk::Button,
    header_box: gtk::Box,
    stage_box: gtk::Box,
    pool: WebViewPool,
    magic_bar_win: Option<gtk::Window>,
    self_ref: Option<Rc<RefCell<AppController>>>,
    last_active_service: Option<String>,
}

pub fn build_main_window(app: &gtk::Application) -> gtk::ApplicationWindow {
    let store = StateStore::from_env();
    let initial_state = store.load();
    let last_active_service = initial_state.active_service_id.clone();

    let window = gtk::ApplicationWindow::new(app);
    window.set_title("Switchboard");
    window.set_default_size(1280, 820);
    window.set_size_request(900, 600);

    let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    root.style_context().add_class("app-root");
    window.add(&root);

    // Left rail (68px, soft macOS light gray).
    let rail = gtk::Box::new(gtk::Orientation::Vertical, 4);
    rail.set_size_request(68, -1);
    rail.set_hexpand(false);
    rail.set_halign(gtk::Align::Start);
    rail.style_context().add_class("rail");

    let workspace_btn_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    rail.pack_start(&workspace_btn_box, false, false, 0);

    let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
    sep.style_context().add_class("rail-sep");
    rail.pack_start(&sep, false, false, 0);

    let scrolled_services = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scrolled_services.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scrolled_services.set_hexpand(false);
    let services_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    services_box.set_hexpand(false);
    services_box.set_halign(gtk::Align::Fill);
    scrolled_services.add(&services_box);
    rail.pack_start(&scrolled_services, true, true, 0);

    let add_btn = icon_button(Icon::Plus, 18, None, Some("Add service (Ctrl+N)"));
    add_btn.set_halign(gtk::Align::Center);
    add_btn.style_context().add_class("rail-action-btn");
    rail.pack_start(&add_btn, false, false, 4);

    let search_rail_btn = icon_button(Icon::Search, 15, None, Some("Open Magic Bar (Ctrl+K)"));
    search_rail_btn.set_halign(gtk::Align::Center);
    search_rail_btn.style_context().add_class("rail-search-btn");
    rail.pack_start(&search_rail_btn, false, false, 2);

    let theme_btn = gtk::Button::new();
    theme_btn.set_tooltip_text(Some("Switch to dark theme"));
    theme_btn.set_halign(gtk::Align::Center);
    theme_btn.style_context().add_class("rail-search-btn");
    rail.pack_start(&theme_btn, false, false, 2);

    root.pack_start(&rail, false, false, 0);

    // Right main column: whisper-thin 36px header strip + stage.
    let main_col = gtk::Box::new(gtk::Orientation::Vertical, 0);
    main_col.set_hexpand(true);
    let header_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    header_box.style_context().add_class("header-strip");
    main_col.pack_start(&header_box, false, false, 0);

    let stage_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    stage_box.set_hexpand(true);
    stage_box.set_vexpand(true);
    stage_box.style_context().add_class("stage-canvas");
    main_col.pack_start(&stage_box, true, true, 0);

    root.pack_start(&main_col, true, true, 0);

    let weak_holder: Rc<RefCell<Option<std::rc::Weak<RefCell<AppController>>>>> =
        Rc::new(RefCell::new(None));

    let callbacks = WebViewCallbacks {
        on_runtime_changed: {
            let holder = Rc::clone(&weak_holder);
            Rc::new(move || {
                if let Some(rc) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    if let Ok(mut ctrl) = rc.try_borrow_mut() {
                        ctrl.render_rail();
                        ctrl.render_header();
                    }
                }
            })
        },
        on_favicon_changed: {
            let holder = Rc::clone(&weak_holder);
            Rc::new(move || {
                if let Some(rc) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    if let Ok(mut ctrl) = rc.try_borrow_mut() {
                        if ctrl.pool.refresh_favicons() {
                            ctrl.render_rail();
                            ctrl.render_header();
                        }
                    }
                }
            })
        },
        on_popout_closed: {
            let holder = Rc::clone(&weak_holder);
            Rc::new(move |service_id| {
                if let Some(rc) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    if let Ok(mut ctrl) = rc.try_borrow_mut() {
                        ctrl.pool.clear_closed_popout(&service_id);
                        ctrl.state.bring_back_service(&service_id);
                        ctrl.save_and_render();
                    }
                }
            })
        },
        on_command: {
            let holder = Rc::clone(&weak_holder);
            Rc::new(move |cmd| {
                if let Some(rc) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    AppController::dispatch_command(&rc, cmd);
                }
            })
        },
    };

    let pool = WebViewPool::new(store.clone(), callbacks);
    let controller = Rc::new(RefCell::new(AppController {
        store,
        state: initial_state,
        recent_ids: Vec::new(),
        window: window.clone(),
        workspace_btn_box,
        services_box,
        theme_btn: theme_btn.clone(),
        header_box,
        stage_box,
        pool,
        magic_bar_win: None,
        self_ref: None,
        last_active_service,
    }));

    *weak_holder.borrow_mut() = Some(Rc::downgrade(&controller));
    controller.borrow_mut().self_ref = Some(Rc::clone(&controller));

    // Rail buttons.
    {
        let ctrl = Rc::clone(&controller);
        add_btn.connect_clicked(move |_| {
            AppController::open_add_service_modal(&ctrl, None, None);
        });
    }
    {
        let ctrl = Rc::clone(&controller);
        search_rail_btn.connect_clicked(move |_| {
            AppController::toggle_magic_bar(&ctrl);
        });
    }
    {
        let ctrl = Rc::clone(&controller);
        theme_btn.connect_clicked(move |_| {
            let mut c = ctrl.borrow_mut();
            c.state.toggle_theme();
            c.save_and_render();
        });
    }

    // Window-level shortcuts when shell chrome has focus.
    {
        let ctrl = Rc::clone(&controller);
        window.connect_key_press_event(move |_w, event| {
            if let Some(cmd) = match_shell_shortcut(event) {
                AppController::dispatch_command(&ctrl, cmd);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }

    // Graceful teardown.
    {
        let ctrl = Rc::clone(&controller);
        window.connect_destroy(move |_| {
            if let Ok(mut c) = ctrl.try_borrow_mut() {
                c.pool.destroy_all();
                c.self_ref = None;
            }
        });
    }

    controller.borrow_mut().render_all();
    window.show_all();
    window.present();
    window
}

impl AppController {
    fn self_rc(&self) -> Option<Rc<RefCell<Self>>> {
        self.self_ref.as_ref().map(Rc::clone)
    }

    fn record_recent(&mut self, entry_id: String) {
        self.recent_ids.retain(|id| id != &entry_id);
        self.recent_ids.insert(0, entry_id);
        self.recent_ids.truncate(MAX_RECENT);
    }

    fn track_active_change(&mut self) {
        let next = self.state.active_service_id.clone();
        if let (Some(prev), Some(curr)) = (&self.last_active_service, &next) {
            if prev != curr {
                self.record_recent(format!("svc:{prev}"));
            }
        }
        self.last_active_service = next;
    }

    fn persist(&self) {
        if let Err(err) = self.store.save(&self.state) {
            eprintln!("Failed to save Switchboard state: {err:#}");
        }
    }

    fn save_and_render(&mut self) {
        self.track_active_change();
        self.persist();
        self.render_all();
    }

    fn sync_theme(&self) {
        let is_dark = self.state.theme == ThemeMode::Dark;
        let ctx = self.window.style_context();
        if is_dark {
            ctx.add_class("theme-dark");
            self.theme_btn.set_tooltip_text(Some("Switch to light theme"));
        } else {
            ctx.remove_class("theme-dark");
            self.theme_btn.set_tooltip_text(Some("Switch to dark theme"));
        }
        for child in self.theme_btn.children() {
            self.theme_btn.remove(&child);
        }
        self.theme_btn.add(&build_icon(
            if is_dark { Icon::Sun } else { Icon::Moon },
            15,
        ));
        self.theme_btn.show_all();
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_application_prefer_dark_theme(is_dark);
        }
    }

    fn render_all(&mut self) {
        self.sync_theme();
        self.render_workspace_switcher();
        self.render_rail();
        self.render_header();
        self.render_stage();
    }

    fn render_workspace_switcher(&mut self) {
        for child in self.workspace_btn_box.children() {
            self.workspace_btn_box.remove(&child);
        }
        let Some(ctrl) = self.self_rc() else {
            return;
        };
        let Some(active_ws) = self.state.active_workspace().cloned() else {
            return;
        };

        let btn = gtk::Button::new();
        btn.style_context().add_class("ws-trigger");
        btn.set_tooltip_text(Some(&format!("Workspace: {}", active_ws.name)));

        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 3);
        inner.set_halign(gtk::Align::Center);
        inner.pack_start(
            &build_colored_icon(workspace_icon(&active_ws.icon), 13, &active_ws.color),
            false,
            false,
            0,
        );
        let short_name: String = active_ws.name.chars().take(4).collect();
        let lbl = gtk::Label::new(Some(&short_name));
        lbl.set_max_width_chars(4);
        lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        lbl.style_context().add_class("ws-trigger-label");
        inner.pack_start(&lbl, false, false, 0);
        inner.pack_start(&build_icon(Icon::ChevronDown, 9), false, false, 0);
        btn.add(&inner);

        let workspaces = self.state.workspaces.clone();
        let services = self.state.services.clone();
        let active_id = active_ws.id.clone();
        let is_dark = self.state.theme == ThemeMode::Dark;
        btn.connect_clicked(move |anchor| {
            let pop = gtk::Popover::new(Some(anchor));
            if is_dark {
                pop.style_context().add_class("theme-dark");
            }
            pop.set_position(gtk::PositionType::Right);
            let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
            body.style_context().add_class("popover-body");
            body.set_size_request(210, -1);

            let heading = gtk::Label::new(Some("WORKSPACES"));
            heading.set_halign(gtk::Align::Start);
            heading.style_context().add_class("popover-heading");
            body.pack_start(&heading, false, false, 0);

            for ws in &workspaces {
                let count = services.iter().filter(|s| s.workspace_id == ws.id).count();
                let row_btn = gtk::Button::new();
                row_btn.style_context().add_class("popover-row");
                if ws.id == active_id {
                    row_btn.style_context().add_class("is-active");
                }
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                line.pack_start(&build_workspace_badge(&ws.icon, &ws.color, 24), false, false, 0);
                let name = gtk::Label::new(Some(&ws.name));
                name.set_halign(gtk::Align::Start);
                let cnt = gtk::Label::new(Some(&count.to_string()));
                cnt.style_context().add_class("header-subtitle");
                line.pack_start(&name, true, true, 0);
                line.pack_end(&cnt, false, false, 0);
                row_btn.add(&line);

                let ws_id = ws.id.clone();
                let ctrl = Rc::clone(&ctrl);
                let pop_weak = pop.downgrade();
                row_btn.connect_clicked(move |_| {
                    if let Some(p) = pop_weak.upgrade() {
                        p.popdown();
                    }
                    let mut c = ctrl.borrow_mut();
                    let _ = c.state.activate_workspace(&ws_id);
                    c.save_and_render();
                });
                body.pack_start(&row_btn, false, false, 0);
            }

            body.pack_start(&gtk::Separator::new(gtk::Orientation::Horizontal), false, false, 2);

            let new_btn = icon_row_button(Icon::Plus, 13, "New workspace");
            new_btn.style_context().add_class("popover-row");
            {
                let ctrl = Rc::clone(&ctrl);
                let pop_weak = pop.downgrade();
                new_btn.connect_clicked(move |_| {
                    if let Some(p) = pop_weak.upgrade() {
                        p.popdown();
                    }
                    AppController::open_workspace_modal(&ctrl, None);
                });
            }
            body.pack_start(&new_btn, false, false, 0);

            let edit_btn = icon_row_button(Icon::Edit, 13, &format!("Edit {}", active_ws.name));
            edit_btn.style_context().add_class("popover-row");
            {
                let ctrl = Rc::clone(&ctrl);
                let ws_clone = active_ws.clone();
                let pop_weak = pop.downgrade();
                edit_btn.connect_clicked(move |_| {
                    if let Some(p) = pop_weak.upgrade() {
                        p.popdown();
                    }
                    AppController::open_workspace_modal(&ctrl, Some(ws_clone.clone()));
                });
            }
            body.pack_start(&edit_btn, false, false, 0);

            pop.add(&body);
            pop.show_all();
            pop.popup();
        });

        self.workspace_btn_box.pack_start(&btn, false, false, 0);
        self.workspace_btn_box.show_all();
    }

    fn render_rail(&mut self) {
        for child in self.services_box.children() {
            self.services_box.remove(&child);
        }
        let Some(ctrl) = self.self_rc() else {
            return;
        };

        let runtime = self.pool.runtime_snapshot();
        let ws_services: Vec<ServiceItem> = self
            .state
            .services_in_workspace(&self.state.active_workspace_id)
            .into_iter()
            .cloned()
            .collect();

        for service in ws_services {
            let is_active = self.state.active_service_id.as_deref() == Some(&service.id);
            let is_popped = self.state.is_popped_out(&service.id);
            let is_hibernated = self.state.is_hibernated(&service.id);
            let split_slot = if self.state.split.enabled {
                if self.state.split.primary_id.as_deref() == Some(&service.id) {
                    Some("A")
                } else if self.state.split.secondary_id.as_deref() == Some(&service.id) {
                    Some("B")
                } else {
                    None
                }
            } else {
                None
            };
            let badge = runtime.get(&service.id).map(|m| m.badge).unwrap_or_default();

            let slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            slot.style_context().add_class("service-slot");

            let bar = gtk::Box::new(gtk::Orientation::Vertical, 0);
            bar.style_context().add_class("active-bar");
            if is_active {
                bar.style_context().add_class("is-active");
            }
            bar.set_valign(gtk::Align::Center);
            slot.pack_start(&bar, false, false, 0);

            let overlay = gtk::Overlay::new();
            overlay.set_halign(gtk::Align::Center);

            let tile = gtk::Button::new();
            tile.style_context().add_class("service-tile");
            if is_active {
                tile.style_context().add_class("is-active");
            }
            if is_hibernated {
                tile.style_context().add_class("is-hibernated");
            }

            let mut tooltip = service.name.clone();
            if is_hibernated {
                tooltip.push_str(" (hibernated)");
            }
            if is_popped {
                tooltip.push_str(" (detached)");
            }
            tile.set_tooltip_text(Some(&tooltip));

            if let Some(surface) = self.pool.favicon_for(&service.id) {
                tile.add(&build_favicon_area(surface, 24));
            } else {
                let safe_color = sanitize_css_color(&service.color, "#0A84FF");
                apply_inline_css(
                    &tile,
                    &format!("button {{ background-color: {safe_color}; background-image: none; }}"),
                );
                let mono = gtk::Label::new(Some(&service.initials));
                mono.style_context().add_class("tile-monogram");
                tile.add(&mono);
            }

            // Activate on left click.
            {
                let ctrl = Rc::clone(&ctrl);
                let svc_id = service.id.clone();
                tile.connect_clicked(move |_| {
                    let mut c = ctrl.borrow_mut();
                    let _ = c.state.activate_service(&svc_id);
                    if c.state.is_popped_out(&svc_id) {
                        c.pool.focus_popout(&svc_id);
                    }
                    c.save_and_render();
                });
            }

            // Context menu on right click.
            {
                let ctrl = Rc::clone(&ctrl);
                let svc_clone = service.clone();
                tile.connect_button_press_event(move |_btn, event| {
                    if event.button() == 3 {
                        AppController::show_service_context_menu(&ctrl, &svc_clone);
                        return glib::Propagation::Stop;
                    }
                    glib::Propagation::Proceed
                });
            }

            overlay.add(&tile);

            if badge.direct > 0 {
                let txt = if badge.direct > 99 {
                    "99+".to_string()
                } else {
                    badge.direct.to_string()
                };
                let pill = gtk::Label::new(Some(&txt));
                pill.style_context().add_class("badge-pill");
                pill.set_halign(gtk::Align::End);
                pill.set_valign(gtk::Align::Start);
                overlay.add_overlay(&pill);
                overlay.set_overlay_pass_through(&pill, true);
            } else if badge.indirect {
                let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                dot.style_context().add_class("badge-dot");
                dot.set_halign(gtk::Align::End);
                dot.set_valign(gtk::Align::Start);
                overlay.add_overlay(&dot);
                overlay.set_overlay_pass_through(&dot, true);
            }

            if let Some(slot_label) = split_slot {
                let tag = gtk::Label::new(Some(slot_label));
                tag.style_context().add_class("split-tag");
                tag.set_halign(gtk::Align::Start);
                tag.set_valign(gtk::Align::End);
                overlay.add_overlay(&tag);
                overlay.set_overlay_pass_through(&tag, true);
            }

            if is_popped {
                let tag = gtk::Label::new(Some("↗"));
                tag.style_context().add_class("popout-tag");
                tag.set_halign(gtk::Align::End);
                tag.set_valign(gtk::Align::End);
                overlay.add_overlay(&tag);
                overlay.set_overlay_pass_through(&tag, true);
            }

            slot.pack_start(&overlay, true, true, 0);
            self.services_box.pack_start(&slot, false, false, 0);
        }

        self.services_box.show_all();
    }

    fn render_header(&mut self) {
        for child in self.header_box.children() {
            self.header_box.remove(&child);
        }
        let Some(ctrl) = self.self_rc() else {
            return;
        };

        let active_service = self.state.active_service().cloned();
        let active_ws = self.state.active_workspace().cloned();
        let active_ws_name = active_ws
            .as_ref()
            .map_or("Main", |w| w.name.as_str())
            .to_string();

        if let Some(service) = active_service.clone() {
            if let Some(surface) = self.pool.favicon_for(&service.id) {
                self.header_box
                    .pack_start(&build_favicon_area(surface, 16), false, false, 0);
            } else {
                self.header_box
                    .pack_start(&build_color_dot(&service.color, 10), false, false, 0);
            }
            let title = gtk::Label::new(Some(&service.name));
            title.style_context().add_class("header-title");
            self.header_box.pack_start(&title, false, false, 0);

            if self.state.is_popped_out(&service.id) {
                let chip = gtk::Label::new(Some("Detached"));
                chip.style_context().add_class("state-chip");
                self.header_box.pack_start(&chip, false, false, 0);
            }
            if self.state.is_hibernated(&service.id) {
                let chip = gtk::Label::new(Some("Hibernated"));
                chip.style_context().add_class("state-chip");
                chip.style_context().add_class("is-hibernated");
                self.header_box.pack_start(&chip, false, false, 0);
            }
            if service.muted {
                let chip = gtk::Label::new(Some("Muted"));
                chip.style_context().add_class("state-chip");
                chip.style_context().add_class("is-muted");
                self.header_box.pack_start(&chip, false, false, 0);
            }
            if self.state.split.enabled {
                let chip = gtk::Label::new(Some("Split view"));
                chip.style_context().add_class("state-chip");
                self.header_box.pack_start(&chip, false, false, 0);
            }
        } else {
            if let Some(ws) = active_ws {
                self.header_box.pack_start(
                    &build_colored_icon(workspace_icon(&ws.icon), 14, &ws.color),
                    false,
                    false,
                    0,
                );
            }
            let title = gtk::Label::new(Some("Switchboard"));
            title.style_context().add_class("header-title");
            let ws_lbl = gtk::Label::new(Some(&active_ws_name));
            ws_lbl.style_context().add_class("header-subtitle");
            self.header_box.pack_start(&title, false, false, 0);
            self.header_box.pack_start(&ws_lbl, false, false, 0);
        }

        // Right-side quiet pill controls (no browser address bar).
        if let Some(service) = active_service {
            let is_popped = self.state.is_popped_out(&service.id);
            let is_hibernated = self.state.is_hibernated(&service.id);

            let edit_btn = icon_button(Icon::Edit, 14, None, Some("Edit service"));
            edit_btn.style_context().add_class("pill-btn");
            edit_btn.style_context().add_class("is-icon");
            {
                let ctrl = Rc::clone(&ctrl);
                let svc_clone = service.clone();
                edit_btn.connect_clicked(move |_| {
                    AppController::open_edit_service_modal(&ctrl, svc_clone.clone());
                });
            }
            self.header_box.pack_end(&edit_btn, false, false, 0);

            let reload_btn = icon_button(Icon::Reload, 14, None, Some("Reload (Ctrl+R)"));
            reload_btn.style_context().add_class("pill-btn");
            reload_btn.style_context().add_class("is-icon");
            reload_btn.set_sensitive(!is_hibernated);
            {
                let ctrl = Rc::clone(&ctrl);
                let svc_id = service.id.clone();
                reload_btn.connect_clicked(move |_| {
                    ctrl.borrow().pool.reload(&svc_id);
                });
            }
            self.header_box.pack_end(&reload_btn, false, false, 0);

            let hibernate_btn = icon_button(
                if is_hibernated {
                    Icon::Wake
                } else {
                    Icon::Hibernate
                },
                14,
                Some(if is_hibernated { "Wake" } else { "Hibernate" }),
                Some("Toggle hibernation"),
            );
            hibernate_btn.style_context().add_class("pill-btn");
            if is_hibernated {
                hibernate_btn.style_context().add_class("is-active");
            }
            {
                let ctrl = Rc::clone(&ctrl);
                let svc_id = service.id.clone();
                hibernate_btn.connect_clicked(move |_| {
                    let mut c = ctrl.borrow_mut();
                    if c.state.is_hibernated(&svc_id) {
                        let _ = c.state.wake_service(&svc_id);
                    } else {
                        let _ = c.state.hibernate_service(&svc_id);
                        c.pool.hibernate(&svc_id);
                    }
                    c.save_and_render();
                });
            }
            self.header_box.pack_end(&hibernate_btn, false, false, 0);

            let popout_btn = icon_button(
                if is_popped {
                    Icon::BringBack
                } else {
                    Icon::PopOut
                },
                14,
                Some(if is_popped { "Bring back" } else { "Pop out" }),
                Some("Pop out window (Ctrl+Shift+O)"),
            );
            popout_btn.style_context().add_class("pill-btn");
            if is_popped {
                popout_btn.style_context().add_class("is-active");
            }
            {
                let ctrl = Rc::clone(&ctrl);
                let svc_clone = service.clone();
                popout_btn.connect_clicked(move |_| {
                    let mut c = ctrl.borrow_mut();
                    if c.state.is_popped_out(&svc_clone.id) {
                        c.pool.bring_back(&svc_clone.id);
                        c.state.bring_back_service(&svc_clone.id);
                    } else {
                        let _ = c.state.popout_service(&svc_clone.id);
                        c.pool.popout(&svc_clone);
                    }
                    c.save_and_render();
                });
            }
            self.header_box.pack_end(&popout_btn, false, false, 0);

            let split_candidates: Vec<ServiceItem> = self
                .state
                .services_in_workspace(&self.state.active_workspace_id)
                .into_iter()
                .filter(|item| item.id != service.id && !self.state.is_popped_out(&item.id))
                .cloned()
                .collect();

            let split_btn = icon_button(
                if self.state.split.enabled {
                    Icon::ExitSplit
                } else {
                    Icon::Split
                },
                14,
                Some(if self.state.split.enabled {
                    "Exit split"
                } else {
                    "Split"
                }),
                Some("Toggle split view (Ctrl+\\)"),
            );
            split_btn.style_context().add_class("pill-btn");
            if self.state.split.enabled {
                split_btn.style_context().add_class("is-active");
                let ctrl = Rc::clone(&ctrl);
                split_btn.connect_clicked(move |_| {
                    let mut c = ctrl.borrow_mut();
                    c.state.disable_split();
                    c.save_and_render();
                });
            } else {
                split_btn.set_sensitive(!is_popped && !split_candidates.is_empty());
                let ctrl = Rc::clone(&ctrl);
                let primary_id = service.id.clone();
                let primary_name = service.name.clone();
                let is_dark = self.state.theme == ThemeMode::Dark;
                split_btn.connect_clicked(move |anchor| {
                    let pop = gtk::Popover::new(Some(anchor));
                    if is_dark {
                        pop.style_context().add_class("theme-dark");
                    }
                    let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
                    body.style_context().add_class("popover-body");
                    body.set_size_request(220, -1);

                    let heading =
                        gtk::Label::new(Some(&format!("Open beside {primary_name}")));
                    heading.set_halign(gtk::Align::Start);
                    heading.style_context().add_class("popover-heading");
                    body.pack_start(&heading, false, false, 0);

                    for candidate in &split_candidates {
                        let row_btn = gtk::Button::new();
                        row_btn.style_context().add_class("popover-row");
                        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                        line.pack_start(&build_color_dot(&candidate.color, 9), false, false, 0);
                        let lbl = gtk::Label::new(Some(&candidate.name));
                        lbl.set_halign(gtk::Align::Start);
                        line.pack_start(&lbl, true, true, 0);
                        row_btn.add(&line);

                        let ctrl = Rc::clone(&ctrl);
                        let p_id = primary_id.clone();
                        let s_id = candidate.id.clone();
                        let pop_weak = pop.downgrade();
                        row_btn.connect_clicked(move |_| {
                            if let Some(p) = pop_weak.upgrade() {
                                p.popdown();
                            }
                            let mut c = ctrl.borrow_mut();
                            let _ = c.state.enable_split(&p_id, &s_id, None);
                            c.save_and_render();
                        });
                        body.pack_start(&row_btn, false, false, 0);
                    }
                    pop.add(&body);
                    pop.show_all();
                    pop.popup();
                });
            }
            self.header_box.pack_end(&split_btn, false, false, 0);
        }

        let search_btn = gtk::Button::new();
        let search_inner = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        search_inner.set_halign(gtk::Align::Center);
        search_inner.set_valign(gtk::Align::Center);
        search_inner.pack_start(&build_icon(Icon::Search, 13), false, false, 0);
        search_inner.pack_start(&gtk::Label::new(Some("Search")), false, false, 0);
        let shortcut_chip = gtk::Label::new(Some("Ctrl+K"));
        shortcut_chip.style_context().add_class("header-shortcut-chip");
        search_inner.pack_start(&shortcut_chip, false, false, 0);
        search_btn.add(&search_inner);
        search_btn.style_context().add_class("pill-btn");
        search_btn.style_context().add_class("is-search");
        {
            let ctrl = Rc::clone(&ctrl);
            search_btn.connect_clicked(move |_| {
                AppController::toggle_magic_bar(&ctrl);
            });
        }
        self.header_box.pack_end(&search_btn, false, false, 0);

        self.header_box.show_all();
    }

    fn render_stage(&mut self) {
        // Clear stage containers WITHOUT destroying live WebViews (pool keeps Rc refs).
        for child in self.stage_box.children() {
            self.stage_box.remove(&child);
        }

        let Some(ctrl) = self.self_rc() else {
            return;
        };

        let (ws_name, ws_icon) = self
            .state
            .active_workspace()
            .map_or(("Main".to_string(), "home".to_string()), |w| {
                (w.name.clone(), w.icon.clone())
            });

        if self
            .state
            .services_in_workspace(&self.state.active_workspace_id)
            .is_empty()
        {
            let card = build_stage_card(
                workspace_icon(&ws_icon),
                &ws_name,
                "No services yet",
                "Add any web messaging app, mail client, or workspace tool. Each service keeps its own isolated cookies and session with no service limit.",
                vec![{
                    let btn = icon_button(
                        Icon::Plus,
                        14,
                        Some("Add your first service"),
                        None,
                    );
                    btn.style_context().add_class("btn-primary");
                    let ctrl = Rc::clone(&ctrl);
                    btn.connect_clicked(move |_| {
                        AppController::open_add_service_modal(&ctrl, None, None);
                    });
                    btn
                }],
            );
            self.stage_box.pack_start(&card, true, true, 0);
            self.stage_box.show_all();
            return;
        }

        if self.state.split.enabled {
            let (Some(primary_id), Some(secondary_id)) = (
                self.state.split.primary_id.clone(),
                self.state.split.secondary_id.clone(),
            ) else {
                return;
            };
            let primary_svc = self
                .state
                .services
                .iter()
                .find(|s| s.id == primary_id)
                .cloned();
            let secondary_svc = self
                .state
                .services
                .iter()
                .find(|s| s.id == secondary_id)
                .cloned();

            if let (Some(p_svc), Some(s_svc)) = (primary_svc, secondary_svc) {
                let p_view = self.pool.ensure_view(&p_svc);
                let s_view = self.pool.ensure_view(&s_svc);
                WebViewPool::detach_widget(p_view.upcast_ref::<gtk::Widget>());
                WebViewPool::detach_widget(s_view.upcast_ref::<gtk::Widget>());

                let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
                paned.pack1(&p_view, true, false);
                paned.pack2(&s_view, true, false);

                let ratio = self.state.split.ratio;
                let width = self.stage_box.allocated_width().max(800);
                paned.set_position((width as f64 * ratio) as i32);

                let ctrl = Rc::clone(&ctrl);
                paned.connect_button_release_event(move |p, _ev| {
                    let total = p.allocated_width();
                    if total > 0 {
                        let next_ratio = p.position() as f64 / total as f64;
                        let mut c = ctrl.borrow_mut();
                        c.state.set_split_ratio(next_ratio);
                        c.persist();
                    }
                    glib::Propagation::Proceed
                });

                self.stage_box.pack_start(&paned, true, true, 0);
                self.stage_box.show_all();
                return;
            }
        }

        let Some(active) = self.state.active_service().cloned() else {
            return;
        };

        if self.state.is_popped_out(&active.id) {
            let focus_btn = icon_button(Icon::PopOut, 14, Some("Focus window"), None);
            focus_btn.style_context().add_class("btn-primary");
            {
                let ctrl = Rc::clone(&ctrl);
                let svc_id = active.id.clone();
                focus_btn.connect_clicked(move |_| {
                    ctrl.borrow().pool.focus_popout(&svc_id);
                });
            }
            let back_btn = icon_button(Icon::BringBack, 14, Some("Bring back"), None);
            back_btn.style_context().add_class("btn-secondary");
            {
                let ctrl = Rc::clone(&ctrl);
                let svc_id = active.id.clone();
                back_btn.connect_clicked(move |_| {
                    let mut c = ctrl.borrow_mut();
                    c.pool.bring_back(&svc_id);
                    c.state.bring_back_service(&svc_id);
                    c.save_and_render();
                });
            }
            let card = build_stage_card(
                Icon::PopOut,
                "Detached window",
                &format!("{} is open in its own window", active.name),
                "Focus that window or bring the live view back here without reloading.",
                vec![focus_btn, back_btn],
            );
            self.stage_box.pack_start(&card, true, true, 0);
            self.stage_box.show_all();
            return;
        }

        if self.state.is_hibernated(&active.id) {
            let wake_btn = icon_button(Icon::Wake, 14, Some("Wake service"), None);
            wake_btn.style_context().add_class("btn-primary");
            {
                let ctrl = Rc::clone(&ctrl);
                let svc_id = active.id.clone();
                wake_btn.connect_clicked(move |_| {
                    let mut c = ctrl.borrow_mut();
                    let _ = c.state.wake_service(&svc_id);
                    c.save_and_render();
                });
            }
            let card = build_stage_card(
                Icon::Hibernate,
                "Hibernated",
                &format!("{} is asleep", active.name),
                "Its WebKit view was unloaded to free memory. Wake it whenever you want to continue.",
                vec![wake_btn],
            );
            self.stage_box.pack_start(&card, true, true, 0);
            self.stage_box.show_all();
            return;
        }

        let view = self.pool.ensure_view(&active);
        WebViewPool::detach_widget(view.upcast_ref::<gtk::Widget>());
        self.stage_box.pack_start(&view, true, true, 0);
        self.stage_box.show_all();
    }

    fn show_service_context_menu(ctrl: &Rc<RefCell<Self>>, service: &ServiceItem) {
        let menu = gtk::Menu::new();
        let (is_popped, is_hibernated, is_muted) = {
            let c = ctrl.borrow();
            (
                c.state.is_popped_out(&service.id),
                c.state.is_hibernated(&service.id),
                service.muted,
            )
        };

        let add_item = |label: &str, handler: Box<dyn Fn()>| {
            let item = gtk::MenuItem::with_label(label);
            item.connect_activate(move |_| handler());
            menu.append(&item);
        };

        {
            let ctrl = Rc::clone(ctrl);
            let svc = service.clone();
            add_item(
                if is_popped { "Bring back" } else { "Pop out" },
                Box::new(move || {
                    let mut c = ctrl.borrow_mut();
                    if c.state.is_popped_out(&svc.id) {
                        c.pool.bring_back(&svc.id);
                        c.state.bring_back_service(&svc.id);
                    } else {
                        let _ = c.state.popout_service(&svc.id);
                        c.pool.popout(&svc);
                    }
                    c.save_and_render();
                }),
            );
        }
        {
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
        {
            let ctrl = Rc::clone(ctrl);
            let svc_id = service.id.clone();
            add_item(
                "Reload",
                Box::new(move || ctrl.borrow().pool.reload(&svc_id)),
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
                    c.state.move_service_relative(&svc_id, -1);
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
                    c.state.move_service_relative(&svc_id, 1);
                    c.save_and_render();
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
            let svc_id = service.id.clone();
            add_item(
                "Delete service",
                Box::new(move || {
                    let mut c = ctrl.borrow_mut();
                    if c.state.delete_service(&svc_id).is_ok() {
                        c.pool.destroy_service(&svc_id);
                        c.save_and_render();
                    }
                }),
            );
        }

        menu.show_all();
        menu.popup_at_pointer(None);
    }

    fn open_add_service_modal(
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

    fn open_edit_service_modal(ctrl: &Rc<RefCell<Self>>, service: ServiceItem) {
        let (window, workspaces, active_ws_id) = {
            let c = ctrl.borrow();
            (
                c.window.clone(),
                c.state.workspaces.clone(),
                c.state.active_workspace_id.clone(),
            )
        };
        let svc_id = service.id.clone();
        let ctrl = Rc::clone(ctrl);
        open_service_dialog(
            &window,
            Some(&service),
            None,
            None,
            &workspaces,
            &active_ws_id,
            move |action| {
                let mut c = ctrl.borrow_mut();
                match action {
                    ServiceDialogAction::Save(form) => {
                        if let Ok(prev_url) = c.state.update_service(
                            &svc_id,
                            ServiceUpdate {
                                name: &form.name,
                                raw_url: &form.url,
                                workspace_id: &form.workspace_id,
                                color: &form.color,
                                initials: &form.initials,
                                muted: form.muted,
                            },
                        ) {
                            if let Some(updated) =
                                c.state.services.iter().find(|s| s.id == svc_id).cloned()
                            {
                                c.pool.update_title_and_url(&updated, &prev_url);
                            }
                            c.save_and_render();
                        }
                    }
                    ServiceDialogAction::Delete => {
                        if c.state.delete_service(&svc_id).is_ok() {
                            c.pool.destroy_service(&svc_id);
                            c.save_and_render();
                        }
                    }
                }
            },
        );
    }

    fn open_workspace_modal(ctrl: &Rc<RefCell<Self>>, existing: Option<Workspace>) {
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

    fn toggle_magic_bar(ctrl: &Rc<RefCell<Self>>) {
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

    fn dispatch_command(ctrl: &Rc<RefCell<Self>>, cmd: ShellCommand) {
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

fn build_stage_card(
    icon: Icon,
    eyebrow: &str,
    title: &str,
    description: &str,
    buttons: Vec<gtk::Button>,
) -> gtk::Box {
    let wrap = gtk::Box::new(gtk::Orientation::Vertical, 0);
    wrap.set_halign(gtk::Align::Center);
    wrap.set_valign(gtk::Align::Center);

    let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    card.set_size_request(400, -1);
    card.style_context().add_class("stage-card");

    let icon_badge = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    icon_badge.set_size_request(44, 44);
    icon_badge.set_halign(gtk::Align::Center);
    icon_badge.set_valign(gtk::Align::Center);
    icon_badge.style_context().add_class("stage-icon-badge");
    icon_badge.pack_start(&build_icon(icon, 22), true, true, 0);
    card.pack_start(&icon_badge, false, false, 2);

    let eyebrow_lbl = gtk::Label::new(Some(&eyebrow.to_uppercase()));
    eyebrow_lbl.style_context().add_class("card-eyebrow");
    card.pack_start(&eyebrow_lbl, false, false, 0);

    let title_lbl = gtk::Label::new(Some(title));
    title_lbl.style_context().add_class("card-title");
    card.pack_start(&title_lbl, false, false, 0);

    let desc_lbl = gtk::Label::new(Some(description));
    desc_lbl.set_line_wrap(true);
    desc_lbl.set_max_width_chars(46);
    desc_lbl.set_justify(gtk::Justification::Center);
    desc_lbl.style_context().add_class("card-body");
    card.pack_start(&desc_lbl, false, false, 4);

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::Center);
    actions.set_margin_top(6);
    for btn in buttons {
        actions.pack_start(&btn, false, false, 0);
    }
    card.pack_start(&actions, false, false, 0);

    wrap.pack_start(&card, false, false, 0);
    wrap
}
