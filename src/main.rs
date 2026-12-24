mod domain;
mod persistence;
mod platform;
mod ui;

use gtk::gdk;
use gtk::prelude::*;

const STYLESHEET: &str = include_str!("ui/style.css");

fn main() -> gtk::glib::ExitCode {
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
    let app = gtk::Application::new(Some("org.switchboard.native"), Default::default());

    app.connect_startup(|_| {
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
        if let Some(win) = application.windows().first() {
            win.present();
            return;
        }
        let _ = ui::app::build_main_window(application);
    });

    app.run()
}
