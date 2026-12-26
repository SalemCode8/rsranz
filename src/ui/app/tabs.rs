use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use webkit2gtk::WebViewExt;

use super::stage::build_stage_card;
use super::{set_class, show_window, AppController};
use crate::domain::state::new_id;
use crate::domain::tabs::{address_to_open, page_label, PageProblem, ShownAddress};
use crate::domain::types::{BrowserTab, DomainError, ShellCommand};
use crate::ui::favicon::{build_color_dot, build_favicon_area};
use crate::ui::icons::{build_icon, icon_button, Icon};
use crate::ui::webviews::{give_keyboard, match_tab_shortcut, PageEvent, WebViewPool};

const TAB_SAVE_DELAY: Duration = Duration::from_secs(1);

fn icon_pill(icon: Icon, tooltip: &str) -> gtk::Button {
    let button = icon_button(icon, 14, None, Some(tooltip));
    button.style_context().add_class("pill-btn");
    button.style_context().add_class("is-icon");
    button
}

/// The host of a page. Only its end tells whose site it is, so a long one loses its start.
pub(super) fn site_label() -> gtk::Label {
    let label = gtk::Label::new(None);
    label.set_ellipsize(pango::EllipsizeMode::Start);
    label.set_max_width_chars(48);
    label.style_context().add_class("site-label");
    label.set_no_show_all(true);
    label
}

pub(super) fn show_site(label: &gtk::Label, address: &ShownAddress) {
    label.set_text(address.site());
    label.set_tooltip_text(Some("The site of this page"));
    label.set_visible(!address.site().is_empty());
}

pub(super) fn logins_chip() -> gtk::Label {
    let chip = gtk::Label::new(None);
    chip.set_ellipsize(pango::EllipsizeMode::End);
    chip.set_max_width_chars(24);
    chip.style_context().add_class("state-chip");
    chip.set_no_show_all(true);
    chip
}

pub(super) fn show_logins(chip: &gtk::Label, service_name: Option<&str>) {
    if let Some(name) = service_name {
        chip.set_text(&format!("Logins: {name}"));
        chip.set_tooltip_text(Some(&format!("Uses the logins of {name}")));
    }
    chip.set_visible(service_name.is_some());
}

struct TabItem {
    tab_id: String,
    service_id: Option<String>,
    root: gtk::Box,
    button: gtk::Button,
    title: gtk::Label,
}

/// The tab strip and the bar with the address. Pages change their titles while the user clicks and
/// types here, so both are updated in place.
pub(super) struct TabBar {
    strip: gtk::Box,
    scroller: gtk::ScrolledWindow,
    items_box: gtk::Box,
    items: Vec<TabItem>,
    new_tab: gtk::Button,
    toolbar: gtk::Box,
    back: gtk::Button,
    forward: gtk::Button,
    reload: gtk::Button,
    /// Whether the reload button stops the page instead.
    stops: Rc<Cell<bool>>,
    site: gtk::Label,
    logins: gtk::Label,
    address: gtk::Entry,
    error: gtk::Label,
    /// The tab and the address in the entry, while the user is not editing it.
    shown: Rc<RefCell<(String, ShownAddress)>>,
}

fn fill_address(entry: &gtk::Entry, address: &ShownAddress) {
    entry.set_text(&address.text);
    let bold = pango::AttrList::new();
    let mut site = pango::AttrInt::new_weight(pango::Weight::Bold);
    site.set_start_index(address.site.start as u32);
    site.set_end_index(address.site.end as u32);
    bold.insert(site);
    entry.set_attributes(&bold);
}

/// Lets a row be wider than its place.
pub(super) fn sideways_scroller(row: &gtk::Box) -> gtk::ScrolledWindow {
    let scroller = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroller.set_policy(gtk::PolicyType::External, gtk::PolicyType::Never);
    scroller.set_propagate_natural_width(true);
    scroller.add(row);
    // A mouse wheel turns up and down.
    scroller.add_events(gdk::EventMask::SCROLL_MASK | gdk::EventMask::SMOOTH_SCROLL_MASK);
    scroller.connect_scroll_event(|scroller, event| {
        let (dx, dy) = match event.direction() {
            gdk::ScrollDirection::Up | gdk::ScrollDirection::Left => (0.0, -1.0),
            gdk::ScrollDirection::Down | gdk::ScrollDirection::Right => (0.0, 1.0),
            _ => event.delta(),
        };
        let position = scroller.hadjustment();
        position.set_value(position.value() + (dx + dy) * 60.0);
        glib::Propagation::Stop
    });
    scroller
}

impl TabBar {
    pub(super) fn new(column: &gtk::Box) -> Self {
        let strip = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        strip.style_context().add_class("tab-strip");
        let items_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let scroller = sideways_scroller(&items_box);
        strip.pack_start(&scroller, false, true, 0);
        let new_tab = icon_pill(Icon::Plus, "New tab (Ctrl+T)");
        strip.pack_start(&new_tab, false, false, 0);

        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        toolbar.style_context().add_class("tab-toolbar");
        let back = icon_pill(Icon::Back, "Back");
        let forward = icon_pill(Icon::Forward, "Forward");
        let reload = icon_pill(Icon::Reload, "Reload (Ctrl+R)");
        for button in [&back, &forward, &reload] {
            toolbar.pack_start(button, false, false, 0);
        }
        let site = site_label();
        toolbar.pack_start(&site, false, true, 0);
        let address = gtk::Entry::new();
        address.set_placeholder_text(Some("Search or enter an address"));
        address.set_tooltip_text(Some("Address (Ctrl+L)"));
        address.style_context().add_class("address-entry");
        toolbar.pack_start(&address, true, true, 0);
        let error = gtk::Label::new(None);
        error.style_context().add_class("address-error");
        error.set_no_show_all(true);
        toolbar.pack_start(&error, false, false, 0);
        let logins = logins_chip();
        toolbar.pack_start(&logins, false, false, 0);

        for bar in [&strip, &toolbar] {
            bar.show_all();
            bar.hide();
            bar.set_no_show_all(true);
            column.pack_start(bar, false, false, 0);
        }

        let shown: Rc<RefCell<(String, ShownAddress)>> = Rc::default();
        {
            let (shown, error) = (Rc::clone(&shown), error.clone());
            address.connect_changed(move |entry| {
                error.hide();
                if entry.text() != shown.borrow().1.text {
                    entry.set_attributes(&pango::AttrList::new());
                }
            });
        }
        {
            let shown = Rc::clone(&shown);
            address.connect_focus_out_event(move |entry, _| {
                // Another window took the focus, so the user may come back to go on typing.
                if !entry.is_focus() {
                    let address = shown.borrow().1.clone();
                    fill_address(entry, &address);
                }
                glib::Propagation::Proceed
            });
        }
        Self {
            strip,
            scroller,
            items_box,
            items: Vec::new(),
            new_tab,
            toolbar,
            back,
            forward,
            reload,
            stops: Rc::default(),
            site,
            logins,
            address,
            error,
            shown,
        }
    }

    pub(super) fn address_entry(&self) -> gtk::Entry {
        self.address.clone()
    }

    fn show_address(&self, tab_id: &str, address: ShownAddress) {
        show_site(&self.site, &address);
        let is_edited = {
            let shown = self.shown.borrow();
            shown.0 == tab_id && self.address.is_focus() && self.address.text() != shown.1.text
        };
        let previous = self.shown.replace((tab_id.to_string(), address.clone()));
        if !is_edited && previous != (tab_id.to_string(), address.clone()) {
            fill_address(&self.address, &address);
        }
    }

    fn show_loading(&self, loading: bool) {
        if self.stops.replace(loading) == loading {
            return;
        }
        for child in self.reload.children() {
            self.reload.remove(&child);
        }
        let (icon, tooltip) =
            if loading { (Icon::Close, "Stop") } else { (Icon::Reload, "Reload (Ctrl+R)") };
        self.reload.add(&build_icon(icon, 14));
        self.reload.set_tooltip_text(Some(tooltip));
        self.reload.show_all();
    }

    fn scroll_to(&self, item: &gtk::Box) {
        let (scroller, item) = (self.scroller.downgrade(), item.downgrade());
        // A new item has no place until the strip is laid out.
        glib::idle_add_local_once(move || {
            if let (Some(scroller), Some(item)) = (scroller.upgrade(), item.upgrade()) {
                let place = item.allocation();
                let (start, end) = (f64::from(place.x()), f64::from(place.x() + place.width()));
                scroller.hadjustment().clamp_page(start, end);
            }
        });
    }
}

impl AppController {
    pub(super) fn connect_tab_bar(ctrl: &Rc<RefCell<Self>>) {
        let c = ctrl.borrow();
        let bar = &c.tab_bar;
        {
            let weak = Rc::downgrade(ctrl);
            bar.new_tab.connect_clicked(move |_| {
                if let Some(ctrl) = weak.upgrade() {
                    AppController::open_tab(&ctrl, "", None);
                }
            });
        }
        let on_active = |button: &gtk::Button, action: fn(&WebViewPool, &str)| {
            let weak = Rc::downgrade(ctrl);
            button.connect_clicked(move |_| {
                if let Some(ctrl) = weak.upgrade() {
                    let c = ctrl.borrow();
                    if let Some(id) = &c.state.active_tab_id {
                        action(&c.pool, id);
                    }
                }
            });
        };
        on_active(&bar.back, WebViewPool::go_back);
        on_active(&bar.forward, WebViewPool::go_forward);
        on_active(&bar.reload, |pool, id| {
            if pool.page_view(id).is_some_and(WebViewExt::is_loading) {
                pool.stop_page(id);
            } else {
                pool.reload_page(id);
            }
        });
        {
            let weak = Rc::downgrade(ctrl);
            bar.address.connect_activate(move |entry| {
                if let Some(ctrl) = weak.upgrade() {
                    AppController::open_typed_address(&ctrl, &entry.text());
                }
            });
        }
        let weak = Rc::downgrade(ctrl);
        let shown = Rc::clone(&bar.shown);
        bar.address.connect_key_press_event(move |entry, event| {
            if event.keyval() != gdk::keys::constants::Escape {
                return glib::Propagation::Proceed;
            }
            let address = shown.borrow().1.clone();
            fill_address(entry, &address);
            if let Some(ctrl) = weak.upgrade() {
                AppController::focus_tab(&ctrl);
            }
            glib::Propagation::Stop
        });
    }

    pub(super) fn match_tab_shortcut(&self, event: &gdk::EventKey) -> Option<ShellCommand> {
        let has_keys = self.state.active_tab_id.is_some() && self.visible_peek().is_none();
        has_keys.then(|| match_tab_shortcut(event)).flatten()
    }

    /// Opens a tab with an address, or an empty one to type an address into.
    pub(super) fn open_tab(ctrl: &Rc<RefCell<Self>>, url: &str, from_service: Option<&str>) {
        if Self::show_new_tab(ctrl, url, from_service) {
            Self::focus_tab(ctrl);
        }
    }

    /// Does not move the keyboard. Tells whether there is a new tab.
    pub(super) fn show_new_tab(
        ctrl: &Rc<RefCell<Self>>,
        url: &str,
        from_service: Option<&str>,
    ) -> bool {
        let window = {
            let mut c = ctrl.borrow_mut();
            let before = c.state.active_tab_id.clone();
            let Ok(id) = c.state.open_tab(url, from_service, new_id) else {
                return false;
            };
            c.tab_origins.opened(&id, before);
            c.save_and_render();
            c.window.clone()
        };
        if !window.is_active() {
            show_window(&window);
        }
        true
    }

    pub(super) fn activate_tab(ctrl: &Rc<RefCell<Self>>, tab_id: &str) {
        {
            let mut c = ctrl.borrow_mut();
            c.state.activate_tab(tab_id);
            c.save_and_render();
        }
        Self::focus_tab(ctrl);
    }

    pub(super) fn close_tab(ctrl: &Rc<RefCell<Self>>, tab_id: &str) {
        {
            let mut c = ctrl.borrow_mut();
            c.state.close_tab(tab_id);
            c.tab_origins.ended(tab_id);
            c.pool.unload_page(tab_id);
            c.save_and_render();
        }
        Self::focus_tab(ctrl);
    }

    /// For a tab that its page closed, or that was only opened for a download.
    fn end_tab(ctrl: &Rc<RefCell<Self>>, tab_id: &str) {
        let was_active = {
            let mut c = ctrl.borrow_mut();
            let was_active = c.state.active_tab_id.as_deref() == Some(tab_id);
            match c.tab_origins.ended(tab_id) {
                Some(before) => c.state.close_tab_and_return(tab_id, before.as_deref()),
                None => c.state.close_tab(tab_id),
            }
            c.pool.unload_page(tab_id);
            c.save_and_render();
            was_active
        };
        // The user may be typing somewhere else by now.
        if was_active && ctrl.borrow().window.focused_widget().is_none() {
            Self::focus_stage(ctrl);
        }
    }

    /// Gives the keyboard to the page on screen, with a preview before what is under it.
    pub(super) fn focus_stage(ctrl: &Rc<RefCell<Self>>) {
        if Self::focus_peek(ctrl) {
            return;
        }
        let view = {
            let c = ctrl.borrow();
            let id = c.state.active_service_id.as_deref().filter(|_| c.state.active_tab_id.is_none());
            id.and_then(|id| c.pool.service_view(id)).filter(|view| view.is_mapped()).cloned()
        };
        match view {
            Some(view) => give_keyboard(&view),
            None => Self::focus_tab(ctrl),
        }
    }

    /// Gives the keyboard to the page of the active tab, or to the address bar without a page.
    pub(super) fn focus_tab(ctrl: &Rc<RefCell<Self>>) {
        let target = {
            let c = ctrl.borrow();
            let Some(id) = c.state.active_tab_id.as_deref() else {
                return;
            };
            let page = c.pool.page_view(id).filter(|view| view.is_mapped());
            page.map_or_else(|| c.tab_bar.address.clone().upcast(), |view| view.clone().upcast())
        };
        let target: gtk::Widget = target;
        give_keyboard(&target);
    }

    fn open_typed_address(ctrl: &Rc<RefCell<Self>>, text: &str) {
        {
            let mut c = ctrl.borrow_mut();
            let Some(id) = c.state.active_tab_id.clone() else {
                return;
            };
            match address_to_open(text, c.state.settings.search_engine) {
                Ok(url) => c.load_in_tab(&id, &url),
                Err(DomainError::EmptyUrl) => return,
                Err(err) => {
                    c.tab_bar.error.set_text(&err.to_string());
                    c.tab_bar.error.show();
                    return;
                }
            }
        }
        Self::focus_tab(ctrl);
    }

    /// Goes to an address in a tab. When that ends the use of the logins of a service, the page
    /// gets a new view, because a view cannot change its session.
    fn load_in_tab(&mut self, tab_id: &str, url: &str) {
        let logins = |state: &crate::domain::types::AppState| {
            state.tabs.iter().find(|tab| tab.id == tab_id).and_then(|tab| tab.service_id.clone())
        };
        let before = logins(&self.state);
        self.state.set_tab_address(tab_id, url);
        if logins(&self.state) != before {
            self.pool.unload_page(tab_id);
        }
        self.pool.load_page(tab_id, url);
        self.save_and_render();
    }

    pub(super) fn on_page_event(ctrl: &Rc<RefCell<Self>>, id: &str, event: PageEvent) {
        // self_ref is cleared at teardown.
        if ctrl.borrow().self_ref.is_none() {
            return;
        }
        match event {
            PageEvent::Changed => ctrl.borrow_mut().show_page_changes(),
            PageEvent::LeftSite(url) => {
                let had_focus = {
                    let mut c = ctrl.borrow_mut();
                    let had_focus = c.pool.page_view(id).is_some_and(|view| view.has_focus());
                    if c.state.tabs.iter().any(|tab| tab.id == id && tab.service_id.is_some()) {
                        c.load_in_tab(id, &url);
                    } else {
                        c.reload_peek_without_logins(id, &url);
                    }
                    had_focus
                };
                if had_focus && !Self::focus_peek(ctrl) {
                    Self::focus_tab(ctrl);
                }
            }
            PageEvent::Dialog => Self::follow_dialog(ctrl),
            PageEvent::Ready => Self::show_script_window(ctrl, id),
            PageEvent::Closed => {
                let is_tab = ctrl.borrow().state.tabs.iter().any(|tab| tab.id == id);
                if is_tab {
                    Self::end_tab(ctrl, id);
                } else {
                    Self::close_peek(ctrl, id);
                }
            }
        }
    }

    fn show_page_changes(&mut self) {
        let ids: Vec<String> = self.state.tabs.iter().map(|tab| tab.id.clone()).collect();
        let mut changed = false;
        for id in ids {
            if let (Some(view), Some(status)) = (self.pool.page_view(&id), self.pool.page_status(&id)) {
                // The view still has the title of the page before a failed one.
                let title = view.title().filter(|_| !status.has_no_page()).unwrap_or_default();
                changed |= self.state.record_tab(&id, status.address(), &title);
            }
        }
        if changed {
            self.save_tabs_soon();
        }
        if self.active_problem() != self.shown_problem {
            self.refresh_stage();
        }
        self.render_tabs();
        self.render_peeks();
    }

    /// Pages can change their title and address many times a second.
    fn save_tabs_soon(&mut self) {
        if std::mem::replace(&mut self.tabs_unsaved, true) {
            return;
        }
        let Some(ctrl) = self.self_ref.as_ref().map(Rc::downgrade) else {
            return;
        };
        glib::timeout_add_local(TAB_SAVE_DELAY, move || {
            let Some(ctrl) = ctrl.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let Ok(mut c) = ctrl.try_borrow_mut() else {
                return glib::ControlFlow::Continue;
            };
            // Leaving the app saves them too.
            if c.self_ref.is_some() {
                c.tabs_unsaved = false;
                c.persist();
            }
            glib::ControlFlow::Break
        });
    }

    fn active_problem(&self) -> Option<PageProblem> {
        self.pool.page_status(self.state.active_tab_id.as_deref()?)?.problem().cloned()
    }

    pub(super) fn service_name(&self, service_id: Option<&str>) -> Option<&str> {
        let service = self.state.services.iter().find(|s| Some(s.id.as_str()) == service_id)?;
        Some(&service.name)
    }

    pub(super) fn render_tabs(&mut self) {
        let Some(ctrl) = self.self_rc() else {
            return;
        };
        let tabs: Vec<BrowserTab> = {
            let tabs = self.state.tabs_in_workspace(&self.state.active_workspace_id);
            tabs.into_iter().cloned().collect()
        };
        let is_same = tabs.iter().map(|tab| (&tab.id, &tab.service_id)).eq(self
            .tab_bar
            .items
            .iter()
            .map(|item| (&item.tab_id, &item.service_id)));
        if !is_same {
            for child in self.tab_bar.items_box.children() {
                self.tab_bar.items_box.remove(&child);
            }
            self.tab_bar.items = tabs.iter().map(|tab| self.build_tab_item(&ctrl, tab)).collect();
            for item in &self.tab_bar.items {
                self.tab_bar.items_box.pack_start(&item.root, false, false, 0);
            }
            self.tab_bar.items_box.show_all();
        }
        let active_id = self.state.active_tab_id.as_deref();
        for (item, tab) in self.tab_bar.items.iter().zip(&tabs) {
            let address = ShownAddress::new(&tab.url);
            let title = match page_label(&tab.title) {
                title if !title.is_empty() => title,
                _ if tab.url.is_empty() => "New tab".to_string(),
                _ => address.site().to_string(),
            };
            if item.title.text() != title {
                item.title.set_text(&title);
            }
            let tooltip = match self.service_name(tab.service_id.as_deref()) {
                Some(name) => format!("{title}\n{}\nUses the logins of {name}", address.site()),
                None if tab.url.is_empty() => title,
                None => format!("{title}\n{}", address.site()),
            };
            if item.button.tooltip_text().is_none_or(|shown| shown != tooltip) {
                item.button.set_tooltip_text(Some(&tooltip));
            }
            let is_active = active_id == Some(&tab.id);
            let was_active = item.root.style_context().has_class("is-active");
            set_class(&item.root, "is-active", is_active);
            if is_active && !(is_same && was_active) {
                self.tab_bar.scroll_to(&item.root);
            }
        }
        self.tab_bar.strip.set_visible(!tabs.is_empty());

        let active = tabs.iter().find(|tab| active_id == Some(&tab.id));
        self.tab_bar.toolbar.set_visible(active.is_some());
        let Some(tab) = active else {
            return;
        };
        let bar = &self.tab_bar;
        let status = self.pool.page_status(&tab.id);
        let view = self.pool.page_view(&tab.id);
        bar.show_address(
            &tab.id,
            ShownAddress::new(status.as_ref().map_or(tab.url.as_str(), |status| status.address())),
        );
        bar.show_loading(view.is_some_and(WebViewExt::is_loading));
        show_logins(&bar.logins, self.service_name(tab.service_id.as_deref()));
        bar.reload.set_sensitive(view.is_some());
        bar.back.set_sensitive(self.pool.can_go_back(&tab.id));
        bar.forward.set_sensitive(view.is_some_and(WebViewExt::can_go_forward));
    }

    fn build_tab_item(&self, ctrl: &Rc<RefCell<Self>>, tab: &BrowserTab) -> TabItem {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.style_context().add_class("browser-tab");
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let service = self.state.services.iter().find(|s| Some(&s.id) == tab.service_id.as_ref());
        let icon: gtk::Widget = match service.map(|s| (s, self.pool.favicon_for(&s.id))) {
            Some((_, Some(surface))) => build_favicon_area(surface, 14).upcast(),
            Some((service, None)) => build_color_dot(&service.color, 9).upcast(),
            None => build_icon(Icon::Globe, 13).upcast(),
        };
        line.pack_start(&icon, false, false, 0);
        let title = gtk::Label::new(None);
        title.set_ellipsize(pango::EllipsizeMode::End);
        title.set_width_chars(16);
        title.set_max_width_chars(16);
        title.set_xalign(0.0);
        line.pack_start(&title, true, true, 0);
        let button = gtk::Button::new();
        button.style_context().add_class("browser-tab-title");
        button.add(&line);
        root.pack_start(&button, true, true, 0);
        let close = icon_button(Icon::Close, 11, None, Some("Close tab (Ctrl+W)"));
        close.style_context().add_class("browser-tab-close");
        root.pack_start(&close, false, false, 0);

        for (button, action) in
            [(&button, Self::activate_tab as fn(&Rc<RefCell<Self>>, &str)), (&close, Self::close_tab)]
        {
            let (weak, id) = (Rc::downgrade(ctrl), tab.id.clone());
            button.connect_clicked(move |_| {
                if let Some(ctrl) = weak.upgrade() {
                    action(&ctrl, &id);
                }
            });
        }
        TabItem {
            tab_id: tab.id.clone(),
            service_id: tab.service_id.clone(),
            root,
            button,
            title,
        }
    }

    /// What the stage shows for a tab. This is where a tab of an earlier run loads.
    pub(super) fn build_tab_page(
        &mut self,
        ctrl: &Rc<RefCell<Self>>,
        tab: &BrowserTab,
    ) -> gtk::Widget {
        self.shown_problem = None;
        if tab.url.is_empty() {
            return build_stage_card(
                Icon::Globe,
                "New tab",
                "Where do you want to go?",
                "Type an address or a search into the bar above.",
                Vec::new(),
            )
            .upcast();
        }
        let service = self.state.services.iter().find(|s| Some(&s.id) == tab.service_id.as_ref());
        let service = service.cloned();
        if let Some(card) = service.as_ref().and_then(|s| self.build_unloaded_card(ctrl, s)) {
            return card.upcast();
        }
        self.shown_problem = self.active_problem();
        if let Some(problem) = &self.shown_problem {
            return build_problem_card(ctrl, &tab.id, problem).upcast();
        }
        let view = self.pool.ensure_page(&tab.id, service.as_ref(), &tab.url);
        WebViewPool::detach_widget(view.upcast_ref());
        view.upcast()
    }
}

pub(super) fn build_problem_card(
    ctrl: &Rc<RefCell<AppController>>,
    page_id: &str,
    problem: &PageProblem,
) -> gtk::Box {
    let (eyebrow, title, description) = match problem {
        PageProblem::Load { url, reason } => {
            let site = ShownAddress::new(url).site().to_string();
            ("Not loaded", "This page could not be opened", format!("{site}\n{reason}"))
        }
        PageProblem::Crash => (
            "Page stopped",
            "This page stopped working",
            "Reload it to go on. Text that you typed into it may be lost.".to_string(),
        ),
    };
    let retry = icon_button(Icon::Reload, 14, Some("Try again"), None);
    retry.style_context().add_class("btn-primary");
    let (weak, id) = (Rc::downgrade(ctrl), page_id.to_string());
    retry.connect_clicked(move |_| {
        if let Some(ctrl) = weak.upgrade() {
            ctrl.borrow().pool.reload_page(&id);
        }
    });
    build_stage_card(Icon::Globe, eyebrow, title, &description, vec![retry])
}
