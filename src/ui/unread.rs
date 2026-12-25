use std::collections::HashMap;
use std::rc::Rc;

use gtk::cairo;
use gtk::prelude::*;

use crate::domain::types::{BadgeCounts, ServiceItem};
use crate::domain::unread::UnreadGroup;
use crate::ui::favicon::{build_color_dot, build_favicon_area};
use crate::ui::popover::{close_and_run, popover_heading};

const WIDTH: i32 = 260;
const MAX_HEIGHT: i32 = 420;

pub fn fill_unread_popover(
    pop: &gtk::Popover,
    body: &gtk::Box,
    groups: &[UnreadGroup],
    favicons: &HashMap<String, cairo::Surface>,
    on_open: impl Fn(&str) + 'static,
) {
    body.set_size_request(WIDTH, -1);
    if groups.is_empty() {
        body.pack_start(&popover_heading("Nothing unread"), false, false, 0);
        let hint = gtk::Label::new(Some("New messages from all your workspaces show up here."));
        hint.set_xalign(0.0);
        hint.set_line_wrap(true);
        hint.set_max_width_chars(32);
        hint.style_context().add_class("header-subtitle");
        hint.style_context().add_class("popover-note");
        body.pack_start(&hint, false, false, 0);
        return;
    }

    let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let on_open = Rc::new(on_open);
    for group in groups {
        list.pack_start(&popover_heading(&group.workspace.name), false, false, 0);
        for (service, badge) in &group.services {
            let row = service_row(service, *badge, favicons.get(&service.id));
            let on_open = Rc::clone(&on_open);
            let id = service.id.clone();
            close_and_run(pop, &row, move || on_open(&id));
            list.pack_start(&row, false, false, 0);
        }
    }
    let scrolled = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scrolled.set_propagate_natural_height(true);
    scrolled.set_max_content_height(MAX_HEIGHT);
    // Scrolls to the row that the keyboard reaches.
    list.set_focus_vadjustment(&scrolled.vadjustment());
    scrolled.add(&list);
    body.pack_start(&scrolled, true, true, 0);
}

fn service_row(
    service: &ServiceItem,
    badge: BadgeCounts,
    favicon: Option<&cairo::Surface>,
) -> gtk::Button {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let icon = match favicon {
        Some(surface) => build_favicon_area(surface.clone(), 16),
        None => {
            let dot = build_color_dot(&service.color, 10);
            // As wide as an icon, so that the names line up.
            dot.set_margin_start(3);
            dot.set_margin_end(3);
            dot
        }
    };
    line.pack_start(&icon, false, false, 0);
    let name = gtk::Label::new(Some(&service.name));
    name.set_xalign(0.0);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    line.pack_start(&name, true, true, 0);
    let (text, class) = match badge.direct {
        0 => ("New activity".to_string(), "header-subtitle"),
        1..=99 => (badge.direct.to_string(), "badge-pill"),
        _ => ("99+".to_string(), "badge-pill"),
    };
    let count = gtk::Label::new(Some(&text));
    count.set_valign(gtk::Align::Center);
    count.style_context().add_class(class);
    line.pack_end(&count, false, false, 0);

    let row = gtk::Button::new();
    row.style_context().add_class("popover-row");
    row.set_tooltip_text(Some(&format!("Open {}", service.name)));
    row.add(&line);
    row
}
