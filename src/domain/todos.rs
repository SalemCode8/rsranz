use url::Url;

use super::notification::{one_line, page_text};
use super::types::is_safe_external_url;

pub const MAX_TITLE: usize = 500;
const MAX_URL: usize = 2048;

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

/// The link to a page, if its address can be opened again. It has no user name and no password.
pub fn source(service_id: Option<&str>, url: &str) -> Option<Source> {
    let mut url = Url::parse(url).ok().filter(|_| is_safe_external_url(url))?;
    let _ = (url.set_username(""), url.set_password(None));
    let url = String::from(url);
    (url.len() <= MAX_URL).then(|| Source { service_id: service_id.map(str::to_string), url })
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
    fn a_link_keeps_the_page_without_the_name_and_password_in_it() {
        let linked = |url: &str| source(Some("svc"), url).map(|link| link.url);
        for (url, saved) in [
            ("https://a.example/x?y=1#z", "https://a.example/x?y=1#z"),
            ("HTTP://A.example:8080", "http://a.example:8080/"),
            ("https://ann:secret@a.example/x", "https://a.example/x"),
            ("https://ann@a.example/", "https://a.example/"),
        ] {
            assert_eq!(linked(url).as_deref(), Some(saved));
        }
        let link = source(Some("svc"), "https://a.example/").unwrap();
        assert_eq!(link.service_id.as_deref(), Some("svc"));
        assert_eq!(source(None, "https://a.example/").unwrap().service_id, None);
    }

    #[test]
    fn only_web_pages_can_be_linked() {
        for url in [
            "",
            "about:blank",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,x",
            "blob:https://a.example/1",
            "slack://channel?id=1",
            "switchboard://open?name=a",
            "a.example",
            "https://",
        ] {
            assert_eq!(source(None, url), None, "{url}");
        }
    }

    #[test]
    fn a_very_long_address_is_not_saved() {
        let path = |length| format!("https://a.example/{}", "x".repeat(length - 18));
        assert_eq!(source(None, &path(MAX_URL)).map(|link| link.url), Some(path(MAX_URL)));
        assert_eq!(source(None, &path(MAX_URL + 1)), None);
        // It is longer once it is encoded.
        assert_eq!(source(None, &format!("https://a.example/{}", "é".repeat(1000))), None);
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
