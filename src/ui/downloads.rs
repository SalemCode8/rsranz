use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use crate::domain::downloads::{Download, DownloadStatus};
use crate::ui::icons::{icon_button, Icon};

const WIDTH: i32 = 320;

pub enum DownloadAction {
    Close,
    Clear,
    Cancel(String),
    Retry(String),
    Open(String),
    ShowInFolder(String),
    Remove(String),
}

type OnAction = Rc<dyn Fn(DownloadAction)>;

/// Everything that a row shows, apart from the progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadRow {
    pub entry: Download,
    pub service_name: String,
    pub file_exists: bool,
    /// Whether the service can be asked for the file again.
    pub service_ready: bool,
}

struct ShownRow {
    row: DownloadRow,
    widget: gtk::Box,
    detail: gtk::Label,
    progress: gtk::ProgressBar,
}

/// The panel beside the page that lists the downloads.
pub struct DownloadsDrawer {
    pub root: gtk::Box,
    notice: gtk::Label,
    empty: gtk::Box,
    list: gtk::Box,
    clear_btn: gtk::Button,
    close_btn: gtk::Button,
    rows: Vec<ShownRow>,
    on_action: OnAction,
}

fn small_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_line_wrap(true);
    label.set_line_wrap_mode(pango::WrapMode::WordChar);
    // Lets the label be as narrow as the drawer.
    label.set_width_chars(10);
    label.set_max_width_chars(10);
    label.style_context().add_class("header-subtitle");
    label
}

fn set_shown(widget: &impl IsA<gtk::Widget>, shown: bool) {
    widget.set_no_show_all(true);
    widget.set_visible(shown);
}

impl DownloadsDrawer {
    pub fn new(on_action: impl Fn(DownloadAction) + 'static) -> Self {
        let on_action: OnAction = Rc::new(on_action);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_size_request(WIDTH, -1);
        root.style_context().add_class("downloads-drawer");

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        top.style_context().add_class("downloads-top");
        let title = gtk::Label::new(Some("Downloads"));
        title.set_xalign(0.0);
        title.style_context().add_class("header-title");
        top.pack_start(&title, true, true, 0);
        let clear_btn = gtk::Button::with_label("Clear list");
        clear_btn.set_tooltip_text(Some("Clear the list. The files stay."));
        let close_btn = icon_button(Icon::Close, 14, None, Some("Close downloads (Ctrl+J)"));
        close_btn.style_context().add_class("is-icon");
        for button in [&clear_btn, &close_btn] {
            button.style_context().add_class("pill-btn");
            top.pack_start(button, false, false, 0);
        }
        {
            let on_action = Rc::clone(&on_action);
            clear_btn.connect_clicked(move |_| on_action(DownloadAction::Clear));
        }
        {
            let on_action = Rc::clone(&on_action);
            close_btn.connect_clicked(move |_| on_action(DownloadAction::Close));
        }
        {
            let on_action = Rc::clone(&on_action);
            root.connect_key_press_event(move |_, event| {
                if event.keyval() != gdk::keys::constants::Escape {
                    return glib::Propagation::Proceed;
                }
                on_action(DownloadAction::Close);
                glib::Propagation::Stop
            });
        }
        root.pack_start(&top, false, false, 0);

        let notice = small_label("");
        notice.style_context().remove_class("header-subtitle");
        notice.style_context().add_class("error-banner");
        // At the bottom it does not move the rows.
        root.pack_end(&notice, false, false, 0);

        let empty = gtk::Box::new(gtk::Orientation::Vertical, 4);
        empty.style_context().add_class("downloads-empty");
        let empty_title = gtk::Label::new(Some("No downloads yet"));
        empty_title.set_xalign(0.0);
        empty_title.style_context().add_class("header-title");
        empty.pack_start(&empty_title, false, false, 0);
        let hint = small_label("Files that you download from your services show up here.");
        empty.pack_start(&hint, false, false, 0);
        root.pack_start(&empty, false, false, 0);

        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let scrolled = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        // Scrolls to the row that the keyboard reaches.
        list.set_focus_vadjustment(&scrolled.vadjustment());
        scrolled.add(&list);
        root.pack_start(&scrolled, true, true, 0);

        root.show_all();
        set_shown(&notice, false);
        set_shown(&root, false);
        Self { root, notice, empty, list, clear_btn, close_btn, rows: Vec::new(), on_action }
    }

    pub fn is_open(&self) -> bool {
        self.root.is_visible()
    }

    pub fn set_open(&self, open: bool) {
        self.say(None);
        self.root.set_visible(open);
        if open {
            self.close_btn.grab_focus();
        }
    }

    /// Shows why something did not work, until the next action.
    pub fn say(&self, text: Option<&str>) {
        self.notice.set_text(text.unwrap_or_default());
        self.notice.set_visible(text.is_some());
    }

    /// Only touches the rows that changed, so that a click or the focus on another one is not lost.
    pub fn show_rows(&mut self, rows: Vec<DownloadRow>) {
        let focused = self.focused_row();
        self.empty.set_visible(rows.is_empty());
        self.clear_btn
            .set_sensitive(rows.iter().any(|row| row.entry.status != DownloadStatus::Running));

        let mut before = std::mem::take(&mut self.rows);
        for (position, row) in (0..).zip(rows) {
            let known = before.iter().position(|shown| shown.row.entry.id == row.entry.id);
            let shown = match known.map(|at| before.remove(at)) {
                Some(shown) if shown.row == row => shown,
                outdated => {
                    if let Some(outdated) = outdated {
                        self.list.remove(&outdated.widget);
                    }
                    let shown = self.build_row(row);
                    self.list.pack_start(&shown.widget, false, false, 0);
                    shown
                }
            };
            self.list.reorder_child(&shown.widget, position);
            self.rows.push(shown);
        }
        for gone in before {
            self.list.remove(&gone.widget);
        }

        if focused.is_some() && self.focused_row().is_none() {
            let next = focused.and_then(|at| self.rows.get(at)).or(self.rows.last());
            if !next.is_some_and(|row| row.widget.child_focus(gtk::DirectionType::TabForward)) {
                self.close_btn.grab_focus();
            }
        }
    }

    fn focused_row(&self) -> Option<usize> {
        let window = self.root.toplevel()?.downcast::<gtk::Window>().ok()?;
        let focused = window.focused_widget()?;
        self.rows.iter().position(|row| focused.is_ancestor(&row.widget))
    }

    /// `fraction` is unknown when the server does not tell the size.
    pub fn show_progress(&self, id: &str, text: &str, fraction: Option<f64>) {
        let Some(shown) = self.rows.iter().find(|shown| shown.row.entry.id == id) else {
            return;
        };
        shown.detail.set_text(&format!("{} · {text}", shown.row.service_name));
        match fraction {
            Some(fraction) => shown.progress.set_fraction(fraction),
            None => shown.progress.pulse(),
        }
    }

    fn build_row(&self, row: DownloadRow) -> ShownRow {
        let entry = &row.entry;
        let is_running = entry.status == DownloadStatus::Running;
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 4);
        widget.style_context().add_class("download-row");

        let first = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let name = gtk::Label::new(Some(&entry.name));
        name.set_xalign(0.0);
        name.set_single_line_mode(true);
        // Keeps the extension in sight.
        name.set_ellipsize(pango::EllipsizeMode::Middle);
        name.set_tooltip_text(Some(&entry.name));
        name.style_context().add_class("download-name");
        first.pack_start(&name, true, true, 0);
        let end_btn = if is_running {
            self.button(Some(Icon::Close), "Cancel download", DownloadAction::Cancel, entry)
        } else {
            let tip = "Remove from list. The file stays.";
            self.button(Some(Icon::Close), tip, DownloadAction::Remove, entry)
        };
        first.pack_end(&end_btn, false, false, 0);
        widget.pack_start(&first, false, false, 0);

        let detail = small_label(&format!("{} · {}", row.service_name, detail(&row)));
        if entry.status == DownloadStatus::Failed {
            detail.style_context().add_class("is-error");
        }
        widget.pack_start(&detail, false, false, 0);

        let progress = gtk::ProgressBar::new();
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        match entry.status {
            DownloadStatus::Running => widget.pack_start(&progress, false, false, 2),
            DownloadStatus::Finished if row.file_exists => {
                let open = self.button(None, "Open", DownloadAction::Open, entry);
                let folder = self.button(None, "Show in folder", DownloadAction::ShowInFolder, entry);
                buttons.pack_start(&open, false, false, 0);
                buttons.pack_start(&folder, false, false, 0);
            }
            DownloadStatus::Cancelled | DownloadStatus::Failed if entry.url.is_some() => {
                let retry = self.button(None, "Try again", DownloadAction::Retry, entry);
                if !row.service_ready {
                    retry.set_sensitive(false);
                    retry.set_tooltip_text(Some("Turn on the service first"));
                }
                buttons.pack_start(&retry, false, false, 0);
            }
            _ => {}
        }
        if !buttons.children().is_empty() {
            widget.pack_start(&buttons, false, false, 0);
        }
        widget.show_all();
        ShownRow { row, widget, detail, progress }
    }

    fn button(
        &self,
        icon: Option<Icon>,
        text: &str,
        action: fn(String) -> DownloadAction,
        entry: &Download,
    ) -> gtk::Button {
        let button = match icon {
            Some(icon) => icon_button(icon, 12, None, Some(text)),
            None => gtk::Button::with_label(text),
        };
        button.style_context().add_class("pill-btn");
        if icon.is_some() {
            button.style_context().add_class("is-icon");
        }
        let (on_action, id) = (Rc::clone(&self.on_action), entry.id.clone());
        button.connect_clicked(move |_| on_action(action(id.clone())));
        button
    }
}

fn detail(row: &DownloadRow) -> String {
    let entry = &row.entry;
    let what = match entry.status {
        DownloadStatus::Running => return "Starting…".to_string(),
        DownloadStatus::Finished if row.file_exists => {
            return glib::format_size(entry.size).to_string();
        }
        DownloadStatus::Finished => return "The file is gone".to_string(),
        DownloadStatus::Cancelled if entry.reason.is_empty() => "Cancelled.",
        DownloadStatus::Cancelled | DownloadStatus::Failed => entry.reason.as_str(),
    };
    if entry.url.is_some() {
        what.to_string()
    } else {
        format!("{what} Download it again from the page.")
    }
}
