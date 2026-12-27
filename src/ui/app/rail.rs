use std::cell::RefCell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

use super::AppController;
use crate::domain::types::{
    AppSettings, RailEntry, RailSeparator, ServiceItem, ThemeMode, Workspace,
};
use crate::ui::favicon::{apply_inline_css, build_favicon_area, sanitize_css_color};
use crate::ui::icons::{
    build_colored_icon, build_icon, build_workspace_badge, icon_row_button, workspace_icon, Icon,
};
use crate::ui::popover::popover_at;

/// Opens the menu on a right click, the Menu key and Shift+F10.
pub(super) fn connect_context_menu(button: &gtk::Button, open: impl Fn(&gtk::Button) + 'static) {
    let open = Rc::new(open);
    {
        let open = Rc::clone(&open);
        button.connect_button_press_event(move |button, event| {
            if event.button() == 3 {
                open(button);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }
    button.connect_popup_menu(move |button| {
        open(button);
        true
    });
}

fn build_divider(ctrl: &Rc<RefCell<AppController>>, separator: &RailSeparator) -> gtk::Button {
    let button = gtk::Button::new();
    button.style_context().add_class("rail-divider");
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 3);
    if separator.label.is_empty() {
        button.set_tooltip_text(Some("Divider"));
    } else {
        button.set_tooltip_text(Some(&format!("Divider: {}", separator.label)));
        let label = gtk::Label::new(Some(&separator.label));
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_max_width_chars(1);
        label.style_context().add_class("rail-divider-label");
        inner.pack_start(&label, false, false, 0);
    }
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    line.style_context().add_class("rail-divider-line");
    inner.pack_start(&line, false, false, 0);
    button.add(&inner);

    let open_menu = {
        let ctrl = Rc::clone(ctrl);
        let separator = separator.clone();
        move |button: &gtk::Button| {
            AppController::show_divider_context_menu(&ctrl, &separator, button.upcast_ref());
        }
    };
    connect_context_menu(&button, open_menu.clone());
    button.connect_clicked(open_menu);
    button
}

pub(super) fn workspace_row(ws: &Workspace, count: usize) -> gtk::Button {
    let row_btn = gtk::Button::new();
    row_btn.style_context().add_class("popover-row");
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    line.pack_start(&build_workspace_badge(&ws.icon, &ws.color, 24), false, false, 0);
    let name = gtk::Label::new(Some(&ws.name));
    name.set_halign(gtk::Align::Start);
    let cnt = gtk::Label::new(Some(&count.to_string()));
    cnt.style_context().add_class("header-subtitle");
    line.pack_start(&name, true, true, 0);
    line.pack_end(&cnt, false, false, 0);
    row_btn.add(&line);
    row_btn
}

impl AppController {
    pub(super) fn popover_position(&self) -> gtk::PositionType {
        if self.state.settings.rail_on_right {
            gtk::PositionType::Left
        } else {
            gtk::PositionType::Right
        }
    }

    pub(super) fn render_workspace_switcher(&mut self) {
        if self.rail_drag.is_some() {
            return;
        }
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
        if !self.state.settings.compact_tiles {
            inner.pack_start(&lbl, false, false, 0);
        }
        inner.pack_start(&build_icon(Icon::ChevronDown, 9), false, false, 0);
        btn.add(&inner);

        let workspaces = self.state.workspaces.clone();
        let services = self.state.services.clone();
        let active_id = active_ws.id.clone();
        let is_dark = self.state.theme == ThemeMode::Dark;
        let position = self.popover_position();
        btn.connect_clicked(move |anchor| {
            let pop = popover_at(anchor);
            if is_dark {
                pop.style_context().add_class("theme-dark");
            }
            pop.set_position(position);
            let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
            body.style_context().add_class("popover-body");
            body.set_size_request(210, -1);

            let heading = gtk::Label::new(Some("WORKSPACES"));
            heading.set_halign(gtk::Align::Start);
            heading.style_context().add_class("popover-heading");
            body.pack_start(&heading, false, false, 0);

            for ws in &workspaces {
                let count = services.iter().filter(|s| s.workspace_id == ws.id).count();
                let row_btn = workspace_row(ws, count);
                if ws.id == active_id {
                    row_btn.style_context().add_class("is-active");
                }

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

    pub(super) fn tile_tooltip(&self, service: &ServiceItem) -> String {
        let mut tooltip = service.name.clone();
        if !service.options.enabled {
            tooltip.push_str(" (disabled)");
        }
        if self.state.is_hibernated(&service.id) {
            tooltip.push_str(" (hibernated)");
        }
        if self.state.is_popped_out(&service.id) {
            tooltip.push_str(" (detached)");
        }
        let activity = self.activity(&service.id);
        if activity.is_capturing() {
            tooltip.push_str(&format!("\nUses your {}", activity.captured()));
        }
        if activity.asking {
            tooltip.push_str("\nWaits for your answer");
        }
        tooltip
    }

    pub(super) fn render_rail(&mut self) {
        self.rail_outdated = self.rail_drag.is_some() || self.rail_pressed.get();
        if self.rail_outdated {
            self.sync_tray();
            return;
        }
        let children = self.services_box.children();
        let focused = self.window.focused_widget().and_then(|focus| {
            let index = children.iter().position(|c| focus == *c || focus.is_ancestor(c))?;
            self.rail_shown.1.get(index).cloned()
        });
        for child in children {
            self.services_box.remove(&child);
        }
        let Some(ctrl) = self.self_rc() else {
            return;
        };
        let workspace_id = self.state.active_workspace_id.clone();
        let entries = self.state.rail_entries(&workspace_id);
        self.rail_shown = (workspace_id, entries.clone());
        let mut to_focus = None;

        let runtime = self.pool.runtime_snapshot();
        let AppSettings { rail_on_right, compact_tiles, .. } = self.state.settings;

        for entry in entries {
            let service = match &entry {
                RailEntry::Service(id) => self.state.services.iter().find(|s| &s.id == id),
                RailEntry::Separator(id) => {
                    if let Some(separator) = self.state.separators.iter().find(|s| &s.id == id) {
                        let divider = build_divider(&ctrl, separator);
                        self.make_draggable(&divider, entry.clone());
                        self.services_box.pack_start(&divider, false, false, 0);
                        if focused.as_ref() == Some(&entry) {
                            to_focus = Some(divider);
                        }
                    }
                    continue;
                }
            };
            let Some(service) = service.cloned() else {
                continue;
            };
            let is_active = self.state.active_tab_id.is_none()
                && self.state.active_service_id.as_deref() == Some(&service.id);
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
            let badge = service
                .options
                .visible_badge(runtime.get(&service.id).map(|m| m.badge).unwrap_or_default());

            let slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            slot.style_context().add_class("service-slot");

            let bar = gtk::Box::new(gtk::Orientation::Vertical, 0);
            bar.style_context().add_class("active-bar");
            if is_active {
                bar.style_context().add_class("is-active");
            }
            bar.set_valign(gtk::Align::Center);
            if rail_on_right {
                slot.pack_end(&bar, false, false, 0);
            } else {
                slot.pack_start(&bar, false, false, 0);
            }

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

            if !service.options.enabled {
                tile.style_context().add_class("is-disabled");
            }

            if let Some(surface) = self.pool.favicon_for(&service.id) {
                let size = if compact_tiles { 18 } else { 24 };
                tile.add(&build_favicon_area(surface, size));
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
                    // The user has left the page that had the keyboard. A split view keeps it on screen.
                    c.panel.focus_before.set(gtk::Widget::NONE);
                    let _ = c.state.activate_service(&svc_id);
                    c.save_and_render();
                    if c.state.is_popped_out(&svc_id) {
                        c.pool.focus_popout(&svc_id);
                    }
                });
            }

            {
                let ctrl = Rc::clone(&ctrl);
                let svc_clone = service.clone();
                connect_context_menu(&tile, move |tile| {
                    AppController::show_service_context_menu(&ctrl, &svc_clone, tile.upcast_ref());
                });
            }
            self.make_draggable(&tile, entry.clone());
            if focused.as_ref() == Some(&entry) {
                to_focus = Some(tile.clone());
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

            self.mark_tile(&overlay, &service);
            slot.pack_start(&overlay, true, true, 0);
            self.services_box.pack_start(&slot, false, false, 0);
        }

        self.services_box.show_all();
        if let Some(button) = to_focus {
            button.grab_focus();
        }
        self.sync_tray();
    }
}
