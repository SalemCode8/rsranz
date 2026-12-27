use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use crate::domain::translation::{
    clean, has_own_address, is_ai, Language, Setup, Translation, CLAUDE_MODEL, LANGUAGES,
};
use crate::domain::types::{Provider, TranslationSettings};
use crate::ui::dialogs::{field_column, note, text_field, text_in};
use crate::ui::downloads::{set_shown, small_label};
use crate::ui::panel::{empty_note, error_note, set_name};
use crate::ui::snippets::wrap_text;

const SERVICES: [(&str, Option<Provider>); 5] = [
    ("None", None),
    ("LibreTranslate", Some(Provider::LibreTranslate)),
    ("DeepL", Some(Provider::DeepL)),
    ("Claude", Some(Provider::Anthropic)),
    ("Another AI service", Some(Provider::OpenAi)),
];

pub enum TranslationAction {
    SetUp,
    Language(&'static str),
    Translate(String),
}

/// The page of the side panel that translates a text.
pub struct TranslationPage {
    pub root: gtk::Box,
    /// Takes the place of all else until there is a service.
    missing: gtk::Box,
    set_up_btn: gtk::Button,
    form: gtk::Box,
    text: gtk::TextView,
    languages: gtk::ComboBoxText,
    language: Rc<Cell<&'static str>>,
    translate_btn: gtk::Button,
    cancel_btn: gtk::Button,
    spinner: gtk::Spinner,
    destination: gtk::Label,
    notice: gtk::Label,
    result_area: gtk::Box,
    result: gtk::TextView,
    about: gtk::Label,
    job: RefCell<Option<glib::JoinHandle<()>>>,
    turn: Cell<u32>,
}

fn pill_button(label: &str) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.style_context().add_class("pill-btn");
    button
}

impl TranslationPage {
    pub fn new(on_action: impl Fn(TranslationAction) + 'static) -> Rc<Self> {
        let on_action = Rc::new(on_action);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);

        let missing = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let hint = "Choose one in the settings, such as DeepL or a server of your own. \
                    Your text only goes there when you choose Translate.";
        let missing_note = empty_note("No translation service yet", hint);
        missing_note.show();
        missing.pack_start(&missing_note, false, false, 0);
        let set_up_btn = pill_button("Set up");
        set_up_btn.set_halign(gtk::Align::Start);
        set_up_btn.set_margin_start(12);
        set_up_btn.connect_clicked({
            let on_action = Rc::clone(&on_action);
            move |_| on_action(TranslationAction::SetUp)
        });
        missing.pack_start(&set_up_btn, false, false, 0);
        missing.show_all();
        set_shown(&missing, false);
        root.pack_start(&missing, false, false, 0);

        let form = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let bar = gtk::Box::new(gtk::Orientation::Vertical, 8);
        bar.style_context().add_class("panel-bar");
        let (scroll, text) = text_field("", 110);
        set_name(&text, "Text to translate");
        bar.pack_start(&scroll, false, false, 0);

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let languages = gtk::ComboBoxText::new();
        for (_, name) in LANGUAGES {
            languages.append_text(name);
        }
        for cell in languages.cells() {
            // Lets the list be as narrow as the panel.
            cell.set_property("ellipsize", pango::EllipsizeMode::End);
        }
        set_name(&languages, "Translate into");
        languages.set_tooltip_text(Some("Translate into"));
        row.pack_start(&languages, true, true, 0);
        let spinner = gtk::Spinner::new();
        set_shown(&spinner, false);
        row.pack_start(&spinner, false, false, 0);
        let translate_btn = pill_button("Translate");
        translate_btn.set_tooltip_text(Some("Translate (Ctrl+Enter)"));
        translate_btn.set_sensitive(false);
        row.pack_start(&translate_btn, false, false, 0);
        let cancel_btn = pill_button("Cancel");
        cancel_btn.show_all();
        set_shown(&cancel_btn, false);
        row.pack_start(&cancel_btn, false, false, 0);
        bar.pack_start(&row, false, false, 0);
        let destination = small_label("");
        bar.pack_start(&destination, false, false, 0);
        form.pack_start(&bar, false, false, 0);

        let notice = error_note();
        form.pack_start(&notice, false, false, 0);

        let result_area = gtk::Box::new(gtk::Orientation::Vertical, 8);
        result_area.style_context().add_class("panel-result");
        let (scroll, result) = text_field("", 60);
        result.set_editable(false);
        set_name(&result, "Translation");
        result_area.pack_start(&scroll, true, true, 0);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let about = small_label("");
        row.pack_start(&about, true, true, 0);
        let copy_btn = pill_button("Copy");
        copy_btn.set_valign(gtk::Align::Start);
        copy_btn.connect_clicked({
            let result = result.downgrade();
            move |_| {
                if let Some(result) = result.upgrade() {
                    gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(&text_in(&result));
                }
            }
        });
        row.pack_end(&copy_btn, false, false, 0);
        result_area.pack_start(&row, false, false, 0);
        result_area.show_all();
        set_shown(&result_area, false);
        form.pack_start(&result_area, true, true, 0);
        form.show_all();
        set_shown(&form, false);
        root.pack_start(&form, true, true, 0);
        root.show_all();

        let language = Rc::new(Cell::new(""));
        languages.connect_changed({
            let (on_action, language) = (Rc::clone(&on_action), Rc::clone(&language));
            move |languages| {
                let chosen = languages.active().and_then(|index| LANGUAGES.get(index as usize));
                // `show` also gets here, with the language that is already in effect.
                let Some((code, _)) = chosen.filter(|(code, _)| *code != language.get()) else {
                    return;
                };
                language.set(code);
                on_action(TranslationAction::Language(code));
            }
        });

        let page = Rc::new(Self {
            root,
            missing,
            set_up_btn,
            form,
            text,
            languages,
            language,
            translate_btn,
            cancel_btn,
            spinner,
            destination,
            notice,
            result_area,
            result,
            about,
            job: RefCell::default(),
            turn: Cell::default(),
        });
        let run = {
            let page = Rc::downgrade(&page);
            move |action: &dyn Fn(&Self)| {
                if let Some(page) = page.upgrade() {
                    action(&page);
                }
            }
        };
        if let Some(buffer) = page.text.buffer() {
            let run = run.clone();
            buffer.connect_changed(move |_| {
                run(&|page| {
                    wrap_text(&page.text);
                    page.show_job(page.is_busy());
                });
            });
        }
        page.cancel_btn.connect_clicked({
            let run = run.clone();
            move |_| run(&Self::cancel)
        });
        let translate = move || {
            run(&|page| {
                if page.translate_btn.get_sensitive() {
                    on_action(TranslationAction::Translate(text_in(&page.text)));
                }
            });
        };
        page.text.connect_key_press_event({
            let translate = translate.clone();
            move |_, event| {
                use gdk::keys::constants::{KP_Enter, Return};
                let is_enter = [Return, KP_Enter].contains(&event.keyval());
                if !is_enter || !event.state().contains(gdk::ModifierType::CONTROL_MASK) {
                    return glib::Propagation::Proceed;
                }
                translate();
                glib::Propagation::Stop
            }
        });
        page.translate_btn.connect_clicked(move |_| translate());
        page
    }

    /// `destination` is the server that gets the text, if a service is set up.
    pub fn show(&self, destination: Option<&str>, (code, _): Language) {
        let window = self.root.toplevel().and_downcast::<gtk::Window>();
        let focus = window.and_then(|window| window.focused_widget());
        let had_keyboard = focus.is_some_and(|focus| focus.is_ancestor(&self.root));
        let is_other = self.form.is_visible() != destination.is_some();
        self.missing.set_visible(destination.is_none());
        self.form.set_visible(destination.is_some());
        if had_keyboard && is_other {
            self.take_keyboard();
        }
        let destination = destination.unwrap_or_default();
        self.destination.set_text(&format!("Sends the text to {destination}"));
        self.language.set(code);
        let index = LANGUAGES.iter().position(|(known, _)| *known == code);
        self.languages.set_active(index.map(|index| index as u32));
    }

    pub fn take_keyboard(&self) {
        if self.form.is_visible() {
            self.text.grab_focus();
        } else {
            self.set_up_btn.grab_focus();
        }
    }

    /// Shows what went wrong, until the next translation.
    pub fn say(&self, text: Option<&str>) {
        self.notice.set_text(text.unwrap_or_default());
        self.notice.set_visible(text.is_some());
    }

    fn is_busy(&self) -> bool {
        self.job.borrow().is_some()
    }

    /// Starts something that takes the place of all before it, and returns its number.
    pub fn next_turn(&self) -> u32 {
        self.turn.set(self.turn.get() + 1);
        self.turn.get()
    }

    pub fn is_turn(&self, turn: u32) -> bool {
        self.turn.get() == turn
    }

    /// Puts the text of a page in place of all that is there. `note` tells why it is not sent.
    pub fn fill(&self, text: &str, note: Option<&str>) {
        self.cancel();
        self.say(note);
        self.result_area.hide();
        if let Some(buffer) = self.text.buffer() {
            buffer.set_text(text);
            buffer.place_cursor(&buffer.start_iter());
        }
    }

    /// `job` ends with `finish`.
    pub fn start(&self, job: glib::JoinHandle<()>) {
        self.cancel();
        self.next_turn();
        self.job.replace(Some(job));
        self.say(None);
        self.result_area.hide();
        self.show_job(true);
    }

    pub fn cancel(&self) {
        // The handle keeps the connection open until it is dropped as well.
        if let Some(job) = self.job.take() {
            job.abort();
        }
        self.show_job(false);
    }

    pub fn finish(&self, result: Result<Translation, String>, is_ai: bool) {
        self.job.take();
        self.show_job(false);
        match result {
            Ok(translation) => {
                if let Some(buffer) = self.result.buffer() {
                    buffer.set_text(&translation.text);
                }
                wrap_text(&self.result);
                let warning = "Made by an AI model from text that others wrote. It can be wrong.";
                let from = translation.detected.map(|name| format!("Translated from {name}."));
                let about = if is_ai { Some(warning.to_string()) } else { from };
                self.about.set_text(&about.unwrap_or_default());
                self.result_area.show();
            }
            Err(reason) => self.say(Some(&reason)),
        }
    }

    fn show_job(&self, is_busy: bool) {
        let had_keyboard = self.translate_btn.is_focus() || self.cancel_btn.is_focus();
        self.cancel_btn.set_visible(is_busy);
        self.spinner.set_visible(is_busy);
        self.spinner.set_active(is_busy);
        let has_text = !text_in(&self.text).trim().is_empty();
        self.translate_btn.set_visible(!is_busy);
        self.translate_btn.set_sensitive(!is_busy && has_text);
        if had_keyboard && is_busy {
            self.cancel_btn.grab_focus();
        } else if had_keyboard && has_text {
            self.translate_btn.grab_focus();
        } else if had_keyboard {
            self.text.grab_focus();
        }
    }
}

pub enum SetupAction {
    Save(Setup),
    ForgetKey,
}

/// The page of the settings for the service that translates.
pub struct SetupPage {
    pub root: gtk::Box,
    /// The one with a saved key.
    known: Cell<Option<Provider>>,
    services: gtk::ComboBoxText,
    address: gtk::Entry,
    model: gtk::Entry,
    key: gtk::Entry,
    columns: [gtk::Box; 3],
    hint: gtk::Label,
    notice: gtk::Label,
    saved: gtk::Label,
    save_btn: gtk::Button,
    forget_btn: gtk::Button,
}

impl SetupPage {
    pub fn new(
        settings: &TranslationSettings,
        on_action: impl Fn(&Rc<Self>, SetupAction) + 'static,
    ) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
        // The pages of the dialog cut off what is outside, such as the ring around an entry.
        root.set_border_width(2);
        let services = gtk::ComboBoxText::new();
        let [address, model, key] = std::array::from_fn(|_| gtk::Entry::new());
        for (name, _) in SERVICES {
            services.append_text(name);
        }
        key.set_visibility(false);
        key.set_input_purpose(gtk::InputPurpose::Password);
        let column = |title: &str, field: &gtk::Widget| {
            let column = field_column(title, field);
            column.pack_start(field, false, false, 0);
            root.pack_start(&column, false, false, 0);
            column
        };
        column("Translate text with", services.upcast_ref());
        let hint = note("");
        root.pack_start(&hint, false, false, 0);
        let columns = [
            column("Address of the server", address.upcast_ref()),
            column("Model", model.upcast_ref()),
            column("Key", key.upcast_ref()),
        ];
        for column in &columns {
            column.show_all();
            set_shown(column, false);
        }

        let notice = note("");
        notice.style_context().remove_class("header-subtitle");
        notice.style_context().add_class("error-banner");
        set_shown(&notice, false);
        root.pack_start(&notice, false, false, 0);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let save_btn = gtk::Button::with_label("Save");
        save_btn.style_context().add_class("btn-primary");
        row.pack_start(&save_btn, false, false, 0);
        let forget_btn = gtk::Button::with_label("Forget the key");
        forget_btn.style_context().add_class("btn-secondary");
        set_shown(&forget_btn, false);
        row.pack_start(&forget_btn, false, false, 0);
        let saved = small_label("Saved");
        set_shown(&saved, false);
        row.pack_start(&saved, true, true, 0);
        root.pack_start(&row, false, false, 0);

        let page = Rc::new(Self {
            root,
            known: Cell::default(),
            services,
            address,
            model,
            key,
            columns,
            hint,
            notice,
            saved,
            save_btn,
            forget_btn,
        });
        page.show(settings);
        page.services.connect_changed({
            let page = Rc::clone(&page);
            move |_| {
                // It would go to the server of the other service.
                page.key.set_text("");
                page.show_fields();
            }
        });
        for entry in [&page.address, &page.model, &page.key] {
            let save_btn = page.save_btn.clone();
            entry.connect_activate(move |_| save_btn.clicked());
        }
        // These end with the dialog, and with them their page.
        let on_action = Rc::new(on_action);
        page.save_btn.connect_clicked({
            let (page, on_action) = (Rc::clone(&page), Rc::clone(&on_action));
            move |_| {
                page.wait();
                on_action(&page, SetupAction::Save(page.setup()));
            }
        });
        page.forget_btn.connect_clicked({
            let page = Rc::clone(&page);
            move |_| {
                page.wait();
                on_action(&page, SetupAction::ForgetKey);
            }
        });
        page
    }

    fn provider(&self) -> Option<Provider> {
        let index = self.services.active()? as usize;
        SERVICES.get(index)?.1
    }

    fn setup(&self) -> Setup {
        let [address, model, key] =
            [&self.address, &self.model, &self.key].map(|entry| entry.text().to_string());
        Setup { provider: self.provider(), address, model, key }
    }

    fn show(&self, settings: &TranslationSettings) {
        let index = SERVICES.iter().position(|(_, provider)| *provider == settings.provider);
        self.services.set_active(index.map(|index| index as u32));
        if settings.provider.is_some_and(has_own_address) {
            self.address.set_text(&clean(&settings.address));
        }
        self.model.set_text(&clean(&settings.model));
        self.key.set_text("");
        self.known.set(settings.provider.filter(|_| settings.has_key));
        self.show_fields();
    }

    /// The fields that the chosen service needs.
    fn show_fields(&self) {
        let provider = self.provider();
        let needs_model = provider.is_some_and(is_ai);
        let needed = [provider.is_some_and(has_own_address), needs_model, provider.is_some()];
        for (column, is_needed) in self.columns.iter().zip(needed) {
            column.set_visible(is_needed);
        }
        let has_key = provider.is_some() && provider == self.known.get();
        self.key.set_placeholder_text(has_key.then_some("Saved. Enter another one to replace it"));
        self.forget_btn.set_visible(has_key);
        let is_empty = self.model.text().is_empty();
        if provider == Some(Provider::Anthropic) && is_empty {
            self.model.set_text(CLAUDE_MODEL);
        } else if provider == Some(Provider::OpenAi) && self.model.text() == CLAUDE_MODEL {
            self.model.set_text("");
        }
        let (hint, example) = match provider {
            None => ("The side panel then has no translation. A saved key is deleted.", ""),
            Some(Provider::LibreTranslate) => (
                "An open service. Use a server of your own, or one that you trust. Many need no key.",
                "https://translate.example.com",
            ),
            Some(Provider::DeepL) => (
                "The key of a free account ends with :fx. DeepL can use the texts of free accounts to \
                 train its models.",
                "",
            ),
            Some(Provider::Anthropic) => (
                "Each translation costs money. Claude Opus 5.6 only works for accounts whose texts \
                 Anthropic keeps for 30 days.",
                "",
            ),
            Some(Provider::OpenAi) => (
                "A server that takes the same requests as OpenAI, such as Ollama on this computer. \
                 Others can charge you for each translation.",
                "http://localhost:11434/v1",
            ),
        };
        self.hint.set_text(hint);
        self.address.set_placeholder_text(Some(example));
        self.saved.hide();
        self.notice.hide();
    }

    /// The password store can ask the user first.
    fn wait(&self) {
        self.root.set_sensitive(false);
        self.saved.hide();
        self.notice.hide();
    }

    /// `settings` are those that are now in effect.
    pub fn finish(&self, settings: &TranslationSettings, result: Result<(), String>) {
        self.root.set_sensitive(true);
        // It lost the keyboard while the page waited.
        self.save_btn.grab_focus();
        match result {
            Ok(()) => {
                self.show(settings);
                self.saved.show();
            }
            Err(reason) => {
                self.notice.set_text(&reason);
                self.notice.show();
            }
        }
    }
}
