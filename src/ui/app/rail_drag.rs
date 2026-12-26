use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::rail::workspace_row;
use super::{set_class, AppController};
use crate::domain::types::{RailEntry, ThemeMode};
use crate::ui::drag::{
    accept_drags, drop_index, end_after_drop, mark_drop, offer_drags, scroll_during_drag,
    use_as_drag_icon,
};

const RAIL_ITEM: &str = "application/x-switchboard-rail-item";

fn is_dragging(ctrl: &Weak<RefCell<AppController>>) -> bool {
    ctrl.upgrade().is_some_and(|ctrl| ctrl.borrow().rail_drag.is_some())
}

/// Lets the rail be rebuilt again, and does it if it was postponed.
fn release_rail(ctrl: &Weak<RefCell<AppController>>, drag_ended: bool) {
    let ctrl = ctrl.clone();
    // Rebuilding destroys the widget whose signal is being handled, so it has to wait. The priority
    // puts it before the next input event, which could start another drag.
    glib::idle_add_local_full(glib::Priority::HIGH, move || {
        if let Some(ctrl) = ctrl.upgrade() {
            let mut c = ctrl.borrow_mut();
            if drag_ended {
                c.rail_drag = None;
                c.render_workspace_switcher();
                c.render_rail();
            } else if c.rail_outdated {
                c.render_rail();
            }
        }
        glib::ControlFlow::Break
    });
}

impl AppController {
    pub(super) fn make_draggable(&self, widget: &gtk::Button, entry: RailEntry) {
        let Some(ctrl) = self.self_ref.as_ref().map(Rc::downgrade) else {
            return;
        };
        offer_drags(widget, RAIL_ITEM);

        // The button stops being active once the pointer leaves it, which can be before the
        // pointer has moved far enough to start a drag.
        let held = Rc::new(Cell::new(false));
        {
            let held = Rc::clone(&held);
            widget.connect_button_press_event(move |_, event| {
                held.set(event.button() == gdk::BUTTON_PRIMARY);
                glib::Propagation::Proceed
            });
        }
        let let_go = {
            let weak = ctrl.clone();
            let held = Rc::clone(&held);
            let is_pressed = Rc::clone(&self.rail_pressed);
            move |widget: &gtk::Button| {
                let active = widget.state_flags().contains(gtk::StateFlags::ACTIVE);
                if held.replace(false) && !active {
                    is_pressed.set(false);
                    release_rail(&weak, false);
                }
            }
        };
        {
            let let_go = let_go.clone();
            widget.connect_button_release_event(move |widget, _| {
                let_go(widget);
                glib::Propagation::Proceed
            });
        }
        {
            let let_go = let_go.clone();
            // A dialog that opens meanwhile takes the release event.
            widget.connect_grab_notify(move |widget, was_grabbed| {
                if !was_grabbed {
                    let_go(widget);
                }
            });
        }
        widget.connect_unmap(let_go);

        let weak = ctrl.clone();
        let is_pressed = Rc::clone(&self.rail_pressed);
        let is_held = Rc::clone(&held);
        widget.connect_state_flags_changed(move |widget, before| {
            let pressed = widget.state_flags().contains(gtk::StateFlags::ACTIVE);
            if !pressed && is_held.get() {
                return;
            }
            if pressed != before.contains(gtk::StateFlags::ACTIVE) {
                is_pressed.set(pressed);
                if !pressed {
                    release_rail(&weak, false);
                }
            }
        });

        let weak = ctrl.clone();
        let is_pressed = Rc::clone(&self.rail_pressed);
        widget.connect_drag_begin(move |widget, context| {
            // The release event goes to the drag, and `rail_drag` protects the rail from here on.
            held.set(false);
            is_pressed.set(false);
            use_as_drag_icon(widget, context);
            widget.style_context().add_class("is-dragging");
            end_after_drop(context);
            if let Some(ctrl) = weak.upgrade() {
                ctrl.borrow_mut().rail_drag = Some(entry.clone());
            }
        });

        // GTK emits this after a drop and after a cancelled drag alike.
        widget.connect_drag_end(move |_, _| release_rail(&ctrl, true));
    }

    pub(super) fn accept_rail_drops(ctrl: &Rc<RefCell<Self>>, adjustment: gtk::Adjustment) {
        let (list, workspace_box) = {
            let c = ctrl.borrow();
            (c.services_box.clone(), c.workspace_btn_box.clone())
        };

        accept_drags(&list, RAIL_ITEM);
        let pointer = Rc::new(Cell::new(None));
        {
            let weak = Rc::downgrade(ctrl);
            let pointer = Rc::clone(&pointer);
            list.connect_drag_motion(move |list, context, _, y, time| {
                if !is_dragging(&weak) {
                    return false;
                }
                context.drag_status(gdk::DragAction::MOVE, time);
                mark_drop(list, Some(y));
                let visible_y = f64::from(y) - adjustment.value();
                if pointer.replace(Some(visible_y)).is_none() {
                    scroll_during_drag(list.clone(), adjustment.clone(), Rc::clone(&pointer));
                }
                true
            });
        }
        list.connect_drag_leave(move |list, _, _| {
            pointer.set(None);
            mark_drop(list, None);
        });
        let weak = Rc::downgrade(ctrl);
        list.connect_drag_drop(move |list, context, _, y, time| {
            let index = drop_index(list, y);
            Self::finish_drop(&weak, context, time, |c| {
                let (workspace_id, entries) = &c.rail_shown;
                (workspace_id.clone(), entries.get(index).cloned())
            })
        });

        // The button stands for the open workspace, so a drag over it lists the others.
        accept_drags(&workspace_box, RAIL_ITEM);
        let weak = Rc::downgrade(ctrl);
        let opened = glib::WeakRef::<gtk::Popover>::new();
        workspace_box.connect_drag_motion(move |workspace_box, context, _, _, time| {
            if !is_dragging(&weak) {
                return false;
            }
            context.drag_status(gdk::DragAction::empty(), time);
            if opened.upgrade().is_none() {
                if let Some(button) = workspace_box.children().first() {
                    opened.set(Self::open_drop_list(&weak, button).as_ref());
                }
            }
            true
        });
    }

    fn open_drop_list(
        ctrl: &Weak<RefCell<Self>>,
        anchor: &gtk::Widget,
    ) -> Option<gtk::Popover> {
        let (workspaces, is_dark, position) = {
            let ctrl = ctrl.upgrade()?;
            let c = ctrl.borrow();
            let count = |id: &str| c.state.services_in_workspace(id).len();
            let others = c.state.other_workspaces(&c.rail_shown.0).into_iter();
            (
                others.map(|ws| (count(&ws.id), ws)).collect::<Vec<_>>(),
                c.state.theme == ThemeMode::Dark,
                c.popover_position(),
            )
        };
        if workspaces.is_empty() {
            return None;
        }
        let pop = gtk::Popover::new(Some(anchor));
        set_class(&pop, "theme-dark", is_dark);
        pop.set_position(position);
        // A modal one would take the pointer away from the drag.
        pop.set_modal(false);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
        body.style_context().add_class("popover-body");
        body.set_size_request(210, -1);
        let heading = gtk::Label::new(Some("MOVE TO WORKSPACE"));
        heading.set_halign(gtk::Align::Start);
        heading.style_context().add_class("popover-heading");
        body.pack_start(&heading, false, false, 0);

        for (count, workspace) in &workspaces {
            let row = workspace_row(workspace, *count);
            accept_drags(&row, RAIL_ITEM);
            let weak = ctrl.clone();
            row.connect_drag_motion(move |row, context, _, _, time| {
                if !is_dragging(&weak) {
                    return false;
                }
                context.drag_status(gdk::DragAction::MOVE, time);
                set_class(row, "is-drop-target", true);
                true
            });
            row.connect_drag_leave(|row, _, _| set_class(row, "is-drop-target", false));
            let weak = ctrl.clone();
            let id = workspace.id.clone();
            row.connect_drag_drop(move |_, context, _, _, time| {
                Self::finish_drop(&weak, context, time, |_| (id.clone(), None))
            });
            body.pack_start(&row, false, false, 0);
        }
        pop.add(&body);
        pop.show_all();
        pop.popup();
        Some(pop)
    }

    /// Moves the dragged item to the workspace and before the entry that `target` returns.
    fn finish_drop(
        ctrl: &Weak<RefCell<Self>>,
        context: &gdk::DragContext,
        time: u32,
        target: impl FnOnce(&Self) -> (String, Option<RailEntry>),
    ) -> bool {
        let Some(ctrl) = ctrl.upgrade() else {
            return false;
        };
        let Some(entry) = ctrl.borrow().rail_drag.clone() else {
            return false;
        };
        {
            let mut c = ctrl.borrow_mut();
            let (workspace_id, before) = target(&c);
            c.state.place_in_rail(&entry, &workspace_id, before.as_ref());
            c.save_and_render();
        }
        context.drag_finish(true, false, time);
        true
    }
}
