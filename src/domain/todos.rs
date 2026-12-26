use super::notification::{one_line, page_text};

pub const MAX_TITLE: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoList {
    pub id: i64,
    pub name: String,
    /// How many of its todos are not done.
    pub open: i64,
}

/// The page that a todo came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// The service may be gone by now.
    pub service_id: Option<String>,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Todo {
    pub id: i64,
    pub list_id: i64,
    pub title: String,
    /// `YYYY-MM-DD HH:MM` on the clock of whoever reads it, so that 09:00 stays 09:00 on a journey.
    pub due: Option<String>,
    pub done: bool,
    pub source: Option<Source>,
}

impl Todo {
    /// `now` has the form of a due date.
    pub fn is_overdue(&self, now: &str) -> bool {
        !self.done && self.due.as_deref().is_some_and(|due| due <= now)
    }
}

/// What one notification says about all todos that are due. `markup` is whether the desktop says
/// that it reads tags.
pub fn reminder_text(todos: &[Todo], markup: bool) -> String {
    let first = todos.first().map_or("", |todo| &todo.title);
    let others = match todos.len() {
        0 | 1 => String::new(),
        count => format!("and {} more", count - 1),
    };
    page_text(first, &others, markup)
}

/// The title of a todo or the name of a list from what the user typed.
pub fn clean_title(raw: &str) -> Option<String> {
    Some(one_line(raw, MAX_TITLE)).filter(|title| !title.is_empty())
}

/// The form that `due` has. Two of them compare as text.
pub fn due_text((year, month, day): (i32, i32, i32), hour: i32, minute: i32) -> String {
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

/// Where a step up or down leads an open todo: past the first one that is returned and before the
/// second, or to the end without a second. `None` if it cannot go there.
pub fn step(todos: &[Todo], id: i64, by: isize) -> Option<(i64, Option<i64>)> {
    let open: Vec<i64> = todos.iter().filter(|todo| !todo.done).map(|todo| todo.id).collect();
    let to = open.iter().position(|other| *other == id)?.checked_add_signed(by)?;
    let passed = *open.get(to)?;
    let before = if by < 0 { Some(passed) } else { open.get(to + 1).copied() };
    Some((passed, before))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn todo(id: i64, done: bool) -> Todo {
        Todo { id, list_id: 1, title: String::new(), due: None, done, source: None }
    }

    #[test]
    fn an_open_todo_is_overdue_from_its_minute_on() {
        let due = |done| Todo { due: Some("2026-12-26 09:00".to_string()), ..todo(1, done) };
        assert!(!due(false).is_overdue("2026-12-26 08:59"));
        assert!(due(false).is_overdue("2026-12-26 09:00"));
        assert!(due(false).is_overdue("2027-01-01 00:00"));
        assert!(!due(true).is_overdue("2027-01-01 00:00"));
        assert!(!todo(1, false).is_overdue("2027-01-01 00:00"));
    }

    #[test]
    fn a_reminder_names_the_first_todo_and_counts_the_others() {
        let titled = |title: &str| Todo { title: title.to_string(), ..todo(1, false) };
        let todos = [titled("Mail <b>Ann</b> & Bo"), titled("b"), titled("c")];
        assert_eq!(reminder_text(&todos[..1], false), "Mail ‹b>Ann‹/b> & Bo");
        assert_eq!(reminder_text(&todos[..1], true), "Mail &lt;b&gt;Ann&lt;/b&gt; &amp; Bo");
        assert_eq!(reminder_text(&todos[1..], false), "b\nand 1 more");
        assert_eq!(
            reminder_text(&todos, true),
            "Mail &lt;b&gt;Ann&lt;/b&gt; &amp; Bo\nand 2 more"
        );
    }

    #[test]
    fn a_step_passes_one_open_todo_and_stops_at_the_ends() {
        let todos = [todo(7, false), todo(3, false), todo(5, false), todo(4, true), todo(6, true)];
        assert_eq!(step(&todos, 3, -1), Some((7, Some(7))));
        assert_eq!(step(&todos, 5, -1), Some((3, Some(3))));
        assert_eq!(step(&todos, 7, 1), Some((3, Some(5))));
        assert_eq!(step(&todos, 3, 1), Some((5, None)));
        for (id, by) in [(7, -1), (5, 1), (4, -1), (4, 1), (99, 1)] {
            assert_eq!(step(&todos, id, by), None, "{id} by {by}");
        }
        assert_eq!(step(&[], 7, 1), None);
    }

    #[test]
    fn a_title_is_one_line_without_control_characters() {
        assert_eq!(clean_title("  Call\r\n back\0 \u{7}Ann\t").as_deref(), Some("Call back Ann"));
        for empty in ["", " \n\t", "\0"] {
            assert_eq!(clean_title(empty), None, "{empty:?}");
        }
    }

    #[test]
    fn a_long_title_is_shortened_once() {
        let short = clean_title(&"é".repeat(600)).unwrap();
        assert_eq!(short, format!("{}…", "é".repeat(MAX_TITLE)));
        assert_eq!(clean_title(&short).as_ref(), Some(&short));
        assert_eq!(clean_title(&"x".repeat(MAX_TITLE)), Some("x".repeat(MAX_TITLE)));
    }
}
