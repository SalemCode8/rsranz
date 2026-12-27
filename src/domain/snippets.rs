use super::notification::one_line;
use super::todos::clean_title;

/// A longer text would hold up a page for seconds.
const MAX_CHARS: usize = 100_000;
const MAX_LINES: usize = 500;
const MAX_FIRST_LINE: usize = 100;

/// A text that the user saved to insert it into pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snippet {
    pub id: String,
    pub name: String,
    pub body: String,
}

impl Snippet {
    /// The first one with text, for a list.
    pub fn first_line(&self) -> String {
        let line = self.body.lines().find(|line| !line.trim().is_empty());
        one_line(line.unwrap_or_default(), MAX_FIRST_LINE)
    }
}

fn clean(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n").replace('\0', "")
}

/// The name and the text as they are saved, or what is wrong with them.
pub fn check(name: &str, body: &str) -> Result<(String, String), String> {
    let name = clean_title(name).ok_or("Enter a name.")?;
    let body = clean(body);
    if body.trim().is_empty() {
        return Err("Enter a text.".to_string());
    }
    if !fits(&body) {
        return Err("The text is too long. 100,000 characters and 500 lines are the most.".to_string());
    }
    Ok((name, body))
}

/// Whether a page can take the text at once.
pub fn fits(text: &str) -> bool {
    text.chars().count() <= MAX_CHARS && text.split('\n').count() <= MAX_LINES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_one_line_and_a_text_keeps_its_lines() {
        let saved = check(" My\nsignature\0 ", "Dear Ann,\r\n\r\n\tthanks \0👋\rمرحبا\n").unwrap();
        assert_eq!(saved.0, "My signature");
        assert_eq!(saved.1, "Dear Ann,\n\n\tthanks 👋\nمرحبا\n");
        assert_eq!(check(&saved.0, &saved.1).as_ref(), Ok(&saved));
    }

    #[test]
    fn a_name_and_a_text_are_needed() {
        for name in ["", " \t\n", "\0"] {
            assert_eq!(check(name, "text").unwrap_err(), "Enter a name.");
        }
        for body in ["", " \n\t", "\r\n", "\0"] {
            assert_eq!(check("name", body).unwrap_err(), "Enter a text.", "{body:?}");
        }
    }

    #[test]
    fn a_text_has_at_most_100000_characters_and_500_lines() {
        let lines = |count: usize| "é\n".repeat(count - 1) + "é";
        for (text, is_short) in [
            (String::new(), true),
            ("é".repeat(100_000), true),
            ("é".repeat(100_001), false),
            (lines(500), true),
            (lines(500) + "\n", false),
        ] {
            assert_eq!(fits(&text), is_short, "{} bytes", text.len());
            if !text.is_empty() {
                assert_eq!(check("name", &text).is_ok(), is_short, "{} bytes", text.len());
            }
        }
        // It is measured as it is saved.
        assert!(check("name", &lines(500).replace('\n', "\r\n")).is_ok());
    }

    #[test]
    fn the_first_line_is_the_first_one_with_text() {
        let first_line = |body: &str| {
            Snippet { id: String::new(), name: String::new(), body: body.to_string() }.first_line()
        };
        assert_eq!(first_line("\n \n  Dear\tAnn,  \nthanks"), "Dear Ann,");
        assert_eq!(first_line(&"é".repeat(200)), format!("{}…", "é".repeat(MAX_FIRST_LINE)));
        assert_eq!(first_line(" \n"), "");
    }
}
