mod commands;
mod header;
mod modals;
mod rail;
mod stage;

use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

use crate::domain::types::{AppState, ThemeMode, WINDOW_MIN_HEIGHT, WINDOW_MIN_WIDTH};
use crate::persistence::StateStore;
use crate::ui::icons::{build_icon, icon_button, Icon};
use crate::ui::webviews::{match_shell_shortcut, WebViewCallbacks, WebViewPool};

const MAX_RECENT: usize = 12;

pub struct AppController {
    store: StateStore,
    state: AppState,
    recent_ids: Vec<String>,
    window: gtk::ApplicationWindow,
    workspace_btn_box: gtk::Box,
    services_box: gtk::Box,
    theme_btn: gtk::Button,
    header_box: gtk::Box,
    stage_box: gtk::Box,
    pool: WebViewPool,
    magic_bar_win: Option<gtk::Window>,
    self_ref: Option<Rc<RefCell<AppController>>>,
    last_active_service: Option<String>,
}

pub fn build_main_window(app: &gtk::Application) -> gtk::ApplicationWindow {
    let store = StateStore::from_env();
    let initial_state = store.load();
    let last_active_service = initial_state.active_service_id.clone();

    let window = gtk::ApplicationWindow::new(app);
    window.set_title("Switchboard");
    window.set_default_size(1280, 820);
    window.set_size_request(WINDOW_MIN_WIDTH, WINDOW_MIN_HEIGHT);

    let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    root.style_context().add_class("app-root");
    window.add(&root);

    // Left rail (68px, soft macOS light gray).
    let rail = gtk::Box::new(gtk::Orientation::Vertical, 4);
    rail.set_size_request(68, -1);
    rail.set_hexpand(false);
    rail.set_halign(gtk::Align::Start);
    rail.style_context().add_class("rail");

    let workspace_btn_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    rail.pack_start(&workspace_btn_box, false, false, 0);

    let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
    sep.style_context().add_class("rail-sep");
    rail.pack_start(&sep, false, false, 0);

    let scrolled_services = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scrolled_services.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scrolled_services.set_hexpand(false);
    let services_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    services_box.set_hexpand(false);
    services_box.set_halign(gtk::Align::Fill);
    scrolled_services.add(&services_box);
    rail.pack_start(&scrolled_services, true, true, 0);

    let add_btn = icon_button(Icon::Plus, 18, None, Some("Add service (Ctrl+N)"));
    add_btn.set_halign(gtk::Align::Center);
    add_btn.style_context().add_class("rail-action-btn");
    rail.pack_start(&add_btn, false, false, 4);

    let search_rail_btn = icon_button(Icon::Search, 15, None, Some("Open Magic Bar (Ctrl+K)"));
    search_rail_btn.set_halign(gtk::Align::Center);
    search_rail_btn.style_context().add_class("rail-search-btn");
    rail.pack_start(&search_rail_btn, false, false, 2);

    let theme_btn = gtk::Button::new();
    theme_btn.set_tooltip_text(Some("Switch to dark theme"));
    theme_btn.set_halign(gtk::Align::Center);
    theme_btn.style_context().add_class("rail-search-btn");
    rail.pack_start(&theme_btn, false, false, 2);

    root.pack_start(&rail, false, false, 0);

    // Right main column: whisper-thin 36px header strip + stage.
    let main_col = gtk::Box::new(gtk::Orientation::Vertical, 0);
    main_col.set_hexpand(true);
    let header_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    header_box.style_context().add_class("header-strip");
    main_col.pack_start(&header_box, false, false, 0);

    let stage_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    stage_box.set_hexpand(true);
    stage_box.set_vexpand(true);
    stage_box.style_context().add_class("stage-canvas");
    main_col.pack_start(&stage_box, true, true, 0);

    root.pack_start(&main_col, true, true, 0);

    let weak_holder: Rc<RefCell<Option<std::rc::Weak<RefCell<AppController>>>>> =
        Rc::new(RefCell::new(None));

    let callbacks = WebViewCallbacks {
        on_runtime_changed: {
            let holder = Rc::clone(&weak_holder);
            Rc::new(move || {
                if let Some(rc) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    if let Ok(mut ctrl) = rc.try_borrow_mut() {
                        ctrl.render_rail();
                        ctrl.render_header();
                    }
                }
            })
        },
        on_favicon_changed: {
            let holder = Rc::clone(&weak_holder);
            Rc::new(move || {
                if let Some(rc) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    if let Ok(mut ctrl) = rc.try_borrow_mut() {
                        if ctrl.pool.refresh_favicons() {
                            ctrl.render_rail();
                            ctrl.render_header();
                        }
                    }
                }
            })
        },
        on_popout_closed: {
            let holder = Rc::clone(&weak_holder);
            Rc::new(move |service_id| {
                if let Some(rc) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    if let Ok(mut ctrl) = rc.try_borrow_mut() {
                        ctrl.pool.clear_closed_popout(&service_id);
                        ctrl.state.bring_back_service(&service_id);
                        ctrl.save_and_render();
                    }
                }
            })
        },
        on_command: {
            let holder = Rc::clone(&weak_holder);
            Rc::new(move |cmd| {
                if let Some(rc) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    AppController::dispatch_command(&rc, cmd);
                }
            })
        },
    };

    let pool = WebViewPool::new(store.clone(), callbacks);
    let controller = Rc::new(RefCell::new(AppController {
        store,
        state: initial_state,
        recent_ids: Vec::new(),
        window: window.clone(),
        workspace_btn_box,
        services_box,
        theme_btn: theme_btn.clone(),
        header_box,
        stage_box,
        pool,
        magic_bar_win: None,
        self_ref: None,
        last_active_service,
    }));

    *weak_holder.borrow_mut() = Some(Rc::downgrade(&controller));
    controller.borrow_mut().self_ref = Some(Rc::clone(&controller));

    // Rail buttons.
    {
        let ctrl = Rc::clone(&controller);
        add_btn.connect_clicked(move |_| {
            AppController::open_add_service_modal(&ctrl, None, None);
        });
    }
    {
        let ctrl = Rc::clone(&controller);
        search_rail_btn.connect_clicked(move |_| {
            AppController::toggle_magic_bar(&ctrl);
        });
    }
    {
        let ctrl = Rc::clone(&controller);
        theme_btn.connect_clicked(move |_| {
            let mut c = ctrl.borrow_mut();
            c.state.toggle_theme();
            c.save_and_render();
        });
    }

    // Window-level shortcuts when shell chrome has focus.
    {
        let ctrl = Rc::clone(&controller);
        window.connect_key_press_event(move |_w, event| {
            if let Some(cmd) = match_shell_shortcut(event) {
                AppController::dispatch_command(&ctrl, cmd);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }

    // Graceful teardown.
    {
        let ctrl = Rc::clone(&controller);
        window.connect_destroy(move |_| {
            if let Ok(mut c) = ctrl.try_borrow_mut() {
                c.pool.destroy_all();
                c.self_ref = None;
            }
        });
    }

    controller.borrow_mut().render_all();
    window.show_all();
    window.present();
    window
}

impl AppController {
    fn self_rc(&self) -> Option<Rc<RefCell<Self>>> {
        self.self_ref.as_ref().map(Rc::clone)
    }

    fn record_recent(&mut self, entry_id: String) {
        self.recent_ids.retain(|id| id != &entry_id);
        self.recent_ids.insert(0, entry_id);
        self.recent_ids.truncate(MAX_RECENT);
    }

    fn track_active_change(&mut self) {
        let next = self.state.active_service_id.clone();
        if let (Some(prev), Some(curr)) = (&self.last_active_service, &next) {
            if prev != curr {
                self.record_recent(format!("svc:{prev}"));
            }
        }
        self.last_active_service = next;
    }

    fn persist(&self) {
        if let Err(err) = self.store.save(&self.state) {
            // eprintln! panics when stderr is unwritable, which would abort the app here.
            let _ = writeln!(std::io::stderr(), "Failed to save Switchboard state: {err:#}");
        }
    }

    fn save_and_render(&mut self) {
        self.track_active_change();
        self.persist();
        self.render_all();
    }

    fn sync_theme(&self) {
        let is_dark = self.state.theme == ThemeMode::Dark;
        let ctx = self.window.style_context();
        if is_dark {
            ctx.add_class("theme-dark");
            self.theme_btn.set_tooltip_text(Some("Switch to light theme"));
        } else {
            ctx.remove_class("theme-dark");
            self.theme_btn.set_tooltip_text(Some("Switch to dark theme"));
        }
        for child in self.theme_btn.children() {
            self.theme_btn.remove(&child);
        }
        self.theme_btn.add(&build_icon(
            if is_dark { Icon::Sun } else { Icon::Moon },
            15,
        ));
        self.theme_btn.show_all();
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_application_prefer_dark_theme(is_dark);
        }
    }

    fn render_all(&mut self) {
        self.sync_theme();
        self.render_workspace_switcher();
        self.render_rail();
        self.render_header();
        self.render_stage();
    }
}
