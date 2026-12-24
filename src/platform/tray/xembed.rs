use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gtk::glib::translate::from_glib;
use gtk::prelude::*;
use gtk::{gdk, gdk_pixbuf, glib};

use super::{description, render, visibility_label, Message, Queue, TrayEvent, TraySnapshot};

const INITIAL_SIZE: i32 = 22;

/// A `GtkStatusIcon`, driven through its properties and signals because gtk-rs has no wrapper.
pub(super) struct XembedIcon {
    icon: glib::Object,
    snapshot: Rc<RefCell<TraySnapshot>>,
    menu: gtk::Menu,
}

impl XembedIcon {
    pub(super) fn new(snapshot: TraySnapshot, queue: &Arc<Queue>) -> Option<Self> {
        // SAFETY: the function has no preconditions and returns a registered GType.
        let status_icon: glib::Type = unsafe { from_glib(gtk::ffi::gtk_status_icon_get_type()) };
        let description = description(&snapshot);
        let icon = glib::Object::builder_with_type(status_icon)
            .property("pixbuf", pixbuf(INITIAL_SIZE, &snapshot)?)
            .property("title", &description)
            .property("tooltip-text", &description)
            .build();
        let snapshot = Rc::new(RefCell::new(snapshot));
        let menu = gtk::Menu::new();

        let events = Arc::clone(queue);
        icon.connect_notify_local(Some("embedded"), move |_, _| {
            events.send(Message::EmbeddingChanged);
        });
        // The icon can be embedded before the handler above is connected.
        queue.send(Message::EmbeddingChanged);

        let events = Arc::clone(queue);
        icon.connect_local("activate", false, move |_| {
            events.send(Message::User(TrayEvent::ToggleWindow));
            None
        });

        let current = Rc::clone(&snapshot);
        icon.connect_local("size-changed", false, move |values| {
            let icon = values.first()?.get::<glib::Object>().ok()?;
            draw(&icon, &current.borrow());
            Some(true.to_value())
        });

        let current = Rc::clone(&snapshot);
        let events = Arc::clone(queue);
        let popup = menu.clone();
        icon.connect_local("popup-menu", false, move |_| {
            fill_menu(&popup, &current.borrow(), &events);
            popup.popup_at_pointer(None);
            None
        });

        Some(Self {
            icon,
            snapshot,
            menu,
        })
    }

    pub(super) fn update(&self, snapshot: TraySnapshot) {
        let description = description(&snapshot);
        self.icon.set_property("title", &description);
        self.icon.set_property("tooltip-text", &description);
        draw(&self.icon, &snapshot);
        self.snapshot.replace(snapshot);
    }

    pub(super) fn is_embedded(&self) -> bool {
        self.icon.property("embedded")
    }
}

impl Drop for XembedIcon {
    fn drop(&mut self) {
        self.menu.popdown();
        self.icon.set_property("visible", false);
    }
}

fn draw(icon: &glib::Object, snapshot: &TraySnapshot) {
    let size = match icon.property::<i32>("size") {
        size if size > 0 => size,
        _ => INITIAL_SIZE,
    };
    if let Some(pixbuf) = pixbuf(size, snapshot) {
        icon.set_property("pixbuf", pixbuf);
    }
}

fn pixbuf(size: i32, snapshot: &TraySnapshot) -> Option<gdk_pixbuf::Pixbuf> {
    let surface = render(size, snapshot.unread, snapshot.indirect).ok()?;
    gdk::pixbuf_get_from_surface(&surface, 0, 0, size, size)
}

fn fill_menu(menu: &gtk::Menu, snapshot: &TraySnapshot, queue: &Arc<Queue>) {
    for entry in menu.children() {
        menu.remove(&entry);
    }
    let emit = |event: TrayEvent| {
        let queue = Arc::clone(queue);
        move || queue.send(Message::User(event.clone()))
    };

    let toggle = gtk::MenuItem::with_label(visibility_label(snapshot));
    let on_toggle = emit(TrayEvent::ToggleWindow);
    toggle.connect_activate(move |_| on_toggle());
    menu.append(&toggle);

    let choices = gtk::Menu::new();
    for workspace in &snapshot.workspaces {
        let choice = gtk::CheckMenuItem::with_label(&workspace.name);
        choice.set_draw_as_radio(true);
        choice.set_active(workspace.active);
        let on_choice = emit(TrayEvent::ActivateWorkspace(workspace.id.clone()));
        choice.connect_activate(move |_| on_choice());
        choices.append(&choice);
    }
    let switch = gtk::MenuItem::with_label("Switch workspace");
    switch.set_submenu(Some(&choices));
    menu.append(&switch);

    menu.append(&gtk::SeparatorMenuItem::new());

    let quit = gtk::MenuItem::with_label("Quit");
    let on_quit = emit(TrayEvent::Quit);
    quit.connect_activate(move |_| on_quit());
    menu.append(&quit);
    menu.show_all();
}
