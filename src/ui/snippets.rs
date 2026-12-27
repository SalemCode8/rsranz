use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gtk::prelude::*;
use gtk::{glib, pango};

use crate::domain::snippets::{check, Snippet};
use crate::domain::state::new_id;
use crate::domain::todos::MAX_TITLE;
use crate::ui::dialogs::{field_column, note, open_confirm_dialog, text_field, text_in};
use crate::ui::downloads::small_label;
use crate::ui::icons::{icon_row_button, Icon};
use crate::ui::panel::{empty_note, error_note, list_scroller, set_name};
use crate::ui::todos::double_click_time;

const MAX_WORD: usize = 5000;

pub enum SnippetAction {
    New,
    Edit(String),
    Insert(String),
}

struct Row {
    id: String,
    button: gtk::Button,
}

/// The page of the side panel with the snippets.
pub struct SnippetsPage {
    pub root: gtk::Box,
    new_btn: gtk::Button,
    empty: gtk::Box,
    list: gtk::Box,
    adjustment: gtk::Adjustment,
    notice: gtk::Label,
    /// What the rows show.
    shown: RefCell<Vec<Snippet>>,
    rows: RefCell<Vec<Row>>,
    page_name: Rc<dyn Fn() -> Option<String>>,
    on_action: Rc<dyn Fn(SnippetAction)>,
}

fn one_line_label(text: &str) -> gtk::Label {
    let label = small_label(text);
    label.set_line_wrap(false);
    label.set_ellipsize(pango::EllipsizeMode::End);
    label
}

impl SnippetsPage {
    /// `page_name` is that of the web page that gets the text.
    pub fn new(
        page_name: impl Fn() -> Option<String> + 'static,
        on_action: impl Fn(SnippetAction) + 'static,
    ) -> Self {
        let on_action: Rc<dyn Fn(SnippetAction)> = Rc::new(on_action);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);

        let bar = gtk::Box::new(gtk::Orientation::Vertical, 8);
        bar.style_context().add_class("panel-bar");
        let new_btn = icon_row_button(Icon::Plus, 14, "New snippet");
        new_btn.style_context().add_class("pill-btn");
        new_btn.connect_clicked({
            let on_action = Rc::clone(&on_action);
            move |_| on_action(SnippetAction::New)
        });
        bar.pack_start(&new_btn, false, false, 0);
        root.pack_start(&bar, false, false, 0);

        let notice = error_note();
        // At the bottom it does not move the rows.
        root.pack_end(&notice, false, false, 0);
        let hint = "Save a text here that you often need. \
                    To insert it into a page, press Ctrl+K and type /.";
        let empty = empty_note("No snippets yet", hint);
        root.pack_start(&empty, false, false, 0);

        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let scrolled = list_scroller(&list);
        let adjustment = scrolled.vadjustment();
        root.pack_start(&scrolled, true, true, 0);
        root.show_all();
        Self {
            root,
            new_btn,
            empty,
            list,
            adjustment,
            notice,
            shown: RefCell::default(),
            rows: RefCell::default(),
            page_name: Rc::new(page_name),
            on_action,
        }
    }

    /// Shows what went wrong, until the next action.
    pub fn say(&self, text: Option<&str>) {
        self.notice.set_text(text.unwrap_or_default());
        self.notice.set_visible(text.is_some());
    }

    /// Takes back what `turn_off` did.
    pub fn turn_on(&self) {
        if !self.new_btn.get_sensitive() {
            self.new_btn.set_sensitive(true);
            self.say(None);
        }
    }

    /// Without the file with the snippets there is only the reason.
    pub fn turn_off(&self, reason: &str) {
        self.show(Vec::new());
        self.empty.hide();
        self.new_btn.set_sensitive(false);
        self.say(Some(reason));
    }

    pub fn show(&self, snippets: Vec<Snippet>) {
        self.empty.set_visible(snippets.is_empty());
        if *self.shown.borrow() == snippets {
            return;
        }
        let focused = self.focused_row();
        for row in self.list.children() {
            self.list.remove(&row);
        }
        let rows = snippets.iter().map(|snippet| self.add_row(snippet)).collect();
        self.rows.replace(rows);
        self.shown.replace(snippets);
        if let Some(id) = focused {
            let rows = self.rows.borrow();
            let same = rows.iter().find(|row| row.id == id).map(|row| row.button.clone());
            drop(rows);
            // The new row has no place yet that could be scrolled to.
            let place = self.adjustment.value();
            same.as_ref().unwrap_or(&self.new_btn).grab_focus();
            self.adjustment.set_value(place);
        }
    }

    fn add_row(&self, snippet: &Snippet) -> Row {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.style_context().add_class("panel-row");
        let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let name = one_line_label(&snippet.name);
        name.style_context().remove_class("header-subtitle");
        texts.pack_start(&name, false, false, 0);
        texts.pack_start(&one_line_label(&snippet.first_line()), false, false, 0);
        let button = gtk::Button::new();
        button.style_context().add_class("panel-row-title");
        button.set_tooltip_text(Some("Edit this snippet"));
        set_name(&button, &snippet.name);
        button.add(&texts);
        button.connect_clicked({
            let (on_action, id) = (Rc::clone(&self.on_action), snippet.id.clone());
            move |_| on_action(SnippetAction::Edit(id.clone()))
        });
        row.pack_start(&button, true, true, 0);
        row.pack_start(&self.insert_button(snippet), false, false, 0);
        row.show_all();
        self.list.pack_start(&row, false, false, 0);
        Row { id: snippet.id.clone(), button }
    }

    fn insert_button(&self, snippet: &Snippet) -> gtk::Button {
        let button = gtk::Button::with_label("Insert");
        button.set_valign(gtk::Align::Center);
        button.style_context().add_class("pill-btn");
        set_name(&button, &format!("Insert {}", snippet.name));
        button.set_has_tooltip(true);
        button.connect_query_tooltip({
            let page_name = Rc::clone(&self.page_name);
            move |_, _, _, _, tooltip| {
                let text = match page_name() {
                    Some(name) => format!("Insert into {name}"),
                    None => "There is no web page to insert it into".to_string(),
                };
                tooltip.set_text(Some(&text));
                true
            }
        });
        let clicked_at = Cell::new(None::<Instant>);
        button.connect_clicked({
            let (on_action, id) = (Rc::clone(&self.on_action), snippet.id.clone());
            move |_| {
                let before = clicked_at.replace(Some(Instant::now()));
                if !before.is_some_and(|before| before.elapsed() < double_click_time()) {
                    on_action(SnippetAction::Insert(id.clone()));
                }
            }
        });
        button
    }

    /// The snippet whose row has the keyboard.
    fn focused_row(&self) -> Option<String> {
        let window = self.root.toplevel()?.downcast::<gtk::Window>().ok()?;
        let focused = window.focused_widget()?;
        let rows = self.rows.borrow();
        let row = rows.iter().find(|row| *row.button.upcast_ref::<gtk::Widget>() == focused)?;
        Some(row.id.clone())
    }
}

fn new_dialog(parent: &gtk::Window, title: &str) -> (gtk::Dialog, gtk::Box) {
    let dialog = gtk::Dialog::with_buttons(
        Some(title),
        Some(parent),
        gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
        &[],
    );
    dialog.set_default_size(440, -1);
    dialog.set_resizable(false);
    if parent.style_context().has_class("theme-dark") {
        dialog.style_context().add_class("theme-dark");
    }
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.style_context().add_class("dialog-body");
    dialog.content_area().add(&body);
    (dialog, body)
}

/// Between words, unless there is a very long one, such as an image in an address. GTK would then need
/// about a second for each key.
pub fn wrap_text(text: &gtk::TextView) {
    let has_long_word = text_in(text).split_whitespace().any(|word| word.len() > MAX_WORD);
    let mode = if has_long_word { gtk::WrapMode::Char } else { gtk::WrapMode::WordChar };
    text.set_wrap_mode(mode);
}

pub enum SnippetDialogAction<'a> {
    Save(&'a Snippet),
    Delete(&'a str),
}

/// For a new one, or for the one that is given. The dialog stays open with the reason if `on_action`
/// fails.
pub fn open_snippet_dialog(
    parent: &gtk::Window,
    snippet: Option<Snippet>,
    on_action: impl Fn(SnippetDialogAction) -> Result<(), String> + 'static,
) {
    let is_new = snippet.is_none();
    let (dialog, body) = new_dialog(parent, if is_new { "New snippet" } else { "Edit snippet" });
    let snippet = snippet
        .unwrap_or_else(|| Snippet { id: new_id(), name: String::new(), body: String::new() });

    let name = gtk::Entry::new();
    name.set_max_length(MAX_TITLE as i32);
    name.set_text(&snippet.name);
    let column = field_column("Name", &name);
    column.pack_start(&name, false, false, 0);
    body.pack_start(&column, false, false, 0);

    let (scroll, text) = text_field(&snippet.body, 150);
    wrap_text(&text);
    if let Some(buffer) = text.buffer() {
        let text = text.downgrade();
        buffer.connect_changed(move |_| {
            if let Some(text) = text.upgrade() {
                wrap_text(&text);
            }
        });
    }
    let column = field_column("Text", &text);
    column.pack_start(&scroll, false, false, 0);
    let help = "{{date}} and {{clipboard}} fill themselves in. \
                For any other name, such as {{customer}}, you are asked each time.";
    column.pack_start(&note(help), false, false, 0);
    body.pack_start(&column, false, false, 0);

    let error_label = note("");
    error_label.style_context().remove_class("header-subtitle");
    error_label.style_context().add_class("error-banner");
    error_label.set_no_show_all(true);
    body.pack_start(&error_label, false, false, 0);

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    footer.set_margin_top(6);
    let save_btn = gtk::Button::with_label(if is_new { "Save snippet" } else { "Save changes" });
    save_btn.style_context().add_class("btn-primary");
    footer.pack_end(&save_btn, false, false, 0);
    let cancel_btn = gtk::Button::with_label("Cancel");
    cancel_btn.style_context().add_class("btn-secondary");
    footer.pack_end(&cancel_btn, false, false, 0);

    name.connect_activate({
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
        move |action: Result<SnippetDialogAction, String>| match action.and_then(&on_action) {
            Ok(()) => close(),
            Err(reason) => {
                error_label.set_text(&reason);
                error_label.show();
            }
        }
    });
    if !is_new {
        let delete_btn = gtk::Button::with_label("Delete");
        delete_btn.style_context().add_class("btn-danger");
        footer.pack_start(&delete_btn, false, false, 0);
        let (dialog, finish) = (dialog.downgrade(), Rc::clone(&finish));
        let (id, title) = (snippet.id.clone(), format!("Delete {}?", snippet.name));
        delete_btn.connect_clicked(move |_| {
            let Some(dialog) = dialog.upgrade() else {
                return;
            };
            let (finish, id) = (Rc::clone(&finish), id.clone());
            let message = "This cannot be undone.";
            open_confirm_dialog(dialog.upcast_ref(), &title, message, "Delete snippet", move || {
                finish(Ok(SnippetDialogAction::Delete(&id)));
            });
        });
    }
    save_btn.connect_clicked({
        let name = name.clone();
        move |_| match check(&name.text(), &text_in(&text)) {
            Ok((name, body)) => {
                let snippet = Snippet { id: snippet.id.clone(), name, body };
                finish(Ok(SnippetDialogAction::Save(&snippet)));
            }
            Err(reason) => finish(Err(reason)),
        }
    });
    body.pack_start(&footer, false, false, 0);

    dialog.show_all();
    dialog.present();
    name.grab_focus();
}

/// Asks for what a snippet leaves open.
pub fn open_fill_dialog(
    parent: &gtk::Window,
    title: &str,
    questions: &[String],
    on_done: impl FnOnce(Vec<(String, String)>) + 'static,
) {
    let (dialog, body) = new_dialog(parent, title);
    let fields = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let scrolled = list_scroller(&fields);
    scrolled.set_propagate_natural_height(true);
    scrolled.set_max_content_height(360);
    body.pack_start(&scrolled, false, false, 0);

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    footer.set_margin_top(6);
    let insert_btn = gtk::Button::with_label("Insert");
    insert_btn.style_context().add_class("btn-primary");
    footer.pack_end(&insert_btn, false, false, 0);
    let cancel_btn = gtk::Button::with_label("Cancel");
    cancel_btn.style_context().add_class("btn-secondary");
    footer.pack_end(&cancel_btn, false, false, 0);
    body.pack_start(&footer, false, false, 0);

    let mut entries = Vec::new();
    for question in questions {
        let entry = gtk::Entry::new();
        let insert_btn = insert_btn.downgrade();
        entry.connect_activate(move |_| {
            if let Some(button) = insert_btn.upgrade() {
                button.clicked();
            }
        });
        let column = field_column(question, &entry);
        column.pack_start(&entry, false, false, 0);
        fields.pack_start(&column, false, false, 0);
        entries.push((question.clone(), entry));
    }
    for button in [&insert_btn, &cancel_btn] {
        let dialog = dialog.downgrade();
        button.connect_clicked(move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        });
    }
    let first = entries.first().map(|(_, entry)| entry.clone());
    let on_done = Cell::new(Some(on_done));
    insert_btn.connect_clicked(move |_| {
        let Some(on_done) = on_done.take() else {
            return;
        };
        let answer = |(name, entry): &(String, gtk::Entry)| (name.clone(), entry.text().into());
        let answers = entries.iter().map(answer).collect();
        // The page can only take the keyboard when the dialog is closed.
        glib::idle_add_local_once(move || on_done(answers));
    });

    dialog.show_all();
    dialog.present();
    if let Some(first) = first {
        first.grab_focus();
    }
}
