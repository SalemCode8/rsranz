use gtk::prelude::*;

/// Opens a popover beside the button on each click, with content that `fill` builds anew.
pub fn attach_popover(button: &gtk::Button, fill: impl Fn(&gtk::Popover, &gtk::Box) + 'static) {
    let pop = gtk::Popover::new(Some(button));
    pop.set_position(gtk::PositionType::Right);
    button.connect_clicked(move |button| {
        for child in pop.children() {
            pop.remove(&child);
        }
        let is_dark = button
            .toplevel()
            .is_some_and(|window| window.style_context().has_class("theme-dark"));
        if is_dark {
            pop.style_context().add_class("theme-dark");
        } else {
            pop.style_context().remove_class("theme-dark");
        }
        let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
        body.style_context().add_class("popover-body");
        fill(&pop, &body);
        pop.add(&body);
        body.show_all();
        pop.popup();
    });
}

/// A popover for a button that can be built anew while it is open.
pub fn popover_at(button: &gtk::Button) -> gtk::Popover {
    let pop = gtk::Popover::new(Some(button));
    let weak = pop.downgrade();
    // Otherwise GTK uses it after it was freed, once the window gets the keyboard back. When the button
    // is destroyed, it has already left the window, and this has no effect any more. While the whole
    // window is hidden, it would leave the window without clicks and keys.
    button.connect_unmap(move |_| {
        if let Some(pop) = weak.upgrade().filter(|pop| pop.is_visible()) {
            pop.set_modal(false);
        }
    });
    pop
}

pub fn popover_heading(text: &str) -> gtk::Label {
    let heading = gtk::Label::new(Some(text));
    heading.set_halign(gtk::Align::Start);
    heading.set_ellipsize(gtk::pango::EllipsizeMode::End);
    heading.style_context().add_class("popover-heading");
    heading
}

/// Runs `action` once the popover is on its way out, so that the action may open a window.
pub fn close_and_run(pop: &gtk::Popover, row: &gtk::Button, action: impl Fn() + 'static) {
    let pop = pop.downgrade();
    row.connect_clicked(move |_| {
        if let Some(pop) = pop.upgrade() {
            pop.popdown();
        }
        action();
    });
}
