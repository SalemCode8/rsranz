use gtk::prelude::*;
use gtk::{atk, glib};

use crate::domain::types::PanelPage;
use crate::ui::icons::{icon_button, Icon};

const WIDTH: i32 = 320;

/// The panel beside the page with the user's own things. It takes the place of the downloads.
pub struct SidePanel {
    pub root: gtk::Box,
    /// Opens and closes the panel.
    pub button: gtk::Button,
    pub close_btn: gtk::Button,
    pub stack: gtk::Stack,
    pub focus_before: glib::WeakRef<gtk::Widget>,
}

/// Tells screen readers what a widget without a label is.
pub fn set_name(widget: &impl IsA<gtk::Widget>, name: &str) {
    if let Some(accessible) = widget.accessible() {
        accessible.set_name(name);
    }
}

pub fn tool_button(icon: Icon, name: &str) -> gtk::Button {
    let button = icon_button(icon, 14, None, Some(name));
    button.style_context().add_class("pill-btn");
    button.style_context().add_class("is-icon");
    set_name(&button, name);
    button
}

impl SidePanel {
    /// The first widget of a page that takes the keyboard is where the user starts.
    pub fn new(pages: &[(PanelPage, &gtk::Box)]) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_size_request(WIDTH, -1);
        root.style_context().add_class("side-panel");
        if let Some(accessible) = root.accessible() {
            accessible.set_role(atk::Role::Panel);
        }
        set_name(&root, "Side panel");

        let stack = gtk::Stack::new();
        stack.set_vhomogeneous(false);
        for (page, widget) in pages {
            stack.add_titled(*widget, page.title(), page.title());
        }

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        top.style_context().add_class("panel-top");
        if let [(page, _)] = pages {
            let title = gtk::Label::new(Some(page.title()));
            title.set_xalign(0.0);
            title.style_context().add_class("header-title");
            top.pack_start(&title, true, true, 0);
        } else {
            let switcher = gtk::StackSwitcher::new();
            switcher.set_stack(Some(&stack));
            top.pack_start(&switcher, true, true, 0);
        }
        let close_btn = tool_button(Icon::Close, "Close the side panel (F9)");
        top.pack_end(&close_btn, false, false, 0);
        root.pack_start(&top, false, false, 0);
        root.pack_start(&stack, true, true, 0);

        root.show_all();
        root.set_no_show_all(true);
        root.hide();
        let button = tool_button(Icon::Panel, "Side panel (F9)");
        // The page keeps the keyboard, so that it gets it back when the panel closes.
        button.set_focus_on_click(false);
        Self { root, button, close_btn, stack, focus_before: glib::WeakRef::new() }
    }

    /// Also while the whole window is hidden.
    pub fn is_open(&self) -> bool {
        self.root.get_visible()
    }

    pub fn page(&self) -> PanelPage {
        let name = self.stack.visible_child_name();
        let shown = PanelPage::ALL.into_iter().find(|page| name.as_deref() == Some(page.title()));
        shown.unwrap_or_default()
    }

    pub fn show_page(&self, page: PanelPage) {
        self.stack.set_visible_child_name(page.title());
    }
}
