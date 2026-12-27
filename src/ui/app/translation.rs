use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use gtk::prelude::*;
use gtk::{gio, glib};

use super::AppController;
use crate::domain::translation::{
    answer, destination, is_ai, key_name, language, request, Language, Setup, Translation,
    TranslationError,
};
use crate::domain::types::TranslationSettings;
use crate::platform::http;
use crate::platform::secrets::SecretStore;
use crate::ui::translation::{SetupAction, SetupPage, TranslationAction};

/// An AI model on this computer can be slow.
const TIME_LIMIT: Duration = Duration::from_secs(120);
const MAX_ANSWER: usize = 1024 * 1024;

fn chosen_language(settings: &TranslationSettings) -> Language {
    language(&settings.language, &glib::language_names())
}

impl AppController {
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
            let page = Rc::clone(page);
            glib::spawn_future_local(async move {
                let result = match action {
                    SetupAction::Save(setup) => Self::set_up(&ctrl, bus, &old, setup).await,
                    SetupAction::ForgetKey => Self::forget_key(&ctrl, bus, &old).await,
                };
                let settings = ctrl.borrow().state.settings.translation.clone();
                page.finish(&settings, result.map_err(|err| err.to_string()));
                Self::refresh_panel(&ctrl);
            });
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
        Self::save_translation(ctrl, new)?;
        // Nobody could delete it later.
        if old.has_key && key_name(old) != name {
            let deleted = delete_key(bus, old).await;
            deleted.map_err(|err| anyhow!("Saved, but the key of before is not deleted: {err}"))?;
        }
        Ok(())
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
        let mut c = ctrl.borrow_mut();
        // The panel can have changed it while the password store asked the user.
        new.language.clone_from(&c.state.settings.translation.language);
        let saved = c.save_setting(new, |settings| &mut settings.translation);
        saved.map_err(|reason| anyhow!(reason))
    }
}

async fn delete_key(
    bus: Option<gio::DBusConnection>,
    settings: &TranslationSettings,
) -> Result<()> {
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
