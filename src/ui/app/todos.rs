use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;
use std::time::UNIX_EPOCH;

use gtk::prelude::*;
use gtk::{gio, glib};

use super::AppController;
use crate::database::{Database, DatabaseError, Recovered};
use crate::domain::todos::{clean_title, due_text, step};
use crate::ui::dialogs::{open_confirm_dialog, open_name_dialog, open_todo_dialog, TodoDialogAction};
use crate::ui::todos::TodoAction;

const COPY_CHECK_SECONDS: u32 = 60 * 60;

/// The time of the clock on the wall, in the form of a due date.
fn wall_clock(time: &glib::DateTime) -> String {
    due_text(time.ymd(), time.hour(), time.minute())
}

fn wall_clock_now() -> String {
    glib::DateTime::now_local().map(|now| wall_clock(&now)).unwrap_or_default()
}

fn recovery_text(recovered: &Recovered) -> String {
    let Recovered::FromCopy(time) = recovered else {
        return "The file with your todos was damaged and there is no copy. \
                The damaged file was kept."
            .to_string();
    };
    let unix = time.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let day = glib::DateTime::from_unix_local(unix).and_then(|day| day.format("%-d %B"));
    let day = day.map_or("an earlier day".to_string(), String::from);
    format!("The file with your todos was damaged. This is the copy from {day}.")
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
                let (database, recovered) = Database::open(&path).map_err(|err| err.to_string())?;
                if let Some(recovered) = &recovered {
                    self.todos.say(Some(&recovery_text(recovered)));
                }
                let copy = move || {
                    let path = path.clone();
                    drop(gio::spawn_blocking(move || {
                        if let Err(err) = Database::copy_if_old(&path, recovered.as_ref()) {
                            let _ = writeln!(std::io::stderr(), "Could not copy the todos: {err}");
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

    fn with_database<T>(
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
        let (show_done, read) = {
            let mut c = ctrl.borrow_mut();
            let read = c.with_database(|database| {
                let lists = database.lists()?;
                let shown = lists.iter().find(|list| list.id == page.list.get());
                page.list.set(shown.or(lists.first()).map_or(0, |list| list.id));
                let todos = database.todos(page.list.get())?;
                Ok((lists, todos))
            });
            (c.state.settings.show_done_todos, read)
        };
        match read {
            Ok((lists, todos)) => page.show(lists, &todos, show_done),
            Err(reason) => page.turn_off(&reason),
        }
    }

    /// GTK is still busy with the widget that was clicked, and it may be gone after this.
    fn show_todos_soon(ctrl: &Rc<RefCell<Self>>) {
        let weak = Rc::downgrade(ctrl);
        glib::idle_add_local_once(move || {
            if let Some(ctrl) = weak.upgrade() {
                Self::show_todos(&ctrl);
            }
        });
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
                ctrl.borrow_mut().with_database(|database| database.add_todo(shown, &title, None))?;
                page.clear_entry();
            }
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
                    Self::name_list(ctrl, Some(&list.name));
                } else {
                    Self::confirm_delete_list(ctrl, &list.name, todos.len());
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

    /// Asks for the name of a new list, or of the one on screen if there is a `current` name.
    fn name_list(ctrl: &Rc<RefCell<Self>>, current: Option<&str>) {
        let window = ctrl.borrow().window.clone();
        let title = if current.is_some() { "Rename list" } else { "New list" };
        let is_new = current.is_none();
        let ctrl = Rc::clone(ctrl);
        open_name_dialog(&window, title, "Name", current, move |name| {
            let Some(name) = clean_title(name) else {
                return;
            };
            let page = Rc::clone(&ctrl.borrow().todos);
            let saved = ctrl.borrow_mut().with_database(|database| {
                if is_new {
                    page.list.set(database.add_list(&name)?);
                    return Ok(());
                }
                database.rename_list(page.list.get(), &name)
            });
            page.say(saved.err().as_deref());
            Self::show_todos_soon(&ctrl);
        });
    }

    fn confirm_delete_list(ctrl: &Rc<RefCell<Self>>, name: &str, todos: usize) {
        let window = ctrl.borrow().window.clone();
        let ctrl = Rc::clone(ctrl);
        let title = format!("Delete {name}?");
        let message = list_question(todos);
        open_confirm_dialog(window.upcast_ref(), &title, &message, "Delete list", move || {
            let page = Rc::clone(&ctrl.borrow().todos);
            let deleted =
                ctrl.borrow_mut().with_database(|database| database.delete_list(page.list.get()));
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
        assert_eq!(text, "The file with your todos was damaged. This is the copy from 25 December.");
        assert!(recovery_text(&Recovered::Empty).ends_with("The damaged file was kept."));
    }
}
