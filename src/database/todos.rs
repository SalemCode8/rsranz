use rusqlite::{OptionalExtension, Row};

use super::{text, Database, DatabaseError};
use crate::domain::todos::{Source, Todo, TodoList};

type Result<T> = std::result::Result<T, DatabaseError>;

const COLUMNS: &str =
    "id, list_id, title, due, done_at IS NOT NULL, source_service, source_url";

fn read_todo(row: &Row) -> rusqlite::Result<Todo> {
    let service_id = text(row, 5)?;
    Ok(Todo {
        id: row.get(0)?,
        list_id: row.get(1)?,
        title: text(row, 2)?.unwrap_or_default(),
        due: text(row, 3)?,
        done: row.get(4)?,
        source: text(row, 6)?.map(|url| Source { service_id, url }),
    })
}

impl Database {
    pub fn lists(&self) -> Result<Vec<TodoList>> {
        let mut query = self.connection.prepare(
            "SELECT id, name, (SELECT count(*) FROM todos
                               WHERE list_id = todo_lists.id AND done_at IS NULL)
             FROM todo_lists ORDER BY id",
        )?;
        let lists = query.query_map([], |row| {
            Ok(TodoList {
                id: row.get(0)?,
                name: text(row, 1)?.unwrap_or_default(),
                open: row.get(2)?,
            })
        })?;
        Ok(lists.collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_list(&self, name: &str) -> Result<i64> {
        self.connection.execute("INSERT INTO todo_lists (name) VALUES (?1)", [name])?;
        Ok(self.connection.last_insert_rowid())
    }

    pub fn rename_list(&self, id: i64, name: &str) -> Result<()> {
        self.connection
            .execute("UPDATE todo_lists SET name = ?2 WHERE id = ?1", (id, name))?;
        Ok(())
    }

    /// With its todos. The last list stays.
    pub fn delete_list(&self, id: i64) -> Result<()> {
        self.connection.execute(
            "DELETE FROM todo_lists WHERE id = ?1 AND (SELECT count(*) FROM todo_lists) > 1",
            [id],
        )?;
        Ok(())
    }

    /// Completed ones come last, with the latest first.
    pub fn todos(&self, list: i64) -> Result<Vec<Todo>> {
        let mut query = self.connection.prepare(&format!(
            "SELECT {COLUMNS} FROM todos WHERE list_id = ?1
             ORDER BY done_at IS NOT NULL, done_at DESC, position, id"
        ))?;
        let todos = query.query_map([list], read_todo)?;
        Ok(todos.collect::<rusqlite::Result<_>>()?)
    }

    pub fn todo(&self, id: i64) -> Result<Option<Todo>> {
        let sql = format!("SELECT {COLUMNS} FROM todos WHERE id = ?1");
        Ok(self.connection.query_row(&sql, [id], read_todo).optional()?)
    }

    pub fn add_todo(&self, list: i64, title: &str, source: Option<&Source>) -> Result<i64> {
        self.connection.execute(
            "INSERT INTO todos (list_id, position, title, source_service, source_url)
             VALUES (?1, (SELECT ifnull(max(position), 0) + 1 FROM todos WHERE list_id = ?1),
                     ?2, ?3, ?4)",
            (
                list,
                title,
                source.and_then(|source| source.service_id.as_deref()),
                source.map(|source| &source.url),
            ),
        )?;
        Ok(self.connection.last_insert_rowid())
    }

    /// Saves everything but `done`. Only a date that changed brings a new reminder, and none if it
    /// is over.
    pub fn update_todo(&self, todo: &Todo, now: &str) -> Result<()> {
        let source = todo.source.as_ref();
        self.connection.execute(
            "UPDATE todos SET
                 position = CASE WHEN list_id = ?2 THEN position ELSE
                     (SELECT ifnull(max(position), 0) + 1 FROM todos WHERE list_id = ?2) END,
                 list_id = ?2, title = ?3,
                 reminded = CASE WHEN due IS ?4 THEN reminded ELSE ifnull(?4 <= ?5, 0) END,
                 due = ?4, source_service = ?6, source_url = ?7
             WHERE id = ?1",
            (
                todo.id,
                todo.list_id,
                &todo.title,
                &todo.due,
                now,
                source.and_then(|source| source.service_id.as_deref()),
                source.map(|source| &source.url),
            ),
        )?;
        Ok(())
    }

    /// A todo that is reopened after its time brings no reminder.
    pub fn set_done(&self, id: i64, done: bool, now: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE todos SET
                 done_at = CASE WHEN ?2 THEN ifnull(done_at, unixepoch()) END,
                 reminded = reminded OR (NOT ?2 AND ifnull(due <= ?3, 0))
             WHERE id = ?1",
            (id, done, now),
        )?;
        Ok(())
    }

    /// Puts a todo before another one of its list, or at the end without one.
    pub fn place_todo(&self, id: i64, before: Option<i64>) -> Result<()> {
        if before == Some(id) {
            return Ok(());
        }
        let Some(todo) = self.todo(id)? else {
            return Ok(());
        };
        let place = match before {
            Some(_) => "SELECT max(position) FROM todos WHERE list_id = ?1 AND id = ?2",
            None => "SELECT max(position) + 1 FROM todos WHERE list_id = ?1 AND ?2 IS NULL",
        };
        let place: Option<i64> =
            self.connection.query_row(place, (todo.list_id, before), |row| row.get(0))?;
        let Some(place) = place else {
            return Ok(());
        };
        self.connection.execute(
            "UPDATE todos SET position = CASE id WHEN ?1 THEN ?3 ELSE position + 1 END
             WHERE list_id = ?2 AND (id = ?1 OR position >= ?3)",
            (id, todo.list_id, place),
        )?;
        Ok(())
    }

    pub fn delete_todo(&self, id: i64) -> Result<()> {
        self.connection.execute("DELETE FROM todos WHERE id = ?1", [id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{open, Scratch};
    use super::*;

    const NOW: &str = "2026-12-26 12:00";
    const PAST: &str = "2026-12-26 12:00";
    const FUTURE: &str = "2026-12-26 12:01";

    fn database() -> (Scratch, Database) {
        let scratch = Scratch::new();
        let database = open(&scratch.path());
        (scratch, database)
    }

    fn titles(database: &Database, list: i64) -> Vec<String> {
        database.todos(list).unwrap().into_iter().map(|todo| todo.title).collect()
    }

    /// Whether the reminder of a todo is over.
    fn reminded(database: &Database, id: i64) -> bool {
        let sql = "SELECT reminded FROM todos WHERE id = ?1";
        database.connection.query_row(sql, [id], |row| row.get(0)).unwrap()
    }

    fn set_reminded(database: &Database, id: i64, reminded: bool) {
        let sql = "UPDATE todos SET reminded = ?2 WHERE id = ?1";
        database.connection.execute(sql, (id, reminded)).unwrap();
    }

    fn set_due(database: &Database, id: i64, due: Option<&str>) {
        let todo = database.todo(id).unwrap().unwrap();
        database.update_todo(&Todo { due: due.map(str::to_string), ..todo }, NOW).unwrap();
    }

    #[test]
    fn a_new_file_has_one_list_and_new_todos_go_to_the_end_of_theirs() {
        let (_scratch, database) = database();
        let first = database.lists().unwrap();
        assert_eq!(first, [TodoList { id: first[0].id, name: "Todos".to_string(), open: 0 }]);
        let (home, work) = (first[0].id, database.add_list("Work").unwrap());
        for (list, title) in [(home, "a"), (work, "b"), (home, "c")] {
            database.add_todo(list, title, None).unwrap();
        }
        assert_eq!(titles(&database, home), ["a", "c"]);
        assert_eq!(titles(&database, work), ["b"]);
        database.rename_list(work, "Office").unwrap();
        let lists = database.lists().unwrap();
        let shown: Vec<_> = lists.iter().map(|list| (list.name.as_str(), list.open)).collect();
        assert_eq!(shown, [("Todos", 2), ("Office", 1)]);
        assert!(database.add_todo(99, "d", None).is_err());
    }

    #[test]
    fn a_todo_is_read_as_it_was_saved() {
        let (_scratch, database) = database();
        let list = database.lists().unwrap()[0].id;
        let source = Source {
            service_id: Some("svc".to_string()),
            url: "https://a.example/1".to_string(),
        };
        let id = database.add_todo(list, "a", Some(&source)).unwrap();
        let mut todo = database.todo(id).unwrap().unwrap();
        let expected = Todo {
            id,
            list_id: list,
            title: "a".to_string(),
            due: None,
            done: false,
            source: Some(source),
        };
        assert_eq!(todo, expected);

        todo.title = "b".to_string();
        todo.due = Some(FUTURE.to_string());
        todo.source = Some(Source { service_id: None, url: "https://b.example/".to_string() });
        database.update_todo(&todo, NOW).unwrap();
        assert_eq!(database.todo(id).unwrap(), Some(todo.clone()));
        todo.source = None;
        database.update_todo(&todo, NOW).unwrap();
        assert_eq!(database.todos(list).unwrap(), [todo]);
        assert_eq!(database.todo(99).unwrap(), None);
    }

    #[test]
    fn a_todo_that_changes_its_list_goes_to_the_end_of_the_new_one() {
        let (_scratch, database) = database();
        let (home, work) = (database.lists().unwrap()[0].id, database.add_list("Work").unwrap());
        for title in ["a", "b", "c"] {
            database.add_todo(home, title, None).unwrap();
        }
        let moved = database.add_todo(work, "d", None).unwrap();
        let todo = database.todo(moved).unwrap().unwrap();
        database.update_todo(&Todo { list_id: home, ..todo }, NOW).unwrap();
        assert_eq!(titles(&database, home), ["a", "b", "c", "d"]);
        assert!(titles(&database, work).is_empty());

        let todo = database.todos(home).unwrap().remove(0);
        database.update_todo(&Todo { title: "A".to_string(), ..todo }, NOW).unwrap();
        assert_eq!(titles(&database, home), ["A", "b", "c", "d"]);
    }

    #[test]
    fn done_todos_come_last_and_the_latest_of_them_first() {
        let (_scratch, database) = database();
        let list = database.lists().unwrap()[0].id;
        let ids = ["a", "b", "c", "d"].map(|title| database.add_todo(list, title, None).unwrap());
        for (id, time) in [(ids[0], 5), (ids[1], 9)] {
            database.set_done(id, true, NOW).unwrap();
            let sql = "UPDATE todos SET done_at = ?2 WHERE id = ?1 AND done_at > 1700000000";
            assert_eq!(database.connection.execute(sql, (id, time)).unwrap(), 1);
        }
        assert_eq!(titles(&database, list), ["c", "d", "b", "a"]);
        assert_eq!(database.lists().unwrap()[0].open, 2);
        assert!(database.todo(ids[0]).unwrap().unwrap().done);

        database.set_done(ids[0], false, NOW).unwrap();
        assert_eq!(titles(&database, list), ["a", "c", "d", "b"]);
    }

    #[test]
    fn a_todo_goes_before_another_one_or_to_the_end() {
        let (_scratch, database) = database();
        let list = database.lists().unwrap()[0].id;
        let [a, b, c, d] =
            ["a", "b", "c", "d"].map(|title| database.add_todo(list, title, None).unwrap());
        for (id, before, expected) in [
            (d, Some(b), ["a", "d", "b", "c"]),
            (a, Some(c), ["d", "b", "a", "c"]),
            (c, Some(d), ["c", "d", "b", "a"]),
            (c, None, ["d", "b", "a", "c"]),
            (c, None, ["d", "b", "a", "c"]),
            (b, Some(b), ["d", "b", "a", "c"]),
            (b, Some(a), ["d", "b", "a", "c"]),
        ] {
            database.place_todo(id, before).unwrap();
            assert_eq!(titles(&database, list), expected, "{id} before {before:?}");
        }
        database.add_todo(list, "e", None).unwrap();
        assert_eq!(titles(&database, list), ["d", "b", "a", "c", "e"]);
    }

    #[test]
    fn a_todo_can_be_moved_past_completed_ones() {
        let (_scratch, database) = database();
        let list = database.lists().unwrap()[0].id;
        let [a, b, c, d] =
            ["a", "b", "c", "d"].map(|title| database.add_todo(list, title, None).unwrap());
        for id in [b, d] {
            database.set_done(id, true, NOW).unwrap();
        }
        database.place_todo(c, Some(a)).unwrap();
        assert_eq!(titles(&database, list)[..2], ["c", "a"]);
        database.place_todo(c, None).unwrap();
        assert_eq!(titles(&database, list)[..2], ["a", "c"]);
        for id in [b, d] {
            database.set_done(id, false, NOW).unwrap();
        }
        assert_eq!(titles(&database, list), ["a", "b", "d", "c"]);
    }

    #[test]
    fn a_todo_stays_where_it_is_if_its_place_is_not_in_its_list() {
        let (_scratch, database) = database();
        let (home, work) = (database.lists().unwrap()[0].id, database.add_list("Work").unwrap());
        let [a, b, c] = ["a", "b", "c"].map(|title| database.add_todo(home, title, None).unwrap());
        let [d, _] = ["d", "e"].map(|title| database.add_todo(work, title, None).unwrap());
        for (id, before) in [(99, Some(a)), (99, None), (a, Some(99)), (c, Some(d)), (d, Some(a))] {
            database.place_todo(id, before).unwrap();
        }
        database.place_todo(b, Some(a)).unwrap();
        database.place_todo(b, None).unwrap();
        assert_eq!(titles(&database, home), ["a", "c", "b"]);
        assert_eq!(titles(&database, work), ["d", "e"]);
    }

    #[test]
    fn a_deleted_list_takes_its_todos_with_it_and_the_last_one_stays() {
        let (_scratch, database) = database();
        let (home, work) = (database.lists().unwrap()[0].id, database.add_list("Work").unwrap());
        let (kept, gone) =
            (database.add_todo(home, "a", None).unwrap(), database.add_todo(work, "b", None).unwrap());
        database.delete_list(work).unwrap();
        assert_eq!(database.todo(gone).unwrap(), None);
        for _ in 0..2 {
            database.delete_list(home).unwrap();
            assert_eq!(database.lists().unwrap().len(), 1);
            assert!(database.todo(kept).unwrap().is_some());
        }
    }

    #[test]
    fn a_deleted_id_is_not_used_again() {
        let (_scratch, database) = database();
        let list = database.lists().unwrap()[0].id;
        let id = database.add_todo(list, "a", None).unwrap();
        database.delete_todo(id).unwrap();
        assert_eq!(database.todo(id).unwrap(), None);
        assert!(database.add_todo(list, "b", None).unwrap() > id);
        let list = database.add_list("Work").unwrap();
        database.delete_list(list).unwrap();
        assert!(database.add_list("Home").unwrap() > list);
    }

    #[test]
    fn only_a_new_date_in_the_future_brings_a_new_reminder() {
        let (_scratch, database) = database();
        let list = database.lists().unwrap()[0].id;
        let id = database.add_todo(list, "a", None).unwrap();
        assert!(!reminded(&database, id));
        set_due(&database, id, Some(PAST));
        assert!(reminded(&database, id));
        set_due(&database, id, Some(FUTURE));
        assert!(!reminded(&database, id));
        set_due(&database, id, Some(FUTURE));
        assert!(!reminded(&database, id));

        set_reminded(&database, id, true);
        set_due(&database, id, Some(FUTURE));
        assert!(reminded(&database, id));
        set_due(&database, id, Some("2027-01-01 09:00"));
        assert!(!reminded(&database, id));
        set_reminded(&database, id, true);
        set_due(&database, id, None);
        assert!(!reminded(&database, id));
        set_due(&database, id, None);
        set_due(&database, id, Some(FUTURE));
        assert!(!reminded(&database, id));
    }

    #[test]
    fn a_reopened_todo_only_reminds_of_what_is_still_to_come() {
        let (_scratch, database) = database();
        let list = database.lists().unwrap()[0].id;
        for (due, shown, silent) in [
            (None, false, false),
            (Some(FUTURE), false, false),
            (Some(FUTURE), true, true),
            (Some(PAST), false, true),
        ] {
            let id = database.add_todo(list, "a", None).unwrap();
            set_due(&database, id, due);
            set_reminded(&database, id, shown);
            database.set_done(id, true, NOW).unwrap();
            assert_eq!(reminded(&database, id), shown, "{due:?}");
            database.set_done(id, false, NOW).unwrap();
            assert_eq!(reminded(&database, id), silent, "{due:?}");
        }
    }
}
