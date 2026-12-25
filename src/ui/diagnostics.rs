use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib, pango};
use webkit2gtk::{WebsiteDataManager, WebsiteDataManagerExtManual, WebsiteDataTypes};

use crate::domain::tabs::TABS_SESSION;
use crate::domain::types::AppState;
use crate::persistence::StateStore;
use crate::platform::diagnostics::{
    clear_stopped_cache, http_cache_dir, report, service_usage, versions, ServiceUsage,
};
use crate::ui::dialogs::open_confirm_dialog;

type LiveData = dyn Fn(&str) -> Option<WebsiteDataManager>;

struct Row {
    data: gtk::Label,
    cache: gtk::Label,
    clear: gtk::Button,
}

struct Page {
    store: StateStore,
    state: AppState,
    /// Id and name of every service, and then of the browser tabs.
    sessions: Vec<(String, String)>,
    live_data: Box<LiveData>,
    rows: Vec<Row>,
    usage: RefCell<Vec<Option<ServiceUsage>>>,
    status: gtk::Label,
    export: gtk::Button,
}

/// `live_data` returns the data manager of a session whose web view exists right now, because
/// only WebKit itself can clear the cache of a running view without breaking it.
pub fn build_diagnostics_page(
    store: &StateStore,
    state: &AppState,
    live_data: impl Fn(&str) -> Option<WebsiteDataManager> + 'static,
) -> gtk::Widget {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 12);

    let version_grid = grid();
    for (line, (name, version)) in (0..).zip(versions()) {
        version_grid.attach(&heading(name), 0, line, 1, 1);
        let value = text_label(&version);
        value.set_selectable(true);
        version_grid.attach(&value, 1, line, 1, 1);
    }
    root.pack_start(&version_grid, false, false, 0);

    let table = grid();
    for (column, title) in (0..).zip(["Service", "Data", "Cache"]) {
        table.attach(&heading(title), column, 0, 1, 1);
    }
    let mut sessions: Vec<(String, String)> =
        state.services.iter().map(|s| (s.id.clone(), s.name.clone())).collect();
    sessions.push((TABS_SESSION.to_string(), "Browser tabs".to_string()));
    let mut rows = Vec::new();
    for (line, (_, session_name)) in (1..).zip(&sessions) {
        let name = text_label(session_name);
        name.set_hexpand(true);
        name.set_single_line_mode(true);
        name.set_ellipsize(pango::EllipsizeMode::End);
        let clear = gtk::Button::with_label("Clear cache");
        clear.style_context().add_class("btn-secondary");
        clear.set_tooltip_text(Some(&format!("Clear cache for {session_name}")));
        let row = Row {
            data: text_label(""),
            cache: text_label(""),
            clear,
        };
        table.attach(&name, 0, line, 1, 1);
        table.attach(&row.data, 1, line, 1, 1);
        table.attach(&row.cache, 2, line, 1, 1);
        table.attach(&row.clear, 3, line, 1, 1);
        rows.push(row);
    }
    let scroller = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroller.set_propagate_natural_height(true);
    scroller.set_max_content_height(200);
    scroller.add(&table);
    root.pack_start(&scroller, true, true, 0);

    let note = text_label(
        "Clearing the cache only removes downloaded copies of pages and images. \
         Sign-ins, site data and offline files stay. Files in your download folder are not \
         counted, and their list is cleared in the downloads panel (Ctrl+J).",
    );
    note.set_line_wrap(true);
    note.set_max_width_chars(60);
    root.pack_start(&note, false, false, 0);

    let clear_tabs = gtk::Button::with_label("Clear all browser tab data…");
    clear_tabs.style_context().add_class("btn-secondary");
    clear_tabs.set_halign(gtk::Align::Start);
    clear_tabs.set_tooltip_text(Some(
        "Delete the sign-ins, site data and cache that all browser tabs share",
    ));
    root.pack_start(&clear_tabs, false, false, 0);

    let status = text_label("");
    status.set_line_wrap(true);
    status.set_max_width_chars(60);
    root.pack_start(&status, false, false, 0);

    let export = gtk::Button::with_label("Export report…");
    export.style_context().add_class("btn-secondary");
    export.set_halign(gtk::Align::Start);
    export.set_tooltip_text(Some(
        "Save versions, counts and sizes to a text file, without service names or addresses",
    ));
    root.pack_start(&export, false, false, 0);

    let page = Rc::new(Page {
        store: store.clone(),
        state: state.clone(),
        sessions,
        live_data: Box::new(live_data),
        usage: RefCell::new(vec![None; rows.len()]),
        rows,
        status,
        export,
    });
    // Only these handlers own the page, so it ends with its widgets.
    for (index, row) in page.rows.iter().enumerate() {
        let page = Rc::clone(&page);
        row.clear.connect_clicked(move |_| page.clear(index, false));
    }
    {
        let page = Rc::downgrade(&page);
        clear_tabs.connect_clicked(move |button| {
            let window = button.toplevel().and_then(|top| top.downcast::<gtk::Window>().ok());
            let Some(window) = window else {
                return;
            };
            let page = page.clone();
            open_confirm_dialog(
                &window,
                "Clear all browser tab data?",
                "You are signed out of the sites in your browser tabs. Tabs that use the logins of \
                 a service, and the services, are not changed.",
                "Clear data",
                move || {
                    if let Some(page) = page.upgrade() {
                        page.clear(page.sessions.len() - 1, true);
                    }
                },
            );
        });
    }
    {
        let page = Rc::clone(&page);
        page.export
            .clone()
            .connect_clicked(move |_| page.export_report());
    }
    page.scan((0..page.rows.len()).collect());
    root.upcast()
}

impl Page {
    fn scan(self: &Rc<Self>, indexes: Vec<usize>) {
        let mut jobs = Vec::new();
        for index in indexes {
            if let (Some(row), Some((id, _))) = (self.rows.get(index), self.sessions.get(index)) {
                row.data.set_text("Scanning…");
                row.cache.set_text("Scanning…");
                row.clear.set_sensitive(false);
                self.export.set_sensitive(false);
                if let Some(slot) = self.usage.borrow_mut().get_mut(index) {
                    *slot = None;
                }
                jobs.push((index, id.clone()));
            }
        }
        let store = self.store.clone();
        let results = self.in_background(move |results| {
            for (index, id) in jobs {
                if results.send((index, service_usage(&store, &id))).is_err() {
                    return;
                }
            }
        });
        self.on_results(results, |page, (index, usage)| page.show_usage(index, usage));
    }

    fn show_usage(&self, index: usize, usage: ServiceUsage) {
        if let Some(row) = self.rows.get(index) {
            row.data.set_text(&glib::format_size(usage.data));
            row.cache.set_text(&glib::format_size(usage.cache));
            row.clear.set_sensitive(usage.cache > 0);
        }
        let mut all = self.usage.borrow_mut();
        if let Some(slot) = all.get_mut(index) {
            *slot = Some(usage);
        }
        self.export.set_sensitive(all.iter().all(Option::is_some));
    }

    /// Clears the cache, or `everything` of the browser tabs.
    fn clear(self: &Rc<Self>, index: usize, everything: bool) {
        let (Some(row), Some((id, _))) = (self.rows.get(index), self.sessions.get(index)) else {
            return;
        };
        // Also checked for a live view: WebKit follows a symlinked cache folder.
        if let Err(err) = http_cache_dir(&self.store, id) {
            self.show_status(&err.to_string(), true);
            return;
        }
        row.clear.set_sensitive(false);
        let results = if let Some(manager) = (self.live_data)(id) {
            let (sender, results) = mpsc::channel();
            let cache = WebsiteDataTypes::DISK_CACHE | WebsiteDataTypes::MEMORY_CACHE;
            manager.clear(
                if everything { WebsiteDataTypes::ALL } else { cache },
                glib::TimeSpan(0),
                gio::Cancellable::NONE,
                move |result| {
                    let _ = sender.send(result.map_err(|err| err.to_string()));
                },
            );
            results
        } else {
            let (store, id) = (self.store.clone(), id.clone());
            self.in_background(move |results| {
                let _ = results.send(if everything {
                    store.remove_tabs_session().map_err(|err| format!("Could not clear the data: {err}"))
                } else {
                    clear_stopped_cache(&store, &id).map_err(|err| err.to_string())
                });
            })
        };
        self.on_results(results, move |page, result| {
            match (result, page.sessions.get(index)) {
                (Err(err), _) => page.show_status(&err, true),
                (Ok(()), Some(_)) if everything => {
                    page.show_status("Cleared all browser tab data. Reload tabs that are open.", false);
                }
                (Ok(()), Some((_, name))) => {
                    page.show_status(&format!("Cleared the cache of {name}."), false);
                }
                (Ok(()), None) => {}
            }
            page.scan(vec![index]);
        });
    }

    fn in_background<T: Send + 'static>(
        &self,
        work: impl FnOnce(Sender<T>) + Send + 'static,
    ) -> Receiver<T> {
        let (sender, results) = mpsc::channel();
        if let Err(err) = std::thread::Builder::new().spawn(move || work(sender)) {
            self.show_status(&format!("Could not start a background task: {err}"), true);
        }
        results
    }

    /// Stops when the page is gone; the worker then notices that nobody listens.
    fn on_results<T: 'static>(
        self: &Rc<Self>,
        results: Receiver<T>,
        handle: impl Fn(&Rc<Self>, T) + 'static,
    ) {
        let page = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(50), move || loop {
            let Some(page) = page.upgrade() else {
                return glib::ControlFlow::Break;
            };
            match results.try_recv() {
                Ok(result) => handle(&page, result),
                Err(TryRecvError::Empty) => return glib::ControlFlow::Continue,
                Err(TryRecvError::Disconnected) => return glib::ControlFlow::Break,
            }
        });
    }

    fn show_status(&self, text: &str, is_error: bool) {
        self.status.set_text(text);
        let style = self.status.style_context();
        if is_error {
            style.add_class("error-banner");
        } else {
            style.remove_class("error-banner");
        }
    }

    fn export_report(self: &Rc<Self>) {
        let parent = self
            .export
            .toplevel()
            .and_then(|top| top.downcast::<gtk::Window>().ok());
        // Not a FileChooserNative: that one cannot take the dark theme class.
        let chooser = gtk::FileChooserDialog::with_buttons(
            Some("Export diagnostic report"),
            parent.as_ref(),
            gtk::FileChooserAction::Save,
            &[
                ("Cancel", gtk::ResponseType::Cancel),
                ("Export", gtk::ResponseType::Accept),
            ],
        );
        chooser.set_modal(true);
        chooser.set_default_response(gtk::ResponseType::Accept);
        if parent.is_some_and(|win| win.style_context().has_class("theme-dark")) {
            chooser.style_context().add_class("theme-dark");
        }
        chooser.set_do_overwrite_confirmation(true);
        chooser.set_current_name("switchboard-diagnostics.txt");
        let page = Rc::clone(self);
        glib::spawn_future_local(async move {
            let response = chooser.run_future().await;
            // GTK has already destroyed a dismissed dialog, so it must not be asked for a file.
            let target = (response == gtk::ResponseType::Accept)
                .then(|| chooser.file())
                .flatten();
            chooser.close();
            let Some(file) = target else {
                return;
            };
            let usage: Vec<_> = page.usage.borrow().iter().copied().flatten().collect();
            let written = file.replace_contents(
                report(&page.state, &page.store.load_downloads(), &usage).as_bytes(),
                None,
                false,
                gio::FileCreateFlags::NONE,
                gio::Cancellable::NONE,
            );
            match written {
                Ok(_) => page.show_status("Report exported.", false),
                Err(err) => page.show_status(&format!("Could not export the report: {err}"), true),
            }
        });
    }
}

fn grid() -> gtk::Grid {
    let grid = gtk::Grid::new();
    grid.set_column_spacing(16);
    grid.set_row_spacing(6);
    grid
}

fn text_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label
}

fn heading(text: &str) -> gtk::Label {
    let label = text_label(text);
    label.style_context().add_class("field-label");
    label
}
