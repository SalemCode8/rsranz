use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use webkit2gtk::WebView;

use super::{set_class, show_window, AppController};
use crate::domain::types::{PanelPage, ShellCommand};
use crate::ui::webviews::give_keyboard;

// Showing, hiding and focusing emit signals at once, so no borrow is held around them.
impl AppController {
    /// Shows the panel as it was when the app was closed. The keyboard stays where it is.
    pub(super) fn start_panel(ctrl: &Rc<RefCell<Self>>) {
        let (panel, open, page) = {
            let c = ctrl.borrow();
            let settings = &c.state.settings;
            (Rc::clone(&c.panel), settings.panel_open, settings.panel_page)
        };
        ctrl.borrow().window.connect_set_focus({
            let panel = Rc::downgrade(&panel);
            move |window, focus| {
                let Some(panel) = panel.upgrade() else {
                    return;
                };
                // A click leaves the keyboard on a button, as in the sidebar, where nobody types.
                let by_key = gtk::current_event()
                    .is_some_and(|event| event.event_type() == gdk::EventType::KeyPress);
                let is_beside = |widget: gtk::Widget| {
                    panel.holds(&widget) || (!by_key && widget.is::<gtk::Button>())
                };
                // Without a new widget, the one that loses the keyboard counts.
                let changed = focus.cloned().or_else(|| window.focused_widget());
                if !changed.is_some_and(is_beside) {
                    panel.focus_before.set(focus);
                }
            }
        });
        // GTK gives the keyboard to a page as it opens it, and an empty one cannot take it.
        Self::show_translation(ctrl);
        panel.show_page(page);
        panel.root.set_visible(open);
        Self::refresh_panel(ctrl);

        let weak = Rc::downgrade(ctrl);
        let run = move |action: fn(&Rc<RefCell<Self>>)| {
            if let Some(ctrl) = weak.upgrade() {
                action(&ctrl);
            }
        };
        panel.stack.connect_visible_child_notify({
            let run = run.clone();
            move |_| run(Self::panel_changed)
        });
        panel.button.connect_clicked({
            let run = run.clone();
            move |_| run(|ctrl| Self::dispatch_command(ctrl, ShellCommand::TogglePanel))
        });
        panel.close_btn.connect_clicked({
            let run = run.clone();
            move |_| run(Self::close_panel)
        });
        panel.root.connect_key_press_event(move |_, event| {
            if event.keyval() != gdk::keys::constants::Escape {
                return glib::Propagation::Proceed;
            }
            run(Self::close_panel);
            glib::Propagation::Stop
        });
    }

    /// Gives the keyboard to the page of the panel. Only the user opens it, never a web page.
    pub(super) fn open_panel(ctrl: &Rc<RefCell<Self>>, page: PanelPage) {
        let (window, panel, translation, web_page) = {
            let c = ctrl.borrow();
            let web_page = c.page_with_keyboard().cloned();
            (c.window.clone(), Rc::clone(&c.panel), Rc::clone(&c.translation), web_page)
        };
        // In a hidden window the downloads do not count as open.
        if !window.is_active() {
            show_window(&window);
        }
        Self::show_panel(ctrl, page);
        // F9 also works in the other windows.
        let is_elsewhere = |view: &WebView| view.toplevel().as_ref() != Some(window.upcast_ref());
        if let Some(view) = web_page.filter(is_elsewhere) {
            panel.focus_before.set(Some(view.upcast_ref()));
        }
        if page == PanelPage::Translate {
            return translation.take_keyboard();
        }
        let shown = panel.stack.visible_child();
        if !shown.is_some_and(|shown| shown.child_focus(gtk::DirectionType::TabForward)) {
            panel.close_btn.grab_focus();
        }
    }

    /// Leaves the keyboard where it is.
    pub(super) fn show_panel(ctrl: &Rc<RefCell<Self>>, page: PanelPage) {
        Self::close_downloads(ctrl);
        let panel = Rc::clone(&ctrl.borrow().panel);
        panel.show_page(page);
        panel.root.show();
        Self::panel_changed(ctrl);
    }

    pub(super) fn close_panel(ctrl: &Rc<RefCell<Self>>) {
        let (window, panel, todos) = {
            let c = ctrl.borrow();
            (c.window.clone(), Rc::clone(&c.panel), Rc::clone(&c.todos))
        };
        if !panel.is_open() {
            return;
        }
        let focus = window.focused_widget();
        let had_keyboard = focus.is_none_or(|focus| panel.holds(&focus));
        panel.root.hide();
        todos.set_link(None);
        if had_keyboard {
            Self::give_keyboard_back(ctrl, panel.focus_before.upgrade());
        }
        Self::panel_changed(ctrl);
    }

    /// To what had it before something opened beside the stage, or to the page on screen.
    pub(super) fn give_keyboard_back(ctrl: &Rc<RefCell<Self>>, before: Option<gtk::Widget>) {
        let window = ctrl.borrow().window.clone();
        // The page may be in its own window by now.
        let is_shown = |widget: &gtk::Widget| {
            widget.is_mapped()
                && widget.toplevel().as_ref() == Some(window.upcast_ref())
                && !ctrl.borrow().is_under_peek(widget)
        };
        match before.filter(is_shown) {
            Some(widget) => give_keyboard(&widget),
            None => Self::focus_stage(ctrl),
        }
    }

    pub(super) fn toggle_panel(ctrl: &Rc<RefCell<Self>>) {
        let (is_open, page) = {
            let c = ctrl.borrow();
            (c.panel.is_open(), c.panel.page())
        };
        if is_open {
            Self::close_panel(ctrl);
        } else {
            Self::open_panel(ctrl, page);
        }
    }

    fn panel_changed(ctrl: &Rc<RefCell<Self>>) {
        {
            let mut c = ctrl.borrow_mut();
            let (open, page) = (c.panel.is_open(), c.panel.page());
            c.state.settings.panel_open = open;
            c.state.settings.panel_page = page;
            c.persist();
        }
        Self::refresh_panel(ctrl);
    }

    pub(super) fn refresh_panel(ctrl: &Rc<RefCell<Self>>) {
        let panel = Rc::clone(&ctrl.borrow().panel);
        set_class(&panel.button, "is-active", panel.is_open());
        if panel.is_open() {
            match panel.page() {
                PanelPage::Todos => Self::show_todos(ctrl),
                PanelPage::Snippets => Self::show_snippets(ctrl),
                PanelPage::Translate => Self::show_translation(ctrl),
            }
        }
    }
}
