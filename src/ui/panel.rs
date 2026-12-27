use gtk::prelude::*;
use gtk::{atk, glib};

use crate::domain::types::PanelPage;
use crate::ui::downloads::{set_shown, small_label};
use crate::ui::icons::{icon_button, Icon};

const WIDTH: i32 = 320;
const BUTTON_NAME: &str = "Side panel (F9)";

/// The panel beside the page with the user's own things. It takes the place of the downloads.
pub struct SidePanel {
    pub root: gtk::Box,
    /// Opens and closes the panel.
    pub button: gtk::Button,
    overdue: gtk::Label,
    pub close_btn: gtk::Button,
    pub stack: gtk::Stack,
    /// What had the keyboard last, apart from the panel.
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

/// Shows what went wrong on a page. It stays hidden until then.
pub fn error_note() -> gtk::Label {
    let note = small_label("");
    note.style_context().remove_class("header-subtitle");
    note.style_context().add_class("error-banner");
    set_shown(&note, false);
    note
}

/// What a page shows while there is nothing in its list. It stays hidden until then.
pub fn empty_note(title: &str, hint: &str) -> gtk::Box {
    let note = gtk::Box::new(gtk::Orientation::Vertical, 4);
    note.style_context().add_class("downloads-empty");
    let title = gtk::Label::new(Some(title));
    title.set_xalign(0.0);
    title.style_context().add_class("header-title");
    note.pack_start(&title, false, false, 0);
    note.pack_start(&small_label(hint), false, false, 0);
    note.show_all();
    set_shown(&note, false);
    note
}

/// A list that scrolls to the row that the keyboard reaches.
pub fn list_scroller(list: &gtk::Box) -> gtk::ScrolledWindow {
    let scrolled = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    list.set_focus_vadjustment(&scrolled.vadjustment());
    scrolled.add(list);
    scrolled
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
        let switcher = gtk::StackSwitcher::new();
        switcher.set_stack(Some(&stack));
        top.pack_start(&switcher, false, false, 0);
        let close_btn = tool_button(Icon::Close, "Close the side panel (F9)");
        top.pack_end(&close_btn, false, false, 0);
        root.pack_start(&top, false, false, 0);
        root.pack_start(&stack, true, true, 0);

        root.show_all();
        root.set_no_show_all(true);
        root.hide();
        let button = tool_button(Icon::Panel, BUTTON_NAME);
        let overdue = gtk::Label::new(None);
        overdue.style_context().add_class("badge-pill");
        set_shown(&overdue, false);
        if let Some(inside) = button.child().and_downcast::<gtk::Box>() {
            inside.pack_start(&overdue, false, false, 0);
        }
        // The page keeps the keyboard, so that it gets it back when the panel closes.
        button.set_focus_on_click(false);
        Self { root, button, overdue, close_btn, stack, focus_before: glib::WeakRef::new() }
    }

    /// Puts the number of overdue todos on the button.
    pub fn show_overdue(&self, count: i64) {
        self.overdue.set_text(&count.to_string());
        self.overdue.set_visible(count > 0);
        let name = match count {
            0 => BUTTON_NAME.to_string(),
            1 => "Side panel: 1 todo overdue (F9)".to_string(),
            _ => format!("Side panel: {count} todos overdue (F9)"),
        };
        self.button.set_tooltip_text(Some(&name));
        set_name(&self.button, &name);
    }

    /// Also while the whole window is hidden.
    pub fn is_open(&self) -> bool {
        self.root.get_visible()
    }

    /// Also for a widget in a menu of the panel, which is a child of the window.
    pub fn holds(&self, widget: &gtk::Widget) -> bool {
        let popover = widget.ancestor(gtk::Popover::static_type());
        let button = popover.and_downcast::<gtk::Popover>().and_then(|popover| popover.relative_to());
        button.as_ref().unwrap_or(widget).is_ancestor(&self.root)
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
