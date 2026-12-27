use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use webkit2gtk::WebView;

use super::AppController;
use crate::domain::types::ServiceItem;
use crate::ui::icons::{build_icon, icon_button, workspace_icon, Icon};
use crate::ui::webviews::{give_keyboard, WebViewPool};

impl AppController {
    pub(super) fn refresh_stage(&mut self) {
        let focus = self.window.focused_widget();
        // An open dialog takes the keyboard when its page comes on screen, unless the page is
        // insensitive. Not the whole stage: a page that is taken out of it would stay insensitive.
        let is_elsewhere = |view: &WebView| {
            let top = view.toplevel().filter(|top| top.is::<gtk::Window>());
            top.is_none_or(|top| top == self.window)
                && focus.as_ref().is_some_and(|focus| {
                    !focus.is_ancestor(&self.stage_box) && !focus.is_ancestor(view)
                })
        };
        let mut without_focus = self.pool.views_with_dialog();
        without_focus.retain(is_elsewhere);
        without_focus.iter().for_each(|view| view.set_sensitive(false));
        let focused = focus.filter(|focus| focus.is_ancestor(&self.stage_box));
        self.render_stage();
        // Taking a page out and putting it back drops its keyboard focus.
        if let Some(focused) = focused.filter(|focus| focus.is_ancestor(&self.stage_box)) {
            give_keyboard(&focused);
        }
        self.render_peeks();
        without_focus.iter().for_each(|view| view.set_sensitive(true));
        self.check_find();
    }

    fn render_stage(&mut self) {
        // Clear stage containers WITHOUT destroying live WebViews (pool keeps Rc refs).
        for child in self.stage_box.children() {
            // Removing the split Paned destroys it along with any WebView still inside.
            if let Some(paned) = child.downcast_ref::<gtk::Paned>() {
                for view in paned.children() {
                    paned.remove(&view);
                }
            }
            self.stage_box.remove(&child);
        }

        let Some(ctrl) = self.self_rc() else {
            return;
        };

        if let Some(tab) = self.state.active_tab().cloned() {
            let page = self.build_tab_page(&ctrl, &tab);
            self.stage_box.pack_start(&page, true, true, 0);
            self.stage_box.show_all();
            return;
        }

        let (ws_name, ws_icon) = self
            .state
            .active_workspace()
            .map_or(("Main".to_string(), "home".to_string()), |w| {
                (w.name.clone(), w.icon.clone())
            });

        if self
            .state
            .services_in_workspace(&self.state.active_workspace_id)
            .is_empty()
        {
            let card = build_stage_card(
                workspace_icon(&ws_icon),
                &ws_name,
                "No services yet",
                "Add any web messaging app, mail client, or workspace tool. Each service keeps its own isolated cookies and session with no service limit.",
                vec![{
                    let btn = icon_button(
                        Icon::Plus,
                        14,
                        Some("Add your first service"),
                        None,
                    );
                    btn.style_context().add_class("btn-primary");
                    let ctrl = Rc::clone(&ctrl);
                    btn.connect_clicked(move |_| {
                        AppController::open_add_service_modal(&ctrl, None, None);
                    });
                    btn
                }],
            );
            self.stage_box.pack_start(&card, true, true, 0);
            self.stage_box.show_all();
            return;
        }

        if self.state.is_split_shown() {
            let (Some(primary_id), Some(secondary_id)) = (
                self.state.split.primary_id.clone(),
                self.state.split.secondary_id.clone(),
            ) else {
                return;
            };
            let primary_svc = self
                .state
                .services
                .iter()
                .find(|s| s.id == primary_id)
                .cloned();
            let secondary_svc = self
                .state
                .services
                .iter()
                .find(|s| s.id == secondary_id)
                .cloned();

            if let (Some(p_svc), Some(s_svc)) = (primary_svc, secondary_svc) {
                let p_view = self.pool.ensure_view(&p_svc);
                let s_view = self.pool.ensure_view(&s_svc);
                WebViewPool::detach_widget(p_view.upcast_ref::<gtk::Widget>());
                WebViewPool::detach_widget(s_view.upcast_ref::<gtk::Widget>());

                let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
                paned.pack1(&p_view, true, false);
                paned.pack2(&s_view, true, false);
                // Otherwise GTK goes to the narrower side first.
                #[allow(deprecated)]
                paned.set_focus_chain(&[p_view.clone().upcast(), s_view.clone().upcast()]);

                let ratio = self.state.split.ratio;
                let position = move |width: i32| (f64::from(width) * ratio) as i32;
                paned.set_position(position(self.stage_box.allocated_width()));
                // At a start the stage has no size yet.
                let handler = Rc::new(Cell::new(None));
                let id = paned.connect_size_allocate({
                    let handler = Rc::clone(&handler);
                    move |paned, place| {
                        if place.width() <= 1 {
                            return;
                        }
                        if let Some(id) = handler.take() {
                            paned.disconnect(id);
                        }
                        let position = position(place.width());
                        if paned.position() != position {
                            paned.set_position(position);
                            // GTK ignores a request for a new layout that is made during one.
                            paned.size_allocate(place);
                        }
                    }
                });
                handler.set(Some(id));

                let ctrl = Rc::clone(&ctrl);
                paned.connect_button_release_event(move |p, _ev| {
                    let total = p.allocated_width();
                    if total > 0 {
                        let next_ratio = p.position() as f64 / total as f64;
                        let mut c = ctrl.borrow_mut();
                        c.state.set_split_ratio(next_ratio);
                        c.persist();
                    }
                    glib::Propagation::Proceed
                });

                self.stage_box.pack_start(&paned, true, true, 0);
                self.stage_box.show_all();
                return;
            }
        }

        let Some(active) = self.state.active_service().cloned() else {
            return;
        };

        if let Some(card) = self.build_unloaded_card(&ctrl, &active) {
            self.stage_box.pack_start(&card, true, true, 0);
            self.stage_box.show_all();
            return;
        }

        if self.state.is_popped_out(&active.id) {
            let focus_btn = icon_button(Icon::PopOut, 14, Some("Focus window"), None);
            focus_btn.style_context().add_class("btn-primary");
            {
                let ctrl = Rc::clone(&ctrl);
                let svc_id = active.id.clone();
                focus_btn.connect_clicked(move |_| {
                    ctrl.borrow().pool.focus_popout(&svc_id);
                });
            }
            let back_btn = icon_button(Icon::BringBack, 14, Some("Bring back"), None);
            back_btn.style_context().add_class("btn-secondary");
            {
                let ctrl = Rc::clone(&ctrl);
                let svc_id = active.id.clone();
                back_btn.connect_clicked(move |_| {
                    let mut c = ctrl.borrow_mut();
                    c.pool.bring_back(&svc_id);
                    c.state.bring_back_service(&svc_id);
                    c.save_and_render();
                });
            }
            let card = build_stage_card(
                Icon::PopOut,
                "Detached window",
                &format!("{} is open in its own window", active.name),
                "Focus that window or bring the live view back here without reloading.",
                vec![focus_btn, back_btn],
            );
            self.stage_box.pack_start(&card, true, true, 0);
            self.stage_box.show_all();
            return;
        }

        let view = self.pool.ensure_view(&active);
        WebViewPool::detach_widget(view.upcast_ref::<gtk::Widget>());
        self.stage_box.pack_start(&view, true, true, 0);
        self.stage_box.show_all();
    }

    /// What to show instead of the page of a service that is not loaded.
    pub(super) fn build_unloaded_card(
        &self,
        ctrl: &Rc<RefCell<Self>>,
        service: &ServiceItem,
    ) -> Option<gtk::Box> {
        if !service.options.enabled {
            let enable_btn = icon_button(Icon::Power, 14, Some("Enable"), None);
            enable_btn.style_context().add_class("btn-primary");
            {
                let ctrl = Rc::clone(ctrl);
                let svc_id = service.id.clone();
                enable_btn.connect_clicked(move |_| {
                    ctrl.borrow_mut().toggle_service_enabled(&svc_id);
                });
            }
            let card = build_stage_card(
                Icon::Power,
                "Disabled",
                &format!("{} is turned off", service.name),
                "It is not loaded and shows nothing new. Its data and logins are kept.",
                vec![enable_btn],
            );
            return Some(card);
        }

        if self.state.is_hibernated(&service.id) {
            let wake_btn = icon_button(Icon::Wake, 14, Some("Wake service"), None);
            wake_btn.style_context().add_class("btn-primary");
            {
                let ctrl = Rc::clone(ctrl);
                let svc_id = service.id.clone();
                wake_btn.connect_clicked(move |_| {
                    let mut c = ctrl.borrow_mut();
                    let _ = c.state.wake_service(&svc_id);
                    c.save_and_render();
                });
            }
            let card = build_stage_card(
                Icon::Hibernate,
                "Hibernated",
                &format!("{} is asleep", service.name),
                "Its WebKit view was unloaded to free memory. Wake it whenever you want to continue.",
                vec![wake_btn],
            );
            return Some(card);
        }
        None
    }
}

pub(super) fn build_stage_card(
    icon: Icon,
    eyebrow: &str,
    title: &str,
    description: &str,
    buttons: Vec<gtk::Button>,
) -> gtk::Box {
    let wrap = gtk::Box::new(gtk::Orientation::Vertical, 0);
    wrap.set_halign(gtk::Align::Center);
    wrap.set_valign(gtk::Align::Center);

    let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    card.set_size_request(400, -1);
    card.style_context().add_class("stage-card");

    let icon_badge = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    icon_badge.set_size_request(44, 44);
    icon_badge.set_halign(gtk::Align::Center);
    icon_badge.set_valign(gtk::Align::Center);
    icon_badge.style_context().add_class("stage-icon-badge");
    icon_badge.pack_start(&build_icon(icon, 22), true, true, 0);
    card.pack_start(&icon_badge, false, false, 2);

    let eyebrow_lbl = gtk::Label::new(Some(&eyebrow.to_uppercase()));
    eyebrow_lbl.style_context().add_class("card-eyebrow");
    card.pack_start(&eyebrow_lbl, false, false, 0);

    let title_lbl = gtk::Label::new(Some(title));
    title_lbl.style_context().add_class("card-title");
    card.pack_start(&title_lbl, false, false, 0);

    let desc_lbl = gtk::Label::new(Some(description));
    desc_lbl.set_line_wrap(true);
    desc_lbl.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
    desc_lbl.set_max_width_chars(46);
    desc_lbl.set_justify(gtk::Justification::Center);
    desc_lbl.style_context().add_class("card-body");
    card.pack_start(&desc_lbl, false, false, 4);

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::Center);
    actions.set_margin_top(6);
    for btn in buttons {
        actions.pack_start(&btn, false, false, 0);
    }
    card.pack_start(&actions, false, false, 0);

    wrap.pack_start(&card, false, false, 0);
    wrap
}
