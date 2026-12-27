use std::cell::RefCell;
use std::ffi::{c_int, c_long, c_ulong, c_void};
use std::rc::Rc;
use std::sync::Arc;

use gtk::glib::translate::{from_glib, ToGlibPtrMut};
use gtk::prelude::*;
use gtk::{gdk, gdk_pixbuf, glib};

use super::{
    description, render, stop_label, visibility_label, Message, Queue, TrayEvent, TraySnapshot,
};

const INITIAL_SIZE: i32 = 22;
const IS_VIEWABLE: c_int = 2;

/// `XWindowAttributes` from Xlib.h.
#[repr(C)]
struct WindowAttributes {
    geometry: [c_int; 6],
    visual: *mut c_void,
    root: c_ulong,
    class_gravity_backing: [c_int; 4],
    backing_planes: c_ulong,
    backing_pixel: c_ulong,
    save_under: c_int,
    colormap: c_ulong,
    map_installed: c_int,
    map_state: c_int,
    event_masks: [c_long; 3],
    override_redirect: c_int,
    screen: *mut c_void,
}

// GTK and GDK have no call that tells whether the panel around the icon is on screen.
#[link(name = "X11")]
extern "C" {
    fn XGetWindowAttributes(
        display: *mut c_void,
        window: c_ulong,
        attributes: *mut WindowAttributes,
    ) -> c_int;
}

extern "C" {
    fn gdk_x11_get_default_xdisplay() -> *mut c_void;
}

/// Ignores X errors while it lives. A tray manager that dies takes the icon's window with it, and
/// GDK ends the whole process at the first request that still names that window.
struct IgnoredXErrors;

impl IgnoredXErrors {
    fn new() -> Self {
        // SAFETY: GTK is initialised and this is its main thread; `drop` removes the trap.
        unsafe { gdk::ffi::gdk_error_trap_push() };
        Self
    }
}

impl Drop for IgnoredXErrors {
    fn drop(&mut self) {
        // SAFETY: same thread as the push in `new`, which this call undoes.
        unsafe { gdk::ffi::gdk_error_trap_pop_ignored() };
    }
}

/// A `GtkStatusIcon`, driven through its properties and signals because gtk-rs has no wrapper.
pub(super) struct XembedIcon {
    icon: glib::Object,
    snapshot: Rc<RefCell<TraySnapshot>>,
    menu: gtk::Menu,
    // Last, so that it still covers the destruction of `icon`.
    _errors: IgnoredXErrors,
}

impl XembedIcon {
    pub(super) fn new(snapshot: TraySnapshot, queue: &Arc<Queue>) -> Option<Self> {
        let errors = IgnoredXErrors::new();
        // SAFETY: the function has no preconditions and returns a registered GType.
        let status_icon: glib::Type = unsafe { from_glib(gtk::ffi::gtk_status_icon_get_type()) };
        let description = description(&snapshot);
        let icon = glib::Object::builder_with_type(status_icon)
            .property("pixbuf", pixbuf(INITIAL_SIZE, &snapshot)?)
            .property("title", &description)
            .property("tooltip-text", &description)
            .build();
        // When a dying panel takes the icon's window with it, GTK would free the widget while
        // the GtkStatusIcon still points to it.
        for toplevel in gtk::Window::list_toplevels() {
            if toplevel.type_().name() == "GtkTrayIcon" {
                // GTK goes on calling it after its end if the panel uses one window both to manage and to
                // hold the icons, so its memory must stay. It is small, and there is one for each new icon.
                std::mem::forget(toplevel.clone());
                let events = Arc::clone(queue);
                toplevel.connect_destroy_event(move |toplevel, _| {
                    toplevel.unrealize();
                    events.send(Message::IconLost);
                    glib::Propagation::Stop
                });
            }
        }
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
            _errors: errors,
        })
    }

    pub(super) fn update(&self, snapshot: TraySnapshot) {
        // GTK crashes when it draws for a dead window; `IconLost` is about to replace this icon.
        if self.map_state().is_none() {
            return;
        }
        let description = description(&snapshot);
        self.icon.set_property("title", &description);
        self.icon.set_property("tooltip-text", &description);
        draw(&self.icon, &snapshot);
        self.snapshot.replace(snapshot);
    }

    /// Embedded in a panel that is itself on screen.
    pub(super) fn is_shown(&self) -> bool {
        self.map_state() == Some(IS_VIEWABLE)
            && self.icon.property("embedded")
            && self.is_within_screen()
    }

    /// Some panels park the icons outside the screen instead of unmapping them.
    fn is_within_screen(&self) -> bool {
        let mut area = gdk::Rectangle::new(0, 0, 0, 0);
        // SAFETY: `icon` is a live GtkStatusIcon, `area` is writable, and the function accepts
        // null for results that are not wanted.
        let known = unsafe {
            gtk::ffi::gtk_status_icon_get_geometry(
                self.icon.as_ptr().cast(),
                std::ptr::null_mut(),
                area.to_glib_none_mut().0,
                std::ptr::null_mut(),
            )
        };
        let root = gdk::Window::default_root_window();
        let screen = gdk::Rectangle::new(0, 0, root.width(), root.height());
        known != 0 && area.intersect(&screen).is_some()
    }

    /// `None` when the window no longer exists.
    fn map_state(&self) -> Option<c_int> {
        // SAFETY: `icon` is a live GtkStatusIcon on an X11 display, which the caller of `new`
        // checked. The struct matches Xlib's and is valid when zeroed. `_errors` is active, so
        // a window that no longer exists only makes the call return 0.
        unsafe {
            let icon = self.icon.as_ptr().cast::<gtk::ffi::GtkStatusIcon>();
            let window = c_ulong::from(gtk::ffi::gtk_status_icon_get_x11_window_id(icon));
            let mut attributes: WindowAttributes = std::mem::zeroed();
            let found =
                XGetWindowAttributes(gdk_x11_get_default_xdisplay(), window, &mut attributes);
            (found != 0).then_some(attributes.map_state)
        }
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
    let surface = render(size, snapshot).ok()?;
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

    if let Some(label) = stop_label(snapshot) {
        let stop = gtk::MenuItem::with_label(&label);
        let on_stop = emit(TrayEvent::StopCapture);
        stop.connect_activate(move |_| on_stop());
        menu.append(&stop);
    }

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

    let quiet = gtk::CheckMenuItem::with_label("Do not disturb");
    quiet.set_active(snapshot.do_not_disturb);
    let on_quiet = emit(TrayEvent::ToggleDoNotDisturb);
    quiet.connect_activate(move |_| on_quiet());
    menu.append(&quiet);

    menu.append(&gtk::SeparatorMenuItem::new());

    let quit = gtk::MenuItem::with_label("Quit");
    let on_quit = emit(TrayEvent::Quit);
    quit.connect_activate(move |_| on_quit());
    menu.append(&quit);
    menu.show_all();
}
