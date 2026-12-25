use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::rc::Rc;
use std::time::Duration;

use gtk::cairo;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use webkit2gtk::{
    CookieManagerExt, CookiePersistentStorage, LoadEvent, NavigationPolicyDecision,
    NavigationPolicyDecisionExt, PolicyDecisionExt, PolicyDecisionType, SettingsExt, URIRequestExt,
    WebContext, WebContextExt, WebView, WebViewExt, WebsiteDataManager, WebsiteDataManagerExt,
};

use crate::domain::badge::parse_title_badge;
use crate::domain::types::{
    is_allowed_webview_uri, is_safe_external_url, ServiceItem, ServiceRuntime, ShellCommand,
};
use crate::persistence::StateStore;
use crate::platform::webkit_features::settings_without_worker_notifications;

const DELETE_REPEAT_INTERVAL: Duration = Duration::from_secs(1);
/// Service workers were seen writing for 10 s after their page was gone.
const DELETE_REPEATS: u32 = 15;

type ViewHook = dyn Fn(&ServiceItem, &WebView);

pub struct WebViewCallbacks {
    pub on_runtime_changed: Rc<dyn Fn()>,
    pub on_favicon_changed: Rc<dyn Fn()>,
    pub on_popout_closed: Rc<dyn Fn(String)>,
    pub on_command: Rc<dyn Fn(ShellCommand)>,
    /// Runs before the first page load.
    pub on_view_created: Rc<ViewHook>,
}

pub struct WebViewPool {
    store: StateStore,
    callbacks: WebViewCallbacks,
    views: HashMap<String, WebView>,
    popouts: HashMap<String, gtk::Window>,
    favicons: HashMap<String, cairo::Surface>,
    runtime: Rc<RefCell<HashMap<String, ServiceRuntime>>>,
    detaching_popouts: Rc<RefCell<HashMap<String, bool>>>,
    quiet: bool,
}

impl WebViewPool {
    pub fn new(store: StateStore, callbacks: WebViewCallbacks) -> Self {
        Self {
            store,
            callbacks,
            views: HashMap::new(),
            popouts: HashMap::new(),
            favicons: HashMap::new(),
            runtime: Rc::new(RefCell::new(HashMap::new())),
            detaching_popouts: Rc::new(RefCell::new(HashMap::new())),
            quiet: false,
        }
    }

    pub fn runtime_snapshot(&self) -> HashMap<String, ServiceRuntime> {
        self.runtime.borrow().clone()
    }

    pub fn favicon_for(&self, service_id: &str) -> Option<cairo::Surface> {
        self.favicons.get(service_id).cloned()
    }

    pub fn favicons_snapshot(&self) -> HashMap<String, cairo::Surface> {
        self.favicons.clone()
    }

    pub fn ensure_view(&mut self, service: &ServiceItem) -> WebView {
        if let Some(existing) = self.views.get(&service.id) {
            self.apply_mute(existing, service.muted);
            return existing.clone();
        }

        let paths = self.store.session_paths(&service.id);
        let session = self.store.create_session(&service.id);

        let data_manager = WebsiteDataManager::builder()
            .base_data_directory(paths.data_dir.to_string_lossy().as_ref())
            .base_cache_directory(paths.cache_dir.to_string_lossy().as_ref())
            .build();

        match session {
            Ok(_) => {
                if let Some(cookies) = data_manager.cookie_manager() {
                    cookies.set_persistent_storage(
                        paths.cookie_file.to_string_lossy().as_ref(),
                        CookiePersistentStorage::Sqlite,
                    );
                }
            }
            // Logins must not be written where other users could read them.
            Err(err) => {
                let _ = writeln!(std::io::stderr(), "Logins will not be saved: {err}");
            }
        }

        let context = WebContext::with_website_data_manager(&data_manager);
        context.set_favicon_database_directory(Some(paths.favicon_dir.to_string_lossy().as_ref()));

        let view = WebView::builder()
            .web_context(&context)
            .settings(&settings_without_worker_notifications())
            .build();
        view.set_hexpand(true);
        view.set_vexpand(true);
        self.apply_mute(&view, service.muted);

        if let Some(settings) = WebViewExt::settings(&view) {
            settings.set_enable_javascript(true);
            settings.set_enable_smooth_scrolling(true);
            settings.set_enable_webgl(true);
            settings.set_enable_media_stream(true);
            settings.set_enable_developer_extras(true);
        }

        // Seed runtime entry.
        self.runtime.borrow_mut().insert(
            service.id.clone(),
            ServiceRuntime {
                loading: true,
                current_url: service.url.clone(),
                badge: Default::default(),
            },
        );

        // Title -> unread badge parsing.
        {
            let svc_id = service.id.clone();
            let runtime = Rc::clone(&self.runtime);
            let on_runtime_changed = Rc::clone(&self.callbacks.on_runtime_changed);
            view.connect_title_notify(move |wv| {
                let badge = wv
                    .title()
                    .map(|t| parse_title_badge(t.as_str()))
                    .unwrap_or_default();
                let changed = {
                    let mut map = runtime.borrow_mut();
                    let entry = map.entry(svc_id.clone()).or_default();
                    if entry.badge == badge {
                        false
                    } else {
                        entry.badge = badge;
                        true
                    }
                };
                if changed {
                    on_runtime_changed();
                }
            });
        }

        // Live favicon updates.
        {
            let on_favicon_changed = Rc::clone(&self.callbacks.on_favicon_changed);
            // Updated directly via weak map? Store via interior mutability in caller via pull.
            // Call refresh callback which calls `sync_favicon_from_views`.
            view.connect_favicon_notify(move |_wv| {
                on_favicon_changed();
            });
        }

        // Load events -> loading flag & current URL.
        {
            let svc_id = service.id.clone();
            let runtime = Rc::clone(&self.runtime);
            let on_runtime_changed = Rc::clone(&self.callbacks.on_runtime_changed);
            view.connect_load_changed(move |wv, event| {
                let loading = matches!(
                    event,
                    LoadEvent::Started | LoadEvent::Redirected | LoadEvent::Committed
                );
                let url = wv.uri().map(|u| u.to_string()).unwrap_or_default();
                {
                    let mut map = runtime.borrow_mut();
                    let entry = map.entry(svc_id.clone()).or_default();
                    entry.loading = loading;
                    if !url.is_empty() {
                        entry.current_url = url;
                    }
                }
                on_runtime_changed();
            });
        }

        // Policy: open external popups in system browser; restrict guest schemes.
        view.connect_decide_policy(|_wv, decision, decision_type| {
            let Some(nav) = decision.downcast_ref::<NavigationPolicyDecision>() else {
                return false;
            };
            let Some(action) = nav.navigation_action() else {
                return false;
            };
            let Some(request) = action.request() else {
                return false;
            };
            let Some(uri) = request.uri() else {
                return false;
            };
            let uri_str = uri.as_str();

            if decision_type == PolicyDecisionType::NewWindowAction {
                if is_safe_external_url(uri_str) {
                    let _ = gio::AppInfo::launch_default_for_uri(uri_str, gio::AppLaunchContext::NONE);
                }
                decision.ignore();
                return true;
            }

            if decision_type == PolicyDecisionType::NavigationAction
                && !is_allowed_webview_uri(uri_str)
            {
                decision.ignore();
                return true;
            }

            false
        });

        // Capture global shell shortcuts even when a web service has focus.
        {
            let on_command = Rc::clone(&self.callbacks.on_command);
            view.connect_key_press_event(move |_wv, event| {
                if let Some(cmd) = match_shell_shortcut(event) {
                    on_command(cmd);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }

        (self.callbacks.on_view_created)(service, &view);
        view.load_uri(&service.url);
        view.show();
        self.views.insert(service.id.clone(), view.clone());
        view
    }

    pub fn refresh_favicons(&mut self) -> bool {
        let mut changed = false;
        for (id, view) in &self.views {
            if let Some(surface) = view.favicon() {
                self.favicons.insert(id.clone(), surface);
                changed = true;
            }
        }
        changed
    }

    pub fn detach_widget(widget: &gtk::Widget) {
        if let Some(parent) = widget.parent() {
            if let Ok(container) = parent.downcast::<gtk::Container>() {
                container.remove(widget);
            }
        }
    }

    pub fn popout(&mut self, service: &ServiceItem) {
        if let Some(win) = self.popouts.get(&service.id) {
            win.present();
            return;
        }
        let view = self.ensure_view(service);
        Self::detach_widget(view.upcast_ref::<gtk::Widget>());

        let win = gtk::Window::new(gtk::WindowType::Toplevel);
        win.set_title(&service.name);
        win.set_default_size(1100, 760);
        win.set_size_request(520, 400);
        win.add(&view);

        // Capture shortcuts inside pop-out windows too.
        let svc_id = service.id.clone();
        let detaching = Rc::clone(&self.detaching_popouts);
        let on_popout_closed = Rc::clone(&self.callbacks.on_popout_closed);
        let view_for_close = view.clone();
        win.connect_delete_event(move |pop_win, _event| {
            let is_manual = detaching.borrow().get(&svc_id).copied().unwrap_or(false);
            if !is_manual {
                // Detach live WebView BEFORE window teardown so session state stays alive.
                pop_win.remove(&view_for_close);
                on_popout_closed(svc_id.clone());
            }
            glib::Propagation::Proceed
        });

        win.show_all();
        self.popouts.insert(service.id.clone(), win);
    }

    pub fn bring_back(&mut self, service_id: &str) {
        let Some(win) = self.popouts.remove(service_id) else {
            return;
        };
        self.detaching_popouts
            .borrow_mut()
            .insert(service_id.to_string(), true);
        if let Some(view) = self.views.get(service_id) {
            if view.parent().as_ref() == Some(win.upcast_ref::<gtk::Widget>()) {
                win.remove(view);
            }
        }
        win.close();
        self.detaching_popouts.borrow_mut().remove(service_id);
    }

    pub fn clear_closed_popout(&mut self, service_id: &str) {
        self.popouts.remove(service_id);
    }

    pub fn focus_popout(&self, service_id: &str) {
        if let Some(win) = self.popouts.get(service_id) {
            win.present();
        }
    }

    pub fn popout_window(&self, service_id: &str) -> Option<gtk::Window> {
        self.popouts.get(service_id).cloned()
    }

    /// Whether the service is on screen in the window that has the keyboard focus.
    pub fn is_in_focus(&self, service_id: &str) -> bool {
        self.views.get(service_id).is_some_and(|view| {
            let window = view.toplevel().and_then(|top| top.downcast::<gtk::Window>().ok());
            view.is_mapped() && window.is_some_and(|window| window.is_active())
        })
    }

    pub fn hibernate(&mut self, service_id: &str) {
        self.bring_back(service_id);
        if let Some(view) = self.views.remove(service_id) {
            Self::detach_widget(view.upcast_ref::<gtk::Widget>());
            drop(view);
        }
        if let Some(entry) = self.runtime.borrow_mut().get_mut(service_id) {
            entry.loading = false;
        }
    }

    pub fn destroy_service(&mut self, service_id: &str) {
        self.hibernate(service_id);
        // WebKit writes for a moment longer, which can stop a deletion or bring files back.
        let store = self.store.clone();
        let id = service_id.to_string();
        let _ = store.remove_session(&id);
        let mut repeats = 0;
        glib::timeout_add_local(DELETE_REPEAT_INTERVAL, move || {
            let deleted = store.remove_session(&id);
            repeats += 1;
            if repeats < DELETE_REPEATS {
                return glib::ControlFlow::Continue;
            }
            if let Err(err) = deleted {
                let _ = writeln!(std::io::stderr(), "Could not delete all data of a service: {err}");
            }
            glib::ControlFlow::Break
        });
        self.favicons.remove(service_id);
        self.runtime.borrow_mut().remove(service_id);
    }

    pub fn is_loaded(&self, service_id: &str) -> bool {
        self.views.contains_key(service_id)
    }

    pub fn is_loading(&self, service_id: &str) -> bool {
        self.runtime.borrow().get(service_id).is_some_and(|entry| entry.loading)
    }

    pub fn data_manager(&self, service_id: &str) -> Option<WebsiteDataManager> {
        self.views.get(service_id)?.website_data_manager()
    }

    pub fn reload(&self, service_id: &str) {
        if let Some(view) = self.views.get(service_id) {
            view.reload();
        }
    }

    pub fn set_muted(&self, service_id: &str, muted: bool) {
        if let Some(view) = self.views.get(service_id) {
            self.apply_mute(view, muted);
        }
    }

    /// Silences every service, now and later, whatever its own mute setting is.
    pub fn set_quiet(&mut self, quiet: bool, services: &[ServiceItem]) {
        self.quiet = quiet;
        for service in services {
            self.set_muted(&service.id, service.muted);
        }
    }

    fn apply_mute(&self, view: &WebView, muted: bool) {
        view.set_is_muted(muted || self.quiet);
    }

    pub fn update_title_and_url(&self, service: &ServiceItem, previous_url: &str) {
        if let Some(win) = self.popouts.get(&service.id) {
            win.set_title(&service.name);
        }
        if let Some(view) = self.views.get(&service.id) {
            self.apply_mute(view, service.muted);
            if service.url != previous_url {
                view.load_uri(&service.url);
            }
        }
    }

    pub fn destroy_all(&mut self) {
        let popout_ids: Vec<String> = self.popouts.keys().cloned().collect();
        for id in popout_ids {
            self.bring_back(&id);
        }
        for (_id, view) in self.views.drain() {
            Self::detach_widget(view.upcast_ref::<gtk::Widget>());
            drop(view);
        }
    }
}

pub fn match_shell_shortcut(event: &gdk::EventKey) -> Option<ShellCommand> {
    let state = event.state();
    let has_ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
    let has_alt = state.contains(gdk::ModifierType::MOD1_MASK);
    let has_shift = state.contains(gdk::ModifierType::SHIFT_MASK);
    if !has_ctrl || has_alt {
        return None;
    }

    let keyval = event.keyval();
    let ch = keyval.to_unicode().map(|c| c.to_ascii_lowercase());
    match (ch, has_shift) {
        (Some('k'), false) => Some(ShellCommand::ToggleMagicBar),
        (Some('n'), false) => Some(ShellCommand::AddService),
        (Some('\\'), false) => Some(ShellCommand::ToggleSplit),
        (Some('o'), true) => Some(ShellCommand::PopoutActive),
        (Some('r'), false) => Some(ShellCommand::ReloadActive),
        (Some(digit @ '1'..='9'), false) => {
            Some(ShellCommand::SwitchIndex((digit as u8 - b'1') as usize))
        }
        _ => None,
    }
}
