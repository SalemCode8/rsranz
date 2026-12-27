use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::glib;
use webkit2gtk::{
    Download as WebKitDownload, DownloadError, DownloadExt, PolicyDecisionExt, ResponsePolicyDecision,
    ResponsePolicyDecisionExt, URIRequestExt, URIResponseExt, WebContext, WebContextExt, WebView,
    WebViewExt, WebsiteDataManagerExt,
};

use super::{set_class, show_window, AppController};
use crate::domain::downloads::{
    failure_reason, is_cut_off, percent, retry_address, safe_file_name, Download, DownloadList,
    DownloadStatus, Opening, Speed,
};
use crate::domain::state::new_id;
use crate::domain::tabs::TABS_SESSION;
use crate::domain::types::ShellCommand;
use crate::platform::downloads::{
    download_folder, is_network_process_running, is_there, open_with_default_program,
    opening_of, partial_path, place, remove_partial, session_process,
    show_in_folder, writing_process,
};
use crate::ui::dialogs::open_confirm_dialog;
use crate::ui::downloads::{DownloadAction, DownloadRow, DownloadsDrawer};
use crate::ui::icons::{build_icon, Icon};
use crate::ui::preview::open_preview;

const TICK: Duration = Duration::from_millis(500);
const QUIT_TITLE: &str = "Quit and stop downloads?";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Active,
    Cancelled,
    /// WebKit crashes when a download that has ended is cancelled.
    Ended,
}

/// A download that WebKit still works on.
struct Transfer {
    id: String,
    download: WebKitDownload,
    phase: Rc<Cell<Phase>>,
    /// The one of the session, until one has created the file.
    process: Rc<Cell<Option<u32>>>,
    speed: Speed,
    /// Keeps the network session of a service that goes to sleep meanwhile.
    context: WebContext,
}

impl Transfer {
    /// Without a known process this could crash, so the download is then cancelled by its next
    /// signal, or thrown away when it ends.
    fn cancel(&self) -> bool {
        let is_active = self.phase.get() == Phase::Active;
        if is_active {
            self.phase.set(Phase::Cancelled);
            if self.process.get().is_some() {
                self.download.cancel();
            }
        }
        is_active
    }

    fn find_process(&self) {
        if self.process.get().is_none() {
            let session = self.context.website_data_manager();
            let folder = session.and_then(|session| session.base_data_directory());
            self.process.set(folder.and_then(|folder| session_process(folder.as_ref())));
        }
    }

    fn received(&self) -> (u64, Option<u64>) {
        received(&self.download)
    }

    /// Whether the process that downloads is gone. WebKit does not tell, and crashes when such a
    /// download is cancelled.
    fn is_lost(&self) -> bool {
        self.phase.get() != Phase::Ended
            && self.process.get().is_some_and(|id| !is_network_process_running(id))
    }
}

/// The bytes that arrived, and all of them if the server told.
fn received(download: &WebKitDownload) -> (u64, Option<u64>) {
    let total = download.response().map(|response| response.content_length());
    // WebKit turns "unknown" into 0 or the largest number.
    let total = total.filter(|total| (1..=i64::MAX as u64).contains(total));
    (download.received_data_length(), total)
}

fn is_packed(download: &WebKitDownload) -> bool {
    let headers = download.response().and_then(|response| response.http_headers());
    headers.is_some_and(|headers| headers.one("Content-Encoding").is_some())
}

pub(super) struct Downloads {
    list: DownloadList,
    transfers: Vec<Transfer>,
    pub(super) drawer: DownloadsDrawer,
    pub(super) button: gtk::Button,
    button_label: gtk::Label,
    /// Ids of the downloads that started while the drawer was closed.
    unseen: Vec<String>,
    ticking: bool,
    started: Instant,
    pub(super) focus_before: glib::WeakRef<gtk::Widget>,
}

impl Downloads {
    pub(super) fn new(list: DownloadList, on_action: impl Fn(DownloadAction) + 'static) -> Self {
        let button = gtk::Button::new();
        button.style_context().add_class("pill-btn");
        button.style_context().add_class("is-icon");
        button.set_focus_on_click(false);
        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        inner.set_halign(gtk::Align::Center);
        inner.pack_start(&build_icon(Icon::Download, 14), false, false, 0);
        let button_label = gtk::Label::new(None);
        button_label.set_no_show_all(true);
        // As wide as "100%", so that the buttons beside it stay in place.
        button_label.set_width_chars(4);
        inner.pack_start(&button_label, false, false, 0);
        button.add(&inner);
        Self {
            list,
            transfers: Vec::new(),
            drawer: DownloadsDrawer::new(on_action),
            button,
            button_label,
            unseen: Vec::new(),
            ticking: false,
            started: Instant::now(),
            focus_before: glib::WeakRef::new(),
        }
    }

    fn running(&self) -> impl Iterator<Item = &Transfer> {
        self.transfers.iter().filter(|transfer| transfer.phase.get() == Phase::Active)
    }

    fn show_button(&self) {
        let progress: Vec<_> = self.running().map(Transfer::received).collect();
        let (label, tooltip) = match (progress.len(), self.unseen.len()) {
            (0, 0) => (String::new(), "Downloads (Ctrl+J)".to_string()),
            (0, new) => (new.to_string(), format!("Downloads: {new} new (Ctrl+J)")),
            (running, _) => {
                let percent = percent(&progress).map(|percent| format!("{percent}%"));
                let label = percent.unwrap_or_else(|| running.to_string());
                let files = if running == 1 { "file" } else { "files" };
                (label, format!("Downloading {running} {files} (Ctrl+J)"))
            }
        };
        self.button_label.set_text(&label);
        self.button_label.set_visible(!label.is_empty());
        self.button.set_tooltip_text(Some(&tooltip));
        set_class(&self.button, "is-active", self.drawer.is_open());
        set_class(&self.button, "has-news", !label.is_empty());
    }
}

/// Downloads what the view cannot show. Call it for each new view, before the first page load.
pub(super) fn connect_view(view: &WebView) {
    view.connect_decide_policy(|_, decision, _| {
        let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>() else {
            return false;
        };
        let has_no_body = response
            .response()
            .is_some_and(|response| matches!(response.status_code(), 204 | 205));
        let is_download = !response.is_mime_type_supported() && !has_no_body;
        if is_download {
            decision.download();
        }
        is_download
    });
}

/// Turns what a new web context downloads into entries of the downloads list. `session_id` is the
/// service whose logins the context has, or the session of the tabs.
pub(super) fn connect_context(
    ctrl: &Weak<RefCell<AppController>>,
    session_id: &str,
    context: &WebContext,
) {
    let (ctrl, session_id) = (ctrl.clone(), session_id.to_string());
    context.connect_download_started(move |context, download| {
        follow(&ctrl, &session_id, context, download);
    });
}

/// Runs `action` from the main loop, because WebKit can emit while the controller is in use.
fn later(ctrl: &Weak<RefCell<AppController>>, action: impl FnOnce(&mut AppController) + 'static) {
    let ctrl = ctrl.clone();
    glib::idle_add_local_once(move || {
        if let Some(ctrl) = ctrl.upgrade() {
            action(&mut ctrl.borrow_mut());
        }
    });
}

fn follow(
    ctrl: &Weak<RefCell<AppController>>,
    service_id: &str,
    context: &WebContext,
    download: &WebKitDownload,
) {
    let id = new_id();
    let request = download.request();
    let method = request.as_ref().and_then(|request| request.http_method());
    let url = request.and_then(|request| request.uri()).unwrap_or_default();
    let url = retry_address(&url, method.as_deref());
    let path = url.as_deref().and_then(|url| url.split('?').next()).unwrap_or_default();
    let entry = Download {
        id: id.clone(),
        service_id: service_id.to_string(),
        name: safe_file_name(path),
        status: DownloadStatus::Running,
        path: None,
        size: 0,
        reason: String::new(),
        url,
    };
    let phase = Rc::new(Cell::new(Phase::Active));
    let process = Rc::new(Cell::new(None));
    let transfer = Transfer {
        id: id.clone(),
        download: download.clone(),
        phase: Rc::clone(&phase),
        process: Rc::clone(&process),
        speed: Speed::default(),
        context: context.clone(),
    };
    let view = download.web_view();
    later(ctrl, move |c| {
        c.download_started(entry, transfer);
        if let Some(view) = view {
            c.pool.close_unused_page(&view);
        }
    });

    let target: Rc<RefCell<Option<(PathBuf, String)>>> = Rc::default();
    let failure: Rc<RefCell<Option<String>>> = Rc::default();
    {
        let (ctrl, id) = (ctrl.clone(), id.clone());
        let (target, failure) = (Rc::clone(&target), Rc::clone(&failure));
        let phase = Rc::clone(&phase);
        download.connect_decide_destination(move |download, suggested| {
            if phase.get() == Phase::Cancelled {
                download.cancel();
                return true;
            }
            let name = safe_file_name(suggested);
            let folder = download_folder().map_err(|err| err.to_string());
            let partial = folder.and_then(|folder| {
                let partial = partial_path(&folder, &id);
                let path = partial.to_str().ok_or("its name is not readable")?.to_string();
                target.replace(Some((folder, name.clone())));
                Ok(path)
            });
            match partial {
                Ok(partial) => download.set_destination(&partial),
                Err(err) => {
                    failure.replace(Some(format!("The download folder cannot be used: {err}.")));
                    download.cancel();
                }
            }
            let id = id.clone();
            later(&ctrl, move |c| c.download_named(&id, name));
            true
        });
    }
    {
        let (target, phase, id) = (Rc::clone(&target), Rc::clone(&phase), id.clone());
        download.connect_created_destination(move |download, _| {
            let folder = target.borrow().as_ref().map(|(folder, _)| folder.clone());
            let partial = folder.map(|folder| partial_path(&folder, &id));
            if let Some(id) = partial.and_then(|partial| writing_process(&partial)) {
                process.set(Some(id));
            }
            if phase.get() == Phase::Cancelled && process.get().is_some() {
                download.cancel();
            }
        });
    }
    {
        let failure = Rc::clone(&failure);
        download.connect_failed(move |download, err| {
            let status = download.response().map(|response| response.status_code());
            failure.borrow_mut().get_or_insert_with(|| {
                if err.matches(DownloadError::Destination) {
                    "The file could not be written to the download folder.".to_string()
                } else {
                    failure_reason(status, err.message())
                }
            });
        });
    }
    let ctrl = ctrl.clone();
    download.connect_finished(move |download| {
        let was_cancelled = phase.replace(Phase::Ended) == Phase::Cancelled;
        let target = target.take();
        let (size, total) = received(download);
        let failure = failure.take().or(was_cancelled.then(String::new)).or_else(|| {
            let is_cut_off = is_cut_off(size, total, is_packed(download));
            is_cut_off.then(|| "The connection ended before the whole file arrived.".to_string())
        });
        let ended = match (failure, target) {
            (None, Some((folder, name))) => {
                let partial = partial_path(&folder, &id);
                let placed = place(&partial, &folder, &name);
                if placed.is_err() {
                    remove_partial(&partial);
                }
                placed
                    .map(|path| path.to_string_lossy().into_owned())
                    .map_err(|err| format!("The file could not be saved: {err}."))
            }
            (failure, target) => {
                if let Some((folder, _)) = target {
                    remove_partial(&partial_path(&folder, &id));
                }
                Err(failure.unwrap_or_else(|| failure_reason(None, "")))
            }
        };
        let id = id.clone();
        later(&ctrl, move |c| c.download_ended(&id, ended, size));
    });
}

impl AppController {
    pub(super) fn start_downloads(ctrl: &Rc<RefCell<Self>>) {
        let c = ctrl.borrow();
        let unfinished = c.downloads.list.entries().iter();
        for entry in unfinished.filter(|entry| entry.status != DownloadStatus::Finished) {
            // A crash can leave these behind.
            if let Ok(folder) = download_folder() {
                remove_partial(&partial_path(&folder, &entry.id));
            }
        }
        c.downloads.show_button();
        let weak = Rc::downgrade(ctrl);
        c.downloads.button.connect_clicked(move |_| {
            if let Some(ctrl) = weak.upgrade() {
                Self::dispatch_command(&ctrl, ShellCommand::ToggleDownloads);
            }
        });
    }

    pub(super) fn toggle_downloads(ctrl: &Rc<RefCell<Self>>) {
        let (window, drawer, close_btn) = {
            let c = ctrl.borrow();
            c.downloads.drawer.say(None);
            let drawer = &c.downloads.drawer;
            (c.window.clone(), drawer.root.clone(), drawer.close_btn.clone())
        };
        let focus = window.focused_widget();
        if drawer.is_visible() {
            let had_keyboard = focus.is_none_or(|focus| focus.is_ancestor(&drawer));
            drawer.hide();
            if had_keyboard {
                let before = ctrl.borrow().downloads.focus_before.upgrade();
                Self::give_keyboard_back(ctrl, before);
            }
        } else {
            {
                let mut c = ctrl.borrow_mut();
                c.downloads.focus_before.set(focus.as_ref());
                c.downloads.unseen.clear();
            }
            drawer.show();
            close_btn.grab_focus();
        }
        ctrl.borrow_mut().show_downloads();
    }

    pub(super) fn open_downloads(ctrl: &Rc<RefCell<Self>>) {
        if !ctrl.borrow().downloads.drawer.is_open() {
            Self::toggle_downloads(ctrl);
        }
    }

    pub(super) fn close_downloads(ctrl: &Rc<RefCell<Self>>) {
        if ctrl.borrow().downloads.drawer.is_open() {
            Self::toggle_downloads(ctrl);
        }
    }

    pub(super) fn is_in_downloads(&self, widget: &gtk::Widget) -> bool {
        widget.is_ancestor(&self.downloads.drawer.root)
    }

    fn save_downloads(&self) {
        if let Err(err) = self.store.save_downloads(&self.downloads.list) {
            let _ = writeln!(std::io::stderr(), "Could not save the list of downloads: {err}");
        }
    }

    /// Brings the button and an open drawer up to date.
    pub(super) fn show_downloads(&mut self) {
        self.downloads.show_button();
        if !self.downloads.drawer.is_open() {
            return;
        }
        let row = |entry: &Download| {
            let service = self.state.services.iter().find(|s| s.id == entry.service_id);
            DownloadRow {
                entry: entry.clone(),
                service_name: service.map_or("Browser", |s| s.name.as_str()).to_string(),
                file_exists: entry.path.as_deref().is_some_and(is_there),
                service_ready: entry.service_id == TABS_SESSION
                    || service.is_some_and(|s| s.options.enabled),
            }
        };
        let rows = self.downloads.list.entries().iter().map(row).collect();
        self.downloads.drawer.show_rows(rows);
        self.show_progress();
    }

    fn save_and_show_downloads(&mut self) {
        self.save_downloads();
        self.show_downloads();
    }

    fn show_progress(&mut self) {
        let now = self.downloads.started.elapsed().as_secs_f64();
        let Downloads { transfers, drawer, .. } = &mut self.downloads;
        for transfer in transfers.iter_mut().filter(|t| t.phase.get() == Phase::Active) {
            let (received, total) = transfer.received();
            transfer.speed.add(now, received);
            let size = match total {
                Some(total) => format!(
                    "{} of {}",
                    glib::format_size(received),
                    glib::format_size(total)
                ),
                None => glib::format_size(received).to_string(),
            };
            let text = format!("{size} · {}/s", glib::format_size(transfer.speed.per_second()));
            let fraction = total.map(|total| (received as f64 / total as f64).min(1.0));
            drawer.show_progress(&transfer.id, &text, fraction);
        }
        self.downloads.show_button();
    }

    fn watch_progress(&mut self) {
        let Some(ctrl) = self.self_ref.as_ref().map(Rc::downgrade) else {
            return;
        };
        if std::mem::replace(&mut self.downloads.ticking, true) {
            return;
        }
        glib::timeout_add_local(TICK, move || {
            let Some(ctrl) = ctrl.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let Ok(mut c) = ctrl.try_borrow_mut() else {
                return glib::ControlFlow::Continue;
            };
            c.end_lost_downloads();
            c.show_progress();
            c.downloads.ticking = !c.downloads.transfers.is_empty();
            if c.downloads.ticking {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
    }

    fn download_started(&mut self, entry: Download, transfer: Transfer) {
        let downloads = &mut self.downloads;
        // self_ref is cleared at teardown.
        if self.self_ref.is_none() {
            return;
        }
        if !downloads.drawer.is_open() {
            downloads.unseen.push(entry.id.clone());
        }
        transfer.find_process();
        downloads.transfers.push(transfer);
        downloads.list.add(entry);
        self.save_and_show_downloads();
        self.watch_progress();
    }

    fn download_named(&mut self, id: &str, name: String) {
        self.downloads.list.rename(id, name);
        self.save_and_show_downloads();
    }

    fn download_ended(&mut self, id: &str, ended: Result<String, String>, size: u64) {
        self.downloads.transfers.retain(|transfer| transfer.id != id);
        let list = &mut self.downloads.list;
        let changed = match ended {
            Ok(path) => list.finish(id, path, size),
            Err(reason) => list.stop(id, DownloadStatus::Failed, reason),
        };
        if changed {
            self.save_and_show_downloads();
        }
    }

    fn end_lost_downloads(&mut self) {
        let Downloads { list, transfers, .. } = &mut self.downloads;
        let before = transfers.len();
        transfers.retain(|transfer| {
            transfer.find_process();
            let is_lost = transfer.is_lost();
            if is_lost {
                transfer.phase.set(Phase::Ended);
                if let Ok(folder) = download_folder() {
                    remove_partial(&partial_path(&folder, &transfer.id));
                }
                let reason = "A part of WebKit stopped working.".to_string();
                list.stop(&transfer.id, DownloadStatus::Failed, reason);
            }
            !is_lost
        });
        if transfers.len() != before {
            self.save_and_show_downloads();
        }
    }

    fn cancel_downloads(&mut self, reason: &str, which: impl Fn(&Download) -> bool) {
        self.end_lost_downloads();
        let Downloads { list, transfers, .. } = &mut self.downloads;
        for transfer in transfers.iter() {
            if list.get(&transfer.id).is_some_and(&which) && transfer.cancel() {
                list.stop(&transfer.id, DownloadStatus::Cancelled, reason.to_string());
            }
        }
    }

    /// For a service that is turned off. A hibernated one finishes its downloads.
    pub(super) fn stop_downloads_of(&mut self, service_id: &str) {
        let reason = "Stopped because the service was turned off.";
        self.cancel_downloads(reason, |entry| entry.service_id == service_id);
        self.save_and_show_downloads();
    }

    pub(super) fn forget_downloads_of(&mut self, service_id: &str) {
        self.cancel_downloads("", |entry| entry.service_id == service_id);
        let Downloads { list, unseen, .. } = &mut self.downloads;
        list.remove_service(service_id);
        unseen.retain(|id| list.get(id).is_some());
        self.save_and_show_downloads();
    }

    /// WebKit has no time left to tidy up at this point.
    pub(super) fn stop_all_downloads(&mut self) {
        let running: Vec<String> = self.downloads.running().map(|t| t.id.clone()).collect();
        if running.is_empty() {
            return;
        }
        self.cancel_downloads("Stopped because Switchboard was closed.", |_| true);
        self.save_downloads();
        if let Ok(folder) = download_folder() {
            for id in running {
                remove_partial(&partial_path(&folder, &id));
            }
        }
    }

    /// Returns whether the quit has to wait for an answer, because downloads would stop.
    pub(super) fn ask_before_quit(ctrl: &Rc<RefCell<Self>>) -> bool {
        let (window, running) = {
            let c = ctrl.borrow();
            (c.window.clone(), c.downloads.running().count())
        };
        if running == 0 {
            return false;
        }
        show_window(&window);
        let asked = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|top| top.downcast::<gtk::Window>().ok())
            .find(|top| top.is_visible() && top.title().is_some_and(|title| title == QUIT_TITLE));
        if let Some(asked) = asked {
            asked.present();
            return true;
        }
        let message = match running {
            1 => "A download is still running. You can start it again later.".to_string(),
            _ => format!("{running} downloads are still running. You can start them again later."),
        };
        let ctrl = Rc::clone(ctrl);
        let on_quit = move || Self::quit(&ctrl);
        open_confirm_dialog(window.upcast_ref(), QUIT_TITLE, &message, "Quit", on_quit);
        true
    }

    pub(super) fn run_download_action(ctrl: &Rc<RefCell<Self>>, action: DownloadAction) {
        ctrl.borrow().downloads.drawer.say(None);
        match action {
            DownloadAction::Close => Self::toggle_downloads(ctrl),
            DownloadAction::Clear => {
                let mut c = ctrl.borrow_mut();
                c.downloads.list.clear();
                c.save_and_show_downloads();
            }
            DownloadAction::Remove(id) => {
                let mut c = ctrl.borrow_mut();
                c.downloads.list.remove(&id);
                c.save_and_show_downloads();
            }
            DownloadAction::Cancel(id) => {
                let mut c = ctrl.borrow_mut();
                c.cancel_downloads("", |entry| entry.id == id);
                c.save_and_show_downloads();
            }
            DownloadAction::Retry(id) => ctrl.borrow_mut().retry_download(&id),
            DownloadAction::Open(id) => {
                if let Err(reason) = Self::open_download(ctrl, &id) {
                    ctrl.borrow().downloads.drawer.say(Some(&reason));
                }
            }
            DownloadAction::ShowInFolder(id) => {
                let (bus, path) = {
                    let c = ctrl.borrow();
                    let entry = c.downloads.list.get(&id);
                    (c.session_bus(), entry.and_then(|entry| entry.path.clone()))
                };
                let Some(path) = path else {
                    return;
                };
                let weak = Rc::downgrade(ctrl);
                glib::spawn_future_local(async move {
                    let shown = show_in_folder(bus, path).await;
                    if let (Err(_), Some(ctrl)) = (shown, weak.upgrade()) {
                        let reason = "No file manager could show the folder.";
                        ctrl.borrow().downloads.drawer.say(Some(reason));
                    }
                });
            }
        }
    }

    /// Asks for the file again with the same logins. A service is woken for that.
    fn retry_download(&mut self, id: &str) {
        let Some(entry) = self.downloads.list.get(id).cloned() else {
            return;
        };
        let Some(url) = entry.url else {
            return;
        };
        let is_from_tab = entry.service_id == TABS_SESSION;
        let started = if is_from_tab {
            self.pool.download_for_tabs(&url)
        } else {
            let service = self.state.services.iter().find(|s| s.id == entry.service_id).cloned();
            let Some(service) = service.filter(|s| s.options.enabled) else {
                return;
            };
            if self.state.is_hibernated(&service.id) {
                let _ = self.state.wake_service(&service.id);
                self.save_and_render();
            }
            self.pool.ensure_view(&service);
            self.pool.service_view(&service.id).and_then(|view| view.download_uri(&url))
        };
        if started.is_some() {
            self.downloads.list.remove(id);
            self.save_and_show_downloads();
        }
    }

    fn open_download(ctrl: &Rc<RefCell<Self>>, id: &str) -> Result<(), String> {
        let (window, entry) = {
            let c = ctrl.borrow();
            (c.window.clone(), c.downloads.list.get(id).cloned())
        };
        let Some((name, path)) = entry.and_then(|entry| Some((entry.name, entry.path?))) else {
            return Ok(());
        };
        if !is_there(&path) {
            ctrl.borrow_mut().show_downloads();
            return Err(format!("{name} is gone. It was moved or deleted."));
        }
        let instead = "Use “Show in folder” instead.";
        let opening = opening_of(&path);
        match opening.map_err(|_| format!("{name} cannot be read. {instead}"))? {
            Opening::OnlyFolder => Err(format!(
                "{name} could run something on this computer, so it is not opened here. {instead}"
            )),
            Opening::Preview(kind) => {
                let size = std::fs::metadata(&path).map_or(0, |meta| meta.len());
                if size > kind.max_bytes() {
                    let (size, max) =
                        (glib::format_size(size), glib::format_size(kind.max_bytes()));
                    return Err(format!(
                        "{name} is too large for the preview: {size}, and the limit is {max}. {instead}"
                    ));
                }
                open_preview(&window, &path, &name, kind);
                Ok(())
            }
            Opening::Program => open_with_default_program(&path)
                .map_err(|_| format!("No program could open {name}. {instead}")),
        }
    }
}
