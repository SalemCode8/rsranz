use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use crate::domain::tabs::ShownAddress;
use crate::domain::todos::{Source, Todo, TodoList, MAX_TITLE};
use crate::ui::downloads::{set_shown, small_label};
use crate::ui::drag::{
    accept_drags, drop_index, end_after_drop, mark_drop, offer_drags, scroll_during_drag,
    use_as_drag_icon,
};
use crate::ui::icons::{build_icon, icon_row_button, Icon};
use crate::ui::panel::{set_name, tool_button};
use crate::ui::popover::{attach_popover, close_and_run, popover_heading};
use crate::ui::webviews::ViewId;

const LISTS_WIDTH: i32 = 260;
const LISTS_MAX_HEIGHT: i32 = 300;
const TODO_ITEM: &str = "application/x-switchboard-todo";

/// The time that a due date names. Any time zone will do, but in this one every time of the day
/// exists.
pub fn due_time(due: &str) -> Option<glib::DateTime> {
    let due = format!("{}:00", due.replace(' ', "T"));
    glib::DateTime::from_iso8601(&due, Some(&glib::TimeZone::utc())).ok()
}

/// A due date as seen from `now`, which has the same form.
fn due_label(due: &str, now: &str) -> String {
    let (Some(time), Some(now)) = (due_time(due), due_time(now)) else {
        return due.to_string();
    };
    let day = match now.add_days(1) {
        _ if time.ymd() == now.ymd() => "Today",
        Ok(tomorrow) if time.ymd() == tomorrow.ymd() => "Tomorrow",
        _ if time.year() == now.year() => "%-d %B",
        _ => "%-d %B %Y",
    };
    time.format(&format!("{day} %H:%M")).map_or(due.to_string(), String::from)
}

#[derive(Clone, Copy)]
pub enum TodoAction {
    /// What the entry holds.
    Add,
    /// Whether the next todo gets a link to the page that the user is on now.
    Link(bool),
    OpenLink(i64),
    SetDone(i64, bool),
    Edit(i64),
    /// Before another one, or to the end.
    Place(i64, Option<i64>),
    /// Up or down by so many places.
    Step(i64, isize),
    ShowList(i64),
    NewList,
    RenameList,
    DeleteList,
    ToggleDone,
}

/// A page that a todo can get a link to.
#[derive(Clone)]
pub struct PageLink {
    pub view: ViewId,
    pub name: String,
    pub source: Source,
}

type OnAction = Rc<dyn Fn(TodoAction)>;

/// The todo that is dragged and the one that it goes before. That is itself until it is dropped.
type Dragged = Rc<Cell<Option<(i64, Option<i64>)>>>;

/// Keeps a double click or a held key from ticking also the todo that has just moved up.
#[derive(Default)]
struct TickGuard {
    moved_at: Cell<Option<Instant>>,
    is_key_down: Cell<bool>,
}

impl TickGuard {
    fn has_just_moved(&self) -> bool {
        let time = gtk::Settings::default().map_or(0, |settings| settings.gtk_double_click_time());
        let time = Duration::from_millis(time.max(0) as u64);
        self.moved_at.get().is_some_and(|moved_at| moved_at.elapsed() < time)
    }

    /// Whether this event must not reach the check button of a todo.
    fn refuses(&self, event: &gdk::Event) -> bool {
        use gdk::keys::{constants as key, Key};
        let is_tick_key = event.keyval().map(Key::from).is_some_and(|pressed| {
            [key::space, key::KP_Space, key::Return, key::ISO_Enter, key::KP_Enter].contains(&pressed)
        });
        match event.event_type() {
            gdk::EventType::ButtonPress | gdk::EventType::TouchBegin => self.has_just_moved(),
            gdk::EventType::KeyPress if is_tick_key => {
                self.is_key_down.replace(true) || self.has_just_moved()
            }
            gdk::EventType::KeyRelease => {
                self.is_key_down.set(false);
                false
            }
            _ => false,
        }
    }
}

struct Row {
    id: i64,
    widget: gtk::Box,
    check: gtk::CheckButton,
    /// What the check button shows when the user has not clicked it.
    is_done: Rc<Cell<bool>>,
    button: gtk::Button,
    title: gtk::Label,
    due: gtk::Label,
    link: gtk::Button,
}

impl Row {
    fn new(id: i64, dragged: &Dragged, guard: &Rc<TickGuard>, on_action: &OnAction) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        widget.style_context().add_class("panel-row");

        let check = gtk::CheckButton::new();
        check.set_valign(gtk::Align::Start);
        let is_done = Rc::new(Cell::new(false));
        check.connect_toggled({
            let (on_action, is_done) = (Rc::clone(on_action), Rc::clone(&is_done));
            move |check| {
                if check.is_active() != is_done.get() {
                    on_action(TodoAction::SetDone(id, check.is_active()));
                }
            }
        });
        check.connect_event({
            let guard = Rc::clone(guard);
            move |_, event| guard.refuses(event).into()
        });
        widget.pack_start(&check, false, false, 0);

        let title = small_label("");
        title.style_context().remove_class("header-subtitle");
        let due = small_label("");
        set_shown(&due, false);
        let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
        texts.set_valign(gtk::Align::Center);
        texts.pack_start(&title, false, false, 0);
        texts.pack_start(&due, false, false, 0);
        let button = gtk::Button::new();
        button.style_context().add_class("panel-row-title");
        button.add(&texts);
        button.connect_clicked({
            let on_action = Rc::clone(on_action);
            move |_| on_action(TodoAction::Edit(id))
        });
        button.connect_drag_begin({
            let (row, dragged) = (widget.downgrade(), Rc::clone(dragged));
            move |_, context| {
                if let Some(row) = row.upgrade() {
                    use_as_drag_icon(&row, context);
                    row.style_context().add_class("is-dragging");
                }
                end_after_drop(context);
                dragged.set(Some((id, Some(id))));
            }
        });
        // GTK emits this after a drop and after a cancelled drag alike.
        button.connect_drag_end({
            let (row, dragged) = (widget.downgrade(), Rc::clone(dragged));
            let on_action = Rc::clone(on_action);
            move |_, _| {
                if let Some(row) = row.upgrade() {
                    row.style_context().remove_class("is-dragging");
                }
                if let Some((id, before)) = dragged.take() {
                    on_action(TodoAction::Place(id, before));
                }
            }
        });
        widget.pack_start(&button, true, true, 0);
        let link = tool_button(Icon::Globe, "");
        link.set_valign(gtk::Align::Center);
        link.connect_clicked({
            let on_action = Rc::clone(on_action);
            move |_| on_action(TodoAction::OpenLink(id))
        });
        widget.pack_end(&link, false, false, 0);
        widget.connect_key_press_event({
            let on_action = Rc::clone(on_action);
            move |_, event| {
                use gdk::keys::constants as key;
                let by = match event.keyval() {
                    key::Up | key::KP_Up => -1,
                    key::Down | key::KP_Down => 1,
                    _ => return glib::Propagation::Proceed,
                };
                let modifiers = event.state() & gtk::accelerator_get_default_mod_mask();
                if modifiers != gdk::ModifierType::MOD1_MASK {
                    return glib::Propagation::Proceed;
                }
                on_action(TodoAction::Step(id, by));
                glib::Propagation::Stop
            }
        });
        widget.show_all();
        Self { id, widget, check, is_done, button, title, due, link }
    }

    fn move_to(&self, list: &gtk::Box, has_order: bool) {
        if self.widget.parent().as_ref() == Some(list.upcast_ref()) {
            return;
        }
        self.take_out();
        list.pack_start(&self.widget, false, false, 0);
        if has_order {
            offer_drags(&self.button, TODO_ITEM);
            self.button.set_tooltip_text(Some("Edit this todo\nAlt+Up and Alt+Down move it"));
        } else {
            self.button.drag_source_unset();
            self.button.set_tooltip_text(Some("Edit this todo"));
        }
    }

    fn take_out(&self) {
        let list = self.widget.parent().and_then(|list| list.downcast::<gtk::Box>().ok());
        if let Some(list) = list {
            list.remove(&self.widget);
        }
    }

    /// `now` has the form of a due date.
    fn show(&self, todo: &Todo, now: &str) {
        self.is_done.set(todo.done);
        self.check.set_active(todo.done);
        set_name(&self.check, &todo.title);
        let is_overdue = todo.is_overdue(now);
        let due = todo.due.as_deref().map(|due| due_label(due, now));
        let mut due = due.unwrap_or_default();
        if is_overdue {
            due += ", overdue";
        }
        let named_due = if due.is_empty() { String::new() } else { format!(", due {due}") };
        set_name(&self.button, &format!("{}{named_due}", todo.title));
        self.title.set_text(&todo.title);
        let context = self.widget.style_context();
        for (class, is_on) in [("is-done", todo.done), ("is-overdue", is_overdue)] {
            if is_on {
                context.add_class(class);
            } else {
                context.remove_class(class);
            }
        }
        self.due.set_text(&due);
        self.due.set_visible(!due.is_empty());
        if let Some(Source { url, .. }) = &todo.source {
            let name = format!("Open the page on {}", ShownAddress::new(url).site());
            self.link.set_tooltip_text(Some(&name));
            set_name(&self.link, &name);
        }
        self.link.set_visible(todo.source.is_some());
    }
}

/// The page of the side panel with one list of todos.
pub struct TodosPage {
    pub root: gtk::Box,
    /// The list on screen, or 0 for the first one.
    pub list: Rc<Cell<i64>>,
    lists: Rc<RefCell<Vec<TodoList>>>,
    bar: gtk::Box,
    entry: gtk::Entry,
    link: Rc<RefCell<Option<PageLink>>>,
    link_btn: gtk::ToggleButton,
    link_label: gtk::Label,
    list_label: gtk::Label,
    empty: gtk::Box,
    /// The open ones, then the button, then the completed ones.
    todos: gtk::Box,
    open: gtk::Box,
    adjustment: gtk::Adjustment,
    done_btn: gtk::Button,
    done_label: gtk::Label,
    done_chevrons: [gtk::Widget; 2],
    notice: gtk::Label,
    rows: Rc<RefCell<Vec<Row>>>,
    dragged: Dragged,
    guard: Rc<TickGuard>,
    on_action: OnAction,
}

fn list_row(list: &TodoList) -> gtk::Button {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let name = gtk::Label::new(Some(&list.name));
    name.set_xalign(0.0);
    name.set_ellipsize(pango::EllipsizeMode::End);
    line.pack_start(&name, true, true, 0);
    let open = gtk::Label::new(Some(&list.open.to_string()));
    open.style_context().add_class("header-subtitle");
    line.pack_end(&open, false, false, 0);
    let row = gtk::Button::new();
    row.style_context().add_class("popover-row");
    row.add(&line);
    row
}

fn fill_lists_popover(
    pop: &gtk::Popover,
    body: &gtk::Box,
    lists: &[TodoList],
    shown: i64,
    on_action: &OnAction,
) {
    pop.set_position(gtk::PositionType::Bottom);
    body.set_size_request(LISTS_WIDTH, -1);
    body.pack_start(&popover_heading("LISTS"), false, false, 0);
    let add = |to: &gtk::Box, row: &gtk::Button, action: TodoAction| {
        let on_action = Rc::clone(on_action);
        close_and_run(pop, row, move || on_action(action));
        to.pack_start(row, false, false, 0);
    };
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 4);
    for list in lists {
        let row = list_row(list);
        if list.id == shown {
            row.style_context().add_class("is-active");
        }
        add(&rows, &row, TodoAction::ShowList(list.id));
    }
    let scrolled = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scrolled.set_propagate_natural_height(true);
    scrolled.set_max_content_height(LISTS_MAX_HEIGHT);
    // Scrolls to the row that the keyboard reaches.
    rows.set_focus_vadjustment(&scrolled.vadjustment());
    scrolled.add(&rows);
    body.pack_start(&scrolled, true, true, 0);
    body.pack_start(&gtk::Separator::new(gtk::Orientation::Horizontal), false, false, 0);
    for (icon, label, action) in [
        (Icon::Plus, "New list…", TodoAction::NewList),
        (Icon::Edit, "Rename this list…", TodoAction::RenameList),
        (Icon::Close, "Delete this list…", TodoAction::DeleteList),
    ] {
        let row = icon_row_button(icon, 13, label);
        row.style_context().add_class("popover-row");
        row.set_sensitive(lists.len() > 1 || !matches!(action, TodoAction::DeleteList));
        add(body, &row, action);
    }
}

/// `todos` also takes drops below the `open` ones, which it starts with. They go to the end.
fn accept_todos(
    todos: &gtk::Box,
    open: &gtk::Box,
    adjustment: gtk::Adjustment,
    rows: &Rc<RefCell<Vec<Row>>>,
    dragged: &Dragged,
) {
    accept_drags(todos, TODO_ITEM);
    let pointer = Rc::new(Cell::new(None));
    todos.connect_drag_motion({
        let (open, dragged, pointer) = (open.clone(), Rc::clone(dragged), Rc::clone(&pointer));
        move |_, context, _, y, time| {
            if dragged.get().is_none() {
                return false;
            }
            context.drag_status(gdk::DragAction::MOVE, time);
            mark_drop(&open, Some(y));
            let visible_y = f64::from(y) - adjustment.value();
            if pointer.replace(Some(visible_y)).is_none() {
                scroll_during_drag(open.clone(), adjustment.clone(), Rc::clone(&pointer));
            }
            true
        }
    });
    todos.connect_drag_leave({
        let open = open.clone();
        move |_, _, _| {
            pointer.set(None);
            mark_drop(&open, None);
        }
    });
    todos.connect_drag_drop({
        let (open, rows, dragged) = (open.clone(), Rc::clone(rows), Rc::clone(dragged));
        move |_, context, _, y, time| {
            let Some((id, _)) = dragged.get() else {
                return false;
            };
            {
                let rows = rows.borrow();
                let before = rows.get(drop_index(&open, y)).filter(|row| !row.is_done.get());
                dragged.set(Some((id, before.map(|row| row.id))));
            }
            context.drag_finish(true, false, time);
            true
        }
    });
}

impl TodosPage {
    /// `page_name` names the page that a link would lead to.
    pub fn new(
        page_name: impl Fn() -> Option<String> + 'static,
        on_action: impl Fn(TodoAction) + 'static,
    ) -> Self {
        let on_action: OnAction = Rc::new(on_action);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);

        let bar = gtk::Box::new(gtk::Orientation::Vertical, 8);
        bar.style_context().add_class("panel-bar");
        let add_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let entry = gtk::Entry::new();
        entry.set_width_chars(10);
        entry.set_max_length(MAX_TITLE as i32);
        entry.set_placeholder_text(Some("Add a todo"));
        set_name(&entry, "Add a todo");
        add_row.pack_start(&entry, true, true, 0);
        let link_btn = gtk::ToggleButton::new();
        link_btn.style_context().add_class("pill-btn");
        link_btn.style_context().add_class("is-icon");
        link_btn.add(&build_icon(Icon::Globe, 14));
        set_name(&link_btn, "Link it to the page you are on");
        link_btn.set_has_tooltip(true);
        link_btn.connect_query_tooltip(move |button, _, _, _, tooltip| {
            let text = match page_name() {
                _ if button.is_active() => "Add it without a link".to_string(),
                Some(name) => format!("Link it to {name}"),
                None => "There is no web page to link to".to_string(),
            };
            tooltip.set_text(Some(&text));
            true
        });
        let link: Rc<RefCell<Option<PageLink>>> = Rc::default();
        link_btn.connect_toggled({
            let (on_action, link) = (Rc::clone(&on_action), Rc::clone(&link));
            move |button| {
                if button.is_active() != link.borrow().is_some() {
                    on_action(TodoAction::Link(button.is_active()));
                }
            }
        });
        add_row.pack_start(&link_btn, false, false, 0);
        let add_btn = tool_button(Icon::Plus, "Add");
        add_row.pack_start(&add_btn, false, false, 0);
        entry.connect_activate({
            let on_action = Rc::clone(&on_action);
            move |_| on_action(TodoAction::Add)
        });
        add_btn.connect_clicked({
            let on_action = Rc::clone(&on_action);
            move |_| on_action(TodoAction::Add)
        });
        bar.pack_start(&add_row, false, false, 0);
        let link_label = small_label("");
        bar.pack_start(&link_label, false, false, 0);

        let list_btn = gtk::Button::new();
        list_btn.style_context().add_class("pill-btn");
        list_btn.set_tooltip_text(Some("Choose or change a list"));
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let list_label = gtk::Label::new(None);
        list_label.set_xalign(0.0);
        list_label.set_ellipsize(pango::EllipsizeMode::End);
        // A long name does not widen the panel.
        list_label.set_max_width_chars(1);
        line.pack_start(&list_label, true, true, 0);
        line.pack_end(&build_icon(Icon::ChevronDown, 12), false, false, 0);
        list_btn.add(&line);
        let (list, lists) = (Rc::new(Cell::new(0)), Rc::new(RefCell::new(Vec::new())));
        attach_popover(&list_btn, {
            let (list, lists) = (Rc::clone(&list), Rc::clone(&lists));
            let on_action = Rc::clone(&on_action);
            move |pop, body| {
                fill_lists_popover(pop, body, &lists.borrow(), list.get(), &on_action);
            }
        });
        bar.pack_start(&list_btn, false, false, 0);
        root.pack_start(&bar, false, false, 0);

        let notice = small_label("");
        notice.style_context().remove_class("header-subtitle");
        notice.style_context().add_class("error-banner");
        // At the bottom it does not move the rows.
        root.pack_end(&notice, false, false, 0);

        let empty = gtk::Box::new(gtk::Orientation::Vertical, 4);
        empty.style_context().add_class("downloads-empty");
        let empty_title = gtk::Label::new(Some("No todos yet"));
        empty_title.set_xalign(0.0);
        empty_title.style_context().add_class("header-title");
        empty.pack_start(&empty_title, false, false, 0);
        let hint = small_label("Write one above and press Enter.");
        empty.pack_start(&hint, false, false, 0);
        root.pack_start(&empty, false, false, 0);

        let done_btn = gtk::Button::new();
        done_btn.style_context().add_class("panel-heading");
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let done_label = gtk::Label::new(None);
        line.pack_start(&done_label, false, false, 0);
        let done_chevrons = [Icon::ChevronDown, Icon::ChevronUp].map(|icon| {
            let chevron = build_icon(icon, 12).upcast();
            line.pack_start(&chevron, false, false, 0);
            chevron
        });
        done_btn.add(&line);
        done_btn.connect_clicked({
            let on_action = Rc::clone(&on_action);
            move |_| on_action(TodoAction::ToggleDone)
        });
        let todos = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let open = gtk::Box::new(gtk::Orientation::Vertical, 0);
        todos.pack_start(&open, false, false, 0);
        todos.pack_start(&done_btn, false, false, 0);
        let scrolled = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        // Scrolls to the row that the keyboard reaches.
        let adjustment = scrolled.vadjustment();
        todos.set_focus_vadjustment(&adjustment);
        scrolled.add(&todos);
        let (rows, dragged) = (Rc::default(), Rc::default());
        accept_todos(&todos, &open, adjustment.clone(), &rows, &dragged);
        root.pack_start(&scrolled, true, true, 0);

        root.show_all();
        for widget in [
            notice.upcast_ref::<gtk::Widget>(),
            link_label.upcast_ref(),
            empty.upcast_ref(),
            done_btn.upcast_ref(),
        ] {
            set_shown(widget, false);
        }
        Self {
            root,
            list,
            lists,
            bar,
            entry,
            link,
            link_btn,
            link_label,
            list_label,
            empty,
            todos,
            open,
            adjustment,
            done_btn,
            done_label,
            done_chevrons,
            notice,
            rows,
            dragged,
            guard: Rc::default(),
            on_action,
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.dragged.get().is_some()
    }

    /// Scrolls to the place that a row has now.
    pub fn scroll_to(&self, id: i64) {
        let rows = self.rows.borrow();
        if let Some(row) = rows.iter().find(|row| row.id == id) {
            let area = row.widget.allocation();
            self.adjustment.clamp_page(area.y().into(), (area.y() + area.height()).into());
        }
    }

    /// Gives the keyboard to a todo. Nothing happens if it is not on screen.
    pub fn go_to(self: &Rc<Self>, id: i64) {
        let button = self.rows.borrow().iter().find(|row| row.id == id).map(|row| row.button.clone());
        let Some(button) = button else {
            return;
        };
        button.grab_focus();
        // A new row gets its place at the end of the next frame.
        let (page, is_placed) = (Rc::downgrade(self), Cell::new(false));
        self.root.add_tick_callback(move |_, _| {
            if !is_placed.replace(true) {
                return glib::ControlFlow::Continue;
            }
            if let Some(page) = page.upgrade() {
                page.scroll_to(id);
            }
            glib::ControlFlow::Break
        });
    }

    pub fn typed(&self) -> String {
        self.entry.text().into()
    }

    /// Ready for the next todo, which has no link again.
    pub fn clear_entry(&self) {
        self.entry.set_text("");
        self.set_link(None);
        self.go_on_writing();
    }

    /// For a todo that could not be added, unless the user is writing another one here.
    pub fn keep(&self, title: &str) {
        if self.entry.text().is_empty() {
            self.entry.set_text(title);
        }
    }

    pub fn go_on_writing(&self) {
        self.entry.grab_focus_without_selecting();
    }

    /// The link that the next todo gets.
    pub fn link(&self) -> Option<PageLink> {
        self.link.borrow().clone()
    }

    pub fn set_link(&self, link: Option<PageLink>) {
        let (is_on, page) = (link.is_some(), link.as_ref().map_or("", |link| &link.name));
        self.link_label.set_text(&format!("With a link to {page}"));
        self.link_label.set_visible(is_on);
        self.link.replace(link);
        self.link_btn.set_active(is_on);
    }

    /// The list on screen, or the first one if that is gone.
    pub fn choose_list(&self, lists: &[TodoList]) -> i64 {
        let shown = lists.iter().find(|list| list.id == self.list.get());
        self.list.set(shown.or(lists.first()).map_or(0, |list| list.id));
        self.list.get()
    }

    /// Shows what went wrong, until the next action.
    pub fn say(&self, text: Option<&str>) {
        self.notice.set_text(text.unwrap_or_default());
        self.notice.set_visible(text.is_some());
    }

    /// Takes back what `turn_off` did.
    pub fn turn_on(&self) {
        if !self.bar.get_sensitive() {
            self.bar.set_sensitive(true);
            self.say(None);
        }
    }

    /// Without the file with the todos there is only the reason.
    pub fn turn_off(&self, reason: &str) {
        self.show(Vec::new(), &[], false, "");
        self.empty.hide();
        self.bar.set_sensitive(false);
        self.say(Some(reason));
    }

    /// Keeps the rows that stay, so that the focus and the place in the list are not lost.
    /// The dates are shown as seen from `now`, which has the form of a due date.
    pub fn show(&self, lists: Vec<TodoList>, todos: &[Todo], show_done: bool, now: &str) {
        let shown = lists.iter().find(|list| list.id == self.list.get());
        self.list_label.set_text(shown.map_or("", |list| &list.name));
        self.lists.replace(lists);
        self.empty.set_visible(todos.is_empty());

        let focused = self.focused_row();
        let focused_id = focused.map(|at| self.rows.borrow()[at].id);
        let mut before = self.rows.take();
        let mut rows = Vec::new();
        let mut have_moved = false;
        for todo in todos.iter().filter(|todo| show_done || !todo.done) {
            let row = match before.iter().position(|row| row.id == todo.id) {
                Some(at) => before.remove(at),
                None => Row::new(todo.id, &self.dragged, &self.guard, &self.on_action),
            };
            have_moved |= row.is_done.get() != todo.done;
            row.move_to(if todo.done { &self.todos } else { &self.open }, !todo.done);
            row.show(todo, now);
            rows.push(row);
        }
        have_moved |= !before.is_empty();
        for gone in before {
            gone.take_out();
        }
        if have_moved {
            self.guard.moved_at.set(Some(Instant::now()));
        }

        let open = todos.iter().filter(|todo| !todo.done).count();
        let done = todos.len() - open;
        self.done_label.set_text(&format!("Completed ({done})"));
        self.done_btn.set_visible(done > 0);
        for (chevron, shown) in self.done_chevrons.iter().zip([!show_done, show_done]) {
            set_shown(chevron, shown);
        }
        let (first, last) = rows.split_at(open);
        for (position, row) in (0..).zip(first) {
            self.open.reorder_child(&row.widget, position);
        }
        for (position, row) in (2..).zip(last) {
            self.todos.reorder_child(&row.widget, position);
        }
        self.rows.replace(rows);

        if focused.is_some() && self.focused_row().is_none() {
            let next = {
                let rows = self.rows.borrow();
                let same = rows.iter().find(|row| Some(row.id) == focused_id);
                let next = same.or(focused.and_then(|at| rows.get(at))).or(rows.last());
                next.map(|row| (row.check.clone(), same.is_some()))
            };
            let Some((check, is_same)) = next else {
                // The entry gets the release of a key that is still held.
                self.guard.is_key_down.set(false);
                return self.entry.grab_focus();
            };
            let place = self.adjustment.value();
            check.grab_focus();
            if is_same {
                // It changed its list and has no place there yet that could be scrolled to.
                self.adjustment.set_value(place);
            }
        }
    }

    fn focused_row(&self) -> Option<usize> {
        let window = self.root.toplevel()?.downcast::<gtk::Window>().ok()?;
        let focused = window.focused_widget()?;
        self.rows.borrow().iter().position(|row| focused.is_ancestor(&row.widget))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_due_date_is_shown_as_seen_from_today() {
        let now = "2026-12-30 23:59";
        for (due, label) in [
            ("2026-12-30 00:05", "Today 00:05"),
            ("2026-12-31 09:00", "Tomorrow 09:00"),
            ("2026-12-29 17:30", "29 December 17:30"),
            ("2026-02-01 08:00", "1 February 08:00"),
            ("2027-01-01 09:00", "1 January 2027 09:00"),
            ("2025-12-30 09:00", "30 December 2025 09:00"),
            ("soon", "soon"),
        ] {
            assert_eq!(due_label(due, now), label);
        }
        assert_eq!(due_label("2027-01-01 00:00", "2026-12-31 12:00"), "Tomorrow 00:00");
        assert_eq!(due_label("2026-12-31 09:00", ""), "2026-12-31 09:00");
    }
}
