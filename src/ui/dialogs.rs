use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;

use crate::domain::catalog::SERVICE_CATALOG;
use crate::domain::types::{
    derive_initials, normalize_service_url, ServiceItem, Workspace, WORKSPACE_COLORS,
    WORKSPACE_ICONS,
};
use crate::ui::favicon::{apply_inline_css, build_color_dot, sanitize_css_color};
use crate::ui::icons::{build_icon, workspace_icon};

pub struct ServiceFormResult {
    pub name: String,
    pub url: String,
    pub workspace_id: String,
    pub color: String,
    pub initials: String,
    pub muted: bool,
}

pub enum ServiceDialogAction {
    Save(ServiceFormResult),
    Delete,
}

pub fn open_confirm_dialog(
    parent: &gtk::ApplicationWindow,
    title: &str,
    message: &str,
    confirm_label: &str,
    on_confirm: impl Fn() + 'static,
) {
    let dialog = gtk::Dialog::with_buttons(
        Some(title),
        Some(parent),
        gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
        &[],
    );
    dialog.set_resizable(false);
    if parent.style_context().has_class("theme-dark") {
        dialog.style_context().add_class("theme-dark");
    }
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.style_context().add_class("dialog-body");
    dialog.content_area().add(&body);

    for text in [title, message] {
        let label = gtk::Label::new(Some(text));
        label.set_xalign(0.0);
        label.set_line_wrap(true);
        label.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
        label.set_max_width_chars(52);
        body.pack_start(&label, false, false, 0);
    }

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    footer.set_margin_top(6);
    let confirm_btn = gtk::Button::with_label(confirm_label);
    confirm_btn.style_context().add_class("btn-danger");
    let cancel_btn = gtk::Button::with_label("Cancel");
    cancel_btn.style_context().add_class("btn-secondary");
    for button in [&confirm_btn, &cancel_btn] {
        let dialog_weak = dialog.downgrade();
        button.connect_clicked(move |_| {
            if let Some(d) = dialog_weak.upgrade() {
                d.close();
            }
        });
    }
    confirm_btn.connect_clicked(move |_| on_confirm());
    footer.pack_end(&confirm_btn, false, false, 0);
    footer.pack_end(&cancel_btn, false, false, 0);
    body.pack_start(&footer, false, false, 0);

    dialog.show_all();
    dialog.present();
    cancel_btn.grab_focus();
}

/// Asks for the label of a new divider, or of an existing one if there is a `current` label.
pub fn open_divider_dialog(
    parent: &gtk::ApplicationWindow,
    current: Option<&str>,
    on_done: impl Fn(&str) + 'static,
) {
    let title = if current.is_some() { "Rename divider" } else { "Add divider" };
    let dialog = gtk::Dialog::with_buttons(
        Some(title),
        Some(parent),
        gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
        &[],
    );
    dialog.set_default_size(360, -1);
    dialog.set_resizable(false);
    if parent.style_context().has_class("theme-dark") {
        dialog.style_context().add_class("theme-dark");
    }
    let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
    body.style_context().add_class("dialog-body");
    dialog.content_area().add(&body);

    let entry = gtk::Entry::new();
    entry.set_text(current.unwrap_or(""));
    let label = gtk::Label::new(Some("Label (optional)"));
    label.set_halign(gtk::Align::Start);
    label.style_context().add_class("field-label");
    label.set_mnemonic_widget(Some(&entry));
    body.pack_start(&label, false, false, 0);
    body.pack_start(&entry, false, false, 0);

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    footer.set_margin_top(14);
    let save_btn = gtk::Button::with_label(if current.is_some() { "Save changes" } else { title });
    save_btn.style_context().add_class("btn-primary");
    let cancel_btn = gtk::Button::with_label("Cancel");
    cancel_btn.style_context().add_class("btn-secondary");
    {
        let entry = entry.clone();
        save_btn.connect_clicked(move |_| on_done(&entry.text()));
    }
    for button in [&save_btn, &cancel_btn] {
        let dialog_weak = dialog.downgrade();
        button.connect_clicked(move |_| {
            if let Some(d) = dialog_weak.upgrade() {
                d.close();
            }
        });
        footer.pack_end(button, false, false, 0);
    }
    {
        let save_btn = save_btn.downgrade();
        entry.connect_activate(move |_| {
            if let Some(button) = save_btn.upgrade() {
                button.clicked();
            }
        });
    }
    body.pack_start(&footer, false, false, 0);

    dialog.show_all();
    dialog.present();
    entry.grab_focus();
}

pub fn open_service_dialog(
    parent: &gtk::ApplicationWindow,
    existing: Option<&ServiceItem>,
    prefill_name: Option<&str>,
    prefill_url: Option<&str>,
    workspaces: &[Workspace],
    active_workspace_id: &str,
    on_done: impl Fn(ServiceDialogAction) + 'static,
) {
    let is_edit = existing.is_some();
    let title = if let Some(svc) = existing {
        format!("Edit {}", svc.name)
    } else {
        "Add service".to_string()
    };

    let dialog = gtk::Dialog::with_buttons(
        Some(&title),
        Some(parent),
        gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
        &[],
    );
    dialog.set_default_size(520, if is_edit { 420 } else { 520 });
    dialog.set_resizable(false);
    if parent.style_context().has_class("theme-dark") {
        dialog.style_context().add_class("theme-dark");
    }

    let content = dialog.content_area();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.style_context().add_class("dialog-body");
    content.add(&body);

    let selected_color = Rc::new(RefCell::new(
        existing
            .map(|s| s.color.clone())
            .unwrap_or_else(|| WORKSPACE_COLORS[0].to_string()),
    ));

    let name_entry = gtk::Entry::new();
    name_entry.set_placeholder_text(Some("e.g. Team Slack"));
    name_entry.set_text(
        existing
            .map(|s| s.name.as_str())
            .or(prefill_name)
            .unwrap_or(""),
    );

    let initials_entry = gtk::Entry::new();
    initials_entry.set_max_length(2);
    initials_entry.set_width_chars(4);
    initials_entry.set_placeholder_text(Some("SL"));
    initials_entry.set_text(existing.map(|s| s.initials.as_str()).unwrap_or(""));

    let url_entry = gtk::Entry::new();
    url_entry.set_placeholder_text(Some("app.slack.com/client"));
    url_entry.set_text(
        existing
            .map(|s| s.url.as_str())
            .or(prefill_url)
            .unwrap_or(""),
    );

    let color_buttons: Rc<RefCell<Vec<(String, gtk::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    let refresh_swatches = {
        let selected_color = Rc::clone(&selected_color);
        let color_buttons = Rc::clone(&color_buttons);
        move || {
            let current = selected_color.borrow().clone();
            for (hex, btn) in color_buttons.borrow().iter() {
                if hex.eq_ignore_ascii_case(&current) {
                    btn.style_context().add_class("is-selected");
                } else {
                    btn.style_context().remove_class("is-selected");
                }
            }
        }
    };

    if !is_edit {
        let label = gtk::Label::new(Some("Quick catalog"));
        label.set_halign(gtk::Align::Start);
        label.style_context().add_class("field-label");
        body.pack_start(&label, false, false, 0);

        let grid = gtk::FlowBox::new();
        grid.set_selection_mode(gtk::SelectionMode::None);
        grid.set_max_children_per_line(4);
        grid.set_min_children_per_line(3);
        grid.set_column_spacing(6);
        grid.set_row_spacing(6);

        for preset in SERVICE_CATALOG {
            let btn = gtk::Button::new();
            btn.style_context().add_class("preset-btn");
            let inner = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            inner.set_halign(gtk::Align::Center);
            inner.pack_start(&build_color_dot(preset.color, 8), false, false, 0);
            inner.pack_start(&gtk::Label::new(Some(preset.name)), false, false, 0);
            btn.add(&inner);
            let name_entry = name_entry.clone();
            let url_entry = url_entry.clone();
            let initials_entry = initials_entry.clone();
            let selected_color = Rc::clone(&selected_color);
            let refresh_swatches = refresh_swatches.clone();
            btn.connect_clicked(move |_| {
                if preset.custom {
                    name_entry.set_text("");
                    url_entry.set_text("");
                    initials_entry.set_text("");
                } else {
                    name_entry.set_text(preset.name);
                    url_entry.set_text(preset.url);
                    initials_entry.set_text(preset.initials);
                }
                *selected_color.borrow_mut() = preset.color.to_string();
                refresh_swatches();
            });
            grid.add(&btn);
        }
        body.pack_start(&grid, false, false, 0);
    }

    // Name + monogram row.
    let name_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let name_col = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let name_lbl = gtk::Label::new(Some("Service name"));
    name_lbl.set_halign(gtk::Align::Start);
    name_lbl.style_context().add_class("field-label");
    name_col.pack_start(&name_lbl, false, false, 0);
    name_col.pack_start(&name_entry, false, false, 0);
    name_row.pack_start(&name_col, true, true, 0);

    let init_col = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let init_lbl = gtk::Label::new(Some("Monogram"));
    init_lbl.set_halign(gtk::Align::Start);
    init_lbl.style_context().add_class("field-label");
    init_col.pack_start(&init_lbl, false, false, 0);
    init_col.pack_start(&initials_entry, false, false, 0);
    name_row.pack_start(&init_col, false, false, 0);
    body.pack_start(&name_row, false, false, 0);

    // URL field.
    let url_col = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let url_lbl = gtk::Label::new(Some("Website URL"));
    url_lbl.set_halign(gtk::Align::Start);
    url_lbl.style_context().add_class("field-label");
    url_col.pack_start(&url_lbl, false, false, 0);
    url_col.pack_start(&url_entry, false, false, 0);
    body.pack_start(&url_col, false, false, 0);

    // Workspace selector.
    let ws_col = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let ws_lbl = gtk::Label::new(Some("Workspace"));
    ws_lbl.set_halign(gtk::Align::Start);
    ws_lbl.style_context().add_class("field-label");
    let ws_combo = gtk::ComboBoxText::new();
    let default_ws_id = existing
        .map(|s| s.workspace_id.as_str())
        .unwrap_or(active_workspace_id);
    for ws in workspaces {
        ws_combo.append(Some(&ws.id), &ws.name);
    }
    ws_combo.set_active_id(Some(default_ws_id));
    ws_col.pack_start(&ws_lbl, false, false, 0);
    ws_col.pack_start(&ws_combo, false, false, 0);
    body.pack_start(&ws_col, false, false, 0);

    // Color swatches.
    let color_col = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let color_lbl = gtk::Label::new(Some("Fallback tile color"));
    color_lbl.set_halign(gtk::Align::Start);
    color_lbl.style_context().add_class("field-label");
    let swatch_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    for &hex in WORKSPACE_COLORS {
        let btn = gtk::Button::new();
        btn.style_context().add_class("swatch-btn");
        let safe = sanitize_css_color(hex, "#0A84FF");
        apply_inline_css(
            &btn,
            &format!("button {{ background-color: {safe}; background-image: none; }}"),
        );
        let selected_color = Rc::clone(&selected_color);
        let refresh_swatches = refresh_swatches.clone();
        btn.connect_clicked(move |_| {
            *selected_color.borrow_mut() = safe.clone();
            refresh_swatches();
        });
        swatch_row.pack_start(&btn, false, false, 0);
        color_buttons.borrow_mut().push((hex.to_string(), btn));
    }
    refresh_swatches();
    color_col.pack_start(&color_lbl, false, false, 0);
    color_col.pack_start(&swatch_row, false, false, 0);
    body.pack_start(&color_col, false, false, 0);

    let mute_check = gtk::CheckButton::with_label("Mute audio for this service");
    mute_check.set_active(existing.is_some_and(|s| s.muted));
    if is_edit {
        body.pack_start(&mute_check, false, false, 0);
    }

    let error_label = gtk::Label::new(None);
    error_label.set_halign(gtk::Align::Start);
    error_label.set_xalign(0.0);
    error_label.set_line_wrap(true);
    error_label.style_context().add_class("error-banner");
    error_label.set_no_show_all(true);
    error_label.hide();
    body.pack_start(&error_label, false, false, 0);

    // Footer buttons.
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    footer.set_margin_top(6);
    let on_done = Rc::new(on_done);

    if is_edit {
        let delete_btn = gtk::Button::with_label("Delete service…");
        delete_btn.style_context().add_class("btn-danger");
        let dialog_weak = dialog.downgrade();
        let on_done = Rc::clone(&on_done);
        delete_btn.connect_clicked(move |_| {
            on_done(ServiceDialogAction::Delete);
            if let Some(d) = dialog_weak.upgrade() {
                d.close();
            }
        });
        footer.pack_start(&delete_btn, false, false, 0);
    }

    let cancel_btn = gtk::Button::with_label("Cancel");
    cancel_btn.style_context().add_class("btn-secondary");
    {
        let dialog_weak = dialog.downgrade();
        cancel_btn.connect_clicked(move |_| {
            if let Some(d) = dialog_weak.upgrade() {
                d.close();
            }
        });
    }

    let save_btn = gtk::Button::with_label(if is_edit {
        "Save changes"
    } else {
        "Add service"
    });
    save_btn.style_context().add_class("btn-primary");
    {
        let dialog_weak = dialog.downgrade();
        let name_entry = name_entry.clone();
        let initials_entry = initials_entry.clone();
        let url_entry = url_entry.clone();
        let ws_combo = ws_combo.clone();
        let selected_color = Rc::clone(&selected_color);
        let mute_check = mute_check.clone();
        let error_label = error_label.clone();
        let fallback_ws = default_ws_id.to_string();
        let on_done = Rc::clone(&on_done);

        save_btn.connect_clicked(move |_| {
            let name = name_entry.text().trim().to_string();
            if name.is_empty() {
                error_label.set_text("Enter a service name.");
                error_label.show();
                return;
            }
            let raw_url = url_entry.text();
            let normalized_url = match normalize_service_url(raw_url.as_str()) {
                Ok(u) => u,
                Err(err) => {
                    error_label.set_text(&err.to_string());
                    error_label.show();
                    return;
                }
            };
            let raw_initials = initials_entry.text();
            let initials = if raw_initials.trim().is_empty() {
                derive_initials(&name)
            } else {
                raw_initials
                    .trim()
                    .chars()
                    .take(2)
                    .collect::<String>()
                    .to_uppercase()
            };
            let workspace_id = ws_combo
                .active_id()
                .map(|id| id.to_string())
                .unwrap_or_else(|| fallback_ws.clone());
            on_done(ServiceDialogAction::Save(ServiceFormResult {
                name,
                url: normalized_url,
                workspace_id,
                color: selected_color.borrow().clone(),
                initials,
                muted: mute_check.is_active(),
            }));
            if let Some(d) = dialog_weak.upgrade() {
                d.close();
            }
        });
    }

    for entry in [&name_entry, &initials_entry, &url_entry] {
        let save_btn = save_btn.clone();
        entry.connect_activate(move |_| save_btn.clicked());
    }

    footer.pack_end(&save_btn, false, false, 0);
    footer.pack_end(&cancel_btn, false, false, 0);
    body.pack_start(&footer, false, false, 0);

    dialog.show_all();
    dialog.present();
    name_entry.grab_focus();
}

pub enum WorkspaceDialogAction {
    Save {
        name: String,
        color: String,
        icon: String,
    },
    Delete,
}

pub fn open_workspace_dialog(
    parent: &gtk::ApplicationWindow,
    existing: Option<&Workspace>,
    can_delete: bool,
    on_done: impl Fn(WorkspaceDialogAction) + 'static,
) {
    let is_edit = existing.is_some();
    let title = if let Some(ws) = existing {
        format!("Edit {}", ws.name)
    } else {
        "New workspace".to_string()
    };

    let dialog = gtk::Dialog::with_buttons(
        Some(&title),
        Some(parent),
        gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
        &[],
    );
    dialog.set_default_size(400, 320);
    dialog.set_resizable(false);
    if parent.style_context().has_class("theme-dark") {
        dialog.style_context().add_class("theme-dark");
    }

    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.style_context().add_class("dialog-body");
    dialog.content_area().add(&body);

    let name_col = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let name_lbl = gtk::Label::new(Some("Workspace name"));
    name_lbl.set_halign(gtk::Align::Start);
    name_lbl.style_context().add_class("field-label");
    let name_entry = gtk::Entry::new();
    name_entry.set_placeholder_text(Some("e.g. Client Ops"));
    name_entry.set_text(existing.map(|ws| ws.name.as_str()).unwrap_or(""));
    name_col.pack_start(&name_lbl, false, false, 0);
    name_col.pack_start(&name_entry, false, false, 0);
    body.pack_start(&name_col, false, false, 0);

    let selected_icon = Rc::new(RefCell::new(
        existing
            .map(|ws| ws.icon.clone())
            .unwrap_or_else(|| "briefcase".to_string()),
    ));
    let icon_buttons: Rc<RefCell<Vec<(String, gtk::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    let refresh_icons = {
        let selected_icon = Rc::clone(&selected_icon);
        let icon_buttons = Rc::clone(&icon_buttons);
        move || {
            let current = selected_icon.borrow().clone();
            for (id, btn) in icon_buttons.borrow().iter() {
                if id == &current {
                    btn.style_context().add_class("is-selected");
                } else {
                    btn.style_context().remove_class("is-selected");
                }
            }
        }
    };

    let icon_lbl = gtk::Label::new(Some("Icon"));
    icon_lbl.set_halign(gtk::Align::Start);
    icon_lbl.style_context().add_class("field-label");
    let icon_grid = gtk::FlowBox::new();
    icon_grid.set_selection_mode(gtk::SelectionMode::None);
    icon_grid.set_min_children_per_line(5);
    icon_grid.set_max_children_per_line(5);
    icon_grid.set_column_spacing(6);
    icon_grid.set_row_spacing(6);
    for &(id, label) in WORKSPACE_ICONS {
        let btn = gtk::Button::new();
        btn.set_tooltip_text(Some(label));
        btn.style_context().add_class("icon-pick-btn");
        btn.add(&build_icon(workspace_icon(id), 16));
        let selected_icon = Rc::clone(&selected_icon);
        let refresh_icons = refresh_icons.clone();
        btn.connect_clicked(move |_| {
            *selected_icon.borrow_mut() = id.to_string();
            refresh_icons();
        });
        icon_grid.add(&btn);
        icon_buttons.borrow_mut().push((id.to_string(), btn));
    }
    refresh_icons();
    body.pack_start(&icon_lbl, false, false, 0);
    body.pack_start(&icon_grid, false, false, 0);

    let selected_color = Rc::new(RefCell::new(
        existing
            .map(|ws| ws.color.clone())
            .unwrap_or_else(|| WORKSPACE_COLORS[1].to_string()),
    ));
    let color_buttons: Rc<RefCell<Vec<(String, gtk::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    let refresh_swatches = {
        let selected_color = Rc::clone(&selected_color);
        let color_buttons = Rc::clone(&color_buttons);
        move || {
            let current = selected_color.borrow().clone();
            for (hex, btn) in color_buttons.borrow().iter() {
                if hex.eq_ignore_ascii_case(&current) {
                    btn.style_context().add_class("is-selected");
                } else {
                    btn.style_context().remove_class("is-selected");
                }
            }
        }
    };

    let color_lbl = gtk::Label::new(Some("Indicator color"));
    color_lbl.set_halign(gtk::Align::Start);
    color_lbl.style_context().add_class("field-label");
    let swatch_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    for &hex in WORKSPACE_COLORS {
        let btn = gtk::Button::new();
        btn.style_context().add_class("swatch-btn");
        let safe = sanitize_css_color(hex, "#0A84FF");
        apply_inline_css(
            &btn,
            &format!("button {{ background-color: {safe}; background-image: none; }}"),
        );
        let selected_color = Rc::clone(&selected_color);
        let refresh_swatches = refresh_swatches.clone();
        btn.connect_clicked(move |_| {
            *selected_color.borrow_mut() = safe.clone();
            refresh_swatches();
        });
        swatch_row.pack_start(&btn, false, false, 0);
        color_buttons.borrow_mut().push((hex.to_string(), btn));
    }
    refresh_swatches();
    body.pack_start(&color_lbl, false, false, 0);
    body.pack_start(&swatch_row, false, false, 0);

    let error_label = gtk::Label::new(None);
    error_label.set_halign(gtk::Align::Start);
    error_label.style_context().add_class("error-banner");
    error_label.set_no_show_all(true);
    error_label.hide();
    body.pack_start(&error_label, false, false, 0);

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    footer.set_margin_top(6);
    let on_done = Rc::new(on_done);

    if is_edit && can_delete {
        let delete_btn = gtk::Button::with_label("Delete workspace");
        delete_btn.style_context().add_class("btn-danger");
        let dialog_weak = dialog.downgrade();
        let on_done = Rc::clone(&on_done);
        delete_btn.connect_clicked(move |_| {
            on_done(WorkspaceDialogAction::Delete);
            if let Some(d) = dialog_weak.upgrade() {
                d.close();
            }
        });
        footer.pack_start(&delete_btn, false, false, 0);
    }

    let cancel_btn = gtk::Button::with_label("Cancel");
    cancel_btn.style_context().add_class("btn-secondary");
    {
        let dialog_weak = dialog.downgrade();
        cancel_btn.connect_clicked(move |_| {
            if let Some(d) = dialog_weak.upgrade() {
                d.close();
            }
        });
    }

    let save_btn = gtk::Button::with_label(if is_edit {
        "Save changes"
    } else {
        "Create workspace"
    });
    save_btn.style_context().add_class("btn-primary");
    {
        let dialog_weak = dialog.downgrade();
        let name_entry = name_entry.clone();
        let selected_color = Rc::clone(&selected_color);
        let selected_icon = Rc::clone(&selected_icon);
        let error_label = error_label.clone();
        let on_done = Rc::clone(&on_done);
        save_btn.connect_clicked(move |_| {
            let name = name_entry.text().trim().to_string();
            if name.is_empty() {
                error_label.set_text("Enter a workspace name.");
                error_label.show();
                return;
            }
            on_done(WorkspaceDialogAction::Save {
                name,
                color: selected_color.borrow().clone(),
                icon: selected_icon.borrow().clone(),
            });
            if let Some(d) = dialog_weak.upgrade() {
                d.close();
            }
        });
    }

    {
        let save_btn = save_btn.clone();
        name_entry.connect_activate(move |_| save_btn.clicked());
    }

    footer.pack_end(&save_btn, false, false, 0);
    footer.pack_end(&cancel_btn, false, false, 0);
    body.pack_start(&footer, false, false, 0);

    dialog.show_all();
    dialog.present();
    name_entry.grab_focus();
}
