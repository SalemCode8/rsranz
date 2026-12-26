use super::notification::one_line;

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

/// The title of a todo or the name of a list from what the user typed.
pub fn clean_title(raw: &str) -> Option<String> {
    Some(one_line(raw, MAX_TITLE)).filter(|title| !title.is_empty())
}

/// The form that `due` has. Two of them compare as text.
pub fn due_text((year, month, day): (i32, i32, i32), hour: i32, minute: i32) -> String {
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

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
