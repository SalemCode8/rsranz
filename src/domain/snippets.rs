use super::notification::one_line;
use super::todos::clean_title;

/// A longer text would hold up a page for seconds.
const MAX_CHARS: usize = 100_000;
const MAX_LINES: usize = 500;
const MAX_FIRST_LINE: usize = 100;
const MAX_NAME: usize = 50;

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
        let reason = "The text is too long. 100,000 characters and 500 lines are the most.";
        return Err(reason.to_string());
    }
    Ok((name, body))
}

/// Whether a page can take the text at once.
pub fn fits(text: &str) -> bool {
    text.chars().count() <= MAX_CHARS && text.split('\n').count() <= MAX_LINES
}

#[derive(Debug, PartialEq)]
enum Part {
    Text(String),
    Date,
    Clipboard,
    Ask(String),
}

fn is_same(name: &str, other: &str) -> bool {
    name.to_lowercase() == other.to_lowercase()
}

/// The text of a snippet, with places such as `{{date}}` that are filled when it is inserted.
#[derive(Debug)]
pub struct Template(Vec<Part>);

impl Template {
    pub fn parse(body: &str) -> Self {
        // Words of many languages have signs that are no letters.
        let is_name = |ch: char| match ch {
            ' ' | '_' | '-' | '\'' => true,
            _ if ch.is_ascii() => ch.is_ascii_alphanumeric(),
            _ => !ch.is_control(),
        };
        let mut parts = Vec::new();
        let mut text = String::new();
        let mut rest = body;
        while let Some(start) = rest.find("{{") {
            let inside = &rest[start + 2..];
            let end = inside.find(|ch| !is_name(ch)).unwrap_or(inside.len());
            let name = inside[..end].trim();
            let is_short = (1..=MAX_NAME).contains(&name.chars().count());
            let Some(after) = inside[end..].strip_prefix("}}").filter(|_| is_short) else {
                // The next name can begin with the second brace.
                text.push_str(&rest[..=start]);
                rest = &rest[start + 1..];
                continue;
            };
            text.push_str(&rest[..start]);
            parts.push(Part::Text(std::mem::take(&mut text)));
            parts.push(match name.to_lowercase().as_str() {
                "date" => Part::Date,
                "clipboard" => Part::Clipboard,
                _ => Part::Ask(name.to_string()),
            });
            rest = after;
        }
        parts.push(Part::Text(text + rest));
        Self(parts)
    }

    pub fn uses_clipboard(&self) -> bool {
        self.0.contains(&Part::Clipboard)
    }

    /// The names that the user is asked for, each once.
    pub fn questions(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for part in &self.0 {
            match part {
                Part::Ask(name) if !names.iter().any(|known| is_same(known, name)) => {
                    names.push(name.clone());
                }
                _ => {}
            }
        }
        names
    }

    /// `answers` are names and what the user wrote for them.
    pub fn fill(&self, date: &str, clipboard: &str, answers: &[(String, String)]) -> String {
        let answer_to = |name: &str| {
            let answer = answers.iter().find(|(asked, _)| is_same(asked, name));
            answer.map_or("", |(_, answer)| answer)
        };
        let filled = self.0.iter().map(|part| match part {
            Part::Text(text) => text,
            Part::Date => date,
            Part::Clipboard => clipboard,
            Part::Ask(name) => answer_to(name),
        });
        clean(&filled.collect::<String>())
    }
}

/// Sees `;;` at the start of a word. It keeps none of the text that the user types.
#[derive(Debug, Default)]
pub enum InlineTrigger {
    #[default]
    WordStart,
    Semicolon,
    InWord,
}

impl InlineTrigger {
    /// Returns whether this was the second semicolon.
    pub fn typed(&mut self, text: &str) -> bool {
        let Some(last) = text.chars().last() else {
            return false;
        };
        let is_hit = matches!(self, Self::Semicolon) && text == ";";
        *self = match self {
            Self::WordStart if text == ";" => Self::Semicolon,
            _ if is_hit || last.is_whitespace() => Self::WordStart,
            _ => Self::InWord,
        };
        is_hit
    }

    /// The cursor may be somewhere else now.
    pub fn interrupted(&mut self) {
        *self = Self::WordStart;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(body: &str, answers: &[(&str, &str)]) -> String {
        let answers: Vec<(String, String)> =
            answers.iter().map(|(name, answer)| (name.to_string(), answer.to_string())).collect();
        Template::parse(body).fill("12/27/26", "copied", &answers)
    }

    #[test]
    fn the_date_and_the_clipboard_fill_themselves_in() {
        assert_eq!(fill("On {{date}}: {{clipboard}}.", &[]), "On 12/27/26: copied.");
        assert_eq!(fill("{{ Date }}{{CLIPBOARD}}{{date}}", &[]), "12/27/26copied12/27/26");
        for (body, uses_clipboard) in [
            ("{{ Clipboard }}", true),
            ("{{date}} {{name}}", false),
            ("clipboard", false),
            ("", false),
        ] {
            assert_eq!(Template::parse(body).uses_clipboard(), uses_clipboard, "{body}");
        }
    }

    #[test]
    fn every_other_name_is_asked_once_in_the_order_of_the_text() {
        let body = "Dear {{first name}}, {{date}} {{اسم}} {{ First Name }} {{order-no_2}} {{clipboard}}";
        assert_eq!(Template::parse(body).questions(), ["first name", "اسم", "order-no_2"]);
        let answers = [("first name", "Ann"), ("اسم", "مريم"), ("order-no_2", "7 👋")];
        assert_eq!(fill(body, &answers), "Dear Ann, 12/27/26 مريم Ann 7 👋 copied");
        assert_eq!(fill("<{{name}}>", &[("name", "")]), "<>");
        assert_eq!(Template::parse("no names").questions(), Vec::<String>::new());
    }

    #[test]
    fn a_name_can_be_written_in_any_language() {
        for name in [
            "नाम", "ग्राहक", "ชื่อ", "preno\u{301}m", "customer's name", "l’adresse", "نام\u{200c}ها", "👋🏽",
        ] {
            let body = format!("a {{{{ {name} }}}} b");
            assert_eq!(Template::parse(&body).questions(), [name]);
            assert_eq!(fill(&body, &[(name, "Ann")]), "a Ann b");
        }
    }

    #[test]
    fn what_is_no_name_stays_as_it_is() {
        for body in [
            "{{}}", "{{ }}", "{{name", "{{name}", "{name}}", "{{ user.name }}", "{{#if}}",
            "{{a\nb}}", "{{", "}}", "{ {name}}", "{{name} }", "{{{{", "👋{{👋.}}",
            "{{/if}}", "{{a|b}}", "{{a\u{85}b}}",
        ] {
            assert_eq!(Template::parse(body).questions(), Vec::<String>::new(), "{body}");
            assert_eq!(fill(body, &[]), body);
        }
        let (name, too_long) = ("n".repeat(MAX_NAME), "n".repeat(MAX_NAME + 1));
        assert_eq!(Template::parse(&format!("{{{{{name}}}}}")).questions(), [name]);
        assert_eq!(Template::parse(&format!("{{{{{too_long}}}}}")).questions(), Vec::<String>::new());
        assert_eq!(fill("{{{name}}} {{a {{name}}", &[("name", "Ann")]), "{Ann} {{a Ann");
    }

    #[test]
    fn what_is_filled_in_is_only_text() {
        let template = Template::parse("{{clipboard}} {{name}}");
        let answers = [("name".to_string(), "{{clipboard}}".to_string())];
        assert_eq!(template.fill("", "{{name}} {{date}}", &answers), "{{name}} {{date}} {{clipboard}}");
    }

    #[test]
    fn the_filled_text_has_plain_line_breaks_and_no_nul() {
        let template = Template::parse("a\r\n{{clipboard}}\n{{name}}");
        let answers = [("name".to_string(), "\0x\r\ny".to_string())];
        assert_eq!(template.fill("", "1\r\n2\r3\0", &answers), "a\n1\n2\n3\nx\ny");
    }

    #[test]
    fn a_long_text_of_braces_is_read_at_once() {
        for body in ["{".repeat(MAX_CHARS), "{{a".repeat(MAX_CHARS / 3)] {
            assert_eq!(fill(&body, &[]), body);
        }
    }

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

    /// What is typed, one string for each input. `None` is a click or a key without a character.
    fn hits(inputs: &[Option<&str>]) -> Vec<bool> {
        let mut trigger = InlineTrigger::default();
        let hit = |input: &Option<&str>| match input {
            Some(text) => trigger.typed(text),
            None => {
                trigger.interrupted();
                false
            }
        };
        inputs.iter().map(hit).collect()
    }

    #[test]
    fn two_semicolons_at_the_start_of_a_word_open_the_list() {
        for (typed, is_hit) in [
            (";;", true),
            ("hey ;;", true),
            ("مرحبا ;;", true),
            ("a\u{a0};;", true),
            ("for(;;", false),
            ("hey;;", false),
            ("a;b;", false),
            ("; ;", false),
            (";a;", false),
            (";", false),
            ("،،", false),
        ] {
            let inputs: Vec<String> = typed.chars().map(String::from).collect();
            let inputs: Vec<_> = inputs.iter().map(|input| Some(input.as_str())).collect();
            let hits = hits(&inputs);
            assert_eq!(hits.last(), Some(&is_hit), "{typed:?}");
            assert!(!hits[..hits.len() - 1].contains(&true), "{typed:?}");
        }
    }

    #[test]
    fn a_click_or_another_key_between_the_semicolons_counts() {
        let semicolon = Some(";");
        assert_eq!(hits(&[semicolon, None, semicolon]), [false; 3]);
        assert_eq!(hits(&[semicolon, None, semicolon, semicolon]), [false, false, false, true]);
        assert_eq!(hits(&[Some("a"), None, semicolon, semicolon]), [false, false, false, true]);
    }

    #[test]
    fn only_single_semicolons_open_the_list() {
        // The app puts its own texts into the page in one piece.
        let semicolon = Some(";");
        assert_eq!(hits(&[Some(";;")]), [false]);
        assert_eq!(hits(&[Some(";;"), semicolon, semicolon]), [false; 3]);
        assert_eq!(hits(&[semicolon, Some(";;")]), [false; 2]);
        assert_eq!(hits(&[Some("你好 "), semicolon, semicolon]), [false, false, true]);
        // An input method can send nothing.
        assert_eq!(hits(&[semicolon, Some(""), semicolon]), [false, false, true]);
    }

    #[test]
    fn after_a_hit_the_trigger_starts_afresh() {
        assert_eq!(hits(&[Some(";"); 5]), [false, true, false, true, false]);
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
