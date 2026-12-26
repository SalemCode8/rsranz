use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::pango;

use crate::domain::todos::{Todo, TodoList, MAX_TITLE};
use crate::ui::downloads::{set_shown, small_label};
use crate::ui::icons::{build_icon, icon_row_button, Icon};
use crate::ui::panel::{set_name, tool_button};
use crate::ui::popover::{attach_popover, close_and_run, popover_heading};

const LISTS_WIDTH: i32 = 260;
const LISTS_MAX_HEIGHT: i32 = 300;

#[derive(Clone, Copy)]
pub enum TodoAction {
    /// What the entry holds.
    Add,
    SetDone(i64, bool),
    Edit(i64),
    ShowList(i64),
    NewList,
    RenameList,
    DeleteList,
    ToggleDone,
}

type OnAction = Rc<dyn Fn(TodoAction)>;

struct Row {
    id: i64,
    widget: gtk::Box,
    check: gtk::CheckButton,
    /// What the check button shows when the user has not clicked it.
    is_done: Rc<Cell<bool>>,
    title: gtk::Label,
    due: gtk::Label,
}

impl Row {
    fn new(id: i64, on_action: &OnAction) -> Self {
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
        button.set_tooltip_text(Some("Edit this todo"));
        button.add(&texts);
        button.connect_clicked({
            let on_action = Rc::clone(on_action);
            move |_| on_action(TodoAction::Edit(id))
        });
        widget.pack_start(&button, true, true, 0);
        widget.show_all();
        Self { id, widget, check, is_done, title, due }
    }

    fn show(&self, todo: &Todo) {
        self.is_done.set(todo.done);
        self.check.set_active(todo.done);
        set_name(&self.check, &todo.title);
        self.title.set_text(&todo.title);
        let context = self.widget.style_context();
        if todo.done {
            context.add_class("is-done");
        } else {
            context.remove_class("is-done");
        }
        self.due.set_text(todo.due.as_deref().unwrap_or_default());
        self.due.set_visible(todo.due.is_some());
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
    list_label: gtk::Label,
    empty: gtk::Box,
    todos: gtk::Box,
    done_btn: gtk::Button,
    done_label: gtk::Label,
    done_chevrons: [gtk::Widget; 2],
    notice: gtk::Label,
    rows: RefCell<Vec<Row>>,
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

impl TodosPage {
    pub fn new(on_action: impl Fn(TodoAction) + 'static) -> Self {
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

        let list_btn = gtk::Button::new();
        list_btn.style_context().add_class("pill-btn");
        list_btn.set_tooltip_text(Some("Choose or change a list"));
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let list_label = gtk::Label::new(None);
        list_label.set_xalign(0.0);
        list_label.set_ellipsize(pango::EllipsizeMode::End);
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
        todos.pack_start(&done_btn, false, false, 0);
        let scrolled = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        // Scrolls to the row that the keyboard reaches.
        todos.set_focus_vadjustment(&scrolled.vadjustment());
        scrolled.add(&todos);
        root.pack_start(&scrolled, true, true, 0);

        root.show_all();
        for widget in [notice.upcast_ref::<gtk::Widget>(), empty.upcast_ref(), done_btn.upcast_ref()] {
            set_shown(widget, false);
        }
        Self {
            root,
            list,
            lists,
            bar,
            entry,
            list_label,
            empty,
            todos,
            done_btn,
            done_label,
            done_chevrons,
            notice,
            rows: RefCell::default(),
            on_action,
        }
    }

    pub fn typed(&self) -> String {
        self.entry.text().into()
    }

    /// Ready for the next todo.
    pub fn clear_entry(&self) {
        self.entry.set_text("");
        self.entry.grab_focus();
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
        self.show(Vec::new(), &[], false);
        self.empty.hide();
        self.bar.set_sensitive(false);
        self.say(Some(reason));
    }

    /// Keeps the rows that stay, so that the focus and the place in the list are not lost.
    pub fn show(&self, lists: Vec<TodoList>, todos: &[Todo], show_done: bool) {
        let shown = lists.iter().find(|list| list.id == self.list.get());
        self.list_label.set_text(shown.map_or("", |list| &list.name));
        self.lists.replace(lists);
        self.empty.set_visible(todos.is_empty());

        let focused = self.focused_row();
        let mut before = self.rows.take();
        let mut rows = Vec::new();
        for todo in todos.iter().filter(|todo| show_done || !todo.done) {
            let row = match before.iter().position(|row| row.id == todo.id) {
                Some(at) => before.remove(at),
                None => {
                    let row = Row::new(todo.id, &self.on_action);
                    self.todos.pack_start(&row.widget, false, false, 0);
                    row
                }
            };
            row.show(todo);
            rows.push(row);
        }
        for gone in before {
            self.todos.remove(&gone.widget);
        }

        let open = todos.iter().filter(|todo| !todo.done).count();
        let done = todos.len() - open;
        self.done_label.set_text(&format!("Completed ({done})"));
        self.done_btn.set_visible(done > 0);
        for (chevron, shown) in self.done_chevrons.iter().zip([!show_done, show_done]) {
            set_shown(chevron, shown);
        }
        let (first, last) = rows.split_at(open);
        let widgets = first.iter().map(|row| row.widget.upcast_ref::<gtk::Widget>());
        let widgets = widgets.chain([self.done_btn.upcast_ref()]);
        let widgets = widgets.chain(last.iter().map(|row| row.widget.upcast_ref()));
        for (position, widget) in (0..).zip(widgets) {
            self.todos.reorder_child(widget, position);
        }
        self.rows.replace(rows);

        if focused.is_some() && self.focused_row().is_none() {
            let next = {
                let rows = self.rows.borrow();
                let next = focused.and_then(|at| rows.get(at)).or(rows.last());
                next.map(|row| row.check.clone())
            };
            match next {
                Some(check) => check.grab_focus(),
                None => self.entry.grab_focus(),
            }
        }
    }

    fn focused_row(&self) -> Option<usize> {
        let window = self.root.toplevel()?.downcast::<gtk::Window>().ok()?;
        let focused = window.focused_widget()?;
        self.rows.borrow().iter().position(|row| focused.is_ancestor(&row.widget))
    }
}
