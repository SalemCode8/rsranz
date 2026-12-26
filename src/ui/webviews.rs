mod pages;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Write;
use std::rc::Rc;
use std::time::Duration;

use gtk::cairo;
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use webkit2gtk::{
    CookieManagerExt, CookiePersistentStorage, Download, DownloadExt, LoadEvent, NavigationPolicyDecision,
    NavigationPolicyDecisionExt, PolicyDecisionExt, PolicyDecisionType, SettingsExt, URIRequestExt,
    UserContentInjectedFrames, UserContentManagerExt, UserScript, UserScriptInjectionTime,
    UserStyleLevel, UserStyleSheet, WebContext, WebContextExt, WebView, WebViewExt,
    WebsiteDataManager, WebsiteDataManagerExt,
};

use crate::domain::badge::parse_title_badge;
use crate::domain::tabs::{same_site, Landing, TABS_SESSION};
use crate::domain::types::{
    is_allowed_webview_uri, is_safe_external_url, ServiceItem, ServiceOptions, ServiceRuntime,
    ShellCommand, ZoomStep,
};
use crate::persistence::StateStore;
use crate::platform::uri::is_app_link;
use crate::platform::webkit_features::settings_without_worker_notifications;
use crate::ui::favicon::{decode_icon, icon_surface, IconChange};

pub use pages::PageEvent;

/// Marks the boxes in which a find bar can sit above the page.
pub const FIND_HOST_CLASS: &str = "find-host";

const MINI_WINDOW_SIZE: (i32, i32) = (400, 280);

const ANY_DIALOG: &str = "WebKitWebViewDialog";
const SCRIPT_DIALOG: &str = "WebKitScriptDialogImpl";

const DELETE_REPEAT_INTERVAL: Duration = Duration::from_secs(1);
/// Service workers were seen writing for 10 s after their page was gone.
const DELETE_REPEATS: u32 = 15;

thread_local! {
    static APP_MOVES_KEYBOARD: Cell<bool> = const { Cell::new(false) };
}

type ContextHook = dyn Fn(&str, &WebContext);
type ViewHook = dyn Fn(&ViewId, Option<&ServiceItem>, &WebView) -> gtk::Overlay;
/// Gets whether the user clicked. Tells whether that used up the click.
type LinkHook = dyn Fn(&ViewId, &str, bool) -> bool;
type WindowHook = dyn Fn(&ViewId, &WebView) -> Option<WebView>;
type PageHook = dyn Fn(&str, PageEvent);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewId {
    Service(String),
    /// A tab or a preview.
    Page(String),
}

impl ViewId {
    pub fn name(&self) -> &str {
        match self {
            Self::Service(id) | Self::Page(id) => id,
        }
    }
}

pub struct WebViewCallbacks {
    pub on_runtime_changed: Rc<dyn Fn()>,
    pub on_favicon_changed: Rc<dyn Fn()>,
    pub on_popout_closed: Rc<dyn Fn(String)>,
    pub on_command: Rc<dyn Fn(ShellCommand)>,
    /// Runs for every web context, with the id of its service or of the session of the tabs.
    pub on_context_created: Rc<ContextHook>,
    /// Runs for every view of the app, before its first page load. The service is the one whose
    /// logins the view uses, if any. Returns the frame that shows the view.
    pub on_view_created: Rc<ViewHook>,
    /// A link wants a new window. The flag is whether a click or key press asked for it, which
    /// counts once.
    pub on_link: Rc<LinkHook>,
    /// A script wants a window after a click or key press.
    pub on_window: Rc<WindowHook>,
    pub on_page_event: Rc<PageHook>,
}

pub struct WebViewPool {
    store: StateStore,
    callbacks: WebViewCallbacks,
    views: HashMap<String, WebView>,
    pages: HashMap<String, pages::Page>,
    /// Views with the same logins must share a context, and with a download that still runs.
    contexts: HashMap<String, glib::WeakRef<WebContext>>,
    /// What the windows show: each view stays in its frame.
    frames: HashMap<String, gtk::Overlay>,
    popouts: HashMap<String, gtk::Window>,
    favicons: HashMap<String, cairo::Surface>,
    custom_icons: HashMap<String, cairo::Surface>,
    runtime: Rc<RefCell<HashMap<String, ServiceRuntime>>>,
    mini_window_size: Rc<Cell<(i32, i32)>>,
    quiet: bool,
    last_focused: Rc<glib::WeakRef<WebView>>,
}

impl WebViewPool {
    pub fn new(store: StateStore, callbacks: WebViewCallbacks) -> Self {
        Self {
            store,
            callbacks,
            views: HashMap::new(),
            pages: HashMap::new(),
            contexts: HashMap::new(),
            frames: HashMap::new(),
            popouts: HashMap::new(),
            favicons: HashMap::new(),
            custom_icons: HashMap::new(),
            runtime: Rc::new(RefCell::new(HashMap::new())),
            mini_window_size: Rc::new(Cell::new(MINI_WINDOW_SIZE)),
            quiet: false,
            last_focused: Rc::default(),
        }
    }

    pub fn runtime_snapshot(&self) -> HashMap<String, ServiceRuntime> {
        self.runtime.borrow().clone()
    }

    pub fn favicon_for(&self, service_id: &str) -> Option<cairo::Surface> {
        self.custom_icon(service_id).or_else(|| self.favicons.get(service_id).cloned())
    }

    pub fn custom_icon(&self, service_id: &str) -> Option<cairo::Surface> {
        self.custom_icons.get(service_id).cloned()
    }

    /// Reads the icon the user chose, after a start or a change.
    pub fn load_custom_icon(&mut self, service_id: &str) {
        let icon = self.store.read_icon(service_id).ok().and_then(|raw| decode_icon(&raw));
        match icon.as_ref().and_then(icon_surface) {
            Some(surface) => self.custom_icons.insert(service_id.to_string(), surface),
            None => self.custom_icons.remove(service_id),
        };
    }

    pub fn change_icon(&mut self, service_id: &str, change: IconChange) -> std::io::Result<()> {
        match change {
            IconChange::Keep => return Ok(()),
            IconChange::Remove => self.store.remove_icon(service_id)?,
            IconChange::Set(icon) => {
                let png = icon.save_to_bufferv("png", &[]).map_err(std::io::Error::other)?;
                self.store.save_icon(service_id, &png)?;
            }
        }
        self.load_custom_icon(service_id);
        Ok(())
    }

    pub fn favicons_snapshot(&self) -> HashMap<String, cairo::Surface> {
        let mut icons = self.favicons.clone();
        icons.extend(self.custom_icons.clone());
        icons
    }

    /// Every WebContext of the app is made here.
    fn session_context(&mut self, session_id: &str) -> WebContext {
        if let Some(context) = self.contexts.get(session_id).and_then(glib::WeakRef::upgrade) {
            return context;
        }
        let paths = self.store.session_paths(session_id);
        let session = self.store.create_session(session_id);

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
        (self.callbacks.on_context_created)(session_id, &context);
        self.contexts.insert(session_id.to_string(), context.downgrade());
        context
    }

    /// Downloads with the session of the tabs, which needs no open tab.
    pub fn download_for_tabs(&mut self, url: &str) -> Option<Download> {
        let context = self.session_context(TABS_SESSION);
        let download = context.download_uri(url)?;
        // The session must not end before the download has.
        download.connect_finished(move |_| {
            let _ = &context;
        });
        Some(download)
    }

    /// Every WebView of the app is made here. `service` is the one whose logins it uses. A view with
    /// an `opener` is the window that a script of that view asked for.
    fn create_view(
        &mut self,
        id: &ViewId,
        service: Option<&ServiceItem>,
        opener: Option<&WebView>,
    ) -> (WebView, gtk::Overlay) {
        let builder = WebView::builder().settings(&settings_without_worker_notifications());
        let view = match opener {
            Some(opener) => builder.related_view(opener),
            None => {
                let session = service.map_or(TABS_SESSION, |service| service.id.as_str());
                builder.web_context(&self.session_context(session))
            }
        }
        .build();
        view.set_hexpand(true);
        view.set_vexpand(true);

        if let Some(settings) = WebViewExt::settings(&view) {
            settings.set_enable_javascript(true);
            settings.set_enable_smooth_scrolling(true);
            settings.set_enable_webgl(true);
            settings.set_enable_media_stream(true);
            settings.set_enable_developer_extras(true);
        }
        self.apply_mute(&view, service.is_some_and(|service| service.muted));
        if let Some(service) = service {
            view.set_zoom_level(zoom_level(&service.options));
            apply_page_options(&view, &service.options);
        }

        // One click must not open more than one window.
        let clicked = Rc::new(Cell::new(false));
        {
            let clicked = Rc::clone(&clicked);
            view.connect_event(move |_, event| {
                use gdk::EventType::{ButtonPress, KeyPress, TouchBegin};
                if matches!(event.event_type(), ButtonPress | KeyPress | TouchBegin) {
                    clicked.set(true);
                }
                glib::Propagation::Proceed
            });
        }

        // Policy: hand over links that want a new window; restrict guest schemes.
        {
            let id = id.clone();
            let clicked = Rc::clone(&clicked);
            let on_link = Rc::clone(&self.callbacks.on_link);
            view.connect_decide_policy(move |_wv, decision, decision_type| {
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
                let follow = |url: &str| {
                    if on_link(&id, url, action.is_user_gesture() && clicked.get()) {
                        clicked.set(false);
                    }
                };

                if decision_type == PolicyDecisionType::NewWindowAction {
                    if is_safe_external_url(uri_str) || is_app_link(uri_str) {
                        follow(uri_str);
                    }
                    decision.ignore();
                    return true;
                }

                if decision_type == PolicyDecisionType::NavigationAction
                    && !is_allowed_webview_uri(uri_str)
                {
                    if is_app_link(uri_str) {
                        follow(uri_str);
                    }
                    decision.ignore();
                    return true;
                }

                false
            });
        }
        {
            let id = id.clone();
            let on_window = Rc::clone(&self.callbacks.on_window);
            let on_link = Rc::clone(&self.callbacks.on_link);
            view.connect_create(move |opener, action| {
                let url = action.request().and_then(|request| request.uri());
                if let Some(url) = url.filter(|url| is_app_link(url)) {
                    if on_link(&id, &url, action.is_user_gesture() && clicked.get()) {
                        clicked.set(false);
                    }
                    return None;
                }
                let by_click = action.is_user_gesture() && clicked.take();
                by_click.then(|| on_window(&id, opener)).flatten().map(|window| window.upcast())
            });
        }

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

        let on_dialog = {
            let id = id.name().to_string();
            let on_page_event = Rc::clone(&self.callbacks.on_page_event);
            Rc::new(move || on_page_event(&id, PageEvent::Dialog))
        };
        view.connect_remove({
            let on_dialog = Rc::clone(&on_dialog);
            move |_, _| on_dialog()
        });
        view.connect_script_dialog(move |view, _| {
            keep_the_keyboard(view);
            on_dialog();
            false
        });
        view.connect_authenticate(|view, _| {
            keep_the_keyboard(view);
            false
        });
        view.connect_is_focus_notify(|view| {
            let dialog = open_dialog(view, ANY_DIALOG);
            if let Some(dialog) = dialog.filter(|dialog| view.is_focus() && dialog.is_mapped()) {
                // WebKit gives the keyboard to the right field of its dialog, but only on this signal.
                dialog.unmap();
                dialog.map();
            }
        });
        view.connect_focus_in_event({
            let last_focused = Rc::clone(&self.last_focused);
            move |view, _| {
                last_focused.set(Some(view));
                glib::Propagation::Proceed
            }
        });
        view.connect_grab_focus(refuse_keyboard_for_scripts);
        view.connect_focus(|view, _| {
            // Tab in one page can lead to another, but only once its key press is over.
            if view.has_focus() || open_dialog(view, ANY_DIALOG).is_some() {
                return glib::Propagation::Proceed;
            }
            give_keyboard(view);
            glib::Propagation::Stop
        });

        let frame = (self.callbacks.on_view_created)(id, service, &view);
        (view, frame)
    }

    pub fn ensure_view(&mut self, service: &ServiceItem) -> gtk::Overlay {
        if let (Some(existing), Some(frame)) =
            (self.views.get(&service.id), self.frames.get(&service.id))
        {
            self.apply_mute(existing, service.muted);
            return frame.clone();
        }

        let (view, frame) =
            self.create_view(&ViewId::Service(service.id.clone()), Some(service), None);

        // Seed runtime entry.
        self.runtime.borrow_mut().insert(
            service.id.clone(),
            ServiceRuntime {
                loading: true,
                current_url: service.url.clone(),
                landing: Landing::Requested(service.url.clone()),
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
                    match event {
                        LoadEvent::Started => entry.landing.started(&url),
                        LoadEvent::Redirected => entry.landing.redirected(&url),
                        LoadEvent::Committed => entry.landing.committed(&url),
                        LoadEvent::Finished => entry.landing.finished(),
                        _ => {}
                    }
                    if !url.is_empty() {
                        entry.current_url = url;
                    }
                }
                on_runtime_changed();
            });
        }

        view.load_uri(&service.url);
        view.show();
        self.views.insert(service.id.clone(), view);
        self.frames.insert(service.id.clone(), frame.clone());
        frame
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
        // GTK leaves the focus on a page that got it before its window was shown, as in the mini
        // window. Closing that window would then never end.
        if let Some(window) = widget.toplevel().and_then(|top| top.downcast::<gtk::Window>().ok()) {
            let is_in_page = |focus: gtk::Widget| focus == *widget || focus.is_ancestor(widget);
            if window.focused_widget().is_some_and(is_in_page) {
                window.set_focus(None::<&gtk::Widget>);
            }
        }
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
        let win = gtk::Window::new(gtk::WindowType::Toplevel);
        win.set_default_size(1100, 760);
        win.set_size_request(520, 400);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.style_context().add_class(FIND_HOST_CLASS);
        win.add(&content);
        self.move_to_window(service, &win, &content);
        win.show_all();
    }

    /// Returns the window before it is shown. `strip` goes above the page.
    pub fn open_mini_window(&mut self, service: &ServiceItem, strip: &gtk::Box) -> gtk::Window {
        self.bring_back(&service.id);
        let win = gtk::Window::new(gtk::WindowType::Toplevel);
        let (width, height) = self.mini_window_size.get();
        win.set_default_size(width, height);
        win.set_size_request(320, 260);
        win.set_keep_above(true);
        // Tiling window managers let it float, too.
        win.set_type_hint(gdk::WindowTypeHint::Utility);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.style_context().add_class(FIND_HOST_CLASS);
        body.pack_start(strip, false, false, 0);
        win.add(&body);
        let size = Rc::clone(&self.mini_window_size);
        win.connect_configure_event(move |win, _| {
            size.set(win.size());
            false
        });
        self.move_to_window(service, &win, &body);
        win
    }

    fn move_to_window(
        &mut self,
        service: &ServiceItem,
        win: &gtk::Window,
        holder: &impl IsA<gtk::Container>,
    ) {
        let frame = self.ensure_view(service);
        Self::detach_widget(frame.upcast_ref::<gtk::Widget>());
        holder.add(&frame);
        win.set_title(&popout_title(service));
        let svc_id = service.id.clone();
        let on_popout_closed = Rc::clone(&self.callbacks.on_popout_closed);
        let frame = frame.downgrade();
        win.connect_delete_event(move |win, _event| {
            // Closing takes a moment, and `bring_back` has moved the page out by then.
            let page = frame.upgrade().filter(|page| page.is_ancestor(win));
            if let Some(page) = page {
                // Detach live WebView BEFORE window teardown so session state stays alive.
                Self::detach_widget(page.upcast_ref::<gtk::Widget>());
                on_popout_closed(svc_id.clone());
            }
            glib::Propagation::Proceed
        });
        self.popouts.insert(service.id.clone(), win.clone());
    }

    pub fn set_dark(&self, is_dark: bool) {
        for win in self.popouts.values() {
            let context = win.style_context();
            if is_dark {
                context.add_class("theme-dark");
            } else {
                context.remove_class("theme-dark");
            }
        }
    }

    pub fn bring_back(&mut self, service_id: &str) {
        let Some(win) = self.popouts.remove(service_id) else {
            return;
        };
        if let Some(frame) = self.frames.get(service_id).filter(|page| page.is_ancestor(&win)) {
            Self::detach_widget(frame.upcast_ref::<gtk::Widget>());
        }
        win.close();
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
        if let Some(frame) = self.frames.remove(service_id) {
            Self::detach_widget(frame.upcast_ref::<gtk::Widget>());
        }
        if let Some(view) = self.views.remove(service_id) {
            Self::detach_widget(view.upcast_ref::<gtk::Widget>());
            drop(view);
        }
        self.unload_pages_of(service_id);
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
        self.custom_icons.remove(service_id);
        self.runtime.borrow_mut().remove(service_id);
    }

    pub fn is_loaded(&self, service_id: &str) -> bool {
        self.views.contains_key(service_id)
    }

    pub fn is_loading(&self, service_id: &str) -> bool {
        self.runtime.borrow().get(service_id).is_some_and(|entry| entry.loading)
    }

    pub fn data_manager(&self, service_id: &str) -> Option<WebsiteDataManager> {
        self.contexts.get(service_id)?.upgrade()?.website_data_manager()
    }

    pub fn reload(&self, service_id: &str) {
        if let Some(view) = self.views.get(service_id) {
            view.reload();
        }
    }

    pub fn set_muted(&self, service_id: &str, muted: bool) {
        for view in self.views_with_logins_of(service_id) {
            self.apply_mute(view, muted);
        }
    }

    /// Silences every page, now and later, whatever the mute setting of its service is.
    pub fn set_quiet(&mut self, quiet: bool, services: &[ServiceItem]) {
        self.quiet = quiet;
        for service in services {
            self.set_muted(&service.id, service.muted);
        }
        for view in self.views_without_service() {
            self.apply_mute(view, false);
        }
    }

    fn apply_mute(&self, view: &WebView, muted: bool) {
        view.set_is_muted(muted || self.quiet);
    }

    pub fn set_zoom(&self, service: &ServiceItem) {
        if let Some(win) = self.popouts.get(&service.id) {
            win.set_title(&popout_title(service));
        }
        for view in self.views_with_logins_of(&service.id) {
            view.set_zoom_level(zoom_level(&service.options));
        }
    }

    pub fn current_url(&self, service_id: &str) -> Option<String> {
        // Not the runtime entry, which misses a change of the address by a script.
        let url = self.views.get(service_id)?.uri()?;
        Some(url.to_string()).filter(|url| !url.is_empty())
    }

    pub fn load_in_service(&self, service_id: &str, url: &str) {
        if let Some(view) = self.views.get(service_id) {
            view.load_uri(url);
        }
    }

    /// The address to offer instead of the saved one of a service, for a link to its new site.
    pub fn new_address(&self, service: &ServiceItem, link: &str) -> Option<String> {
        self.runtime.borrow().get(&service.id)?.landing.new_address(&service.url, link)
    }

    /// The service whose page has the keyboard focus, in any window.
    pub fn focused_service(&self) -> Option<String> {
        self.views.iter().find(|(_, view)| view.has_focus()).map(|(id, _)| id.clone())
    }

    pub fn apply_edit(&mut self, service: &ServiceItem, previous: &ServiceItem) {
        if let Some(win) = self.popouts.get(&service.id) {
            win.set_title(&popout_title(service));
        }
        // Its tabs no longer get its logins.
        if !same_site(&service.url, &previous.url) {
            self.unload_pages_of(&service.id);
        }
        let main_view = self.views.get(&service.id);
        for view in self.views_with_logins_of(&service.id) {
            self.apply_mute(view, service.muted);
            let reload = service.options.needs_reload(&previous.options);
            if reload {
                apply_page_options(view, &service.options);
            }
            if service.url != previous.url && Some(view) == main_view {
                if let Some(entry) = self.runtime.borrow_mut().get_mut(&service.id) {
                    entry.landing = Landing::Unknown;
                }
                view.load_uri(&service.url);
            } else if reload {
                view.reload();
            }
        }
    }

    pub fn destroy_all(&mut self) {
        let popout_ids: Vec<String> = self.popouts.keys().cloned().collect();
        for id in popout_ids {
            self.bring_back(&id);
        }
        for id in self.pages.keys().cloned().collect::<Vec<_>>() {
            self.unload_page(&id);
        }
        for (_id, frame) in self.frames.drain() {
            Self::detach_widget(frame.upcast_ref::<gtk::Widget>());
        }
        for (_id, view) in self.views.drain() {
            Self::detach_widget(view.upcast_ref::<gtk::Widget>());
            drop(view);
        }
    }
}

/// WebKit shows the dialogs of a page inside its view.
fn open_dialog(view: &WebView, kind: &str) -> Option<gtk::Widget> {
    let kind = glib::Type::from_name(kind)?;
    let mut dialog = None;
    view.forall(|child| {
        if child.type_().is_a(kind) {
            dialog = Some(child.clone());
        }
    });
    dialog
}

/// Whether alert(), confirm() or prompt() holds up the scripts of a page, and with them those of
/// every window that they opened.
pub fn is_held_up(view: &WebView) -> bool {
    open_dialog(view, SCRIPT_DIALOG).is_some()
}

/// The widget with the keyboard, unless that is in the page.
fn focus_elsewhere(view: &WebView) -> Option<gtk::Widget> {
    let window = view.toplevel().and_then(|top| top.downcast::<gtk::Window>().ok());
    let focused = window.and_then(|window| window.focused_widget());
    focused.filter(|focus| focus != view && !focus.is_ancestor(view))
}

/// Moves the keyboard for the app. A page takes it from elsewhere only this way, or when the user
/// clicks or presses a key.
pub fn give_keyboard(widget: &impl IsA<gtk::Widget>) {
    APP_MOVES_KEYBOARD.set(true);
    widget.grab_focus();
    APP_MOVES_KEYBOARD.set(false);
}

/// WebKit grabs the focus when a script calls focus() on a window, or sends its own page a Tab key
/// that leads out of it. What the user is typing elsewhere must not go to the page.
fn refuse_keyboard_for_scripts(view: &WebView) {
    use gdk::EventType::{ButtonPress, KeyPress, TouchBegin};
    let Some(focus) = focus_elsewhere(view) else {
        return;
    };
    let by_user = gtk::current_event()
        .is_some_and(|event| matches!(event.event_type(), ButtonPress | KeyPress | TouchBegin));
    // A popover that closes gives the keyboard back to the page, and has ended its grab by then.
    let popover = focus.ancestor(gtk::Popover::static_type());
    let is_given_back = popover.is_some_and(|popover| !popover.has_grab());
    if !by_user && !is_given_back && !APP_MOVES_KEYBOARD.get() {
        view.stop_signal_emission_by_name("grab-focus");
    }
}

/// A dialog of a page takes the keyboard when it appears. What the user is typing elsewhere must not
/// go to the page.
fn keep_the_keyboard(view: &WebView) {
    if focus_elsewhere(view).is_none() {
        return;
    }
    // Nothing in an insensitive widget can take the focus. Giving it back afterwards would be too
    // late for the address bar, which drops its text when it loses the focus.
    view.set_sensitive(false);
    let view = view.downgrade();
    glib::idle_add_local_full(glib::Priority::HIGH, move || {
        if let Some(view) = view.upgrade() {
            view.set_sensitive(true);
        }
        glib::ControlFlow::Break
    });
}

fn zoom_level(options: &ServiceOptions) -> f64 {
    f64::from(options.zoom_percent) / 100.0
}

/// Pop-outs have no header strip, so their title tells the zoom.
fn popout_title(service: &ServiceItem) -> String {
    match service.options.zoom_percent {
        100 => service.name.clone(),
        percent => format!("{} ({percent}%)", service.name),
    }
}

/// Sets the options that a page only takes up when it loads.
fn apply_page_options(view: &WebView, options: &ServiceOptions) {
    if let Some(settings) = WebViewExt::settings(view) {
        settings.set_user_agent(Some(options.user_agent.as_str()).filter(|agent| !agent.is_empty()));
        // Going back to a cached page would bring back styles and scripts that were removed since.
        let is_plain = options.custom_css.trim().is_empty() && options.custom_js.trim().is_empty();
        settings.set_enable_page_cache(is_plain);
    }
    let Some(content) = view.user_content_manager() else {
        return;
    };
    content.remove_all_style_sheets();
    content.remove_all_scripts();
    let frames = UserContentInjectedFrames::TopFrame;
    if !options.custom_css.trim().is_empty() {
        let level = UserStyleLevel::Author;
        content.add_style_sheet(&UserStyleSheet::new(&options.custom_css, frames, level, &[], &[]));
    }
    if !options.custom_js.trim().is_empty() {
        let time = UserScriptInjectionTime::End;
        content.add_script(&UserScript::new(&options.custom_js, frames, time, &[], &[]));
    }
}

/// WebKit ignores a user agent that does not follow the header grammar.
pub fn accepts_user_agent(agent: &str) -> bool {
    let settings = webkit2gtk::Settings::new();
    settings.set_user_agent(Some(agent));
    settings.user_agent().is_some_and(|used| used == agent)
}

pub fn match_shell_shortcut(event: &gdk::EventKey) -> Option<ShellCommand> {
    let state = event.state();
    let has_ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
    let has_alt = state.contains(gdk::ModifierType::MOD1_MASK);
    let has_shift = state.contains(gdk::ModifierType::SHIFT_MASK);
    let keyval = event.keyval();
    if keyval == gdk::keys::constants::F9 && !has_ctrl && !has_alt && !has_shift {
        return Some(ShellCommand::TogglePanel);
    }
    if !has_ctrl || has_alt {
        return None;
    }

    let ch = keyval.to_unicode().map(|c| c.to_ascii_lowercase());
    match (ch, has_shift) {
        (Some('k'), false) => Some(ShellCommand::ToggleMagicBar),
        (Some('n'), false) => Some(ShellCommand::AddService),
        (Some('\\'), false) => Some(ShellCommand::ToggleSplit),
        (Some('o'), true) => Some(ShellCommand::PopoutActive),
        (Some('r'), false) => Some(ShellCommand::ReloadActive),
        (Some('b'), false) => Some(ShellCommand::ToggleRail),
        (Some('f'), false) => Some(ShellCommand::Find),
        (Some('t'), false) => Some(ShellCommand::NewTab),
        (Some('j'), false) => Some(ShellCommand::ToggleDownloads),
        (Some('+' | '='), _) => Some(ShellCommand::Zoom(ZoomStep::In)),
        (Some('-'), _) => Some(ShellCommand::Zoom(ZoomStep::Out)),
        (Some('0'), _) => Some(ShellCommand::Zoom(ZoomStep::Reset)),
        (Some(digit @ '1'..='9'), false) => {
            Some(ShellCommand::SwitchIndex((digit as u8 - b'1') as usize))
        }
        _ => None,
    }
}

/// The keys that only mean something to the shell while a tab is open.
pub fn match_tab_shortcut(event: &gdk::EventKey) -> Option<ShellCommand> {
    let state = event.state();
    let others = gdk::ModifierType::MOD1_MASK | gdk::ModifierType::SHIFT_MASK;
    if !state.contains(gdk::ModifierType::CONTROL_MASK) || state.intersects(others) {
        return None;
    }
    match event.keyval().to_unicode().map(|c| c.to_ascii_lowercase()) {
        Some('w') => Some(ShellCommand::CloseTab),
        Some('l') => Some(ShellCommand::FocusAddress),
        _ => None,
    }
}
