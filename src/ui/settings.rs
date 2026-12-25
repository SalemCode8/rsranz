use std::rc::Rc;

use gtk::prelude::*;
use gtk::{atk, glib};

use crate::domain::types::AppSettings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingChange {
    LaunchAtLogin(bool),
    StartMinimized(bool),
    CloseToTray(bool),
    MinimizeToTray(bool),
    RailOnRight(bool),
    CompactTiles(bool),
    KeepAllWorkspacesLoaded(bool),
    AutoMiniWindow(bool),
}

pub fn open_settings_dialog(
    parent: &gtk::ApplicationWindow,
    launch_at_login: bool,
    settings: &AppSettings,
    diagnostics_page: &gtk::Widget,
    on_change: impl Fn(SettingChange) -> Result<(), String> + 'static,
) {
    let dialog = gtk::Dialog::with_buttons(
        Some("Settings"),
        Some(parent),
        gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
        &[],
    );
    dialog.set_default_size(460, -1);
    dialog.set_resizable(false);
    if parent.style_context().has_class("theme-dark") {
        dialog.style_context().add_class("theme-dark");
    }

    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.style_context().add_class("dialog-body");
    dialog.content_area().add(&body);

    let general = gtk::Box::new(gtk::Orientation::Vertical, 12);

    let error_label = gtk::Label::new(None);
    error_label.set_halign(gtk::Align::Start);
    error_label.set_xalign(0.0);
    error_label.set_line_wrap(true);
    error_label.set_max_width_chars(50);
    error_label.style_context().add_class("error-banner");
    error_label.set_no_show_all(true);
    if let Some(accessible) = error_label.accessible() {
        accessible.set_role(atk::Role::Alert);
    }

    let on_change = Rc::new(on_change);
    let add_switch = |title: &str, active: bool, change: fn(bool) -> SettingChange| {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let switch = gtk::Switch::new();
        switch.set_valign(gtk::Align::Center);
        switch.set_active(active);
        let label = gtk::Label::new(Some(title));
        label.style_context().add_class("field-label");
        label.set_mnemonic_widget(Some(&switch));
        row.pack_start(&label, false, false, 0);
        row.pack_end(&switch, false, false, 0);
        general.pack_start(&row, false, false, 0);

        let on_change = Rc::clone(&on_change);
        let error_label = error_label.clone();
        switch.connect_state_set(move |switch, requested| {
            // The revert below emits this signal again, for the state that is already in effect.
            if requested == switch.state() {
                return glib::Propagation::Proceed;
            }
            match on_change(change(requested)) {
                Ok(()) => {
                    error_label.hide();
                    glib::Propagation::Proceed
                }
                Err(message) => {
                    error_label.set_text(&message);
                    error_label.show();
                    switch.set_active(!requested);
                    glib::Propagation::Stop
                }
            }
        });
    };
    add_switch("Launch at login", launch_at_login, SettingChange::LaunchAtLogin);
    add_switch("Start minimized", settings.start_minimized, SettingChange::StartMinimized);
    add_switch("Close to tray", settings.close_to_tray, SettingChange::CloseToTray);
    add_switch("Minimize to tray", settings.minimize_to_tray, SettingChange::MinimizeToTray);

    let tray_note = gtk::Label::new(Some(
        "Close to tray and Minimize to tray apply only while a tray icon is visible.",
    ));
    tray_note.set_xalign(0.0);
    tray_note.set_line_wrap(true);
    tray_note.set_max_width_chars(50);
    tray_note.style_context().add_class("header-subtitle");
    general.pack_start(&tray_note, false, false, 0);
    add_switch("Sidebar on the right", settings.rail_on_right, SettingChange::RailOnRight);
    add_switch("Compact sidebar", settings.compact_tiles, SettingChange::CompactTiles);
    add_switch(
        "Keep all workspaces loaded",
        settings.keep_all_workspaces_loaded,
        SettingChange::KeepAllWorkspacesLoaded,
    );
    let loading_note = gtk::Label::new(Some(
        "When off, a workspace loads when you open it. Unread counts then miss workspaces you \
         have not opened yet.",
    ));
    loading_note.set_xalign(0.0);
    loading_note.set_line_wrap(true);
    loading_note.set_max_width_chars(50);
    loading_note.style_context().add_class("header-subtitle");
    general.pack_start(&loading_note, false, false, 0);
    add_switch(
        "Mini window for calls",
        settings.auto_mini_window,
        SettingChange::AutoMiniWindow,
    );
    let mini_note = gtk::Label::new(Some(
        "Keeps a service that uses your camera, microphone or screen on top when you leave it.",
    ));
    mini_note.set_xalign(0.0);
    mini_note.set_line_wrap(true);
    mini_note.set_max_width_chars(50);
    mini_note.style_context().add_class("header-subtitle");
    general.pack_start(&mini_note, false, false, 0);
    general.pack_start(&error_label, false, false, 0);

    let stack = gtk::Stack::new();
    stack.add_titled(&general, "general", "General");
    stack.add_titled(diagnostics_page, "diagnostics", "Diagnostics & storage");
    let switcher = gtk::StackSwitcher::new();
    switcher.set_halign(gtk::Align::Center);
    switcher.set_stack(Some(&stack));
    body.pack_start(&switcher, false, false, 0);
    body.pack_start(&stack, true, true, 0);

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    footer.set_margin_top(6);
    let close_btn = gtk::Button::with_label("Close");
    close_btn.style_context().add_class("btn-secondary");
    {
        let dialog_weak = dialog.downgrade();
        close_btn.connect_clicked(move |_| {
            if let Some(d) = dialog_weak.upgrade() {
                d.close();
            }
        });
    }
    footer.pack_end(&close_btn, false, false, 0);
    body.pack_start(&footer, false, false, 0);

    dialog.show_all();
    dialog.present();
}
