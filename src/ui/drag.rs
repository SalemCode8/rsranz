use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{cairo, gdk, glib};

use super::app::set_class;

const DROP_TIMEOUT: Duration = Duration::from_millis(300);
const SCROLL_ZONE: f64 = 28.0;
const SCROLL_STEP: f64 = 6.0;
const SCROLL_INTERVAL: Duration = Duration::from_millis(20);

fn drag_targets(name: &str) -> [gtk::TargetEntry; 1] {
    [gtk::TargetEntry::new(name, gtk::TargetFlags::SAME_APP, 0)]
}

pub fn accept_drags(widget: &impl IsA<gtk::Widget>, target: &str) {
    widget.drag_dest_set(gtk::DestDefaults::empty(), &drag_targets(target), gdk::DragAction::MOVE);
}

pub fn offer_drags(widget: &impl IsA<gtk::Widget>, target: &str) {
    let button = gdk::ModifierType::BUTTON1_MASK;
    widget.drag_source_set(button, &drag_targets(target), gdk::DragAction::MOVE);
}

/// How many items of the list are above a drop at `y`.
pub fn drop_index(list: &gtk::Box, y: i32) -> usize {
    let top = list.allocation().y();
    let middle = |item: &gtk::Widget| {
        let area = item.allocation();
        area.y() - top + area.height() / 2
    };
    list.children().iter().take_while(|item| middle(item) <= y).count()
}

pub fn mark_drop(list: &gtk::Box, y: Option<i32>) {
    let index = y.map(|y| drop_index(list, y));
    let items = list.children();
    for (i, item) in items.iter().enumerate() {
        set_class(item, "drop-before", index == Some(i));
        set_class(item, "drop-after", i + 1 == items.len() && index == Some(items.len()));
    }
}

/// Scrolls while a drag is held near the top or the bottom of the list. `pointer` is its height
/// in the visible part, or `None` once it has left.
pub fn scroll_during_drag(
    list: gtk::Box,
    adjustment: gtk::Adjustment,
    pointer: Rc<Cell<Option<f64>>>,
) {
    glib::timeout_add_local(SCROLL_INTERVAL, move || {
        let Some(y) = pointer.get() else {
            return glib::ControlFlow::Break;
        };
        let before = adjustment.value();
        if y < SCROLL_ZONE {
            adjustment.set_value(before - SCROLL_STEP);
        } else if y > adjustment.page_size() - SCROLL_ZONE {
            adjustment.set_value(before + SCROLL_STEP);
        }
        if adjustment.value() != before {
            mark_drop(&list, Some((y + adjustment.value()) as i32));
        }
        glib::ControlFlow::Continue
    });
}

pub fn use_as_drag_icon(widget: &impl IsA<gtk::Widget>, context: &gdk::DragContext) {
    let area = widget.allocation();
    let surface = widget.window().and_then(|window| {
        window.create_similar_surface(cairo::Content::ColorAlpha, area.width(), area.height())
    });
    if let Some(surface) = surface {
        if let Ok(cr) = cairo::Context::new(&surface) {
            widget.draw(&cr);
            context.drag_set_icon_surface(&surface);
        }
    }
}

/// WebKit accepts a drop on a page but never finishes it, and GTK would wait 5 minutes for that.
/// This does nothing if the drag has ended by then.
pub fn end_after_drop(context: &gdk::DragContext) {
    context.connect_drop_performed(|context, _| {
        let context = context.clone();
        glib::timeout_add_local_once(DROP_TIMEOUT, move || context.drag_cancel());
    });
}
