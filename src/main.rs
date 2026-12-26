mod database;
mod domain;
mod persistence;
mod platform;
mod ui;

use gtk::{gdk, gio};
use gtk::prelude::*;

const STYLESHEET: &str = include_str!("ui/style.css");

fn main() -> gtk::glib::ExitCode {
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
    let app = gtk::Application::new(
        Some("org.switchboard.native"),
        gio::ApplicationFlags::HANDLES_OPEN,
    );

    app.connect_startup(|_| {
        gtk::Window::set_default_icon_name("switchboard-native");
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_application_prefer_dark_theme(false);
        }
        let provider = gtk::CssProvider::new();
        if let Err(err) = provider.load_from_data(STYLESHEET.as_bytes()) {
            eprintln!("Failed to load Switchboard CSS: {err}");
            return;
        }
        if let Some(screen) = gdk::Screen::default() {
            gtk::StyleContext::add_provider_for_screen(
                &screen,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });

    app.connect_activate(|application| {
        let mut windows = application.windows().into_iter();
        if let Some(win) = windows.find_map(|win| win.downcast::<gtk::ApplicationWindow>().ok()) {
            ui::app::show_window(&win);
            return;
        }
        let _ = ui::app::build_main_window(application);
    });

    // A start with a link emits this instead of `activate`.
    app.connect_open(|application, files, _hint| {
        // Activating a running app raises its window, which a bad link must not do.
        if application.windows().is_empty() {
            application.activate();
        }
        for file in files {
            application.activate_action("open-link", Some(&file.uri().as_str().to_variant()));
        }
    });

    app.run()
}
