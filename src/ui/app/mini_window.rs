//! The small window that stays on top with the live page of a service.

use std::cell::Cell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

use super::{show_window, AppController};
use crate::domain::mini_window::MiniMove;
use crate::ui::icons::{icon_button, Icon};

const CORNER_MARGIN: i32 = 24;

impl AppController {
    pub(super) fn toggle_mini_window(&mut self, service_id: &str) {
        if self.state.is_in_mini_window(service_id) {
            self.pool.bring_back(service_id);
            self.state.bring_back_service(service_id);
        } else if let Ok(previous) = self.state.open_mini_window(service_id) {
            if let Some(previous) = previous {
                self.pool.bring_back(&previous);
            }
            self.show_mini_window(service_id, true);
        }
        self.save_and_render();
    }

    /// Runs after every change of what the main window shows.
    pub(super) fn follow_call(&mut self) {
        let before = std::mem::take(&mut self.last_on_stage);
        let pages = &self.pages;
        let in_call = |id: &str| {
            let page = pages.get(id).and_then(std::rc::Weak::upgrade);
            page.is_some_and(|page| page.activity().is_capturing())
        };
        for step in self.state.follow_call(&before, in_call) {
            match step {
                MiniMove::Return(id) => self.pool.bring_back(&id),
                MiniMove::Open(id) => self.show_mini_window(&id, false),
            }
        }
        self.last_on_stage = self.state.on_stage();
    }

    fn show_mini_window(&mut self, service_id: &str, take_focus: bool) {
        let Some(service) = self.state.services.iter().find(|s| s.id == service_id) else {
            return;
        };
        let strip = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        strip.style_context().add_class("mini-strip");
        let name = gtk::Label::new(None);
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        name.set_xalign(0.0);
        name.style_context().add_class("header-title");
        strip.pack_start(&name, true, true, 0);
        let back =
            icon_button(Icon::BringBack, 13, None, Some("Bring back to the main window"));
        back.style_context().add_class("pill-btn");
        back.style_context().add_class("is-icon");
        if let Some(ctrl) = self.self_ref.as_ref().map(Rc::downgrade) {
            let id = service.id.clone();
            back.connect_clicked(move |_| {
                let Some(ctrl) = ctrl.upgrade() else {
                    return;
                };
                let window = {
                    let mut c = ctrl.borrow_mut();
                    c.pool.bring_back(&id);
                    c.state.bring_back_service(&id);
                    let _ = c.state.activate_service(&id);
                    c.save_and_render();
                    c.window.clone()
                };
                show_window(&window);
                let view = ctrl.borrow().pool.service_view(&id).cloned();
                if let Some(view) = view {
                    view.grab_focus();
                }
            });
        }
        strip.pack_end(&back, false, false, 0);

        let window = self.pool.open_mini_window(service, &strip);
        window
            .bind_property("title", &name, "label")
            .flags(glib::BindingFlags::SYNC_CREATE)
            .build();
        window.set_focus_on_map(take_focus);
        window.set_focus(self.pool.service_view(service_id));
        if !take_focus && self.window.is_visible() {
            // Not every window manager respects that, and the user may be typing.
            let main = Cell::new(Some(self.window.downgrade()));
            window.connect_map_event(move |_, _| {
                if let Some(main) = main.take().and_then(|main| main.upgrade()) {
                    main.present();
                }
                glib::Propagation::Proceed
            });
        }
        window.show_all();
        self.move_to_corner(&window);
    }

    fn move_to_corner(&self, window: &gtk::Window) {
        let monitor = self.window.window().and_then(|main| main.display().monitor_at_window(&main));
        if let Some(area) = monitor.map(|monitor| monitor.workarea()) {
            let (width, height) = window.default_size();
            let x = area.x() + area.width() - width - CORNER_MARGIN;
            let y = area.y() + area.height() - height - CORNER_MARGIN;
            window.move_(x.max(area.x()), y.max(area.y()));
        }
    }
}
