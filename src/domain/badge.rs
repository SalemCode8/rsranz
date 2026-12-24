use super::types::BadgeCounts;

fn parse_wrapped_leading_count(title: &str) -> Option<u32> {
    let trimmed = title.trim_start();
    let (open, close) = match trimmed.chars().next()? {
        '(' => ('(', ')'),
        '[' => ('[', ']'),
        _ => return None,
    };
    let rest = &trimmed[open.len_utf8()..];
    let end = rest.find(close)?;
    let inside = rest[..end].trim_end_matches('+');
    if !inside.is_empty() && inside.chars().all(|c| c.is_ascii_digit()) {
        return inside.parse::<u32>().ok();
    }
    None
}

fn parse_wrapped_trailing_count(title: &str) -> Option<u32> {
    let trimmed = title.trim_end();
    let (open, close) = match trimmed.chars().next_back()? {
        ')' => ('(', ')'),
        ']' => ('[', ']'),
        _ => return None,
    };
    let without_close = &trimmed[..trimmed.len() - close.len_utf8()];
    let start = without_close.rfind(open)?;
    let inside = without_close[start + open.len_utf8()..].trim_end_matches('+');
    if !inside.is_empty() && inside.chars().all(|c| c.is_ascii_digit()) {
        return inside.parse::<u32>().ok();
    }
    None
}

fn has_indirect_marker(title: &str) -> bool {
    const MARKERS: &[char] = &['•', '*', '·', '●'];
    let mut chars = title.chars();
    if let (Some(first), Some(second)) = (chars.next(), chars.next()) {
        if MARKERS.contains(&first) && second.is_whitespace() {
            return true;
        }
    }
    let mut rev = title.chars().rev();
    if let (Some(last), Some(prev)) = (rev.next(), rev.next()) {
        if MARKERS.contains(&last) && prev.is_whitespace() {
            return true;
        }
    }
    false
}

pub fn parse_title_badge(title: &str) -> BadgeCounts {
    if let Some(direct) =
        parse_wrapped_leading_count(title).or_else(|| parse_wrapped_trailing_count(title))
    {
        return BadgeCounts {
            direct: direct.min(9999),
            indirect: false,
        };
    }
    BadgeCounts {
        direct: 0,
        indirect: has_indirect_marker(title),
    }
}

pub fn total_badge(badges: impl IntoIterator<Item = BadgeCounts>) -> BadgeCounts {
    badges
        .into_iter()
        .fold(BadgeCounts::default(), |total, badge| BadgeCounts {
            direct: total.direct.saturating_add(badge.direct),
            indirect: total.indirect || badge.indirect,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_title_badge_reads_leading_parentheses_count() {
        assert_eq!(
            parse_title_badge("(3) Slack"),
            BadgeCounts {
                direct: 3,
                indirect: false
            }
        );
    }

    #[test]
    fn parse_title_badge_reads_trailing_count() {
        assert_eq!(
            parse_title_badge("Inbox - Gmail (12)"),
            BadgeCounts {
                direct: 12,
                indirect: false
            }
        );
    }

    #[test]
    fn parse_title_badge_reads_bracketed_plus_count() {
        assert_eq!(
            parse_title_badge("[99+] Discord"),
            BadgeCounts {
                direct: 99,
                indirect: false
            }
        );
    }

    #[test]
    fn parse_title_badge_reads_indirect_bullet() {
        assert_eq!(
            parse_title_badge("• general - Slack"),
            BadgeCounts {
                direct: 0,
                indirect: true
            }
        );
    }

    #[test]
    fn parse_title_badge_ignores_plain_titles() {
        assert_eq!(
            parse_title_badge("GitHub"),
            BadgeCounts {
                direct: 0,
                indirect: false
            }
        );
    }

    #[test]
    fn total_badge_adds_counts_without_overflow_and_keeps_any_activity() {
        let badge = |direct, indirect| BadgeCounts { direct, indirect };
        assert_eq!(total_badge([]), badge(0, false));
        assert_eq!(
            total_badge([badge(3, false), badge(0, true), badge(4, false)]),
            badge(7, true)
        );
        assert_eq!(
            total_badge([badge(u32::MAX, false), badge(2, false)]),
            badge(u32::MAX, false)
        );
    }
}
