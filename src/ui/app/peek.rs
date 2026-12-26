use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use webkit2gtk::WebView;

use super::activity::Activity;
use super::permissions::ANSWER_DELAY;
use super::tabs::{build_problem_card, logins_chip, show_logins, show_site, site_label};
use super::{show_window, AppController};
use crate::domain::permissions::origin_of;
use crate::domain::state::new_id;
use crate::domain::tabs::{PageProblem, ShownAddress};
use crate::domain::types::{is_safe_external_url, LinkTarget, ServiceItem};
use crate::platform::uri::{parse_link, LinkRequest};
use crate::ui::dialogs::open_question_dialog;
use crate::ui::icons::{icon_button, Icon};
use crate::ui::webviews::{give_keyboard, is_held_up, ViewId, WebViewPool, FIND_HOST_CLASS};

/// For one service or tab. A sign-in window can open another one.
const MAX_PEEKS: usize = 3;
const KEY_PRESS_ENDS: Duration = Duration::from_millis(100);

/// A page that floats over the stage: a preview of a link, or a window that a script opened.
pub(super) struct Peek {
    id: String,
    /// The service or tab it belongs to. It is only on screen together with that one.
    owner: ViewId,
    /// The view that opened it.
    opener: ViewId,
    /// WebKit made it for a script, which may talk to it and close it.
    is_script_window: bool,
    is_ready: bool,
    service_id: Option<String>,
    url: String,
    shown_problem: Option<PageProblem>,
    layer: gtk::EventBox,
    content: gtk::Box,
    site: gtk::Label,
    address: gtk::Label,
    logins: gtk::Label,
    open_buttons: [gtk::Button; 2],
}

fn open_in_browser(url: &str) {
    if is_safe_external_url(url) {
        let _ = gio::AppInfo::launch_default_for_uri(url, gio::AppLaunchContext::NONE);
    }
}

impl AppController {
    /// Follows a link that wants a new window, to where the user wants such links, or the link of
    /// an app. Tells whether that used up the click.
    pub(super) fn follow_new_window_link(
        ctrl: &Rc<RefCell<Self>>,
        source: &ViewId,
        url: &str,
        by_click: bool,
    ) -> bool {
        if let Ok(LinkRequest::App(link)) = parse_link(url) {
            // Without a service, the page may still open its website with the same click.
            let is_taken = by_click && link.app.has_service(&ctrl.borrow().state);
            if is_taken {
                let (weak, source, url) = (Rc::downgrade(ctrl), source.clone(), url.to_string());
                glib::idle_add_local_once(move || {
                    if let Some(ctrl) = weak.upgrade() {
                        Self::open_link(&ctrl, &url, Some(&source));
                    }
                });
            }
            return is_taken;
        }
        let target = ctrl.borrow().state.settings.link_target;
        if target == LinkTarget::Browser {
            open_in_browser(url);
            return by_click;
        }
        if !by_click {
            return false;
        }
        // Not now: WebKit is still in a call for the page that will be taken off the stage.
        let (weak, source, url) = (Rc::downgrade(ctrl), source.clone(), url.to_string());
        glib::idle_add_local_once(move || {
            let Some(ctrl) = weak.upgrade() else {
                return;
            };
            let service_id = ctrl.borrow().origin_of(&source).and_then(|(_, service_id)| service_id);
            let open = {
                let (weak, url, service_id) = (weak.clone(), url.clone(), service_id.clone());
                move || {
                    let Some(ctrl) = weak.upgrade() else {
                        return;
                    };
                    // A window that closed while the question was open can show no preview.
                    let (has_source, has_left) = {
                        let c = ctrl.borrow();
                        let has_left = c.window.is_active() && c.has_left(&source);
                        (c.origin_of(&source).is_some(), has_left)
                    };
                    if target == LinkTarget::Peek && has_source {
                        Self::open_peek(&ctrl, &source, service_id.as_deref(), &url);
                    } else if has_left {
                        Self::show_new_tab(&ctrl, &url, service_id.as_deref());
                    } else {
                        Self::open_tab(&ctrl, &url, service_id.as_deref());
                    }
                }
            };
            Self::open_with_address(&ctrl, service_id.as_deref(), &url, open);
        });
        true
    }

    /// Runs `open` for a link of this service, but first offers the new address of the service if
    /// the link leads there.
    pub(super) fn open_with_address(
        ctrl: &Rc<RefCell<Self>>,
        service_id: Option<&str>,
        url: &str,
        open: impl FnOnce() + Clone + 'static,
    ) {
        let new_address = service_id.and_then(|id| ctrl.borrow_mut().address_to_offer(id, url));
        match new_address {
            Some((service, address)) => Self::offer_address(ctrl, service, address, open),
            None => open(),
        }
    }

    /// The service with its new address, if its saved one leads to the site of this link. Only once
    /// for each service, until the app starts again.
    fn address_to_offer(&mut self, service_id: &str, link: &str) -> Option<(ServiceItem, String)> {
        let service = self.state.services.iter().find(|service| service.id == service_id)?;
        let address = self.pool.new_address(service, link)?;
        let is_new = self.offered_addresses.insert(service_id.to_string());
        is_new.then(|| (service.clone(), address))
    }

    /// Asks whether a service moves to the site that its saved address leads to, and then opens the
    /// link either way.
    fn offer_address(
        ctrl: &Rc<RefCell<Self>>,
        service: ServiceItem,
        address: String,
        open: impl FnOnce() + Clone + 'static,
    ) {
        let window = ctrl.borrow().window.clone();
        if !window.is_active() {
            show_window(&window);
        }
        let (old, new) = (ShownAddress::new(&service.url), ShownAddress::new(&address));
        let (mut from, mut to) = (old.site().to_string(), new.site().to_string());
        if from == to {
            // Only the encryption is new.
            from = origin_of(&service.url).unwrap_or(from);
            to = origin_of(&address).unwrap_or(to);
        }
        let name = &service.name;
        let title = format!("Use {to} for {name}?");
        let message = format!(
            "{name} is saved as {from}, which now leads here. Tabs and previews of {to} will get \
             the logins of {name}."
        );
        let labels = ["Use this address", "Not now"];
        let weak = Rc::downgrade(ctrl);
        let on_answer = move |yes| {
            let (weak, open) = (weak.clone(), open.clone());
            let (service, address) = (service.clone(), address.clone());
            // Once the dialog has closed, so that the keyboard can go to the page of the link.
            glib::idle_add_local_once(move || {
                if let Some(ctrl) = weak.upgrade().filter(|_| yes) {
                    ctrl.borrow_mut().move_service(&service, &address);
                }
                open();
            });
        };
        let (window, class) = (window.upcast_ref(), "btn-primary");
        open_question_dialog(window, &title, &message, labels, class, ANSWER_DELAY, on_answer);
    }

    /// The page of the service and the windows of its scripts stay as they are.
    fn move_service(&mut self, asked: &ServiceItem, address: &str) {
        let is_asked = |s: &ServiceItem| s.id == asked.id && s.url == asked.url;
        if !self.state.services.iter().any(is_asked) {
            return;
        }
        let tabs = self.state.tabs.iter().map(|tab| (&tab.id, &tab.service_id));
        let previews = self.peeks.iter().filter(|peek| !peek.is_script_window);
        let pages = tabs.chain(previews.map(|peek| (&peek.id, &peek.service_id)));
        let own = pages.filter(|(_, service_id)| service_id.as_ref() == Some(&asked.id));
        let own: Vec<_> = own.map(|(id, _)| id.clone()).collect();
        if self.state.set_service_address(&asked.id, address).is_ok() {
            // They only stay on the old site.
            for id in own {
                self.pool.unload_page(&id);
            }
            self.save_and_render();
        }
    }

    /// The service or tab that a view belongs to, and the service whose logins it uses.
    pub(super) fn origin_of(&self, view: &ViewId) -> Option<(ViewId, Option<String>)> {
        match view {
            ViewId::Service(id) => Some((view.clone(), Some(id.clone()))),
            ViewId::Page(id) => {
                let tab = self.state.tabs.iter().find(|tab| &tab.id == id);
                let peek = self.peeks.iter().find(|peek| &peek.id == id);
                tab.map(|tab| (view.clone(), tab.service_id.clone()))
                    .or_else(|| peek.map(|peek| (peek.owner.clone(), peek.service_id.clone())))
            }
        }
    }

    fn open_peek(ctrl: &Rc<RefCell<Self>>, source: &ViewId, service_id: Option<&str>, url: &str) {
        let id = new_id();
        {
            let mut c = ctrl.borrow_mut();
            let Some((owner, _)) = c.origin_of(source) else {
                return;
            };
            // A link in a preview goes on in its place, and a view has one preview at a time.
            let replaced = c.peeks.iter().find(|p| ViewId::Page(p.id.clone()) == *source);
            let opener = match replaced.filter(|p| !p.is_script_window) {
                Some(preview) => preview.opener.clone(),
                None => source.clone(),
            };
            let previews = c.peeks.iter().filter(|p| p.opener == opener && !p.is_script_window);
            for id in previews.map(|p| p.id.clone()).collect::<Vec<_>>() {
                c.remove_peek(&id);
            }
            if c.peeks.iter().filter(|p| p.owner == owner).count() >= MAX_PEEKS {
                return;
            }
            let service_id = c.state.link_service(service_id, url);
            c.add_peek(ctrl, &id, owner, opener, false, service_id, url);
        }
        Self::present_peek(ctrl, &id);
    }

    /// Makes the window that a script asked for with a click. It shares the session with its opener,
    /// so that a sign-in can hand over its result.
    pub(super) fn open_script_window(
        ctrl: &Rc<RefCell<Self>>,
        source: &ViewId,
        opener: &WebView,
    ) -> Option<WebView> {
        let mut c = ctrl.try_borrow_mut().ok()?;
        if c.state.settings.link_target == LinkTarget::Browser {
            return None;
        }
        let (owner, service_id) = c.origin_of(source)?;
        let has_one = c.peeks.iter().any(|p| p.is_script_window && p.opener == *source);
        if has_one || c.peeks.iter().filter(|p| p.owner == owner).count() >= MAX_PEEKS {
            return None;
        }
        let service = c.state.services.iter().find(|s| Some(&s.id) == service_id.as_ref()).cloned();
        let id = new_id();
        let view = c.pool.open_window(&id, service.as_ref(), opener);
        c.add_peek(ctrl, &id, owner, source.clone(), true, service_id, "");
        Some(view)
    }

    pub(super) fn show_script_window(ctrl: &Rc<RefCell<Self>>, id: &str) {
        let is_new = {
            let mut c = ctrl.borrow_mut();
            let peek = c.peeks.iter_mut().find(|peek| peek.id == id);
            peek.is_some_and(|peek| !std::mem::replace(&mut peek.is_ready, true))
        };
        if is_new {
            Self::present_peek(ctrl, id);
        }
    }

    /// Puts a new preview on screen, with its service if that has a window of its own.
    fn present_peek(ctrl: &Rc<RefCell<Self>>, id: &str) {
        let window = {
            let mut c = ctrl.borrow_mut();
            let owner = c.peeks.iter().find(|peek| peek.id == id).map(|peek| peek.owner.clone());
            let Some(owner) = owner else {
                return;
            };
            if let ViewId::Service(service_id) = &owner {
                if !c.is_on_stage(&owner) {
                    let _ = c.state.activate_service(service_id);
                }
            }
            c.save_and_render();
            c.window.clone()
        };
        let was_active = window.is_active();
        if !was_active {
            show_window(&window);
        }
        // WebKit sends a key press again after the page has seen it. If the keyboard has moved on by
        // then, the page that opened this one takes its next key for that and drops it.
        let (weak, id) = (Rc::downgrade(ctrl), id.to_string());
        glib::timeout_add_local_once(KEY_PRESS_ENDS, move || {
            let Some(ctrl) = weak.upgrade() else {
                return;
            };
            let is_elsewhere = {
                let c = ctrl.borrow();
                let peek = c.peeks.iter().find(|peek| peek.id == id);
                let has_left = peek.is_none_or(|peek| c.has_left(&peek.opener));
                let focus = c.window.focused_widget();
                was_active && has_left || focus.is_some_and(|focus| c.is_beside_peek(&focus))
            };
            if !is_elsewhere {
                Self::focus_peek(&ctrl);
            }
        });
    }

    /// Whether the user went on to something else after a click in this page. A script can wait for
    /// a second before it opens a window or a tab for the click.
    fn has_left(&self, page: &ViewId) -> bool {
        let page = self.view(page);
        self.window.focused_widget().is_some_and(|focus| {
            page.is_none_or(|page| focus != *page && !focus.is_ancestor(page))
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn add_peek(
        &mut self,
        ctrl: &Rc<RefCell<Self>>,
        id: &str,
        owner: ViewId,
        opener: ViewId,
        is_script_window: bool,
        service_id: Option<String>,
        url: &str,
    ) {
        let layer = gtk::EventBox::new();
        layer.style_context().add_class("peek-layer");
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        panel.style_context().add_class("peek-panel");
        panel.style_context().add_class(FIND_HOST_CLASS);
        // A margin of the style would belong to the panel, and clicks on it too.
        panel.set_margin_top(24);
        panel.set_margin_bottom(24);
        panel.set_margin_start(40);
        panel.set_margin_end(40);
        layer.add(&panel);

        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        bar.style_context().add_class("peek-bar");
        let site = site_label();
        bar.pack_start(&site, false, true, 0);
        let address = gtk::Label::new(None);
        address.set_ellipsize(pango::EllipsizeMode::End);
        address.set_xalign(0.0);
        address.style_context().add_class("header-subtitle");
        bar.pack_start(&address, true, true, 0);
        let logins = logins_chip();
        bar.pack_start(&logins, false, false, 0);

        let pill = |icon: Icon, label: Option<&str>, tooltip: &str| {
            let button = icon_button(icon, 13, label, Some(tooltip));
            button.style_context().add_class("pill-btn");
            bar.pack_start(&button, false, false, 0);
            button
        };
        let open_buttons = [
            pill(Icon::Globe, Some("Open as tab"), "Open this page in a tab"),
            pill(Icon::PopOut, Some("Open in browser"), "Open this page in your web browser"),
        ];
        let close = pill(Icon::Close, None, "Close (Esc)");
        close.style_context().add_class("is-icon");
        panel.pack_start(&bar, false, false, 0);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.style_context().add_class("peek-page");
        panel.pack_start(&content, true, true, 0);
        panel.show_all();

        for (button, action) in [
            (&open_buttons[0], Self::open_peek_as_tab as fn(&Rc<RefCell<Self>>, &str)),
            (&open_buttons[1], Self::open_peek_in_browser),
            (&close, Self::close_peek),
        ] {
            let (weak, id) = (Rc::downgrade(ctrl), id.to_string());
            button.connect_clicked(move |_| {
                if let Some(ctrl) = weak.upgrade() {
                    action(&ctrl, &id);
                }
            });
        }
        // A click beside a preview closes it. It would also end a sign-in, so not for its window.
        if !is_script_window {
            let (weak, id, panel) = (Rc::downgrade(ctrl), id.to_string(), panel.downgrade());
            layer.connect_button_press_event(move |layer, event| {
                let (Some(ctrl), Some(panel)) = (weak.upgrade(), panel.upgrade()) else {
                    return glib::Propagation::Proceed;
                };
                let (x, y) = event.position();
                let place = panel.allocation();
                let is_beside = event.window() == layer.window()
                    && place.intersect(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)).is_none();
                if is_beside {
                    // As with a click into a page, the keyboard leaves the address bar.
                    AppController::focus_peek(&ctrl);
                    AppController::close_peek(&ctrl, &id);
                }
                glib::Propagation::Stop
            });
        }
        self.stage_layers.add_overlay(&layer);
        self.peeks.push(Peek {
            id: id.to_string(),
            owner,
            opener,
            is_script_window,
            is_ready: !is_script_window,
            service_id,
            url: url.to_string(),
            shown_problem: None,
            layer,
            content,
            site,
            address,
            logins,
            open_buttons,
        });
    }

    /// The service that a view shows or belongs to, whatever logins the view has.
    pub(super) fn service_behind(&self, view: &ViewId) -> Option<String> {
        match self.origin_of(view)? {
            (ViewId::Service(id), _) => Some(id),
            (_, service_id) => service_id,
        }
    }

    pub(super) fn address_of(&self, view: &ViewId) -> Option<String> {
        match view {
            ViewId::Service(id) => self.pool.current_url(id),
            ViewId::Page(id) => Some(self.pool.page_status(id)?.address().to_string()),
        }
    }

    pub(super) fn site_of(&self, view: &ViewId) -> Option<String> {
        let site = ShownAddress::new(&self.address_of(view)?).site().to_string();
        Some(site).filter(|site| !site.is_empty())
    }

    pub(super) fn is_covered_by_another(&self, service_id: &str) -> bool {
        let owner = ViewId::Service(service_id.to_string());
        self.visible_peek().is_some_and(|peek| peek.owner != owner)
    }

    fn peeks_over(&self, service_id: &str) -> impl Iterator<Item = &str> {
        let owner = ViewId::Service(service_id.to_string());
        self.peeks.iter().filter(move |peek| peek.owner == owner).map(|peek| peek.id.as_str())
    }

    /// What the page of a service and the windows over it do.
    pub(super) fn activity_with_peeks(&self, service_id: &str) -> Activity {
        let own = self.activity(service_id);
        self.peeks_over(service_id).fold(own, |sum, id| sum.with(self.activity(id)))
    }

    pub(super) fn remove_peeks_over(&mut self, service_id: &str) {
        let ids: Vec<_> = self.peeks_over(service_id).map(str::to_string).collect();
        for id in ids {
            self.remove_peek(&id);
        }
    }

    /// Takes the previews off the page of a service. They all stay if closing them would end a
    /// sign-in or a call.
    pub(super) fn close_previews_over(&mut self, service_id: &str) {
        let owner = ViewId::Service(service_id.to_string());
        let is_needed = |peek: &Peek| {
            peek.owner == owner
                && (peek.is_script_window || self.activity(&peek.id).is_capturing())
        };
        if !self.peeks.iter().any(is_needed) {
            self.remove_peeks_over(service_id);
        }
    }

    fn remove_peek(&mut self, id: &str) {
        self.pool.unload_page(id);
        if let Some(index) = self.peeks.iter().position(|peek| peek.id == id) {
            let peek = self.peeks.remove(index);
            self.stage_layers.remove(&peek.layer);
        }
    }

    pub(super) fn close_peek(ctrl: &Rc<RefCell<Self>>, id: &str) {
        let (owner_view, is_elsewhere) = {
            let mut c = ctrl.borrow_mut();
            let Some(peek) = c.peeks.iter().find(|p| p.id == id) else {
                return;
            };
            let owner = peek.owner.clone();
            // The user may be typing somewhere else when a script closes its window.
            let focus = c.window.focused_widget();
            let is_elsewhere = focus.is_some_and(|focus| !focus.is_ancestor(&peek.layer));
            c.remove_peek(id);
            c.render_peeks();
            c.check_find();
            (c.view(&owner).filter(|view| view.is_mapped()).cloned(), is_elsewhere)
        };
        if !is_elsewhere && !Self::focus_peek(ctrl) {
            if let Some(view) = owner_view {
                give_keyboard(&view);
            }
        }
    }

    fn peek_address(&self, id: &str) -> Option<String> {
        let address = self.pool.page_status(id)?.address().to_string();
        is_safe_external_url(&address).then_some(address)
    }

    fn open_peek_as_tab(ctrl: &Rc<RefCell<Self>>, id: &str) {
        let (address, service_id) = {
            let c = ctrl.borrow();
            let origin = c.origin_of(&ViewId::Page(id.to_string()));
            (c.peek_address(id), origin.and_then(|(_, service_id)| service_id))
        };
        if let Some(address) = address {
            Self::close_peek(ctrl, id);
            Self::open_tab(ctrl, &address, service_id.as_deref());
        }
    }

    fn open_peek_in_browser(ctrl: &Rc<RefCell<Self>>, id: &str) {
        let address = ctrl.borrow().peek_address(id);
        if let Some(address) = address {
            open_in_browser(&address);
            Self::close_peek(ctrl, id);
        }
    }

    /// A preview with the logins of a service goes on to another site without them.
    pub(super) fn reload_peek_without_logins(&mut self, id: &str, url: &str) {
        if let Some(peek) = self.peeks.iter_mut().find(|peek| peek.id == id) {
            peek.service_id = None;
            peek.url = url.to_string();
            self.pool.unload_page(id);
            self.render_peeks();
        }
    }

    fn is_on_stage(&self, owner: &ViewId) -> bool {
        match owner {
            ViewId::Page(id) => self.state.active_tab_id.as_ref() == Some(id),
            ViewId::Service(id) => {
                self.state.active_tab_id.is_none()
                    && (self.state.active_service_id.as_ref() == Some(id)
                        || self.state.split_involves(id))
            }
        }
    }

    /// Whether a tab or a preview is what the main window shows.
    pub(super) fn is_page_shown(&self, id: &str) -> bool {
        self.state.active_tab_id.as_deref() == Some(id)
            || self.visible_peek().is_some_and(|peek| peek.id == id)
    }

    /// Goes to a service, a tab or a preview, by the id of its page.
    pub(super) fn open_page(ctrl: &Rc<RefCell<Self>>, id: &str) {
        let owner = ctrl.borrow().origin_of(&ViewId::Page(id.to_string())).map(|(owner, _)| owner);
        let tab_id = match owner {
            Some(ViewId::Page(tab_id)) => tab_id,
            Some(ViewId::Service(service_id)) => return Self::open_service(ctrl, &service_id),
            None => return Self::open_service(ctrl, id),
        };
        {
            let mut c = ctrl.borrow_mut();
            let tab = c.state.tabs.iter().find(|tab| tab.id == tab_id);
            let Some(workspace_id) = tab.map(|tab| tab.workspace_id.clone()) else {
                return;
            };
            let _ = c.state.activate_workspace(&workspace_id);
        }
        Self::activate_tab(ctrl, &tab_id);
    }

    pub(super) fn visible_peek(&self) -> Option<&Peek> {
        self.peeks_on_stage().find(|peek| self.page_holding_up(peek).is_none())
    }

    fn peeks_on_stage(&self) -> impl Iterator<Item = &Peek> {
        self.peeks.iter().rev().filter(|peek| peek.is_ready && self.is_on_stage(&peek.owner))
    }

    fn view(&self, id: &ViewId) -> Option<&WebView> {
        match id {
            ViewId::Service(id) => self.pool.service_view(id),
            ViewId::Page(id) => self.pool.page_view(id),
        }
    }

    /// The page below the window of a script whose dialog also stops that window. The window would
    /// hide the dialog, so it leaves the screen until the user has answered.
    fn page_holding_up(&self, peek: &Peek) -> Option<&WebView> {
        if !peek.is_script_window {
            return None;
        }
        let is_hidden = |view: &&WebView| view.is_ancestor(&self.stage_layers) && is_held_up(view);
        self.view(&peek.opener).filter(is_hidden).or_else(|| {
            let is_opener = |other: &&Peek| ViewId::Page(other.id.clone()) == peek.opener;
            self.page_holding_up(self.peeks.iter().find(is_opener)?)
        })
    }

    /// The page with a dialog that took the window with the keyboard off the screen.
    fn page_without_keyboard(&self) -> Option<&WebView> {
        if self.window.focused_widget().is_some() {
            return None;
        }
        self.peeks_on_stage().find_map(|peek| self.page_holding_up(peek))
    }

    pub(super) fn follow_dialog(ctrl: &Rc<RefCell<Self>>) {
        ctrl.borrow_mut().render_peeks();
        let is_covered = {
            let c = ctrl.borrow();
            let page = c.window.focused_widget().and_then(|focus| focus.downcast::<WebView>().ok());
            c.visible_peek().zip(page).is_some_and(|(peek, page)| {
                page.is_ancestor(&c.stage_layers) && !page.is_ancestor(&peek.layer)
            })
        };
        if is_covered {
            // WebKit gave the keyboard to the page of the dialog that closed.
            Self::focus_peek(ctrl);
        } else {
            Self::hold_keyboard(ctrl);
        }
    }

    /// Tells whether a dialog took the window with the keyboard off the screen. The dialog gets the
    /// keyboard after a pause, because the user may still be typing for that window.
    pub(super) fn hold_keyboard(ctrl: &Rc<RefCell<Self>>) -> bool {
        {
            let c = ctrl.borrow();
            if c.page_without_keyboard().is_none() {
                return false;
            }
            c.keyboard_held_since.set(Instant::now());
        }
        let weak = Rc::downgrade(ctrl);
        glib::timeout_add_local_once(ANSWER_DELAY + Duration::from_millis(20), move || {
            let page = weak.upgrade().and_then(|ctrl| {
                let c = ctrl.borrow();
                let has_paused = c.keyboard_held_since.get().elapsed() >= ANSWER_DELAY;
                c.page_without_keyboard().filter(|_| has_paused).cloned()
            });
            if let Some(page) = page {
                give_keyboard(&page);
            }
        });
        true
    }

    pub(super) fn peek_view(&self) -> Option<&WebView> {
        self.pool.page_view(&self.visible_peek()?.id)
    }

    /// Returns whether there is one.
    pub(super) fn focus_peek(ctrl: &Rc<RefCell<Self>>) -> bool {
        let target: Option<gtk::Widget> = {
            let c = ctrl.borrow();
            c.visible_peek().map(|peek| {
                let view = c.peek_view().filter(|view| view.is_mapped());
                view.map_or_else(|| peek.layer.clone().upcast(), |view| view.clone().upcast())
            })
        };
        if let Some(target) = &target {
            give_keyboard(target);
        }
        target.is_some()
    }

    /// Whether the user is in a menu or a bar over the preview.
    fn is_beside_peek(&self, focus: &gtk::Widget) -> bool {
        focus.ancestor(gtk::Popover::static_type()).is_some()
            || self.is_in_find_bar(focus)
            || self.is_in_downloads(focus)
            || self.is_in_panel(focus)
    }

    /// Whether a preview covers this widget of the stage.
    pub(super) fn is_under_peek(&self, widget: &gtk::Widget) -> bool {
        self.visible_peek().is_some() && widget.is_ancestor(&self.stage_box)
    }

    /// Esc closes the preview on screen, unless it is meant for a menu or a bar over it.
    pub(super) fn close_peek_with_key(ctrl: &Rc<RefCell<Self>>, event: &gdk::EventKey) -> bool {
        if event.keyval() != gdk::keys::constants::Escape {
            return false;
        }
        let id = {
            let c = ctrl.borrow();
            let focus = c.window.focused_widget();
            let is_elsewhere = focus.as_ref().is_some_and(|focus| c.is_beside_peek(focus));
            // It first answers a question of the page.
            let is_answer = |peek: &&Peek| {
                c.activity(&peek.id).asking
                    && focus.as_ref().is_some_and(|focus| focus.is_ancestor(&peek.layer))
            };
            let peek = c.visible_peek().filter(|peek| !is_elsewhere && !is_answer(peek));
            peek.map(|peek| peek.id.clone())
        };
        let Some(id) = id else {
            return false;
        };
        Self::close_peek(ctrl, &id);
        true
    }

    /// Shows the previews of what is on the stage, and drops those whose service or tab is gone.
    pub(super) fn render_peeks(&mut self) {
        let Some(ctrl) = self.self_rc() else {
            return;
        };
        let is_gone = |peek: &&Peek| {
            let owner_is_loaded = match &peek.owner {
                ViewId::Service(id) => self.pool.is_loaded(id),
                ViewId::Page(id) => self.state.tabs.iter().any(|tab| &tab.id == id),
            };
            let is_asleep = peek.service_id.as_ref().is_some_and(|id| {
                !self.state.is_enabled(id) || self.state.is_hibernated(id)
            });
            !owner_is_loaded
                || is_asleep
                || peek.is_script_window && self.pool.page_view(&peek.id).is_none()
        };
        let gone: Vec<String> = self.peeks.iter().filter(is_gone).map(|p| p.id.clone()).collect();
        for id in gone {
            self.remove_peek(&id);
        }

        let visible = self.visible_peek().map(|peek| peek.id.clone());
        for index in 0..self.peeks.len() {
            let is_visible = visible.as_ref() == Some(&self.peeks[index].id);
            let layer = &self.peeks[index].layer;
            // An open dialog in it takes the keyboard when it comes on screen, unless it is insensitive.
            // It is also on screen while the whole window is hidden.
            layer.set_sensitive(layer.get_visible() || self.window.focused_widget().is_none());
            layer.set_visible(is_visible);
            layer.set_sensitive(true);
            if is_visible {
                self.render_peek(&ctrl, index);
            }
        }
    }

    fn render_peek(&mut self, ctrl: &Rc<RefCell<Self>>, index: usize) {
        let peek = &mut self.peeks[index];
        // The service may have moved to another site since.
        peek.service_id = match peek.is_script_window {
            true => peek.service_id.take(),
            false => self.state.link_service(peek.service_id.as_deref(), &peek.url),
        };
        let service =
            self.state.services.iter().find(|s| Some(&s.id) == peek.service_id.as_ref()).cloned();
        let view = self.pool.ensure_page(&peek.id, service.as_ref(), &peek.url);
        let status = self.pool.page_status(&peek.id).unwrap_or_default();

        let is_shown = view.parent().as_ref() == Some(peek.content.upcast_ref());
        let problem = status.problem().cloned();
        if problem != peek.shown_problem || problem.is_none() && !is_shown {
            for child in peek.content.children() {
                peek.content.remove(&child);
            }
            match &problem {
                Some(problem) => {
                    let card = build_problem_card(ctrl, &peek.id, problem);
                    peek.content.pack_start(&card, true, true, 0);
                    card.show_all();
                }
                None => {
                    WebViewPool::detach_widget(view.upcast_ref());
                    peek.content.pack_start(&view, true, true, 0);
                }
            }
            peek.shown_problem = problem;
        }

        let address = ShownAddress::new(status.address());
        show_site(&peek.site, &address);
        if peek.address.text() != address.text {
            peek.address.set_text(&address.text);
            peek.address.set_tooltip_text(Some(&address.text));
        }
        show_logins(&peek.logins, service.as_ref().map(|service| service.name.as_str()));
        for button in &peek.open_buttons {
            button.set_sensitive(is_safe_external_url(status.address()));
        }
    }
}
