mod activity;
mod commands;
mod downloads;
mod find;
mod header;
mod mini_window;
mod modals;
mod notifications;
mod panel;
mod peek;
mod permissions;
mod quiet;
mod rail;
mod rail_drag;
mod snippets;
mod stage;
mod tabs;
mod todos;
mod translation;
mod tray;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use webkit2gtk::WebView;

use crate::database::Database;
use crate::domain::tabs::{PageProblem, TabOrigins};
use crate::domain::types::{
    AppState, PanelPage, RailEntry, ThemeMode, WindowGeometry, WINDOW_MIN_HEIGHT, WINDOW_MIN_WIDTH,
};
use crate::persistence::StateStore;
use crate::platform::tray::Tray;
use crate::ui::icons::{build_icon, icon_button, Icon};
use crate::ui::panel::SidePanel;
use crate::ui::snippets::SnippetsPage;
use crate::ui::todos::TodosPage;
use crate::ui::translation::TranslationPage;
use crate::ui::webviews::{
    match_shell_shortcut, PageEvent, WebViewCallbacks, WebViewPool, FIND_HOST_CLASS,
};

const MAX_RECENT: usize = 12;
const RAIL_WIDTH: i32 = 68;
const COMPACT_RAIL_WIDTH: i32 = 50;
const STATUS_MIN_WIDTH: i32 = 50;
const GEOMETRY_SETTLE: Duration = Duration::from_millis(400);
const BACKGROUND_LOAD_INTERVAL: Duration = Duration::from_millis(250);
/// Pages can change their title or address all the time.
const PAGE_CHANGE_DELAY: Duration = Duration::from_millis(40);
/// About 10 s, so that a page that never finishes does not hold up the others.
const BACKGROUND_LOAD_MAX_WAITS: u32 = 40;

pub use tray::show_window;

pub struct AppController {
    store: StateStore,
    state: AppState,
    recent_ids: Vec<String>,
    window: gtk::ApplicationWindow,
    root: gtk::Box,
    rail: gtk::Box,
    workspace_btn_box: gtk::Box,
    services_box: gtk::Box,
    /// The workspace that the rail shows, and one entry for each child of `services_box`.
    rail_shown: (String, Vec<RailEntry>),
    /// While an item is pressed or dragged, the rail is not rebuilt: that would destroy its widget.
    rail_pressed: Rc<Cell<bool>>,
    rail_drag: Option<RailEntry>,
    rail_outdated: bool,
    theme_btn: gtk::Button,
    unread_btn: gtk::Button,
    quiet_btn: gtk::Button,
    header_box: gtk::Box,
    tab_bar: tabs::TabBar,
    tabs_unsaved: bool,
    tab_origins: TabOrigins,
    /// Services whose new address was offered since the start.
    offered_addresses: HashSet<String>,
    /// The apps with a service when the system was last told which links open here.
    linked_schemes: Option<Vec<&'static str>>,
    header_actions: gtk::Box,
    status_box: gtk::Box,
    status_shown: Vec<activity::Status>,
    header_is_narrow: bool,
    stage_box: gtk::Box,
    /// The stage with the previews over it.
    stage_layers: gtk::Overlay,
    /// The problem that the stage shows instead of the page of the active tab.
    shown_problem: Option<PageProblem>,
    /// From bottom to top.
    peeks: Vec<peek::Peek>,
    keyboard_held_since: Cell<Instant>,
    find: Option<find::FindBar>,
    pool: WebViewPool,
    pages: activity::Pages,
    magic_bar_win: Option<gtk::Window>,
    self_ref: Option<Rc<RefCell<AppController>>>,
    tray: Option<Tray>,
    last_active_service: Option<String>,
    last_on_stage: Vec<String>,
    // Size and state the window was last seen with; the size is the one it has unmaximized.
    seen_geometry: Option<WindowGeometry>,
    loading_in_background: bool,
    notifications: notifications::Slots,
    /// The desktop notifications about todos, each with the first todo that it names.
    reminders: HashMap<u32, i64>,
    watching_quiet_end: bool,
    downloads: downloads::Downloads,
    panel: Rc<SidePanel>,
    todos: Rc<TodosPage>,
    snippets: Rc<SnippetsPage>,
    translation: Rc<TranslationPage>,
    /// The last change of the translation service. It can still wait for the password store.
    translation_setup: Option<glib::JoinHandle<()>>,
    /// The page where the user last clicked or pressed a key, and when.
    pressed_page: RefCell<Option<(glib::WeakRef<WebView>, Instant)>>,
    /// The number of overdue todos on the button of the panel, and the day when it was put there.
    overdue: Option<(String, i64)>,
    /// Opened when it is needed first.
    database: Option<Database>,
    /// Only a newer version of the app can open the file.
    has_newer_todos: bool,
}

fn restore_geometry(window: &gtk::ApplicationWindow, geometry: &WindowGeometry) {
    // Window managers place a new window on the monitor that has the pointer.
    let work_area = gdk::Display::default()
        .and_then(|display| {
            let (_, x, y) = display.default_seat()?.pointer()?.position();
            display.monitor_at_point(x, y)
        })
        .map(|monitor| monitor.workarea());
    let (max_width, max_height) =
        work_area.map_or((i32::MAX, i32::MAX), |area| (area.width(), area.height()));
    window.set_default_size(geometry.width.min(max_width), geometry.height.min(max_height));
    window.set_size_request(
        WINDOW_MIN_WIDTH.min(max_width),
        WINDOW_MIN_HEIGHT.min(max_height),
    );
    if geometry.maximized {
        maximize_once_mapped(window);
    }
}

/// Window managers take the size a window is mapped with as the one to unmaximize to. Awesome
/// counts the titlebar in it if the window is already maximized by then, so it would shrink.
fn maximize_once_mapped(window: &gtk::ApplicationWindow) {
    let handler = Rc::new(Cell::new(None));
    let id = window.connect_map({
        let handler = Rc::clone(&handler);
        move |window| {
            if let Some(id) = handler.take() {
                window.disconnect(id);
            }
            window.maximize();
        }
    });
    handler.set(Some(id));
}

pub(super) fn set_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    let context = widget.style_context();
    if on {
        context.add_class(class);
    } else {
        context.remove_class(class);
    }
}

fn last_button(widget: &gtk::Widget) -> Option<gtk::Widget> {
    let children = widget.downcast_ref::<gtk::Container>().map(ContainerExt::children);
    let inside = children.unwrap_or_default().iter().rev().find_map(last_button);
    inside.or_else(|| Some(widget.clone()).filter(WidgetExt::can_default))
}

/// Enter presses the default button of the window, which every page dialog sets when it opens. It
/// must be the one of the dialog with the keyboard, not of one in the other page of a split.
fn choose_default_button(window: &gtk::ApplicationWindow) {
    let focus = window.focused_widget();
    let page = focus.and_then(|focus| focus.ancestor(WebView::static_type()));
    let dialog = page.and_then(|page| page.downcast::<WebView>().ok()?.focus_child());
    window.set_default(dialog.as_ref().and_then(last_button).as_ref());
}

pub fn build_main_window(app: &gtk::Application) -> gtk::ApplicationWindow {
    let store = StateStore::from_env();
    if let Err(err) = store.finish_deletions() {
        let _ = writeln!(std::io::stderr(), "Could not delete all data of a service: {err}");
    }
    let initial_state = store.load();
    let last_active_service = initial_state.active_service_id.clone();
    let last_on_stage = initial_state.on_stage();
    let start_minimized = initial_state.settings.start_minimized;

    let window = gtk::ApplicationWindow::new(app);
    window.set_title("Switchboard");
    restore_geometry(&window, &initial_state.window);

    let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    root.style_context().add_class("app-root");
    window.add(&root);

    let rail = gtk::Box::new(gtk::Orientation::Vertical, 4);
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
    search_rail_btn.set_focus_on_click(false);
    rail.pack_start(&search_rail_btn, false, false, 2);

    let unread_btn = icon_button(Icon::Inbox, 15, None, Some("Unread messages"));
    let quiet_btn = gtk::Button::new();
    for btn in [&unread_btn, &quiet_btn] {
        btn.set_halign(gtk::Align::Center);
        btn.style_context().add_class("rail-search-btn");
        rail.pack_start(btn, false, false, 2);
    }

    let theme_btn = gtk::Button::new();
    theme_btn.set_tooltip_text(Some("Switch to dark theme"));
    theme_btn.set_halign(gtk::Align::Center);
    theme_btn.style_context().add_class("rail-search-btn");
    rail.pack_start(&theme_btn, false, false, 2);

    let settings_btn = icon_button(Icon::Settings, 15, None, Some("Settings"));
    settings_btn.set_halign(gtk::Align::Center);
    settings_btn.style_context().add_class("rail-search-btn");
    rail.pack_start(&settings_btn, false, false, 2);

    root.pack_start(&rail, false, false, 0);

    let weak_holder: Rc<RefCell<Option<std::rc::Weak<RefCell<AppController>>>>> =
        Rc::new(RefCell::new(None));

    let downloads = {
        let holder = Rc::clone(&weak_holder);
        downloads::Downloads::new(store.load_downloads(), move |action| {
            if let Some(rc) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                AppController::run_download_action(&rc, action);
            }
        })
    };

    let todos = {
        let holder = Rc::clone(&weak_holder);
        let page_name = move || {
            let ctrl = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade)?;
            let link = ctrl.try_borrow().ok()?.page_to_link();
            link.map(|link| link.name)
        };
        let holder = Rc::clone(&weak_holder);
        Rc::new(TodosPage::new(page_name, move |action| {
            if let Some(rc) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                AppController::run_todo_action(&rc, action);
            }
        }))
    };
    let snippets = {
        let holder = Rc::clone(&weak_holder);
        let page_name = move || {
            let ctrl = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade)?;
            let target = ctrl.try_borrow().ok()?.snippet_target();
            target.map(|target| target.name)
        };
        let holder = Rc::clone(&weak_holder);
        Rc::new(SnippetsPage::new(page_name, move |action| {
            if let Some(rc) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                AppController::run_snippet_action(&rc, action);
            }
        }))
    };
    let translation = {
        let holder = Rc::clone(&weak_holder);
        TranslationPage::new(move |action| {
            if let Some(rc) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                AppController::run_translation_action(&rc, action);
            }
        })
    };
    let pages = [
        (PanelPage::Todos, &todos.root),
        (PanelPage::Snippets, &snippets.root),
        (PanelPage::Translate, &translation.root),
    ];
    let panel = Rc::new(SidePanel::new(&pages));

    // Right main column: whisper-thin 36px header strip + stage.
    let main_col = gtk::Box::new(gtk::Orientation::Vertical, 0);
    main_col.set_hexpand(true);
    main_col.style_context().add_class(FIND_HOST_CLASS);
    let header_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    // The header is rebuilt with every page title, but its last two buttons stay.
    let header_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    header_row.style_context().add_class("header-strip");
    header_row.pack_start(&header_box, true, true, 0);
    let status_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    status_box.set_no_show_all(true);
    // Any number of pages can be in it, and the window must not grow with them.
    let status_scroller = tabs::sideways_scroller(&status_box);
    status_scroller.set_min_content_width(STATUS_MIN_WIDTH);
    status_scroller.set_no_show_all(true);
    status_box.bind_property("visible", &status_scroller, "visible").sync_create().build();
    header_row.pack_start(&status_scroller, false, false, 0);
    // The buttons keep their place when the status changes.
    let header_actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    header_row.pack_start(&header_actions, false, false, 0);
    header_row.pack_start(&downloads.button, false, false, 0);
    header_row.pack_start(&panel.button, false, false, 0);
    main_col.pack_start(&header_row, false, false, 0);
    let tab_bar = tabs::TabBar::new(&main_col);

    let stage_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    stage_box.set_hexpand(true);
    stage_box.set_vexpand(true);
    stage_box.style_context().add_class("stage-canvas");
    let stage_layers = gtk::Overlay::new();
    stage_layers.add(&stage_box);
    let stage_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    stage_row.pack_start(&stage_layers, true, true, 0);
    stage_row.pack_start(&downloads.drawer.root, false, false, 0);
    stage_row.pack_start(&panel.root, false, false, 0);
    main_col.pack_start(&stage_row, true, true, 0);

    root.pack_start(&main_col, true, true, 0);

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
        on_context_created: {
            let holder = Rc::clone(&weak_holder);
            Rc::new(move |session_id, context| {
                if let Some(ctrl) = holder.borrow().as_ref() {
                    downloads::connect_context(ctrl, session_id, context);
                }
            })
        },
        on_view_created: {
            let holder = Rc::clone(&weak_holder);
            Rc::new(move |id, service, view| {
                let ctrl = holder.borrow().clone().unwrap_or_default();
                downloads::connect_view(view);
                translation::connect_view(&ctrl, view);
                // Before the permissions, which refuse what they do not ask about.
                if let Some(service) = service {
                    notifications::connect_view(&ctrl, service, view);
                }
                let service_id = service.map(|service| service.id.as_str());
                permissions::attach(&ctrl, view, id.name(), service_id)
            })
        },
        on_link: {
            let holder = Rc::clone(&weak_holder);
            Rc::new(move |source, url, by_click| {
                let rc = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade);
                rc.is_some_and(|rc| AppController::follow_new_window_link(&rc, source, url, by_click))
            })
        },
        on_window: {
            let holder = Rc::clone(&weak_holder);
            Rc::new(move |source, opener| {
                let rc = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade)?;
                AppController::open_script_window(&rc, source, opener)
            })
        },
        on_page_event: {
            let holder = Rc::clone(&weak_holder);
            let is_pending = Rc::new(Cell::new(false));
            // WebKit reports from within calls that are made while the controller is borrowed.
            Rc::new(move |id, event| {
                let changed = event == PageEvent::Changed;
                if changed && is_pending.replace(true) {
                    return;
                }
                let (holder, is_pending) = (Rc::clone(&holder), Rc::clone(&is_pending));
                let id = id.to_string();
                let delay = if changed { PAGE_CHANGE_DELAY } else { Duration::ZERO };
                glib::timeout_add_local_once(delay, move || {
                    if changed {
                        is_pending.set(false);
                    }
                    if let Some(rc) = holder.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        AppController::on_page_event(&rc, &id, event);
                    }
                });
            })
        },
    };

    let mut pool = WebViewPool::new(store.clone(), callbacks);
    for service in &initial_state.services {
        pool.load_custom_icon(&service.id);
    }
    let controller = Rc::new(RefCell::new(AppController {
        store,
        state: initial_state,
        recent_ids: Vec::new(),
        window: window.clone(),
        root: root.clone(),
        rail,
        workspace_btn_box,
        services_box,
        rail_shown: Default::default(),
        rail_pressed: Default::default(),
        rail_drag: None,
        rail_outdated: false,
        theme_btn: theme_btn.clone(),
        unread_btn,
        quiet_btn,
        header_box,
        tab_bar,
        tab_origins: TabOrigins::default(),
        offered_addresses: HashSet::new(),
        linked_schemes: None,
        tabs_unsaved: false,
        header_actions,
        status_box,
        status_shown: Vec::new(),
        header_is_narrow: false,
        stage_box,
        stage_layers,
        shown_problem: None,
        peeks: Vec::new(),
        keyboard_held_since: Cell::new(Instant::now()),
        find: None,
        pool,
        pages: Default::default(),
        magic_bar_win: None,
        self_ref: None,
        tray: None,
        last_active_service,
        last_on_stage,
        seen_geometry: None,
        loading_in_background: false,
        notifications: Default::default(),
        reminders: HashMap::new(),
        watching_quiet_end: false,
        downloads,
        panel,
        todos,
        snippets,
        translation,
        translation_setup: None,
        pressed_page: RefCell::default(),
        overdue: None,
        database: None,
        has_newer_todos: false,
    }));

    *weak_holder.borrow_mut() = Some(Rc::downgrade(&controller));
    controller.borrow_mut().self_ref = Some(Rc::clone(&controller));

    AppController::accept_rail_drops(&controller, scrolled_services.vadjustment());
    AppController::connect_tab_bar(&controller);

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

    {
        let ctrl = Rc::clone(&controller);
        settings_btn.connect_clicked(move |_| {
            AppController::open_settings_modal(&ctrl);
        });
    }

    // Window-level shortcuts when shell chrome has focus.
    {
        let ctrl = Rc::clone(&controller);
        window.connect_key_press_event(move |window, event| {
            choose_default_button(window);
            if AppController::close_peek_with_key(&ctrl, event) {
                return glib::Propagation::Stop;
            }
            let tab_command = ctrl.borrow().match_tab_shortcut(event);
            if let Some(cmd) = match_shell_shortcut(event).or(tab_command) {
                AppController::dispatch_command(&ctrl, cmd);
                return glib::Propagation::Stop;
            }
            AppController::hold_keyboard(&ctrl).into()
        });
    }

    // GTK can emit these events while the controller is borrowed, so they only arm a timer. The
    // timer reads the settled window, whatever order the size and state events arrived in.
    {
        let ctrl = Rc::downgrade(&controller);
        let latest = Rc::new(Cell::new(0u32));
        let schedule_save = move || {
            let ticket = latest.get().wrapping_add(1);
            latest.set(ticket);
            let ctrl = ctrl.clone();
            let latest = Rc::clone(&latest);
            glib::timeout_add_local_once(GEOMETRY_SETTLE, move || {
                if latest.get() != ticket {
                    return;
                }
                if let Some(ctrl) = ctrl.upgrade() {
                    if let Ok(mut c) = ctrl.try_borrow_mut() {
                        c.save_geometry();
                        c.fit_header();
                    }
                }
            });
        };
        let on_state = schedule_save.clone();
        window.connect_configure_event(move |_, _| {
            schedule_save();
            false
        });
        window.connect_window_state_event(move |_, _| {
            on_state();
            glib::Propagation::Proceed
        });
    }
    {
        let ctrl = Rc::clone(&controller);
        window.connect_delete_event(move |_, _| {
            if let Ok(mut c) = ctrl.try_borrow_mut() {
                c.save_geometry();
            }
            if AppController::close_to_tray(&ctrl) || AppController::ask_before_quit(&ctrl) {
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }

    {
        let ctrl = Rc::downgrade(&controller);
        let open_link = gio::SimpleAction::new("open-link", Some(glib::VariantTy::STRING));
        open_link.connect_activate(move |_, link| {
            if let (Some(ctrl), Some(link)) = (ctrl.upgrade(), link.and_then(|l| l.str())) {
                AppController::open_link(&ctrl, link, None);
            }
        });
        app.add_action(&open_link);
    }

    // Graceful teardown.
    {
        let ctrl = Rc::clone(&controller);
        window.connect_destroy(move |_| {
            if let Ok(mut c) = ctrl.try_borrow_mut() {
                c.shut_down();
            }
        });
    }

    AppController::start_quiet(&controller);
    AppController::start_notifications(&controller);
    AppController::start_downloads(&controller);
    AppController::start_panel(&controller);
    AppController::start_reminders(&controller);
    controller.borrow_mut().follow_linked_apps();
    controller.borrow_mut().render_all();
    AppController::start_tray(&controller);
    root.show_all();
    controller.borrow().sync_layout();
    if start_minimized {
        AppController::guard_hidden_window(Rc::downgrade(&controller), true);
    } else {
        window.show();
        // GTK gave the keyboard to a button, so a login dialog of the page would wait for a click.
        AppController::focus_stage(&controller);
        window.present();
    }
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

    fn save_geometry(&mut self) {
        // self_ref is cleared at teardown.
        if self.self_ref.is_none() {
            return;
        }
        let Some(state) = self.window.window().map(|surface| surface.state()) else {
            return;
        };
        if state.intersects(gdk::WindowState::WITHDRAWN | gdk::WindowState::FULLSCREEN) {
            return;
        }
        let maximized = state.contains(gdk::WindowState::MAXIMIZED);
        let (width, height) = match &self.seen_geometry {
            _ if !maximized => self.window.size(),
            Some(seen) => (seen.width, seen.height),
            None => self.window.default_size(),
        };
        let now = WindowGeometry {
            width,
            height,
            maximized,
        };
        let Some(before) = self.seen_geometry.replace(now.clone()) else {
            return;
        };
        let next = self.state.window.after_change(&before, &now);
        if next != self.state.window {
            self.state.window = next;
            self.persist();
        }
    }

    fn save_and_render(&mut self) {
        self.track_active_change();
        self.follow_call();
        self.follow_linked_apps();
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
        self.pool.set_dark(is_dark);
    }

    fn sync_layout(&self) {
        let settings = &self.state.settings;
        self.root.reorder_child(&self.rail, i32::from(settings.rail_on_right));
        set_class(&self.rail, "is-right", settings.rail_on_right);
        set_class(&self.rail, "is-compact", settings.compact_tiles);
        let width = if settings.compact_tiles { COMPACT_RAIL_WIDTH } else { RAIL_WIDTH };
        self.rail.set_size_request(width, -1);
        self.rail.set_visible(!settings.rail_collapsed);
    }

    /// Applies the layout settings. The stage is left alone, so that no page is touched.
    fn relayout(&mut self) {
        self.sync_layout();
        self.render_workspace_switcher();
        self.render_rail();
        self.render_header();
        self.render_status();
    }

    fn render_all(&mut self) {
        self.sync_theme();
        self.render_workspace_switcher();
        self.render_rail();
        self.render_header();
        self.render_status();
        self.render_tabs();
        self.refresh_stage();
        self.show_downloads();
        self.load_in_background();
    }

    /// Unread counts come from page titles, so the services out of sight are loaded too: one at a
    /// time, after the one on screen.
    fn load_in_background(&mut self) {
        let none_left = self.state.next_to_load(|id| self.pool.is_loaded(id)).is_none();
        if self.loading_in_background || none_left {
            return;
        }
        let Some(ctrl) = self.self_ref.as_ref().map(Rc::downgrade) else {
            return;
        };
        self.loading_in_background = true;
        let mut current = self.state.active_service_id.clone();
        let mut waits = 0;
        glib::timeout_add_local(BACKGROUND_LOAD_INTERVAL, move || {
            let Some(ctrl) = ctrl.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let Ok(mut c) = ctrl.try_borrow_mut() else {
                return glib::ControlFlow::Continue;
            };
            let c = &mut *c;
            // self_ref is cleared at teardown.
            if c.self_ref.is_none() {
                return glib::ControlFlow::Break;
            }
            waits += 1;
            let busy = current.as_ref().is_some_and(|id| c.pool.is_loading(id));
            if busy && waits < BACKGROUND_LOAD_MAX_WAITS {
                return glib::ControlFlow::Continue;
            }
            let Some(next) = c.state.next_to_load(|id| c.pool.is_loaded(id)) else {
                c.loading_in_background = false;
                return glib::ControlFlow::Break;
            };
            c.pool.ensure_view(next);
            current = Some(next.id.clone());
            waits = 0;
            glib::ControlFlow::Continue
        });
    }
}
