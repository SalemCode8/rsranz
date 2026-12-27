use rusqlite::{OptionalExtension, Row};

use super::{text, Database, DatabaseError};
use crate::domain::snippets::Snippet;

type Result<T> = std::result::Result<T, DatabaseError>;

fn read_snippet(row: &Row) -> rusqlite::Result<Snippet> {
    Ok(Snippet {
        id: text(row, 0)?.unwrap_or_default(),
        name: text(row, 1)?.unwrap_or_default(),
        body: text(row, 2)?.unwrap_or_default(),
    })
}

impl Database {
    /// By name.
    pub fn snippets(&self) -> Result<Vec<Snippet>> {
        let mut query = self
            .connection
            .prepare("SELECT id, name, body FROM snippets ORDER BY name COLLATE NOCASE, id")?;
        let snippets = query.query_map([], read_snippet)?;
        Ok(snippets.collect::<rusqlite::Result<_>>()?)
    }

    pub fn snippet(&self, id: &str) -> Result<Option<Snippet>> {
        let sql = "SELECT id, name, body FROM snippets WHERE id = ?1";
        Ok(self.connection.query_row(sql, [id], read_snippet).optional()?)
    }

    /// Adds it, or changes the one with its id.
    pub fn save_snippet(&self, Snippet { id, name, body }: &Snippet) -> Result<()> {
        self.connection.execute(
            "INSERT INTO snippets (id, name, body) VALUES (?1, ?2, ?3)
             ON CONFLICT (id) DO UPDATE SET name = ?2, body = ?3",
            (id, name, body),
        )?;
        Ok(())
    }

    pub fn delete_snippet(&self, id: &str) -> Result<()> {
        self.connection.execute("DELETE FROM snippets WHERE id = ?1", [id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{open, Scratch};
    use super::*;

    fn snippet(id: &str, name: &str, body: &str) -> Snippet {
        Snippet { id: id.to_string(), name: name.to_string(), body: body.to_string() }
    }

    fn names(database: &Database) -> Vec<String> {
        database.snippets().unwrap().into_iter().map(|snippet| snippet.name).collect()
    }

    #[test]
    fn snippets_are_saved_changed_and_deleted() {
        let scratch = Scratch::new();
        let database = open(&scratch.path());
        assert_eq!(database.snippets().unwrap(), []);
        let first = snippet("1", "Greeting", "Hello 👋\nمرحبا\n\t{{name}}");
        for snippet in [&first, &snippet("2", "Address", "Main Street 1")] {
            database.save_snippet(snippet).unwrap();
        }
        assert_eq!(database.snippet("1").unwrap().as_ref(), Some(&first));
        assert_eq!(names(&database), ["Address", "Greeting"]);

        let changed = snippet("1", "A greeting", "Hi");
        database.save_snippet(&changed).unwrap();
        drop(database);
        let database = open(&scratch.path());
        assert_eq!(database.snippets().unwrap(), [changed, snippet("2", "Address", "Main Street 1")]);

        database.delete_snippet("1").unwrap();
        assert_eq!(names(&database), ["Address"]);
        assert_eq!(database.snippet("1").unwrap(), None);
    }

    #[test]
    fn snippets_are_in_the_order_of_their_names() {
        let scratch = Scratch::new();
        let database = open(&scratch.path());
        for (id, name) in [("1", "b"), ("2", "C"), ("3", "a"), ("4", "B"), ("5", "A")] {
            database.save_snippet(&snippet(id, name, "text")).unwrap();
        }
        // Equal names stay in one order.
        assert_eq!(names(&database), ["a", "A", "b", "B", "C"]);
    }

    #[test]
    fn a_snippet_without_a_name_or_a_text_is_refused() {
        let scratch = Scratch::new();
        let database = open(&scratch.path());
        database.save_snippet(&snippet("1", "name", "text")).unwrap();
        for (name, body) in [("", "text"), ("name", "")] {
            for id in ["1", "2"] {
                assert!(database.save_snippet(&snippet(id, name, body)).is_err());
            }
        }
        assert_eq!(database.snippets().unwrap(), [snippet("1", "name", "text")]);
    }

    #[test]
    fn text_of_another_program_is_safe_for_gtk() {
        let scratch = Scratch::new();
        let database = open(&scratch.path());
        database
            .connection
            .execute_batch(
                "INSERT INTO snippets VALUES ('1', CAST(X'6100FF' AS TEXT), CAST(X'0062' AS TEXT))",
            )
            .unwrap();
        assert_eq!(database.snippets().unwrap(), [snippet("1", "a\u{FFFD}", "b")]);
    }
}
