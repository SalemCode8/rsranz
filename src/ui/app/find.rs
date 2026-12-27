use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use webkit2gtk::{FindController, FindControllerExt, FindOptions, LoadEvent, WebView, WebViewExt};

use super::{set_class, AppController};
use crate::domain::types::ThemeMode;
use crate::ui::icons::{icon_button, Icon};
use crate::ui::webviews::{give_keyboard, match_shell_shortcut, FIND_HOST_CLASS};

/// Counting takes long on a page with very many matches.
const MAX_MATCHES: u32 = 1000;

/// The bar that finds text in one page.
pub(super) struct FindBar {
    root: gtk::Box,
    entry: gtk::Entry,
    search: Rc<Search>,
    on_load: glib::SignalHandlerId,
    on_result: [glib::SignalHandlerId; 2],
}

struct Search {
    /// Gone together with its service or tab.
    view: glib::WeakRef<WebView>,
    entry: gtk::Entry,
    match_case: gtk::ToggleButton,
    result: gtk::Label,
    /// Whether the page has highlights to go through.
    is_active: Cell<bool>,
}

fn matches_text(count: u32) -> String {
    match count {
        0 => "No matches".to_string(),
        1 => "1 match".to_string(),
        2..=MAX_MATCHES => format!("{count} matches"),
        _ => format!("Over {MAX_MATCHES} matches"),
    }
}

impl Search {
    fn controller(&self) -> Option<FindController> {
        self.view.upgrade()?.find_controller()
    }

    fn show_result(&self, text: &str, is_missing: bool) {
        self.result.set_text(text);
        set_class(&self.result, "is-missing", is_missing);
        set_class(&self.entry, "is-missing", is_missing);
    }

    fn start(&self) {
        let text = self.entry.text().replace('\0', "");
        let Some(controller) = self.controller().filter(|_| !text.is_empty()) else {
            self.clear();
            return;
        };
        let mut options = FindOptions::WRAP_AROUND;
        options.set(FindOptions::CASE_INSENSITIVE, !self.match_case.is_active());
        self.is_active.set(true);
        controller.search(&text, options.bits(), MAX_MATCHES);
    }

    fn step(&self, forward: bool) {
        let Some(controller) = self.controller().filter(|_| self.is_active.get()) else {
            self.start();
            return;
        };
        if forward {
            controller.search_next();
        } else {
            controller.search_previous();
        }
    }

    fn clear(&self) {
        self.is_active.set(false);
        self.show_result("", false);
        if let Some(controller) = self.controller() {
            controller.search_finish();
        }
    }
}

impl FindBar {
    /// Puts the bar above the page, in whichever window that is.
    fn new(ctrl: &Rc<RefCell<AppController>>, view: &WebView, service: Option<&str>) -> Option<Self> {
        let (host, below) = find_host(view)?;
        let controller = view.find_controller()?;

        let root = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        root.style_context().add_class("find-bar");
        let entry = gtk::Entry::new();
        // Shrinks in the mini window.
        entry.set_width_chars(8);
        entry.set_max_width_chars(28);
        entry.set_placeholder_text(Some("Find in page"));
        entry.set_tooltip_text(Some("Text to find"));
        entry.style_context().add_class("address-entry");
        root.pack_start(&entry, false, false, 0);
        let pill = |icon: Icon, tooltip: &str| {
            let button = icon_button(icon, 14, None, Some(tooltip));
            button.style_context().add_class("pill-btn");
            button.style_context().add_class("is-icon");
            button
        };
        let previous = pill(Icon::ChevronUp, "Previous match (Shift+Enter)");
        let next = pill(Icon::ChevronDown, "Next match (Enter)");
        let match_case = gtk::ToggleButton::with_label("Aa");
        match_case.set_tooltip_text(Some("Match upper and lower case"));
        match_case.style_context().add_class("pill-btn");
        root.pack_start(&previous, false, false, 0);
        root.pack_start(&next, false, false, 0);
        root.pack_start(&match_case, false, false, 0);
        let result = gtk::Label::new(None);
        result.style_context().add_class("find-result");
        root.pack_start(&result, false, false, 4);
        // Tells which side of a split view this is about.
        if let Some(name) = service {
            let label = gtk::Label::new(Some(&format!("in {name}")));
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.style_context().add_class("header-subtitle");
            root.pack_start(&label, false, true, 0);
        }
        let close = pill(Icon::Close, "Close (Esc)");
        root.pack_end(&close, false, false, 0);

        let search = Rc::new(Search {
            view: view.downgrade(),
            entry: entry.clone(),
            match_case: match_case.clone(),
            result,
            is_active: Cell::new(false),
        });
        // These end with the bar or are disconnected with it.
        let on_found = {
            let search = Rc::downgrade(&search);
            controller.connect_found_text(move |_, count| {
                if let Some(search) = search.upgrade().filter(|search| search.is_active.get()) {
                    search.show_result(&matches_text(count), false);
                }
            })
        };
        let on_missing = {
            let search = Rc::downgrade(&search);
            controller.connect_failed_to_find_text(move |_| {
                if let Some(search) = search.upgrade().filter(|search| search.is_active.get()) {
                    search.show_result(&matches_text(0), true);
                }
            })
        };
        let on_load = {
            let search = Rc::downgrade(&search);
            view.connect_load_changed(move |_, event| {
                if let (LoadEvent::Committed, Some(search)) = (event, search.upgrade()) {
                    search.clear();
                }
            })
        };
        {
            let search = Rc::downgrade(&search);
            match_case.connect_toggled(move |_| {
                if let Some(search) = search.upgrade() {
                    search.start();
                }
            });
        }
        for (button, forward) in [(&previous, false), (&next, true)] {
            let search = Rc::clone(&search);
            button.connect_clicked(move |_| search.step(forward));
        }
        {
            let search = Rc::downgrade(&search);
            entry.connect_changed(move |_| {
                if let Some(search) = search.upgrade() {
                    search.start();
                }
            });
        }
        {
            let search = Rc::downgrade(&search);
            entry.connect_key_press_event(move |_, event| {
                use gdk::keys::constants::{KP_Enter, Return};
                let is_enter = event.keyval() == Return || event.keyval() == KP_Enter;
                let Some(search) = search.upgrade().filter(|_| is_enter) else {
                    return glib::Propagation::Proceed;
                };
                search.step(!event.state().contains(gdk::ModifierType::SHIFT_MASK));
                glib::Propagation::Stop
            });
        }
        {
            let ctrl = Rc::downgrade(ctrl);
            close.connect_clicked(move |_| {
                if let Some(ctrl) = ctrl.upgrade() {
                    AppController::close_find(&ctrl);
                }
            });
        }
        {
            let ctrl = Rc::downgrade(ctrl);
            root.connect_key_press_event(move |_, event| {
                let Some(ctrl) = ctrl.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                if event.keyval() == gdk::keys::constants::Escape {
                    AppController::close_find(&ctrl);
                } else if let Some(command) = match_shell_shortcut(event) {
                    // The main window has already looked at its own keys, pop-outs do not.
                    AppController::dispatch_command(&ctrl, command);
                } else {
                    return glib::Propagation::Proceed;
                }
                glib::Propagation::Stop
            });
        }

        host.pack_start(&root, false, false, 0);
        host.reorder_child(&root, host.child_position(&below));
        root.show_all();
        Some(Self { root, entry, search, on_load, on_result: [on_found, on_missing] })
    }

    /// Whether the page is still in the place that the bar was opened for.
    fn has_its_page(&self) -> bool {
        self.search.view.upgrade().is_some_and(|view| {
            view.is_mapped()
                && self.root.parent().is_some_and(|host| view.is_ancestor(&host))
                && find_host(&view).map(|(host, _)| host.upcast()) == self.root.parent()
        })
    }

    /// Returns the page, which gets the keyboard back.
    fn close(self) -> Option<WebView> {
        self.search.clear();
        let view = self.search.view.upgrade();
        if let Some(view) = &view {
            view.disconnect(self.on_load);
            if let Some(controller) = view.find_controller() {
                for handler in self.on_result {
                    controller.disconnect(handler);
                }
            }
        }
        if let Some(host) = self.root.parent().and_then(|host| host.downcast::<gtk::Box>().ok()) {
            host.remove(&self.root);
        }
        view
    }
}

/// The nearest box that can hold the bar, and its child with the page.
fn find_host(view: &WebView) -> Option<(gtk::Box, gtk::Widget)> {
    let mut child: gtk::Widget = view.clone().upcast();
    loop {
        let parent = child.parent()?;
        match parent.downcast_ref::<gtk::Box>() {
            Some(host) if host.style_context().has_class(FIND_HOST_CLASS) => {
                return Some((host.clone(), child));
            }
            _ => child = parent,
        }
    }
}

impl AppController {
    /// Opens the bar for the page with the keyboard focus, or else for the page on the stage.
    pub(super) fn open_find(ctrl: &Rc<RefCell<Self>>) {
        let (entry, view) = {
            let c = ctrl.borrow();
            let in_bar = c.find.as_ref().filter(|bar| bar.entry.has_focus());
            (in_bar.map(|bar| bar.entry.clone()), c.page_to_search().cloned())
        };
        if let Some(entry) = entry {
            entry.select_region(0, -1);
            return;
        }
        let Some(view) = view else {
            return;
        };
        let open = {
            let c = ctrl.borrow();
            let bar = c.find.as_ref().filter(|bar| bar.search.view.upgrade().as_ref() == Some(&view));
            bar.map(|bar| bar.entry.clone())
        };
        let entry = open.or_else(|| {
            let before = ctrl.borrow_mut().find.take();
            before.map(FindBar::close);
            let name = ctrl.borrow().service_of_page(&view);
            let bar = FindBar::new(ctrl, &view, name.as_deref())?;
            let entry = bar.entry.clone();
            let mut c = ctrl.borrow_mut();
            c.find = Some(bar);
            c.check_find();
            Some(entry)
        });
        // This selects the text of an open bar.
        if let Some(entry) = entry {
            entry.grab_focus();
        }
    }

    /// The page with the keyboard, or the one that had it before the panel or the downloads. A split
    /// view shows two.
    pub(super) fn page_in_use(&self) -> Option<&WebView> {
        let focus = match self.window.focused_widget() {
            Some(focus) if self.panel.holds(&focus) => self.panel.focus_before.upgrade(),
            Some(focus) if self.is_in_downloads(&focus) => self.downloads.focus_before.upgrade(),
            focus => focus,
        };
        let is_shown = |view: &&WebView| view.is_mapped() && !self.is_under_peek(view.upcast_ref());
        self.page_with_keyboard()
            .or_else(|| self.page_at(&focus?).filter(is_shown))
            .or_else(|| self.page_to_search())
    }

    /// In any window, also while the user is in the bar over the page.
    pub(super) fn page_with_keyboard(&self) -> Option<&WebView> {
        let bar = self.find.as_ref().filter(|bar| bar.entry.has_focus());
        self.pool.focused_view().or_else(|| self.page_at(bar?.entry.upcast_ref()))
    }

    fn page_at(&self, widget: &gtk::Widget) -> Option<&WebView> {
        match &self.find {
            Some(bar) if widget.is_ancestor(&bar.root) => {
                self.pool.view_at(bar.search.view.upgrade()?.upcast_ref())
            }
            _ => self.pool.view_at(widget),
        }
    }

    fn page_to_search(&self) -> Option<&WebView> {
        let tab = self.state.active_tab_id.as_deref();
        let service = self.state.active_service_id.as_deref();
        self.pool
            .focused_view()
            .or_else(|| self.peek_view())
            .or_else(|| match tab {
                Some(id) => self.pool.page_view(id),
                None => self.pool.service_view(service?),
            })
            .filter(|view| view.is_mapped())
    }

    fn service_of_page(&self, view: &WebView) -> Option<String> {
        let service = self.state.services.iter().find(|s| self.pool.service_view(&s.id) == Some(view));
        service.map(|service| service.name.clone())
    }

    pub(super) fn close_find(ctrl: &Rc<RefCell<Self>>) {
        let bar = ctrl.borrow_mut().find.take();
        if let Some(view) = bar.and_then(FindBar::close) {
            give_keyboard(&view);
        }
    }

    /// Closes the bar when its page has left the screen or moved to another window.
    pub(super) fn check_find(&mut self) {
        if self.find.as_ref().is_some_and(|bar| !bar.has_its_page()) {
            self.find.take().map(FindBar::close);
        }
        // Pop-out windows have no theme class of their own.
        if let Some(bar) = &self.find {
            set_class(&bar.root, "theme-dark", self.state.theme == ThemeMode::Dark);
        }
    }

    pub(super) fn is_in_find_bar(&self, widget: &gtk::Widget) -> bool {
        self.find.as_ref().is_some_and(|bar| widget.is_ancestor(&bar.root))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_counter_tells_when_there_are_no_or_too_many_matches() {
        for (count, text) in [
            (0, "No matches"),
            (1, "1 match"),
            (MAX_MATCHES, "1000 matches"),
            (u32::MAX, "Over 1000 matches"),
        ] {
            assert_eq!(matches_text(count), text);
        }
    }
}
