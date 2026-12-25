const MAX_TITLE: usize = 100;
const MAX_BODY: usize = 200;

/// The text of a desktop notification from what a page sent, which can be anything. `markup` is
/// whether the desktop says that it reads tags.
pub fn page_text(title: &str, body: &str, markup: bool) -> String {
    let lines = [one_line(title, MAX_TITLE), one_line(body, MAX_BODY)];
    let text = lines.into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");
    if markup {
        text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    } else {
        // Some desktops read tags without saying so, so there must be none even here.
        text.replace('<', "‹")
    }
}

pub(super) fn one_line(raw: &str, max: usize) -> String {
    let words = raw.split(|c: char| c.is_whitespace() || c.is_control());
    let line = words.filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_text_never_contains_a_tag() {
        let (title, body) = ("<b>Ann</b>", "a & b &lt; <a href='x'>c</a>");
        assert_eq!(
            page_text(title, body, true),
            "&lt;b&gt;Ann&lt;/b&gt;\na &amp; b &amp;lt; &lt;a href='x'&gt;c&lt;/a&gt;"
        );
        assert_eq!(page_text(title, body, false), "‹b>Ann‹/b>\na & b &lt; ‹a href='x'>c‹/a>");
    }

    #[test]
    fn page_text_keeps_title_and_body_to_one_line_each() {
        assert_eq!(page_text("a\n\n b\u{7}", " c\r\nd\te ", false), "a b\nc d e");
        assert_eq!(page_text("a", " \n ", false), "a");
        assert_eq!(page_text("", "b", false), "b");
    }

    #[test]
    fn page_text_is_shortened_before_it_is_escaped() {
        let text = page_text(&"&".repeat(5_000), &"é".repeat(5_000), true);
        let (title, body) = text.split_once('\n').unwrap();
        assert_eq!(title, format!("{}…", "&amp;".repeat(MAX_TITLE)));
        assert_eq!(body, format!("{}…", "é".repeat(MAX_BODY)));
        assert_eq!(page_text(&"x".repeat(MAX_TITLE), "", true), "x".repeat(MAX_TITLE));
    }
}
