use std::cell::RefCell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use webkit2gtk::{
    LoadEvent, NetworkError, PolicyDecisionExt, PolicyError, ResponsePolicyDecision,
    ResponsePolicyDecisionExt, URIResponseExt, WebView, WebViewExt,
};

use super::{open_dialog, ViewId, WebViewPool, ANY_DIALOG};
use crate::domain::tabs::{page_label, same_site, PageStatus};
use crate::domain::types::{is_safe_external_url, ServiceItem, ServiceOptions, ZoomStep};
use crate::platform::webkit_features::is_main_document;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageEvent {
    Changed,
    /// A page with the logins of a service was led to this address of another site.
    LeftSite(String),
    /// A dialog of its scripts opened or closed.
    Dialog,
    /// The window that a script opened can be shown.
    Ready,
    /// A script closed the window that it had opened, or the view was only used for a download.
    Closed,
}

/// A view outside the services: a browser tab or a preview.
pub(super) struct Page {
    view: WebView,
    frame: gtk::Overlay,
    service_id: Option<String>,
    status: Rc<RefCell<PageStatus>>,
}

impl Page {
    /// The view names the next address at once, and if it still loads the last page it does not
    /// tell that another load begins.
    fn begin(&self) {
        self.status.borrow_mut().started();
    }
}

/// These end a load without anything being wrong: the next load began, or it became a download.
fn is_no_problem(error: &glib::Error) -> bool {
    error.matches(NetworkError::Cancelled)
        || error.matches(PolicyError::FrameLoadInterruptedByPolicyChange)
}

impl WebViewPool {
    /// Loads a page. With a `service` it uses the logins of that service and stays on its site.
    /// Returns the frame that shows it.
    pub fn ensure_page(
        &mut self,
        id: &str,
        service: Option<&ServiceItem>,
        url: &str,
    ) -> gtk::Overlay {
        if let Some(page) = self.pages.get(id) {
            return page.frame.clone();
        }
        let (view, frame) = self.create_view(&ViewId::Page(id.to_string()), service, None);
        self.add_page(id, service, &view, &frame, PageStatus::new(url));
        if let Some(service) = service {
            self.keep_on_site(id, service, &view);
        }
        view.load_uri(url);
        frame
    }

    /// Makes the window that a script of `opener` asked for. WebKit loads its page. A sign-in has
    /// to visit other sites and to come back, so this one may go anywhere.
    pub fn open_window(
        &mut self,
        id: &str,
        service: Option<&ServiceItem>,
        opener: &WebView,
    ) -> WebView {
        let (view, frame) = self.create_view(&ViewId::Page(id.to_string()), service, Some(opener));
        self.add_page(id, service, &view, &frame, PageStatus::new(""));
        let on_event = |event: PageEvent| {
            let id = id.to_string();
            let on_page_event = Rc::clone(&self.callbacks.on_page_event);
            move |_: &WebView| on_page_event(&id, event.clone())
        };
        view.connect_ready_to_show(on_event(PageEvent::Ready));
        view.connect_close(on_event(PageEvent::Closed));
        view
    }

    fn add_page(
        &mut self,
        id: &str,
        service: Option<&ServiceItem>,
        view: &WebView,
        frame: &gtk::Overlay,
        status: PageStatus,
    ) {
        let status = Rc::new(RefCell::new(status));
        let changed: Rc<dyn Fn()> = {
            let id = id.to_string();
            let on_page_event = Rc::clone(&self.callbacks.on_page_event);
            Rc::new(move || on_page_event(&id, PageEvent::Changed))
        };
        {
            let (status, changed) = (Rc::clone(&status), Rc::clone(&changed));
            view.connect_load_changed(move |view, event| {
                let url = view.uri().unwrap_or_default();
                {
                    let mut status = status.borrow_mut();
                    match event {
                        LoadEvent::Started => status.started(),
                        LoadEvent::Committed => status.committed(&url),
                        LoadEvent::Finished => status.settled(&url),
                        _ => {}
                    }
                }
                changed();
            });
        }
        {
            let (status, changed) = (Rc::clone(&status), Rc::clone(&changed));
            view.connect_load_failed(move |_, _, url, error| {
                if is_no_problem(error) {
                    return false;
                }
                status.borrow_mut().failed(url, &page_label(error.message()));
                changed();
                true
            });
        }
        {
            let (status, changed) = (Rc::clone(&status), Rc::clone(&changed));
            view.connect_web_process_terminated(move |_, _| {
                status.borrow_mut().crashed();
                changed();
            });
        }
        {
            let (status, changed) = (Rc::clone(&status), Rc::clone(&changed));
            view.connect_uri_notify(move |view| {
                status.borrow_mut().moved(&view.uri().unwrap_or_default());
                changed();
            });
        }
        {
            let (status, changed) = (Rc::clone(&status), Rc::clone(&changed));
            // Comes before the address changes. Without it a move inside the page has no end.
            view.connect_is_loading_notify(move |view| {
                if view.is_loading() {
                    status.borrow_mut().started();
                } else {
                    status.borrow_mut().settled(&view.uri().unwrap_or_default());
                }
                changed();
            });
        }
        view.connect_title_notify(move |_| changed());
        view.show();
        let service_id = service.map(|service| service.id.clone());
        let page = Page { view: view.clone(), frame: frame.clone(), service_id, status };
        self.pages.insert(id.to_string(), page);
    }

    /// Stops the page before it shows another site with the logins of the service.
    fn keep_on_site(&self, id: &str, service: &ServiceItem, view: &WebView) {
        let site = service.url.clone();
        let leaves = move |url: &str| is_safe_external_url(url) && !same_site(&site, url);
        let on_page_event = Rc::clone(&self.callbacks.on_page_event);
        let id = id.to_string();
        let leave = Rc::new(move |url: &str| {
            let leaving = leaves(url);
            if leaving {
                on_page_event(&id, PageEvent::LeftSite(url.to_string()));
            }
            leaving
        });
        {
            let leave = Rc::clone(&leave);
            view.connect_load_changed(move |view, event| {
                // The answer below should have stopped it. If not, the page must not stay.
                if event == LoadEvent::Committed && leave(&view.uri().unwrap_or_default()) {
                    view.stop_loading();
                }
            });
        }
        view.connect_decide_policy(move |_, decision, _| {
            // The view still has the address of the page before.
            let response = decision.downcast_ref::<ResponsePolicyDecision>();
            let answer = response.filter(|response| is_main_document(response));
            let url = answer.and_then(|answer| answer.response()?.uri());
            let leaving = url.is_some_and(|url| leave(&url));
            if leaving {
                decision.ignore();
            }
            leaving
        });
    }

    pub fn page_view(&self, id: &str) -> Option<&WebView> {
        self.pages.get(id).map(|page| &page.view)
    }

    /// Closes the page of `view` if its first address became a download.
    pub fn close_unused_page(&self, view: &WebView) {
        let unused = |page: &Page| page.view == *view && page.status.borrow().is_unused();
        if let Some((id, _)) = self.pages.iter().find(|(_, page)| unused(page)) {
            (self.callbacks.on_page_event)(id, PageEvent::Closed);
        }
    }

    pub fn page_status(&self, id: &str) -> Option<PageStatus> {
        self.pages.get(id).map(|page| page.status.borrow().clone())
    }

    /// The page that has the keyboard focus, in any window.
    pub fn focused_view(&self) -> Option<&WebView> {
        self.all_views().find(|view| view.has_focus())
    }

    /// The page that had the keyboard focus last, in any window.
    pub fn last_focused_view(&self) -> Option<&WebView> {
        let last = self.last_focused.upgrade()?;
        self.all_views().find(|view| **view == last)
    }

    pub fn id_of(&self, view: &WebView) -> Option<ViewId> {
        let service = self.views.iter().find(|(_, other)| *other == view);
        let page = || self.pages.iter().find(|(_, page)| page.view == *view);
        service
            .map(|(id, _)| ViewId::Service(id.clone()))
            .or_else(|| page().map(|(id, _)| ViewId::Page(id.clone())))
    }

    fn all_views(&self) -> impl Iterator<Item = &WebView> {
        self.views.values().chain(self.pages.values().map(|page| &page.view))
    }

    pub fn views_with_dialog(&self) -> Vec<WebView> {
        self.all_views().filter(|view| open_dialog(view, ANY_DIALOG).is_some()).cloned().collect()
    }

    pub fn service_view(&self, service_id: &str) -> Option<&WebView> {
        self.views.get(service_id)
    }

    pub(super) fn views_with_logins_of<'a>(
        &'a self,
        service_id: &'a str,
    ) -> impl Iterator<Item = &'a WebView> {
        let pages = self.pages.values().filter(|page| page.service_id.as_deref() == Some(service_id));
        self.views.get(service_id).into_iter().chain(pages.map(|page| &page.view))
    }

    pub(super) fn views_without_service(&self) -> impl Iterator<Item = &WebView> {
        self.pages.values().filter(|page| page.service_id.is_none()).map(|page| &page.view)
    }

    pub fn load_page(&self, id: &str, url: &str) {
        if let Some(page) = self.pages.get(id) {
            page.begin();
            page.view.load_uri(url);
        }
    }

    pub fn reload_page(&self, id: &str) {
        if let Some(page) = self.pages.get(id) {
            let retry = {
                let status = page.status.borrow();
                status.has_no_page().then(|| status.address().to_string())
            };
            match retry {
                Some(url) => {
                    page.begin();
                    page.view.load_uri(&url);
                }
                None => page.view.reload(),
            }
        }
    }

    pub fn stop_page(&self, id: &str) {
        if let Some(page) = self.pages.get(id) {
            page.view.stop_loading();
        }
    }

    pub fn can_go_back(&self, id: &str) -> bool {
        self.pages.get(id).is_some_and(|page| {
            page.view.can_go_back() || page.status.borrow().can_dismiss_problem()
        })
    }

    pub fn go_back(&self, id: &str) {
        let Some(page) = self.pages.get(id) else {
            return;
        };
        // The page from before the failed load is still in the view.
        if page.status.borrow().can_dismiss_problem() {
            page.status.borrow_mut().dismiss_problem();
            (self.callbacks.on_page_event)(id, PageEvent::Changed);
        } else {
            page.begin();
            page.view.go_back();
        }
    }

    pub fn go_forward(&self, id: &str) {
        if let Some(page) = self.pages.get(id) {
            page.begin();
            page.view.go_forward();
        }
    }

    /// Zooms a page without a service, until it is unloaded.
    pub fn zoom_page(&self, id: &str, step: ZoomStep) {
        if let Some(page) = self.pages.get(id) {
            let zoom_percent = (page.view.zoom_level() * 100.0).round() as u16;
            let now = ServiceOptions { zoom_percent, ..ServiceOptions::default() };
            page.view.set_zoom_level(f64::from(now.zoomed(step)) / 100.0);
        }
    }

    /// The view has to end with its frame: WebKit's bindings keep one reference too many to the
    /// window of a script, so dropping the view alone would leave its page running unseen.
    pub fn unload_page(&mut self, id: &str) {
        if let Some(page) = self.pages.remove(id) {
            Self::detach_widget(page.frame.upcast_ref());
        }
    }

    pub(super) fn unload_pages_of(&mut self, service_id: &str) {
        let pages = self.pages.iter();
        let ids: Vec<String> = pages
            .filter(|(_, page)| page.service_id.as_deref() == Some(service_id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.unload_page(&id);
        }
    }
}
