use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gtk::cairo;
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use crate::domain::magic_bar::{
    build_magic_bar_items, Library, MagicBarAction, MagicBarItem, MagicBarMode,
};
use crate::domain::quiet::QuietChoice;
use crate::domain::types::{AppState, PanelPage, ServiceRuntime, ThemeMode, Workspace};
use crate::ui::favicon::{apply_inline_css, build_color_dot, build_favicon_area, sanitize_css_color};
use crate::ui::icons::{build_icon, build_workspace_badge, Icon};

/// What the bar offers, as it is when the bar opens.
pub struct MagicBarInput {
    pub state: AppState,
    pub runtime: HashMap<String, ServiceRuntime>,
    pub favicons: HashMap<String, cairo::Surface>,
    pub recent_ids: Vec<String>,
    pub library: Library,
    /// The text that it starts with.
    pub query: String,
}

pub fn open_magic_bar(
    parent: &gtk::Window,
    input: MagicBarInput,
    on_execute: impl Fn(MagicBarItem) + 'static,
) -> gtk::Window {
    let MagicBarInput { state, runtime, favicons, recent_ids, library, query } = input;
    let win = gtk::Window::new(gtk::WindowType::Toplevel);
    win.set_transient_for(Some(parent));
    win.set_modal(true);
    win.set_decorated(false);
    win.set_resizable(false);
    win.set_position(gtk::WindowPosition::CenterOnParent);
    win.set_default_size(580, 420);
    win.style_context().add_class("magicbar-window");
    if state.theme == ThemeMode::Dark {
        win.style_context().add_class("theme-dark");
    }

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    win.add(&root);

    let input_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    input_bar.style_context().add_class("magicbar-input-bar");

    let search_icon = build_icon(Icon::Search, 16);
    search_icon.style_context().add_class("magicbar-search-icon");
    input_bar.pack_start(&search_icon, false, false, 0);

    let mode_chip = gtk::Label::new(None);
    mode_chip.style_context().add_class("magicbar-mode-chip");
    mode_chip.set_no_show_all(true);
    mode_chip.hide();
    input_bar.pack_start(&mode_chip, false, false, 0);

    let entry = gtk::Entry::new();
    entry.set_placeholder_text(Some(
        "Jump to a service, workspace, action, or paste a URL…",
    ));
    entry.style_context().add_class("magicbar-entry");
    entry.set_hexpand(true);
    input_bar.pack_start(&entry, true, true, 0);

    root.pack_start(&input_bar, false, false, 0);

    let scrolled = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scrolled.set_min_content_height(260);
    scrolled.set_max_content_height(340);
    let listbox = gtk::ListBox::new();
    listbox.set_selection_mode(gtk::SelectionMode::Single);
    listbox.style_context().add_class("magicbar-list");
    scrolled.add(&listbox);
    root.pack_start(&scrolled, true, true, 0);

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    footer.style_context().add_class("magicbar-footer");
    for hint in [
        "↑↓ Navigate",
        "↵ Open",
        "> Actions",
        "@ Services",
        "# Workspaces",
        "+ Todo",
        "/ Snippets",
        "Esc Close",
    ] {
        let lbl = gtk::Label::new(Some(hint));
        footer.pack_start(&lbl, false, false, 0);
    }
    root.pack_start(&footer, false, false, 0);

    let items_ref: Rc<RefCell<Vec<MagicBarItem>>> = Rc::new(RefCell::new(Vec::new()));
    let on_execute = Rc::new(on_execute);

    let populate = {
        let listbox = listbox.clone();
        let mode_chip = mode_chip.clone();
        let items_ref = Rc::clone(&items_ref);
        let state = state.clone();
        let runtime = runtime.clone();
        let favicons = favicons.clone();
        let recent_ids = recent_ids.clone();
        let adjustment = scrolled.vadjustment();

        move |raw_query: &str| {
            for child in listbox.children() {
                listbox.remove(&child);
            }
            adjustment.set_value(0.0);
            let result = build_magic_bar_items(&state, &runtime, &recent_ids, &library, raw_query);
            match result.mode {
                MagicBarMode::All => mode_chip.hide(),
                MagicBarMode::Actions => {
                    mode_chip.set_text("ACTIONS");
                    mode_chip.show();
                }
                MagicBarMode::Services => {
                    mode_chip.set_text("SERVICES");
                    mode_chip.show();
                }
                MagicBarMode::Workspaces => {
                    mode_chip.set_text("WORKSPACES");
                    mode_chip.show();
                }
                MagicBarMode::Todos => {
                    mode_chip.set_text("TODO");
                    mode_chip.show();
                }
                MagicBarMode::Snippets => {
                    mode_chip.set_text("SNIPPETS");
                    mode_chip.show();
                }
            }

            if result.items.is_empty() {
                let row = gtk::ListBoxRow::new();
                row.set_selectable(false);
                row.set_activatable(false);
                let empty_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
                empty_box.set_margin_top(28);
                empty_box.set_margin_bottom(28);
                let (title, tip) = match result.mode {
                    MagicBarMode::Todos => ("Write a todo and press Enter.", "Like: + Call Ann"),
                    MagicBarMode::Snippets => (
                        "No matching snippets.",
                        "You write them in the side panel. They go into the page on screen.",
                    ),
                    _ => (
                        "No matching services, workspaces, actions, todos, or snippets.",
                        "Tip: type a domain like linear.app to add it.",
                    ),
                };
                let title = gtk::Label::new(Some(title));
                title.style_context().add_class("magicbar-title");
                let tip = gtk::Label::new(Some(tip));
                tip.style_context().add_class("magicbar-subtitle");
                empty_box.pack_start(&title, false, false, 0);
                empty_box.pack_start(&tip, false, false, 0);
                row.add(&empty_box);
                listbox.add(&row);
                listbox.show_all();
                items_ref.borrow_mut().clear();
                return;
            }

            for item in &result.items {
                let row = gtk::ListBoxRow::new();
                let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                line.set_margin_top(2);
                line.set_margin_bottom(2);

                let icon_slot = build_item_icon(
                    item,
                    &favicons,
                    &state.workspaces,
                    state.theme == ThemeMode::Dark,
                );
                line.pack_start(&icon_slot, false, false, 0);

                let text_col = gtk::Box::new(gtk::Orientation::Vertical, 1);
                let title = gtk::Label::new(Some(&item.title));
                title.set_halign(gtk::Align::Start);
                title.set_ellipsize(gtk::pango::EllipsizeMode::End);
                title.style_context().add_class("magicbar-title");
                let sub = gtk::Label::new(Some(&item.subtitle));
                sub.set_halign(gtk::Align::Start);
                sub.set_ellipsize(gtk::pango::EllipsizeMode::End);
                sub.style_context().add_class("magicbar-subtitle");
                text_col.pack_start(&title, false, false, 0);
                text_col.pack_start(&sub, false, false, 0);
                line.pack_start(&text_col, true, true, 0);

                if let Some(ref tag) = item.status_tag {
                    let chip = gtk::Label::new(Some(tag));
                    chip.style_context().add_class("magicbar-tag");
                    chip.set_valign(gtk::Align::Center);
                    line.pack_end(&chip, false, false, 0);
                }
                if let Some(ref badge) = item.badge {
                    let pill = gtk::Label::new(Some(badge));
                    pill.style_context().add_class("badge-pill");
                    pill.set_valign(gtk::Align::Center);
                    line.pack_end(&pill, false, false, 0);
                }
                if let Some(ref shortcut) = item.shortcut {
                    let sc = gtk::Label::new(Some(shortcut));
                    sc.style_context().add_class("magicbar-shortcut");
                    sc.set_valign(gtk::Align::Center);
                    line.pack_end(&sc, false, false, 0);
                }

                row.add(&line);
                listbox.add(&row);
            }
            let first = listbox.row_at_index(0).filter(|_| !result.needs_choice());
            *items_ref.borrow_mut() = result.items;
            listbox.show_all();
            listbox.select_row(first.as_ref());
        }
    };

    entry.set_text(&query);
    populate(&query);

    {
        let populate = populate.clone();
        entry.connect_changed(move |e| {
            populate(e.text().as_str());
        });
    }

    let activate_selected = {
        // Weak, because a signal of the list runs this.
        let listbox = listbox.downgrade();
        let items_ref = Rc::clone(&items_ref);
        let on_execute = Rc::clone(&on_execute);
        let win_weak = win.downgrade();
        move |row_index: Option<i32>| {
            let selected = || listbox.upgrade()?.selected_row().map(|row| row.index());
            let Some(idx) = row_index.or_else(selected) else {
                return;
            };
            // The bar closes later, and a second Enter must not run the item again.
            let item = items_ref.take().into_iter().nth(idx as usize);
            if let Some(chosen) = item {
                if let Some(w) = win_weak.upgrade() {
                    w.close();
                }
                // Runs after the close, which GTK drops if the action has opened a modal dialog.
                let on_execute = Rc::clone(&on_execute);
                glib::idle_add_local_once(move || on_execute(chosen));
            }
        }
    };

    {
        let activate_selected = activate_selected.clone();
        listbox.connect_row_activated(move |_lb, row| {
            activate_selected(Some(row.index()));
        });
    }

    {
        let (listbox, adjustment) = (listbox.clone(), scrolled.vadjustment());
        let items_ref = Rc::clone(&items_ref);
        let activate_selected = activate_selected.clone();
        let win_weak = win.downgrade();
        entry.connect_key_press_event(move |entry, event| {
            use gdk::keys::constants as keys;
            let key = event.keyval();
            if key == gdk::keys::constants::Escape {
                if let Some(w) = win_weak.upgrade() {
                    w.close();
                }
                return glib::Propagation::Stop;
            }
            // They first belong to a character that is still being composed.
            let is_shared = [keys::Return, keys::KP_Enter, keys::Up, keys::Down].contains(&key);
            if is_shared && entry.im_context_filter_keypress(event) {
                return glib::Propagation::Stop;
            }
            if key == gdk::keys::constants::Return || key == gdk::keys::constants::KP_Enter {
                activate_selected(None);
                return glib::Propagation::Stop;
            }
            let len = items_ref.borrow().len() as i32;
            if len == 0 {
                return glib::Propagation::Proceed;
            }
            let current = listbox.selected_row().map(|r| r.index());
            let next = match key {
                keys::Down => current.map_or(0, |current| (current + 1) % len),
                keys::Up => (current.unwrap_or(0) - 1 + len) % len,
                _ => return glib::Propagation::Proceed,
            };
            if let Some(row) = listbox.row_at_index(next) {
                listbox.select_row(Some(&row));
                let area = row.allocation();
                let (top, bottom) = (area.y(), area.y() + area.height());
                adjustment.clamp_page(top.into(), bottom.into());
            }
            glib::Propagation::Stop
        });
    }

    win.connect_key_press_event(|w, event| {
        let state = event.state();
        let is_ctrl_k = state.contains(gdk::ModifierType::CONTROL_MASK)
            && !state.contains(gdk::ModifierType::MOD1_MASK)
            && !state.contains(gdk::ModifierType::SHIFT_MASK)
            && event
                .keyval()
                .to_unicode()
                .is_some_and(|c| c.eq_ignore_ascii_case(&'k'));
        if event.keyval() == gdk::keys::constants::Escape || is_ctrl_k {
            w.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });

    win.show_all();
    entry.grab_focus_without_selecting();
    entry.set_position(-1);
    win
}

fn build_item_icon(
    item: &MagicBarItem,
    favicons: &HashMap<String, cairo::Surface>,
    workspaces: &[Workspace],
    is_dark: bool,
) -> gtk::Box {
    let holder = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    holder.set_size_request(26, 26);
    holder.set_halign(gtk::Align::Center);
    holder.set_valign(gtk::Align::Center);

    if let MagicBarAction::ActivateService(ref svc_id) = item.action {
        if let Some(surface) = favicons.get(svc_id) {
            holder.pack_start(&build_favicon_area(surface.clone(), 22), true, true, 0);
            return holder;
        }
    }

    if let MagicBarAction::ActivateWorkspace(ref ws_id) = item.action {
        if let Some(ws) = workspaces.iter().find(|w| &w.id == ws_id) {
            holder.pack_start(&build_workspace_badge(&ws.icon, &ws.color, 26), true, true, 0);
            return holder;
        }
    }

    if let Some(ref mono) = item.monogram {
        let color = sanitize_css_color(item.dot_color.as_deref().unwrap_or("#0A84FF"), "#0A84FF");
        let badge = gtk::Label::new(Some(mono));
        badge.set_size_request(26, 26);
        apply_inline_css(
            &badge,
            &format!(
                "label {{ background-color: {color}; color: #FFFFFF; border-radius: 7px; font-size: 10px; font-weight: 700; }}"
            ),
        );
        holder.pack_start(&badge, true, true, 0);
        return holder;
    }

    if let Some(ref color) = item.dot_color {
        holder.pack_start(&build_color_dot(color, 10), true, true, 0);
        return holder;
    }

    let action_icon = match item.action {
        MagicBarAction::OpenAddService { .. } => Icon::Plus,
        MagicBarAction::OpenNewWorkspace => Icon::Layers,
        MagicBarAction::NewTab => Icon::Globe,
        MagicBarAction::EditService(_) | MagicBarAction::EditWorkspace(_) => Icon::Edit,
        MagicBarAction::EnableSplit { .. } => Icon::Split,
        MagicBarAction::DisableSplit => Icon::ExitSplit,
        MagicBarAction::SwapSplit => Icon::Swap,
        MagicBarAction::PopoutService(_) | MagicBarAction::FocusPopout(_) => Icon::PopOut,
        MagicBarAction::ToggleMiniWindow(_) => Icon::MiniWindow,
        MagicBarAction::BringBackService(_) => Icon::BringBack,
        MagicBarAction::HibernateService(_) | MagicBarAction::HibernateInactive => Icon::Hibernate,
        MagicBarAction::WakeService(_) => Icon::Wake,
        MagicBarAction::ToggleMute(_) => Icon::VolumeOff,
        MagicBarAction::ReloadService(_) => Icon::Reload,
        MagicBarAction::OpenSettings => Icon::Settings,
        MagicBarAction::OpenDownloads => Icon::Download,
        MagicBarAction::OpenPanel(PanelPage::Todos) | MagicBarAction::ShowTodo(_) => Icon::Todo,
        MagicBarAction::OpenPanel(PanelPage::Snippets) | MagicBarAction::InsertSnippet(_) => {
            Icon::Snippet
        }
        MagicBarAction::OpenPanel(PanelPage::Translate) | MagicBarAction::Translate => {
            Icon::Translate
        }
        MagicBarAction::AddTodo { linked: true, .. } => Icon::Globe,
        MagicBarAction::AddTodo { .. } | MagicBarAction::WriteTodo => Icon::Plus,
        MagicBarAction::SetQuiet(QuietChoice::Off) => Icon::Bell,
        MagicBarAction::SetQuiet(_) => Icon::BellOff,
        MagicBarAction::ToggleTheme => {
            if is_dark {
                Icon::Sun
            } else {
                Icon::Moon
            }
        }
        _ => Icon::Search,
    };
    let glyph = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    glyph.set_size_request(26, 26);
    glyph.set_halign(gtk::Align::Center);
    glyph.set_valign(gtk::Align::Center);
    glyph.style_context().add_class("magicbar-glyph");
    glyph.pack_start(&build_icon(action_icon, 14), true, true, 0);
    holder.pack_start(&glyph, true, true, 0);
    holder
}
