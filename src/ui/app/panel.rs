use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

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
        let (window, panel) = {
            let c = ctrl.borrow();
            (c.window.clone(), Rc::clone(&c.panel))
        };
        // In a hidden window the downloads do not count as open.
        if !window.is_active() {
            show_window(&window);
        }
        Self::close_downloads(ctrl);
        let focus = window.focused_widget();
        if !focus.as_ref().is_some_and(|focus| ctrl.borrow().is_in_panel(focus)) {
            panel.focus_before.set(focus.as_ref());
        }
        Self::show_panel(ctrl, page);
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
        let (window, panel) = {
            let c = ctrl.borrow();
            (c.window.clone(), Rc::clone(&c.panel))
        };
        if !panel.is_open() {
            return;
        }
        let focus = window.focused_widget();
        let had_keyboard = focus.is_none_or(|focus| ctrl.borrow().is_in_panel(&focus));
        panel.root.hide();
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
            }
        }
    }

    /// Also in a menu of the panel, which is a child of the window.
    pub(super) fn is_in_panel(&self, widget: &gtk::Widget) -> bool {
        let popover = widget.ancestor(gtk::Popover::static_type());
        let button = popover.and_downcast::<gtk::Popover>().and_then(|popover| popover.relative_to());
        button.as_ref().unwrap_or(widget).is_ancestor(&self.panel.root)
    }
}
