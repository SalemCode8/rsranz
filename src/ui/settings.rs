use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{atk, glib};

use crate::domain::types::{AppSettings, LinkTarget, SearchEngine};
use crate::platform::uri::LinkedApp;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingChange {
    LaunchAtLogin(bool),
    StartMinimized(bool),
    CloseToTray(bool),
    MinimizeToTray(bool),
    RailOnRight(bool),
    CompactTiles(bool),
    KeepAllWorkspacesLoaded(bool),
    LinkTarget(LinkTarget),
    AppLinks(&'static str, bool),
    SearchEngine(SearchEngine),
    AutoMiniWindow(bool),
    SnippetTrigger(bool),
}

type OnChange = dyn Fn(SettingChange) -> Result<(), String>;

/// Returns whether the change is in effect. Shows the reason if it is not.
fn apply(on_change: &OnChange, error_label: &gtk::Label, change: SettingChange) -> bool {
    match on_change(change) {
        Ok(()) => error_label.hide(),
        Err(message) => {
            error_label.set_text(&message);
            error_label.show();
            return false;
        }
    }
    true
}

fn add_choice<T: Copy + PartialEq + 'static>(
    page: &gtk::Box,
    title: &str,
    choices: &[(&str, T)],
    current: T,
    choose: impl Fn(T) -> bool + 'static,
) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let combo = gtk::ComboBoxText::new();
    for (label, _) in choices {
        combo.append_text(label);
    }
    let values: Vec<T> = choices.iter().map(|(_, value)| *value).collect();
    let position = values.iter().position(|value| *value == current).unwrap_or_default();
    combo.set_active(Some(position as u32));
    let label = gtk::Label::new(Some(title));
    label.style_context().add_class("field-label");
    label.set_mnemonic_widget(Some(&combo));
    row.pack_start(&label, false, false, 0);
    row.pack_end(&combo, false, false, 0);
    page.pack_start(&row, false, false, 0);

    let in_effect = Cell::new(position as u32);
    combo.connect_changed(move |combo| {
        // The revert below emits this signal again, for the choice that is already in effect.
        let Some(index) = combo.active().filter(|index| *index != in_effect.get()) else {
            return;
        };
        if values.get(index as usize).is_some_and(|value| choose(*value)) {
            in_effect.set(index);
        } else {
            combo.set_active(Some(in_effect.get()));
        }
    });
}

/// Returns its pages.
pub fn open_settings_dialog(
    parent: &gtk::ApplicationWindow,
    launch_at_login: bool,
    settings: &AppSettings,
    app_links: &[(&'static LinkedApp, bool)],
    diagnostics_page: &gtk::Widget,
    translation_page: &gtk::Box,
    on_change: impl Fn(SettingChange) -> Result<(), String> + 'static,
) -> gtk::Stack {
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

    let on_change: Rc<OnChange> = Rc::new(on_change);
    let add_switch_to = |page: &gtk::Box, title: &str, active, change: Rc<dyn Fn(bool) -> SettingChange>| {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let switch = gtk::Switch::new();
        switch.set_valign(gtk::Align::Center);
        switch.set_active(active);
        let label = gtk::Label::new(Some(title));
        label.style_context().add_class("field-label");
        label.set_mnemonic_widget(Some(&switch));
        row.pack_start(&label, false, false, 0);
        row.pack_end(&switch, false, false, 0);
        page.pack_start(&row, false, false, 0);

        let on_change = Rc::clone(&on_change);
        let error_label = error_label.clone();
        switch.connect_state_set(move |switch, requested| {
            // The revert below emits this signal again, for the state that is already in effect.
            if requested == switch.state() {
                return glib::Propagation::Proceed;
            }
            if apply(&*on_change, &error_label, change(requested)) {
                return glib::Propagation::Proceed;
            }
            switch.set_active(!requested);
            glib::Propagation::Stop
        });
    };
    let add_switch = |title: &str, active: bool, change: fn(bool) -> SettingChange| {
        add_switch_to(&general, title, active, Rc::new(change));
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
    add_switch(
        "Type ;; in a service to pick a snippet",
        settings.snippet_trigger,
        SettingChange::SnippetTrigger,
    );

    let links = gtk::Box::new(gtk::Orientation::Vertical, 12);
    add_choice(
        &links,
        "Open links that want a new window in",
        &[
            ("Your web browser", LinkTarget::Browser),
            ("A tab", LinkTarget::Tab),
            ("A preview (Peek)", LinkTarget::Peek),
        ],
        settings.link_target,
        {
            let (on_change, error_label) = (Rc::clone(&on_change), error_label.clone());
            move |target| apply(&*on_change, &error_label, SettingChange::LinkTarget(target))
        },
    );
    let links_note = gtk::Label::new(Some(
        "A preview floats over the page until you close it. Sign-in windows also open in one, unless \
         links go to your web browser.",
    ));
    links_note.set_xalign(0.0);
    links_note.set_line_wrap(true);
    links_note.set_max_width_chars(50);
    links_note.style_context().add_class("header-subtitle");
    links.pack_start(&links_note, false, false, 0);
    for (app, is_ours) in app_links {
        let (title, scheme) = (format!("{} links ({}://)", app.name, app.scheme), app.scheme);
        let change = move |on| SettingChange::AppLinks(scheme, on);
        add_switch_to(&links, &title, *is_ours, Rc::new(change));
    }
    if !app_links.is_empty() {
        let app_links_note = gtk::Label::new(Some(
            "Opens these links from other programs in your service. If another app opens them now, \
             it keeps them until you switch them on here.",
        ));
        app_links_note.set_xalign(0.0);
        app_links_note.set_line_wrap(true);
        app_links_note.set_max_width_chars(50);
        app_links_note.style_context().add_class("header-subtitle");
        links.pack_start(&app_links_note, false, false, 0);
    }
    add_choice(
        &links,
        "Search the web with",
        &SearchEngine::ALL.map(|engine| (engine.label(), engine)),
        settings.search_engine,
        {
            let (on_change, error_label) = (Rc::clone(&on_change), error_label.clone());
            move |engine| apply(&*on_change, &error_label, SettingChange::SearchEngine(engine))
        },
    );

    let stack = gtk::Stack::new();
    stack.add_titled(&general, "general", "General");
    stack.add_titled(&links, "links", "Links & search");
    stack.add_titled(translation_page, "translation", "Translation");
    stack.add_titled(diagnostics_page, "diagnostics", "Diagnostics & storage");
    let switcher = gtk::StackSwitcher::new();
    switcher.set_halign(gtk::Align::Center);
    switcher.set_stack(Some(&stack));
    body.pack_start(&switcher, false, false, 0);
    body.pack_start(&stack, true, true, 0);
    body.pack_start(&error_label, false, false, 0);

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
    stack
}
