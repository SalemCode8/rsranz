use std::rc::Rc;

use gtk::prelude::*;

use super::AppController;
use crate::domain::types::{ServiceItem, ShellCommand, ThemeMode};
use crate::ui::favicon::{build_color_dot, build_favicon_area};
use crate::ui::icons::{build_colored_icon, build_icon, icon_button, workspace_icon, Icon};
use crate::ui::popover::popover_at;

/// Below this width the buttons have only icons, so that the names of pages fit beside them.
const NARROW_WIDTH: i32 = 1100;

impl AppController {
    fn is_narrow(&self) -> bool {
        self.window.size().0 < NARROW_WIDTH
    }

    pub(super) fn fit_header(&mut self) {
        if self.is_narrow() != self.header_is_narrow {
            self.render_header();
        }
    }

    pub(super) fn render_header(&mut self) {
        for side in [&self.header_box, &self.header_actions] {
            for child in side.children() {
                side.remove(&child);
            }
        }
        let Some(ctrl) = self.self_rc() else {
            return;
        };

        // This depends on the window alone: a page must not be able to move the buttons.
        self.header_is_narrow = self.is_narrow();
        let has_text = !self.header_is_narrow;
        let text = |label| has_text.then_some(label);

        let rail_on_right = self.state.settings.rail_on_right;
        let rail_btn = icon_button(
            if rail_on_right { Icon::RailRight } else { Icon::RailLeft },
            14,
            None,
            Some(if self.state.settings.rail_collapsed {
                "Show sidebar (Ctrl+B)"
            } else {
                "Hide sidebar (Ctrl+B)"
            }),
        );
        rail_btn.style_context().add_class("pill-btn");
        rail_btn.style_context().add_class("is-icon");
        {
            let ctrl = Rc::clone(&ctrl);
            rail_btn.connect_clicked(move |_| {
                AppController::dispatch_command(&ctrl, ShellCommand::ToggleRail);
            });
        }
        if rail_on_right {
            self.header_actions.pack_end(&rail_btn, false, false, 0);
        } else {
            self.header_box.pack_start(&rail_btn, false, false, 0);
        }

        // A tab has controls of its own.
        let active_service =
            self.state.active_service().filter(|_| self.state.active_tab_id.is_none()).cloned();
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
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            title.style_context().add_class("header-title");
            self.header_box.pack_start(&title, false, false, 0);

            if !service.options.enabled {
                let chip = gtk::Label::new(Some("Disabled"));
                chip.style_context().add_class("state-chip");
                chip.style_context().add_class("is-hibernated");
                self.header_box.pack_start(&chip, false, false, 0);
            }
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
            let split = self.state.split.enabled;
            for zoomed in self.state.services.iter().filter(|s| {
                s.options.zoom_percent != 100
                    && (s.id == service.id || self.state.split_involves(&s.id))
            }) {
                let percent = zoomed.options.zoom_percent;
                let chip = gtk::Label::new(Some(&format!("{percent}%")));
                if split {
                    // A long name is cut short, but never the number.
                    chip.set_text(&format!("{percent}% {}", zoomed.name));
                    chip.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    chip.set_width_chars(5);
                }
                let tooltip = format!("Zoom of {} (Ctrl+0 to reset)", zoomed.name);
                chip.set_tooltip_text(Some(&tooltip));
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
            let enabled = service.options.enabled;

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
            self.header_actions.pack_end(&edit_btn, false, false, 0);

            let reload_btn = icon_button(Icon::Reload, 14, None, Some("Reload (Ctrl+R)"));
            reload_btn.style_context().add_class("pill-btn");
            reload_btn.style_context().add_class("is-icon");
            reload_btn.set_sensitive(enabled && !is_hibernated);
            {
                let ctrl = Rc::clone(&ctrl);
                let svc_id = service.id.clone();
                reload_btn.connect_clicked(move |_| {
                    ctrl.borrow().pool.reload(&svc_id);
                });
            }
            self.header_actions.pack_end(&reload_btn, false, false, 0);

            let hibernate_btn = icon_button(
                if is_hibernated {
                    Icon::Wake
                } else {
                    Icon::Hibernate
                },
                14,
                text(if is_hibernated { "Wake" } else { "Hibernate" }),
                Some("Toggle hibernation"),
            );
            hibernate_btn.style_context().add_class("pill-btn");
            hibernate_btn.set_sensitive(enabled);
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
            self.header_actions.pack_end(&hibernate_btn, false, false, 0);

            let popout_btn = icon_button(
                if is_popped {
                    Icon::BringBack
                } else {
                    Icon::PopOut
                },
                14,
                text(if is_popped { "Bring back" } else { "Pop out" }),
                Some("Pop out window (Ctrl+Shift+O)"),
            );
            popout_btn.style_context().add_class("pill-btn");
            popout_btn.set_sensitive(enabled);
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
                    } else if c.state.popout_service(&svc_clone.id).is_ok() {
                        c.pool.popout(&svc_clone);
                    }
                    c.save_and_render();
                });
            }
            self.header_actions.pack_end(&popout_btn, false, false, 0);

            let is_mini = self.state.is_in_mini_window(&service.id);
            let tooltip = if is_mini {
                "Bring back from the mini window"
            } else {
                "Open in a mini window that stays on top"
            };
            let mini_btn = icon_button(Icon::MiniWindow, 14, None, Some(tooltip));
            mini_btn.style_context().add_class("pill-btn");
            mini_btn.style_context().add_class("is-icon");
            mini_btn.set_sensitive(enabled);
            if is_mini {
                mini_btn.style_context().add_class("is-active");
            }
            {
                let ctrl = Rc::clone(&ctrl);
                let svc_id = service.id.clone();
                mini_btn.connect_clicked(move |_| {
                    ctrl.borrow_mut().toggle_mini_window(&svc_id);
                });
            }
            self.header_actions.pack_end(&mini_btn, false, false, 0);

            let split_candidates: Vec<ServiceItem> = self
                .state
                .services_in_workspace(&self.state.active_workspace_id)
                .into_iter()
                .filter(|item| {
                    item.id != service.id
                        && item.options.enabled
                        && !self.state.is_popped_out(&item.id)
                })
                .cloned()
                .collect();

            let split_btn = icon_button(
                if self.state.split.enabled {
                    Icon::ExitSplit
                } else {
                    Icon::Split
                },
                14,
                text(if self.state.split.enabled {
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
                split_btn.set_sensitive(enabled && !is_popped && !split_candidates.is_empty());
                let ctrl = Rc::clone(&ctrl);
                let primary_id = service.id.clone();
                let primary_name = service.name.clone();
                let is_dark = self.state.theme == ThemeMode::Dark;
                split_btn.connect_clicked(move |anchor| {
                    let pop = popover_at(anchor);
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
            self.header_actions.pack_end(&split_btn, false, false, 0);
        }

        let search_btn = gtk::Button::new();
        let search_inner = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        search_inner.set_halign(gtk::Align::Center);
        search_inner.set_valign(gtk::Align::Center);
        search_inner.pack_start(&build_icon(Icon::Search, 13), false, false, 0);
        if let Some(label) = text("Search") {
            search_inner.pack_start(&gtk::Label::new(Some(label)), false, false, 0);
            let shortcut_chip = gtk::Label::new(Some("Ctrl+K"));
            shortcut_chip.style_context().add_class("header-shortcut-chip");
            search_inner.pack_start(&shortcut_chip, false, false, 0);
        }
        search_btn.add(&search_inner);
        search_btn.style_context().add_class("pill-btn");
        search_btn.style_context().add_class("is-search");
        // The page keeps the keyboard, so that the bar knows which one is in use.
        search_btn.set_focus_on_click(false);
        {
            let ctrl = Rc::clone(&ctrl);
            search_btn.connect_clicked(move |_| {
                AppController::toggle_magic_bar(&ctrl);
            });
        }
        self.header_actions.pack_end(&search_btn, false, false, 0);

        self.header_box.show_all();
        self.header_actions.show_all();
    }
}
