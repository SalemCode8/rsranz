use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use webkit2gtk::{
    ContextMenuExt, ContextMenuItem, EditorStateExt, HitTestResultExt, WebView, WebViewExt,
};

use super::AppController;
use crate::domain::translation::{
    answer, destination, is_ai, key_name, language, request, selection, service_name, Language,
    Selection, Setup, Translation, TranslationError, MAX_CHARS,
};
use crate::domain::types::{PanelPage, TranslationSettings};
use crate::platform::http;
use crate::platform::secrets::{SecretError, SecretStore};
use crate::ui::translation::{SetupAction, SetupPage, TranslationAction};

/// An AI model on this computer can be slow.
const TIME_LIMIT: Duration = Duration::from_secs(120);
const MAX_ANSWER: usize = 1024 * 1024;
/// How long a page may take to give what is selected.
const MAX_READ: Duration = Duration::from_secs(2);
/// A bit more than the 5 s after which WebKit itself ends the "user activation" of a page.
const MAX_ACTIVATION: Duration = Duration::from_secs(6);

/// The page cannot change what the names in it mean.
const SCRIPT_WORLD: &str = "switchboard";
/// The selection is in the frame or component with the keyboard. An error, such as for a frame of
/// another site, would go to the `onerror` of the page.
const READ_SELECTION: &str = "
    (function read(view) {
        try {
            let field = view.document.activeElement;
            while (field?.shadowRoot) field = field.shadowRoot.activeElement;
            if (field?.contentWindow) return read(field.contentWindow);
            return view.getSelection().toString();
        } catch {
            return '';
        }
    })(window)";

fn chosen_language(settings: &TranslationSettings) -> Language {
    language(&settings.language, &glib::language_names())
}

/// Empty if it cannot be read.
async fn selected_text(view: &WebView) -> String {
    // The longest characters count twice.
    let script = format!("{READ_SELECTION}.slice(0, {})", 2 * MAX_CHARS + 2);
    let read = view.run_javascript_in_world_future(&script, SCRIPT_WORLD);
    let result = glib::future_with_timeout(MAX_READ, read).await;
    let value = result.ok().and_then(Result::ok).and_then(|result| result.js_value());
    value.map(|value| value.to_string()).unwrap_or_default()
}

/// Lets the user translate a selection from the menu of the page.
pub(super) fn connect_view(ctrl: &Weak<RefCell<AppController>>, view: &WebView) {
    view.connect_event({
        let ctrl = ctrl.clone();
        move |view, event| {
            use gdk::EventType::{ButtonPress, KeyPress, TouchBegin};
            let is_press = matches!(event.event_type(), ButtonPress | KeyPress | TouchBegin);
            if let Some(ctrl) = ctrl.upgrade().filter(|_| is_press) {
                if let Ok(c) = ctrl.try_borrow() {
                    c.pressed_page.replace(Some((view.downgrade(), Instant::now())));
                }
            }
            glib::Propagation::Proceed
        }
    });
    let ctrl = ctrl.clone();
    view.connect_context_menu(move |view, menu, _, hit| {
        let service = ctrl.upgrade().filter(|_| hit.context_is_selection()).and_then(|ctrl| {
            let ctrl = ctrl.try_borrow().ok()?;
            ctrl.prepare_translation(view)
        });
        if let Some(service) = service {
            let action = gio::SimpleAction::new("translate-selection", None);
            let (ctrl, view) = (ctrl.clone(), view.downgrade());
            action.connect_activate(move |_, _| {
                if let Some((ctrl, view)) = ctrl.upgrade().zip(view.upgrade()) {
                    AppController::translate_selection(&ctrl, &view);
                }
            });
            // A single one would mark the next letter as the key of the item.
            let label = format!("Translate selection with {service}").replace('_', "__");
            menu.append(&ContextMenuItem::new_separator());
            menu.append(&ContextMenuItem::from_gaction(&action, &label, None));
        }
        false
    });
}

impl AppController {
    /// The service for what is selected in the page. `None` if there is no text or no service.
    pub(super) fn prepare_translation(&self, view: &WebView) -> Option<String> {
        let service = service_name(&self.state.settings.translation)?;
        // WebKit does not allow it in a password field.
        view.editor_state().filter(EditorStateExt::is_copy_available)?;
        // Every script ends the "user activation" of a page early, which the page can see. After this
        // one, it does not see the one that reads. Any other page would get an activation by it.
        let is_active = self.pressed_page.borrow().as_ref().is_some_and(|(page, since)| {
            page.upgrade().as_ref() == Some(view) && since.elapsed() < MAX_ACTIVATION
        });
        if is_active {
            view.run_javascript_in_world("", SCRIPT_WORLD, gio::Cancellable::NONE, |_| ());
        }
        Some(service)
    }

    /// Sends what is selected in the page, and shows it in the panel.
    pub(super) fn translate_selection(ctrl: &Rc<RefCell<Self>>, view: &WebView) {
        let (ctrl, view) = (Rc::clone(ctrl), view.clone());
        let page = Rc::clone(&ctrl.borrow().translation);
        let turn = page.next_turn();
        glib::spawn_future_local(async move {
            // Before the panel opens. A page can drop its selection when it loses the keyboard or gets
            // narrower.
            let selected = selection(&selected_text(&view).await);
            if !page.is_turn(turn) {
                return;
            }
            Self::open_panel(&ctrl, PanelPage::Translate);
            let Some(Selection { text, is_cut }) = selected else {
                let hint = "Switchboard cannot read the selection here. Copy the text and paste it.";
                return page.say(Some(hint));
            };
            let note = is_cut.then(|| {
                format!(
                    "The selection is too long. These are its first {MAX_CHARS} characters. Press \
                     Translate to send them."
                )
            });
            page.fill(&text, note.as_deref());
            if note.is_none() {
                Self::translate(&ctrl, text);
            }
        });
    }

    pub(super) fn show_translation(ctrl: &Rc<RefCell<Self>>) {
        let (page, settings) = {
            let c = ctrl.borrow();
            (Rc::clone(&c.translation), c.state.settings.translation.clone())
        };
        page.show(destination(&settings).as_deref(), chosen_language(&settings));
    }

    pub(super) fn run_translation_action(ctrl: &Rc<RefCell<Self>>, action: TranslationAction) {
        match action {
            TranslationAction::SetUp => {
                let pages = Self::open_settings_modal(ctrl);
                pages.set_visible_child_name("translation");
                pages.child_focus(gtk::DirectionType::TabForward);
            }
            TranslationAction::Language(code) => {
                let page = Rc::clone(&ctrl.borrow().translation);
                let saved = ctrl
                    .borrow_mut()
                    .save_setting(code.to_string(), |settings| &mut settings.translation.language);
                page.say(saved.err().as_deref());
                Self::show_translation(ctrl);
            }
            TranslationAction::Translate(text) => Self::translate(ctrl, text),
        }
    }

    fn translate(ctrl: &Rc<RefCell<Self>>, text: String) {
        let (page, settings, bus) = {
            let c = ctrl.borrow();
            let settings = c.state.settings.translation.clone();
            (Rc::clone(&c.translation), settings, c.session_bus())
        };
        let job = glib::spawn_future_local({
            let page = Rc::downgrade(&page);
            async move {
                let result = translated(bus, &settings, &text).await;
                if let Some(page) = page.upgrade() {
                    let is_ai = settings.provider.is_some_and(is_ai);
                    page.finish(result.map_err(|err| err.to_string()), is_ai);
                }
            }
        });
        page.start(job);
    }

    pub(super) fn build_translation_setup(ctrl: &Rc<RefCell<Self>>) -> gtk::Box {
        let settings = ctrl.borrow().state.settings.translation.clone();
        let weak = Rc::downgrade(ctrl);
        let page = SetupPage::new(&settings, move |page, action| {
            let Some(ctrl) = weak.upgrade() else {
                return;
            };
            let (bus, old) = {
                let c = ctrl.borrow();
                (c.session_bus(), c.state.settings.translation.clone())
            };
            let (page, waiting) = (Rc::clone(page), Rc::clone(&ctrl));
            let job = glib::spawn_future_local(async move {
                let result = match action {
                    SetupAction::Save(setup) => Self::set_up(&ctrl, bus, &old, setup).await,
                    SetupAction::ForgetKey => Self::forget_key(&ctrl, bus, &old).await,
                };
                let settings = ctrl.borrow().state.settings.translation.clone();
                page.finish(&settings, result.map_err(|err| err.to_string()));
                Self::refresh_panel(&ctrl);
            });
            // One that still waits for the password store would undo this one later.
            let before = waiting.borrow_mut().translation_setup.replace(job);
            if let Some(before) = before {
                before.abort();
            }
        });
        page.root.clone()
    }

    async fn set_up(
        ctrl: &Rc<RefCell<Self>>,
        bus: Option<gio::DBusConnection>,
        old: &TranslationSettings,
        setup: Setup,
    ) -> Result<()> {
        let (new, key) = setup.checked(old)?;
        let name = key_name(&new);
        if let Some((key, name)) = key.zip(name.as_deref()) {
            let store = SecretStore::open(bus.clone()).await?;
            store.save(name, "Switchboard: key for translation", &key).await?;
        }
        // Nobody could delete it once the settings have changed.
        let deleted = if old.has_key && key_name(old) != name {
            delete_key(bus, old).await
        } else {
            Ok(())
        };
        match deleted {
            Ok(()) => Self::save_translation(ctrl, new),
            // Otherwise nobody without a store could choose another service.
            Err(err @ SecretError::NoStore) => {
                Self::save_translation(ctrl, new)?;
                Err(anyhow!("Saved, but the old key is not deleted: {err}"))
            }
            Err(err) => Err(anyhow!("Not saved, because the old key cannot be deleted: {err}")),
        }
    }

    async fn forget_key(
        ctrl: &Rc<RefCell<Self>>,
        bus: Option<gio::DBusConnection>,
        old: &TranslationSettings,
    ) -> Result<()> {
        delete_key(bus, old).await?;
        Self::save_translation(ctrl, TranslationSettings { has_key: false, ..old.clone() })
    }

    fn save_translation(ctrl: &Rc<RefCell<Self>>, mut new: TranslationSettings) -> Result<()> {
        let (page, is_other) = {
            let mut c = ctrl.borrow_mut();
            // The panel can have changed it while the password store asked the user.
            new.language.clone_from(&c.state.settings.translation.language);
            let is_other = new != c.state.settings.translation;
            let saved = c.save_setting(new, |settings| &mut settings.translation);
            saved.map_err(|reason| anyhow!(reason))?;
            (Rc::clone(&c.translation), is_other)
        };
        // The panel now names another server than the one that has the text.
        if is_other {
            page.cancel();
        }
        Ok(())
    }
}

async fn delete_key(
    bus: Option<gio::DBusConnection>,
    settings: &TranslationSettings,
) -> Result<(), SecretError> {
    if let Some(name) = key_name(settings) {
        SecretStore::open(bus).await?.delete(&name).await?;
    }
    Ok(())
}

async fn translated(
    bus: Option<gio::DBusConnection>,
    settings: &TranslationSettings,
    text: &str,
) -> Result<Translation> {
    let provider = settings.provider.ok_or(TranslationError::NotSetUp)?;
    let key = match key_name(settings).filter(|_| settings.has_key) {
        Some(name) => {
            let key = SecretStore::open(bus).await?.load(&name, true).await?;
            Some(key.ok_or_else(|| {
                anyhow!("The key is no longer in the password store. Enter it in the settings.")
            })?)
        }
        None => None,
    };
    let request = request(settings, chosen_language(settings), key.as_deref(), text)?;
    let request = http::Request {
        method: "POST",
        url: request.url,
        headers: request.headers,
        body: Some(("application/json", request.body.into_bytes())),
    };
    let response = http::send(&request, TIME_LIMIT, MAX_ANSWER).await?;
    let location = response.location.as_deref();
    Ok(answer(provider, response.status, location, &response.body)?)
}
