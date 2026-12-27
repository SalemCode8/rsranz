use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gtk::{cairo, glib};
use gtk::prelude::*;

use crate::domain::catalog::SERVICE_CATALOG;
use crate::domain::permissions::kind_label;
use crate::domain::tabs::ShownAddress;
use crate::domain::todos::{clean_title, due_text, Todo, TodoList, MAX_TITLE};
use crate::domain::types::{
    derive_initials, normalize_service_url, ServiceItem, ServiceOptions, SitePermission, Workspace,
    WORKSPACE_COLORS, WORKSPACE_ICONS,
};
use crate::ui::favicon::{
    apply_inline_css, build_color_dot, build_favicon_area, icon_surface, read_icon_file,
    sanitize_css_color, IconChange, ICON_FILE_HINT,
};
use crate::ui::icons::{build_icon, workspace_icon};
use crate::ui::panel::set_name;
use crate::ui::todos::due_time;
use crate::ui::webviews::accepts_user_agent;

const URL_PLACEHOLDER: &str = "app.slack.com/client";

pub struct ServiceFormResult {
    pub name: String,
    pub url: String,
    pub workspace_id: String,
    pub color: String,
    pub initials: String,
    pub muted: bool,
    pub options: ServiceOptions,
    pub icon: IconChange,
}

pub struct EditedService<'a> {
    pub service: &'a ServiceItem,
    pub custom_icon: Option<cairo::Surface>,
}

pub enum ServiceDialogAction {
    Save(Box<ServiceFormResult>),
    Delete,
}

pub fn open_confirm_dialog(
    parent: &gtk::Window,
    title: &str,
    message: &str,
    confirm_label: &str,
    on_confirm: impl Fn() + 'static,
) {
    let labels = [confirm_label, "Cancel"];
    let delay = Duration::ZERO;
    open_question_dialog(parent, title, message, labels, "btn-danger", delay, move |confirmed| {
        if confirmed {
            on_confirm();
        }
    });
}

/// Closing it in any other way than with the first button is a no. The buttons wait for the `delay`,
/// for a question that can appear under a click or a key press that was meant for a page.
pub fn open_question_dialog(
    parent: &gtk::Window,
    title: &str,
    message: &str,
    [confirm_label, cancel_label]: [&str; 2],
    confirm_class: &str,
    delay: Duration,
    on_answer: impl Fn(bool) + 'static,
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
    confirm_btn.style_context().add_class(confirm_class);
    let cancel_btn = gtk::Button::with_label(cancel_label);
    cancel_btn.style_context().add_class("btn-secondary");
    for button in [&confirm_btn, &cancel_btn] {
        let dialog_weak = dialog.downgrade();
        button.connect_clicked(move |_| {
            if let Some(d) = dialog_weak.upgrade() {
                d.close();
            }
        });
    }
    let on_answer = Rc::new(RefCell::new(Some(on_answer)));
    let answer = move |confirmed| {
        if let Some(on_answer) = on_answer.take() {
            on_answer(confirmed);
        }
    };
    confirm_btn.connect_clicked({
        let answer = answer.clone();
        move |_| answer(true)
    });
    dialog.connect_response(move |_, _| answer(false));
    footer.pack_end(&confirm_btn, false, false, 0);
    footer.pack_end(&cancel_btn, false, false, 0);
    body.pack_start(&footer, false, false, 0);

    dialog.show_all();
    dialog.present();
    cancel_btn.grab_focus();
    if !delay.is_zero() {
        footer.set_sensitive(false);
        glib::timeout_add_local_once(delay, move || {
            footer.set_sensitive(true);
            cancel_btn.grab_focus();
        });
    }
}

/// Asks for the name of something new, or of something that exists if there is a `current` name.
pub fn open_name_dialog(
    parent: &gtk::ApplicationWindow,
    title: &str,
    label: &str,
    current: Option<&str>,
    on_done: impl Fn(&str) + 'static,
) {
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
    entry.set_max_length(MAX_TITLE as i32);
    entry.set_text(current.unwrap_or(""));
    let label = gtk::Label::new(Some(label));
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

pub enum TodoDialogAction<'a> {
    Save(&'a Todo),
    Delete(i64),
}

fn time_field(name: &str, max: i32) -> gtk::SpinButton {
    let field = gtk::SpinButton::with_range(0.0, max.into(), 1.0);
    field.set_wrap(true);
    field.set_width_chars(2);
    field.connect_output(|field| {
        field.set_text(&format!("{:02}", field.value_as_int()));
        glib::Propagation::Stop
    });
    set_name(&field, name);
    field
}

/// Or in two hours if the clock goes back meanwhile. It would show the time of now again, and a due
/// date names no more than that.
fn in_an_hour(now: &glib::DateTime) -> glib::DateTime {
    let on_the_wall = |time: &glib::DateTime| (time.ymd(), time.hour(), time.minute());
    let mut times = [1, 2].into_iter().filter_map(|hours| now.add_hours(hours).ok());
    times.find(|time| on_the_wall(time) > on_the_wall(now)).unwrap_or_else(|| now.clone())
}

/// The dialog stays open with the reason if `on_action` fails.
pub fn open_todo_dialog(
    parent: &gtk::ApplicationWindow,
    todo: Todo,
    lists: &[TodoList],
    now: &glib::DateTime,
    on_action: impl Fn(TodoDialogAction) -> Result<(), String> + 'static,
) {
    let dialog = gtk::Dialog::with_buttons(
        Some("Edit todo"),
        Some(parent),
        gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
        &[],
    );
    dialog.set_default_size(400, -1);
    dialog.set_resizable(false);
    if parent.style_context().has_class("theme-dark") {
        dialog.style_context().add_class("theme-dark");
    }
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.style_context().add_class("dialog-body");
    dialog.content_area().add(&body);

    let title = gtk::Entry::new();
    title.set_max_length(MAX_TITLE as i32);
    title.set_text(&todo.title);
    let column = field_column("Title", &title);
    column.pack_start(&title, false, false, 0);
    body.pack_start(&column, false, false, 0);

    let list = gtk::ComboBoxText::new();
    for cell in list.cells() {
        cell.set_property("ellipsize", gtk::pango::EllipsizeMode::End);
        // A long name does not widen the dialog.
        cell.set_property("max-width-chars", 1);
    }
    for TodoList { id, name, .. } in lists {
        list.append(Some(&id.to_string()), name);
    }
    list.set_active_id(Some(&todo.list_id.to_string()));
    let column = field_column("List", &list);
    column.pack_start(&list, false, false, 0);
    body.pack_start(&column, false, false, 0);

    let is_due = gtk::CheckButton::with_label("Due");
    let due_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    due_row.pack_start(&is_due, true, true, 0);
    body.pack_start(&due_row, false, false, 0);

    let when = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let calendar = gtk::Calendar::new();
    set_name(&calendar, "Due date");
    when.pack_start(&calendar, false, false, 0);
    let time_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let (hour, minute) = (time_field("Hour", 23), time_field("Minute", 59));
    time_row.pack_start(&gtk::Label::new(Some("Time")), false, false, 0);
    time_row.pack_start(&hour, false, false, 0);
    time_row.pack_start(&gtk::Label::new(Some(":")), false, false, 0);
    time_row.pack_start(&minute, false, false, 0);
    when.pack_start(&time_row, false, false, 0);
    is_due.bind_property("active", &when, "sensitive").sync_create().build();
    body.pack_start(&when, false, false, 0);

    let set_time = {
        let (calendar, hour, minute) = (calendar.clone(), hour.clone(), minute.clone());
        move |date: &glib::DateTime, at_hour: i32, at_minute: i32| {
            let (year, month, day) = date.ymd();
            calendar.select_month(month as u32 - 1, year as u32);
            calendar.select_day(day as u32);
            hour.set_value(at_hour.into());
            minute.set_value(at_minute.into());
        }
    };
    let tomorrow = now.add_days(1).unwrap_or_else(|_| now.clone());
    let in_an_hour = in_an_hour(now);
    let due = todo.due.as_deref().and_then(due_time);
    is_due.set_active(due.is_some());
    match due {
        Some(due) => set_time(&due, due.hour(), due.minute()),
        None => set_time(&tomorrow, 9, 0),
    }
    let (soon_hour, soon_minute) = (in_an_hour.hour(), in_an_hour.minute());
    for (label, date, at_hour, at_minute) in [
        ("In 1 hour", in_an_hour, soon_hour, soon_minute),
        ("Tomorrow 09:00", tomorrow, 9, 0),
    ] {
        let button = gtk::Button::with_label(label);
        button.style_context().add_class("preset-btn");
        let (is_due, set_time) = (is_due.clone(), set_time.clone());
        button.connect_clicked(move |_| {
            is_due.set_active(true);
            set_time(&date, at_hour, at_minute);
        });
        due_row.pack_start(&button, false, false, 0);
    }

    let is_linked = gtk::CheckButton::new();
    if let Some(link) = &todo.source {
        let text = format!("Linked to {}", ShownAddress::new(&link.url).site());
        let label = gtk::Label::new(Some(&text));
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        // A long address does not widen the dialog.
        label.set_max_width_chars(1);
        is_linked.add(&label);
        is_linked.set_active(true);
        body.pack_start(&is_linked, false, false, 0);
    }

    let error_label = note("");
    error_label.style_context().remove_class("header-subtitle");
    error_label.style_context().add_class("error-banner");
    error_label.set_no_show_all(true);
    body.pack_start(&error_label, false, false, 0);

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    footer.set_margin_top(6);
    let delete_btn = gtk::Button::with_label("Delete");
    delete_btn.style_context().add_class("btn-danger");
    footer.pack_start(&delete_btn, false, false, 0);
    let save_btn = gtk::Button::with_label("Save changes");
    save_btn.style_context().add_class("btn-primary");
    footer.pack_end(&save_btn, false, false, 0);
    let cancel_btn = gtk::Button::with_label("Cancel");
    cancel_btn.style_context().add_class("btn-secondary");
    footer.pack_end(&cancel_btn, false, false, 0);
    body.pack_start(&footer, false, false, 0);

    title.connect_activate({
        let save_btn = save_btn.downgrade();
        move |_| {
            if let Some(button) = save_btn.upgrade() {
                button.clicked();
            }
        }
    });
    let close = {
        let dialog = dialog.downgrade();
        move || {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        }
    };
    cancel_btn.connect_clicked({
        let close = close.clone();
        move |_| close()
    });
    let finish = Rc::new({
        let error_label = error_label.clone();
        move |action: TodoDialogAction| match on_action(action) {
            Ok(()) => close(),
            Err(reason) => {
                error_label.set_text(&reason);
                error_label.show();
            }
        }
    });
    delete_btn.connect_clicked({
        let (dialog, finish, id) = (dialog.downgrade(), Rc::clone(&finish), todo.id);
        move |_| {
            let Some(dialog) = dialog.upgrade() else {
                return;
            };
            let finish = Rc::clone(&finish);
            let (title, message) = ("Delete this todo?", "This cannot be undone.");
            open_confirm_dialog(dialog.upcast_ref(), title, message, "Delete todo", move || {
                finish(TodoDialogAction::Delete(id));
            });
        }
    });
    save_btn.connect_clicked({
        let title = title.clone();
        move |_| {
            let Some(title) = clean_title(&title.text()) else {
                error_label.set_text("Enter a title.");
                error_label.show();
                return;
            };
            let (year, month, day) = calendar.date();
            // No day is selected after a click on the selected one.
            let date = (year as i32, month as i32 + 1, day.max(1) as i32);
            let due = due_text(date, hour.value_as_int(), minute.value_as_int());
            let list_id = list.active_id().and_then(|id| id.parse().ok()).unwrap_or(todo.list_id);
            finish(TodoDialogAction::Save(&Todo {
                title,
                list_id,
                due: is_due.is_active().then_some(due),
                source: todo.source.clone().filter(|_| is_linked.is_active()),
                ..todo.clone()
            }));
        }
    });

    dialog.show_all();
    dialog.present();
    title.grab_focus();
}

/// For more than one line. Tab leaves it.
pub fn text_field(text: &str, height: i32) -> (gtk::ScrolledWindow, gtk::TextView) {
    let field = gtk::TextView::new();
    field.set_accepts_tab(false);
    if let Some(buffer) = field.buffer() {
        buffer.set_text(text);
    }
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.set_min_content_height(height);
    scroll.style_context().add_class("code-field");
    scroll.add(&field);
    (scroll, field)
}

pub fn text_in(field: &gtk::TextView) -> String {
    let text = field.buffer().and_then(|buffer| {
        let (start, end) = buffer.bounds();
        buffer.text(&start, &end, true)
    });
    text.map(String::from).unwrap_or_default()
}

pub fn field_column(title: &str, field: &impl IsA<gtk::Widget>) -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let label = gtk::Label::new(Some(title));
    label.set_halign(gtk::Align::Start);
    label.style_context().add_class("field-label");
    label.set_mnemonic_widget(Some(field));
    column.pack_start(&label, false, false, 0);
    column
}

pub fn note(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_line_wrap(true);
    label.set_max_width_chars(60);
    label.style_context().add_class("header-subtitle");
    label
}

/// Lists the saved answers for what sites may use, each with a button that removes it from `kept`.
fn build_permission_list(kept: &Rc<RefCell<Vec<SitePermission>>>) -> gtk::Box {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let title = gtk::Label::new(Some("Site permissions"));
    title.set_halign(gtk::Align::Start);
    title.style_context().add_class("field-label");
    list.pack_start(&title, false, false, 0);
    let empty = note("Nothing saved. Sites ask before they use your camera, location or clipboard.");
    empty.set_no_show_all(true);
    empty.set_visible(kept.borrow().is_empty());
    list.pack_start(&empty, false, false, 0);

    for permission in kept.borrow().iter() {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let answer = if permission.allowed { "allowed" } else { "blocked" };
        let what = format!("{} {answer}", kind_label(permission.kind));
        let text = gtk::Label::new(Some(&format!("{what} for {}", permission.origin)));
        text.set_xalign(0.0);
        text.set_line_wrap(true);
        text.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
        text.set_max_width_chars(46);
        row.pack_start(&text, true, true, 0);
        let remove = gtk::Button::with_label("Remove");
        remove.set_tooltip_text(Some("Forget this answer and ask again"));
        remove.set_valign(gtk::Align::Center);
        remove.style_context().add_class("btn-secondary");
        let (kept, permission) = (Rc::clone(kept), permission.clone());
        let (row_weak, empty) = (row.downgrade(), empty.clone());
        remove.connect_clicked(move |_| {
            kept.borrow_mut().retain(|p| *p != permission);
            if let Some(row) = row_weak.upgrade() {
                row.hide();
            }
            empty.set_visible(kept.borrow().is_empty());
        });
        row.pack_end(&remove, false, false, 0);
        list.pack_start(&row, false, false, 0);
    }
    list
}

/// The second tab of the edit dialog.
struct OptionFields {
    page: gtk::Box,
    enabled: gtk::CheckButton,
    muted: gtk::CheckButton,
    notifications: gtk::CheckButton,
    show_unread_count: gtk::CheckButton,
    show_activity_dot: gtk::CheckButton,
    user_agent: gtk::Entry,
    custom_css: gtk::TextView,
    custom_js: gtk::TextView,
    permissions: Rc<RefCell<Vec<SitePermission>>>,
}

impl OptionFields {
    fn new(service: &ServiceItem) -> Self {
        let options = &service.options;
        let page = gtk::Box::new(gtk::Orientation::Vertical, 12);

        let checks = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let add_check = |label: &str, tooltip: &str, active: bool| {
            let check = gtk::CheckButton::with_label(label);
            check.set_tooltip_text(Some(tooltip));
            check.set_halign(gtk::Align::Start);
            check.set_active(active);
            checks.pack_start(&check, false, false, 0);
            check
        };
        let enabled = add_check(
            "Enabled",
            "A disabled service is not loaded. Its data and logins are kept.",
            options.enabled,
        );
        let muted = add_check("Mute audio", "Silence the sound of this service", service.muted);
        let notifications = add_check(
            "Allow notifications",
            "Let this service show desktop notifications",
            options.notifications,
        );
        let show_unread_count = add_check(
            "Show unread count",
            "Show how many messages are unread",
            options.show_unread_count,
        );
        let show_activity_dot = add_check(
            "Show activity dot",
            "Show a dot for new activity when there is no count to show",
            options.show_activity_dot,
        );
        page.pack_start(&checks, false, false, 0);

        let permissions = Rc::new(RefCell::new(options.permissions.clone()));
        page.pack_start(&build_permission_list(&permissions), false, false, 0);

        let user_agent = gtk::Entry::new();
        user_agent.set_placeholder_text(Some("Default"));
        user_agent.set_text(&options.user_agent);
        user_agent.set_tooltip_text(Some("How the browser names itself. Empty for the default."));
        let agent_column = field_column("User agent", &user_agent);
        agent_column.pack_start(&user_agent, false, false, 0);
        page.pack_start(&agent_column, false, false, 0);

        let add_code = |title: &str, tooltip: &str, code: &str, warning: Option<&str>| {
            let (scroll, text) = text_field(code, 76);
            text.set_monospace(true);
            text.set_tooltip_text(Some(tooltip));
            let column = field_column(title, &text);
            if let Some(warning) = warning {
                column.pack_start(&note(warning), false, false, 0);
            }
            column.pack_start(&scroll, false, false, 0);
            page.pack_start(&column, false, false, 0);
            text
        };
        let custom_css = add_code("Custom CSS", "Styles added to the page", &options.custom_css, None);
        let custom_js = add_code(
            "Custom JavaScript",
            "Runs after the page has loaded",
            &options.custom_js,
            Some(
                "Scripts can read everything on the page, including messages and what you type. \
                 Only paste code you trust.",
            ),
        );

        Self {
            page,
            enabled,
            muted,
            notifications,
            show_unread_count,
            show_activity_dot,
            user_agent,
            custom_css,
            custom_js,
            permissions,
        }
    }

    fn read(&self) -> ServiceOptions {
        ServiceOptions {
            enabled: self.enabled.is_active(),
            notifications: self.notifications.is_active(),
            show_unread_count: self.show_unread_count.is_active(),
            show_activity_dot: self.show_activity_dot.is_active(),
            user_agent: self.user_agent.text().to_string(),
            custom_css: text_in(&self.custom_css),
            custom_js: text_in(&self.custom_js),
            permissions: self.permissions.borrow().clone(),
            ..ServiceOptions::default()
        }
        .sanitized()
    }
}

fn pick_icon_file(button: &gtk::Button) -> Option<PathBuf> {
    let window = button.toplevel().and_then(|top| top.downcast::<gtk::Window>().ok());
    let chooser = gtk::FileChooserNative::new(
        Some("Choose an icon"),
        window.as_ref(),
        gtk::FileChooserAction::Open,
        Some("Choose"),
        Some("Cancel"),
    );
    let images = gtk::FileFilter::new();
    images.set_name(Some("PNG and SVG images"));
    images.add_mime_type("image/png");
    images.add_mime_type("image/svg+xml");
    chooser.add_filter(images);
    let accepted = chooser.run() == gtk::ResponseType::Accept;
    let path = chooser.filename().filter(|_| accepted);
    chooser.destroy();
    path
}

fn build_icon_field(
    current: Option<cairo::Surface>,
    change: &Rc<RefCell<IconChange>>,
    error_label: &gtk::Label,
) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let preview = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    preview.set_no_show_all(true);
    let choose = gtk::Button::with_label("Choose file…");
    choose.set_tooltip_text(Some("Choose a PNG or SVG file"));
    choose.style_context().add_class("btn-secondary");
    let remove = gtk::Button::with_label("Remove");
    remove.set_tooltip_text(Some("Use the icon of the website again"));
    remove.style_context().add_class("btn-secondary");

    let show_preview = {
        let preview = preview.clone();
        let remove = remove.clone();
        move |icon: Option<cairo::Surface>| {
            for child in preview.children() {
                preview.remove(&child);
            }
            remove.set_sensitive(icon.is_some());
            preview.set_visible(icon.is_some());
            if let Some(surface) = icon {
                let area = build_favicon_area(surface, 24);
                area.show();
                preview.pack_start(&area, false, false, 0);
            }
        }
    };
    show_preview(current);
    {
        let show_preview = show_preview.clone();
        let change = Rc::clone(change);
        let error_label = error_label.clone();
        choose.connect_clicked(move |button| {
            let Some(path) = pick_icon_file(button) else {
                return;
            };
            if let Some(icon) = read_icon_file(&path) {
                error_label.hide();
                show_preview(icon_surface(&icon));
                change.replace(IconChange::Set(icon));
            } else {
                error_label.set_text(ICON_FILE_HINT);
                error_label.show();
            }
        });
    }
    {
        let change = Rc::clone(change);
        remove.connect_clicked(move |_| {
            show_preview(None);
            change.replace(IconChange::Remove);
        });
    }
    row.pack_start(&preview, false, false, 0);
    row.pack_start(&choose, false, false, 0);
    row.pack_start(&remove, false, false, 0);

    let column = field_column("Icon", &choose);
    column.pack_start(&row, false, false, 0);
    column
}

pub fn open_service_dialog(
    parent: &gtk::ApplicationWindow,
    existing: Option<EditedService<'_>>,
    prefill_name: Option<&str>,
    prefill_url: Option<&str>,
    workspaces: &[Workspace],
    active_workspace_id: &str,
    on_done: impl Fn(ServiceDialogAction) + 'static,
) {
    let (existing, custom_icon) = match existing {
        Some(edited) => (Some(edited.service), edited.custom_icon),
        None => (None, None),
    };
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
    dialog.set_default_size(if is_edit { 520 } else { 640 }, -1);
    dialog.set_resizable(false);
    if parent.style_context().has_class("theme-dark") {
        dialog.style_context().add_class("theme-dark");
    }

    let content = dialog.content_area();
    let dialog_body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    dialog_body.style_context().add_class("dialog-body");
    content.pack_start(&dialog_body, true, true, 0);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let option_fields = existing.map(OptionFields::new);
    let pages = gtk::Stack::new();
    pages.add_titled(&body, "general", "General");
    if let Some(fields) = &option_fields {
        pages.add_titled(&fields.page, "options", "Options");
        let switcher = gtk::StackSwitcher::new();
        switcher.set_halign(gtk::Align::Center);
        switcher.set_stack(Some(&pages));
        dialog_body.pack_start(&switcher, false, false, 0);
    }
    // The whole dialog has to fit a window or screen that is 600 pixels high.
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_propagate_natural_height(true);
    scroll.set_max_content_height(if is_edit { 360 } else { 420 });
    scroll.add(&pages);
    dialog_body.pack_start(&scroll, true, true, 0);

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
    url_entry.set_placeholder_text(Some(URL_PLACEHOLDER));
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
        grid.set_min_children_per_line(4);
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
                if preset.is_self_hosted() {
                    let hint = format!("Address of your {} server", preset.name);
                    url_entry.set_placeholder_text(Some(&hint));
                    url_entry.grab_focus();
                } else {
                    url_entry.set_placeholder_text(Some(URL_PLACEHOLDER));
                }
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

    let error_label = gtk::Label::new(None);
    error_label.set_halign(gtk::Align::Start);
    error_label.set_xalign(0.0);
    error_label.set_line_wrap(true);
    error_label.style_context().add_class("error-banner");
    error_label.set_no_show_all(true);
    error_label.hide();
    dialog_body.pack_start(&error_label, false, false, 0);

    let icon_change = Rc::new(RefCell::new(IconChange::Keep));
    if is_edit {
        let icon_field = build_icon_field(custom_icon, &icon_change, &error_label);
        body.pack_start(&icon_field, false, false, 0);
    }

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
            let options = option_fields.as_ref().map(OptionFields::read).unwrap_or_default();
            if !options.user_agent.is_empty() && !accepts_user_agent(&options.user_agent) {
                error_label.set_text("This user agent is not valid. Leave it empty for the default.");
                error_label.show();
                return;
            }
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
            on_done(ServiceDialogAction::Save(Box::new(ServiceFormResult {
                name,
                url: normalized_url,
                workspace_id,
                color: selected_color.borrow().clone(),
                initials,
                muted: option_fields.as_ref().is_some_and(|fields| fields.muted.is_active()),
                options,
                icon: icon_change.take(),
            })));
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
    dialog_body.pack_start(&footer, false, false, 0);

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_hour_from_now_is_later_on_the_wall_clock_too() {
        let berlin = glib::TimeZone::from_identifier(Some("Europe/Berlin")).unwrap();
        for ((month, day, hour, minute), wall, later) in [
            ((12, 26, 22, 30), "23:30", "2026-12-27 00:30"),
            ((3, 29, 0, 30), "01:30", "2026-03-29 03:30"),
            ((10, 24, 23, 59), "01:59", "2026-10-25 02:59"),
            // Here the clock goes back within the hour.
            ((10, 25, 0, 0), "02:00", "2026-10-25 03:00"),
            ((10, 25, 0, 59), "02:59", "2026-10-25 03:59"),
            ((10, 25, 1, 0), "02:00", "2026-10-25 03:00"),
        ] {
            let now = glib::DateTime::from_utc(2026, month, day, hour, minute, 30.0).unwrap();
            let now = now.to_timezone(&berlin).unwrap();
            assert_eq!(now.format("%R").unwrap(), wall);
            assert_eq!(in_an_hour(&now).format("%F %R").unwrap(), later);
        }
    }
}
