use std::cell::RefCell;
use std::io::Write;
use std::rc::{Rc, Weak};
use std::time::UNIX_EPOCH;

use gtk::prelude::*;
use gtk::{gio, glib};

use super::notifications::{notify, reads_tags};
use super::quiet::unix_now;
use super::AppController;
use crate::database::{Database, DatabaseError, Recovered};
use crate::domain::magic_bar::{todo_item, MagicBarItem};
use crate::domain::todos::{clean_title, due_text, reminder_text, source, step, Source, TodoList};
use crate::domain::types::PanelPage;
use crate::ui::dialogs::{open_confirm_dialog, open_name_dialog, open_todo_dialog, TodoDialogAction};
use crate::ui::todos::{PageLink, TodoAction};
use crate::ui::webviews::ViewId;

const COPY_CHECK_SECONDS: u32 = 60 * 60;
/// A timer for the exact time would run late after the computer slept.
const REMINDER_CHECK_SECONDS: u32 = 20;

/// The time of the clock on the wall, in the form of a due date.
fn wall_clock(time: &glib::DateTime) -> String {
    due_text(time.ymd(), time.hour(), time.minute())
}

fn wall_clock_now() -> String {
    glib::DateTime::now_local().map(|now| wall_clock(&now)).unwrap_or_default()
}

fn recovery_text(recovered: &Recovered) -> String {
    let Recovered::FromCopy(time) = recovered else {
        return "The file with your todos and snippets was damaged and there is no copy. \
                The damaged file was kept."
            .to_string();
    };
    let unix = time.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let day = glib::DateTime::from_unix_local(unix).and_then(|day| day.format("%-d %B"));
    let day = day.map_or("an earlier day".to_string(), String::from);
    format!("The file with your todos and snippets was damaged. This is the copy from {day}.")
}

fn list_question(todos: usize) -> String {
    match todos {
        0 => "It has no todos.".to_string(),
        1 => "Its todo is deleted, too.".to_string(),
        count => format!("Its {count} todos are deleted, too."),
    }
}

impl AppController {
    /// Opens the file on the first use, and again if that did not work.
    fn database(&mut self) -> Result<&mut Database, String> {
        let database = match self.database.take() {
            Some(database) => database,
            None => {
                let path = self.store.database_path();
                let opened = Database::open(&path);
                self.has_newer_todos = matches!(opened, Err(DatabaseError::Newer));
                let (database, recovered) = opened.map_err(|err| err.to_string())?;
                if let Some(recovered) = &recovered {
                    let text = recovery_text(recovered);
                    // Later it would take the text back, if the file could not be opened before.
                    self.todos.turn_on();
                    self.snippets.turn_on();
                    self.todos.say(Some(&text));
                    self.snippets.say(Some(&text));
                    // The reminders open the file, too, and the next start knows nothing of this.
                    let weak = self.self_ref.as_ref().map(Rc::downgrade);
                    glib::idle_add_local_once(move || {
                        if let Some(ctrl) = weak.and_then(|weak| Self::while_running(&weak)) {
                            let page = ctrl.borrow().panel.page();
                            Self::show_panel(&ctrl, page);
                        }
                    });
                }
                let copy = move || {
                    let path = path.clone();
                    drop(gio::spawn_blocking(move || {
                        if let Err(err) = Database::copy_if_old(&path, recovered.as_ref()) {
                            let _ = writeln!(std::io::stderr(), "Could not copy the database: {err}");
                        }
                    }));
                };
                copy();
                // The app can run for weeks.
                glib::timeout_add_seconds_local(COPY_CHECK_SECONDS, move || {
                    copy();
                    glib::ControlFlow::Continue
                });
                database
            }
        };
        Ok(self.database.insert(database))
    }

    pub(super) fn with_database<T>(
        &mut self,
        run: impl FnOnce(&mut Database) -> Result<T, DatabaseError>,
    ) -> Result<T, String> {
        run(self.database()?).map_err(|err| err.to_string())
    }

    pub(super) fn show_todos(ctrl: &Rc<RefCell<Self>>) {
        let page = Rc::clone(&ctrl.borrow().todos);
        if page.is_dragging() {
            return; // The action at its end shows them.
        }
        page.turn_on();
        let now = wall_clock_now();
        let (show_done, read) = {
            let mut c = ctrl.borrow_mut();
            let read = c.with_database(|database| {
                let lists = database.lists()?;
                let todos = database.todos(page.choose_list(&lists))?;
                Ok((lists, todos, database.overdue_count(&now)?))
            });
            c.show_overdue(&now, read.as_ref().ok().map(|(.., overdue)| *overdue));
            (c.state.settings.show_done_todos, read)
        };
        match read {
            Ok((lists, todos, _)) => page.show(lists, &todos, show_done, &now),
            Err(reason) => page.turn_off(&reason),
        }
    }

    /// GTK is still busy with the widget that was clicked, and it may be gone after this.
    fn show_todos_soon(ctrl: &Rc<RefCell<Self>>) {
        let weak = Rc::downgrade(ctrl);
        glib::idle_add_local_once(move || {
            if let Some(ctrl) = Self::while_running(&weak) {
                Self::show_todos(&ctrl);
            }
        });
    }

    /// Puts the number on the button of the panel. Returns whether it or the day is a new one, so
    /// that the dates on screen read differently, too.
    fn show_overdue(&mut self, now: &str, count: Option<i64>) -> bool {
        let day = now.split(' ').next().unwrap_or_default();
        let overdue = count.map(|count| (day.to_string(), count));
        let is_new = self.overdue != overdue;
        if is_new {
            self.panel.show_overdue(count.unwrap_or_default());
            self.overdue = overdue;
        }
        is_new
    }

    /// Reminds of what is due from now on, and of what became due while the app was closed.
    pub(super) fn start_reminders(ctrl: &Rc<RefCell<Self>>) {
        let ctrl = Rc::downgrade(ctrl);
        glib::spawn_future_local(async move {
            let mut has_failed = false;
            while let Some(running) = Self::while_running(&ctrl) {
                let checked = Self::check_due_todos(&running);
                drop(running);
                let done = match checked {
                    Ok(Some(bus)) => Self::remind(&ctrl, &bus).await,
                    Ok(None) => Ok(()),
                    Err(reason) => Err(reason),
                };
                if let (Err(reason), false) = (&done, has_failed) {
                    let _ = writeln!(std::io::stderr(), "Could not remind of todos: {reason}");
                }
                has_failed = done.is_err();
                glib::timeout_future_seconds(REMINDER_CHECK_SECONDS).await;
            }
        });
    }

    /// `None` after the app shut down, when the database must stay closed.
    fn while_running(ctrl: &Weak<RefCell<Self>>) -> Option<Rc<RefCell<Self>>> {
        ctrl.upgrade().filter(|ctrl| ctrl.borrow().self_ref.is_some())
    }

    /// Shows what the clock changed. Returns the way to the desktop if there is a reminder for it.
    fn check_due_todos(ctrl: &Rc<RefCell<Self>>) -> Result<Option<gio::DBusConnection>, String> {
        // Each try would write to the disk. Opening the panel tries again.
        if ctrl.borrow().has_newer_todos {
            return Ok(None);
        }
        let now = wall_clock_now();
        let (overdue, is_new) = {
            let mut c = ctrl.borrow_mut();
            let overdue = c.with_database(|database| database.overdue_count(&now));
            let is_new = c.show_overdue(&now, overdue.as_ref().ok().copied());
            (overdue, is_new)
        };
        if is_new {
            Self::refresh_panel(ctrl);
        }
        overdue?;
        let mut c = ctrl.borrow_mut();
        let is_due = !c.state.settings.is_quiet(unix_now())
            && c.with_database(|database| database.has_due(&now))?;
        Ok(c.session_bus().filter(|_| is_due))
    }

    /// Claims the todos before it shows them: a reminder can get lost, but it never comes twice.
    async fn remind(ctrl: &Weak<RefCell<Self>>, bus: &gio::DBusConnection) -> Result<(), String> {
        // Right after a login there may be nothing yet that shows notifications.
        let markup = reads_tags(bus).await.map_err(|err| err.to_string())?;
        let todos = match Self::while_running(ctrl) {
            Some(ctrl) if !ctrl.borrow().state.settings.is_quiet(unix_now()) => {
                let now = wall_clock_now();
                ctrl.borrow_mut().with_database(|database| database.claim_due(&now))?
            }
            _ => return Ok(()),
        };
        let Some(first) = todos.first() else {
            return Ok(());
        };
        let text = reminder_text(&todos, markup);
        let id = notify(bus, 0, "Reminder", text, false, 0).await.map_err(|err| err.to_string())?;
        if let Some(ctrl) = ctrl.upgrade() {
            ctrl.borrow_mut().reminders.insert(id, first.id);
        }
        Ok(())
    }

    /// Shows the panel with this todo, or only the panel if it was deleted.
    pub(super) fn show_todo(ctrl: &Rc<RefCell<Self>>, id: i64) {
        let page = Rc::clone(&ctrl.borrow().todos);
        let todo = ctrl.borrow_mut().with_database(|database| database.todo(id));
        if let Ok(Some(todo)) = todo {
            page.list.set(todo.list_id);
        }
        Self::open_panel(ctrl, PanelPage::Todos);
        page.go_to(id);
    }

    /// The page that the user is on, for the link of a new todo.
    pub(super) fn page_to_link(&self) -> Option<PageLink> {
        self.link_to(self.pool.id_of(self.page_in_use()?)?)
    }

    fn link_to(&self, view: ViewId) -> Option<PageLink> {
        let (_, service_id) = self.origin_of(&view)?;
        let source = source(service_id.as_deref(), &self.address_of(&view)?)?;
        let name = self.name_of(&view)?;
        Some(PageLink { view, name, source })
    }

    /// The service, or the site of a tab or a preview.
    pub(super) fn name_of(&self, view: &ViewId) -> Option<String> {
        match view {
            ViewId::Service(id) => self.service_name(Some(id)).map(str::to_string),
            ViewId::Page(_) => self.site_of(view),
        }
    }

    /// All open todos for the Magic Bar. The panel tells why there are none if reading them fails.
    pub(super) fn todo_items(&mut self) -> Vec<MagicBarItem> {
        let items = self.with_database(|database| {
            let mut items = Vec::new();
            for list in database.lists()? {
                let todos = database.todos(list.id)?;
                let open = todos.iter().filter(|todo| !todo.done);
                items.extend(open.map(|todo| todo_item(todo, &list.name)));
            }
            Ok(items)
        });
        items.unwrap_or_default()
    }

    /// Adds a todo to the list that the panel showed last, and shows it there. Returns whether that
    /// worked. The panel tells why it did not.
    pub(super) fn add_todo(ctrl: &Rc<RefCell<Self>>, title: &str, link: Option<&Source>) -> bool {
        let page = Rc::clone(&ctrl.borrow().todos);
        let added = ctrl.borrow_mut().with_database(|database| {
            let list = page.choose_list(&database.lists()?);
            database.add_todo(list, title, link)
        });
        match &added {
            Ok(id) => Self::show_todo(ctrl, *id),
            Err(reason) => {
                Self::open_panel(ctrl, PanelPage::Todos);
                page.say(Some(reason));
            }
        }
        added.is_ok()
    }

    /// Goes to the page of a todo, by the rules for a link in the service that the page is from.
    fn open_linked_page(ctrl: &Rc<RefCell<Self>>, id: i64) -> Result<(), String> {
        let todo = ctrl.borrow_mut().with_database(|database| database.todo(id))?;
        let Some(saved) = todo.and_then(|todo| todo.source) else {
            return Ok(());
        };
        // Other programs can write into the file.
        let link = source(saved.service_id.as_deref(), &saved.url);
        let Source { service_id, url } = link.ok_or("This link cannot be opened.")?;
        let is_shown_by_service = {
            let c = ctrl.borrow();
            let leads_there = |address: &str| source(None, address).is_some_and(|link| link.url == url);
            let service = c.state.services.iter().find(|service| Some(&service.id) == service_id.as_ref());
            service.is_some_and(|service| {
                leads_there(&service.url)
                    || c.pool.current_url(&service.id).is_some_and(|address| leads_there(&address))
            })
        };
        if let Some(id) = service_id.as_deref().filter(|_| is_shown_by_service) {
            // They would hide the page.
            ctrl.borrow_mut().close_previews_over(id);
            Self::show_service(ctrl, id)?;
            Self::focus_stage(ctrl);
            return Ok(());
        }
        let open = {
            let (weak, url, service_id) = (Rc::downgrade(ctrl), url.clone(), service_id.clone());
            move || {
                if let Some(ctrl) = weak.upgrade() {
                    Self::open_tab(&ctrl, &url, service_id.as_deref());
                }
            }
        };
        Self::open_with_address(ctrl, service_id.as_deref(), &url, open);
        Ok(())
    }

    pub(super) fn run_todo_action(ctrl: &Rc<RefCell<Self>>, action: TodoAction) {
        let page = Rc::clone(&ctrl.borrow().todos);
        page.say(None);
        if let Err(reason) = Self::try_todo_action(ctrl, action) {
            page.say(Some(&reason));
        }
        Self::show_todos_soon(ctrl);
    }

    fn try_todo_action(ctrl: &Rc<RefCell<Self>>, action: TodoAction) -> Result<(), String> {
        let page = Rc::clone(&ctrl.borrow().todos);
        let shown = page.list.get();
        match action {
            TodoAction::Add => {
                let Some(title) = clean_title(&page.typed()) else {
                    return Ok(());
                };
                let link = page.link().map(|link| {
                    // The page may have moved on, but the link stays on the site that was named.
                    let now = ctrl.borrow().link_to(link.view.clone());
                    now.filter(|now| now.name == link.name).unwrap_or(link).source
                });
                ctrl.borrow_mut()
                    .with_database(|database| database.add_todo(shown, &title, link.as_ref()))?;
                page.clear_entry();
            }
            TodoAction::Link(is_wanted) => {
                let link = ctrl.borrow().page_to_link().filter(|_| is_wanted);
                let is_missing = is_wanted && link.is_none();
                page.set_link(link);
                page.go_on_writing();
                if is_missing {
                    return Err("There is no web page to link to.".to_string());
                }
            }
            TodoAction::OpenLink(id) => return Self::open_linked_page(ctrl, id),
            TodoAction::SetDone(id, done) => {
                let now = wall_clock_now();
                ctrl.borrow_mut().with_database(|database| database.set_done(id, done, &now))?;
            }
            TodoAction::Edit(id) => return Self::edit_todo(ctrl, id),
            TodoAction::Place(id, before) => {
                ctrl.borrow_mut().with_database(|database| database.place_todo(id, before))?;
            }
            TodoAction::Step(id, by) => {
                let todos = ctrl.borrow_mut().with_database(|database| database.todos(shown))?;
                if let Some((passed, before)) = step(&todos, id, by) {
                    ctrl.borrow_mut().with_database(|database| database.place_todo(id, before))?;
                    page.scroll_to(passed);
                }
            }
            TodoAction::ShowList(id) => page.list.set(id),
            TodoAction::NewList => Self::name_list(ctrl, None),
            TodoAction::RenameList | TodoAction::DeleteList => {
                let (lists, todos) = ctrl
                    .borrow_mut()
                    .with_database(|database| Ok((database.lists()?, database.todos(shown)?)))?;
                let Some(list) = lists.into_iter().find(|list| list.id == shown) else {
                    return Ok(());
                };
                if matches!(action, TodoAction::RenameList) {
                    Self::name_list(ctrl, Some(&list));
                } else {
                    Self::confirm_delete_list(ctrl, &list, todos.len());
                }
            }
            TodoAction::ToggleDone => {
                let mut c = ctrl.borrow_mut();
                c.state.settings.show_done_todos = !c.state.settings.show_done_todos;
                c.persist();
            }
        }
        Ok(())
    }

    /// Asks for the name of a new list, or of the `current` one. A reminder can put another list on
    /// screen meanwhile.
    fn name_list(ctrl: &Rc<RefCell<Self>>, current: Option<&TodoList>) {
        let window = ctrl.borrow().window.clone();
        let title = if current.is_some() { "Rename list" } else { "New list" };
        let id = current.map(|list| list.id);
        let ctrl = Rc::clone(ctrl);
        let name = current.map(|list| list.name.as_str());
        open_name_dialog(&window, title, "Name", name, move |name| {
            let Some(name) = clean_title(name) else {
                return;
            };
            let page = Rc::clone(&ctrl.borrow().todos);
            let saved = ctrl.borrow_mut().with_database(|database| {
                if let Some(id) = id {
                    return database.rename_list(id, &name);
                }
                page.list.set(database.add_list(&name)?);
                Ok(())
            });
            page.say(saved.err().as_deref());
            Self::show_todos_soon(&ctrl);
        });
    }

    fn confirm_delete_list(ctrl: &Rc<RefCell<Self>>, list: &TodoList, todos: usize) {
        let window = ctrl.borrow().window.clone();
        let ctrl = Rc::clone(ctrl);
        let (id, title) = (list.id, format!("Delete {}?", list.name));
        let message = list_question(todos);
        open_confirm_dialog(window.upcast_ref(), &title, &message, "Delete list", move || {
            let page = Rc::clone(&ctrl.borrow().todos);
            let deleted = ctrl.borrow_mut().with_database(|database| database.delete_list(id));
            page.say(deleted.err().as_deref());
            Self::show_todos_soon(&ctrl);
        });
    }

    fn edit_todo(ctrl: &Rc<RefCell<Self>>, id: i64) -> Result<(), String> {
        let (window, todo, lists) = {
            let mut c = ctrl.borrow_mut();
            let (todo, lists) =
                c.with_database(|database| Ok((database.todo(id)?, database.lists()?)))?;
            (c.window.clone(), todo, lists)
        };
        let (Some(todo), Ok(now)) = (todo, glib::DateTime::now_local()) else {
            return Ok(());
        };
        let ctrl = Rc::clone(ctrl);
        open_todo_dialog(&window, todo, &lists, &now, move |action| {
            let now = wall_clock_now();
            ctrl.borrow_mut().with_database(|database| match action {
                TodoDialogAction::Save(todo) => database.update_todo(todo, &now),
                TodoDialogAction::Delete(id) => database.delete_todo(id),
            })?;
            Self::show_todos_soon(&ctrl);
            Ok(())
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wall_clock_can_be_compared_as_text() {
        let berlin = glib::TimeZone::from_identifier(Some("Europe/Berlin")).unwrap();
        let time = |month, day, hour, minute| {
            let time = glib::DateTime::new(&berlin, 2026, month, day, hour, minute, 0.0);
            wall_clock(&time.unwrap())
        };
        assert_eq!(time(1, 2, 3, 4), "2026-01-02 03:04");
        assert!(time(9, 30, 9, 0) < time(10, 1, 8, 59));
    }

    #[test]
    fn a_recovery_names_the_day_of_the_copy() {
        let day = glib::DateTime::from_local(2026, 12, 25, 12, 0, 0.0).unwrap();
        let time = UNIX_EPOCH + std::time::Duration::from_secs(day.to_unix() as u64);
        let text = recovery_text(&Recovered::FromCopy(time));
        assert_eq!(
            text,
            "The file with your todos and snippets was damaged. This is the copy from 25 December."
        );
        assert!(recovery_text(&Recovered::Empty).ends_with("The damaged file was kept."));
    }
}
