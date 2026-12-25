use thiserror::Error;
use url::Url;

use crate::domain::types::{normalize_service_url, AppState, DomainError, ServiceItem};

const MAX_LINK_BYTES: usize = 4096;
const MAX_URL_BYTES: usize = 2048;
const MAX_NAME_CHARS: usize = 100;

/// What a `switchboard://` link asks for. Any website can send one, so an `Add` may only
/// pre-fill the "Add service" dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkRequest {
    Open(ServiceRef),
    Add { url: String, name: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceRef {
    Id(String),
    Name(String),
}

/// Messages never repeat the link, so they are safe to log.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum LinkError {
    #[error("the link is too long")]
    TooLong,
    #[error("not a valid switchboard:// link")]
    Malformed,
    #[error("unknown link action")]
    UnknownAction,
    #[error("unknown or repeated link parameter")]
    BadParameter,
    #[error("a required link parameter is missing or empty")]
    MissingParameter,
    #[error("the service address contains a user name or password")]
    CredentialsInUrl,
    #[error(transparent)]
    Target(#[from] DomainError),
}

/// Accepts `switchboard://open?id=…`, `switchboard://open?name=…` and
/// `switchboard://add?url=…[&name=…]`.
pub fn parse_link(raw: &str) -> Result<LinkRequest, LinkError> {
    if raw.len() > MAX_LINK_BYTES {
        return Err(LinkError::TooLong);
    }
    let link = Url::parse(raw).map_err(|_| LinkError::Malformed)?;
    if link.scheme() != "switchboard" {
        return Err(LinkError::Malformed);
    }
    if !link.username().is_empty()
        || link.password().is_some()
        || link.port().is_some()
        || link.fragment().is_some()
        || !matches!(link.path(), "" | "/")
    {
        return Err(LinkError::UnknownAction);
    }
    match link.host_str() {
        Some("open") => match params(&link, ["id", "name"])? {
            [Some(id), None] => Ok(LinkRequest::Open(ServiceRef::Id(
                limited(id)?.ok_or(LinkError::MissingParameter)?,
            ))),
            [None, Some(name)] => Ok(LinkRequest::Open(ServiceRef::Name(
                limited(clean_name(&name))?.ok_or(LinkError::MissingParameter)?,
            ))),
            [None, None] => Err(LinkError::MissingParameter),
            [Some(_), Some(_)] => Err(LinkError::BadParameter),
        },
        Some("add") => {
            let [url, name] = params(&link, ["url", "name"])?;
            Ok(LinkRequest::Add {
                url: add_target(&url.ok_or(LinkError::MissingParameter)?)?,
                name: limited(name.map(|n| clean_name(&n)).unwrap_or_default())?,
            })
        }
        _ => Err(LinkError::UnknownAction),
    }
}

fn params<const N: usize>(link: &Url, allowed: [&str; N]) -> Result<[Option<String>; N], LinkError> {
    let mut values = std::array::from_fn(|_| None);
    for (key, value) in link.query_pairs() {
        let slot = allowed
            .iter()
            .position(|name| *name == key)
            .and_then(|index| values.get_mut(index))
            .ok_or(LinkError::BadParameter)?;
        if slot.replace(value.into_owned()).is_some() {
            return Err(LinkError::BadParameter);
        }
    }
    Ok(values)
}

fn limited(value: String) -> Result<Option<String>, LinkError> {
    if value.chars().count() > MAX_NAME_CHARS {
        return Err(LinkError::TooLong);
    }
    Ok(Some(value).filter(|v| !v.is_empty()))
}

fn clean_name(raw: &str) -> String {
    // Direction overrides are not control characters, but they can disguise a name.
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    raw.replace(hidden, "").trim().to_string()
}

fn add_target(raw: &str) -> Result<String, LinkError> {
    let target = normalize_service_url(raw)?;
    if target.len() > MAX_URL_BYTES {
        return Err(LinkError::TooLong);
    }
    let parsed = Url::parse(&target).map_err(|_| LinkError::Malformed)?;
    // "https://bank.example@evil.example" reads as the bank but opens the other host.
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(LinkError::CredentialsInUrl);
    }
    Ok(target)
}

impl ServiceRef {
    /// A name shared by several services means the one in the active workspace, then the first.
    pub fn resolve<'a>(&self, state: &'a AppState) -> Option<&'a ServiceItem> {
        let name = match self {
            Self::Id(id) => return state.services.iter().find(|s| s.id == *id),
            Self::Name(name) => name.to_lowercase(),
        };
        let named = |s: &&ServiceItem| s.name.to_lowercase() == name;
        let mut active = state.services_in_workspace(&state.active_workspace_id).into_iter();
        active.find(named).or_else(|| state.services.iter().find(named))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(url: &str, name: Option<&str>) -> Result<LinkRequest, LinkError> {
        Ok(LinkRequest::Add {
            url: url.to_string(),
            name: name.map(str::to_string),
        })
    }

    fn open_name(name: &str) -> Result<LinkRequest, LinkError> {
        Ok(LinkRequest::Open(ServiceRef::Name(name.to_string())))
    }

    #[test]
    fn parses_open_links() {
        assert_eq!(
            parse_link("switchboard://open?id=3f2a-77"),
            Ok(LinkRequest::Open(ServiceRef::Id("3f2a-77".to_string())))
        );
        assert_eq!(parse_link("switchboard://open?name=Team%20Chat"), open_name("Team Chat"));
        assert_eq!(parse_link("SWITCHBOARD://open/?name=Team+Chat"), open_name("Team Chat"));
    }

    #[test]
    fn parses_add_links() {
        assert_eq!(
            parse_link("switchboard://add?url=https%3A%2F%2Fa.example%2F%3Fx%3D1%26y%3D2%23f&name=A%26B"),
            add("https://a.example/?x=1&y=2#f", Some("A&B"))
        );
        assert_eq!(parse_link("switchboard://add?url=a.example"), add("https://a.example/", None));
        assert_eq!(parse_link("switchboard://add?url=a.example&name=%0A"), add("https://a.example/", None));
    }

    #[test]
    fn rejects_unsafe_add_targets() {
        for target in ["javascript:alert(1)", "file:///etc/passwd", "switchboard://add?url=x", "data:text/html,x"] {
            let encoded: String = url::form_urlencoded::byte_serialize(target.as_bytes()).collect();
            assert_eq!(
                parse_link(&format!("switchboard://add?url={encoded}")),
                Err(LinkError::Target(DomainError::DisallowedScheme)),
                "{target}"
            );
        }
        for target in ["https://bank.example@evil.example", "https://u:p@evil.example", "bank.example@evil.example"] {
            assert_eq!(
                parse_link(&format!("switchboard://add?url={target}")),
                Err(LinkError::CredentialsInUrl),
                "{target}"
            );
        }
    }

    #[test]
    fn rejects_everything_unknown() {
        let cases = [
            ("", LinkError::Malformed),
            ("switchboard", LinkError::Malformed),
            ("https://open?id=a", LinkError::Malformed),
            ("file:///etc/passwd", LinkError::Malformed),
            ("switchboard:", LinkError::UnknownAction),
            ("switchboard:open?id=a", LinkError::UnknownAction),
            ("switchboard:///open?id=a", LinkError::UnknownAction),
            ("switchboard://delete?id=a", LinkError::UnknownAction),
            ("switchboard://open/extra?id=a", LinkError::UnknownAction),
            ("switchboard://open:80?id=a", LinkError::UnknownAction),
            ("switchboard://user@open?id=a", LinkError::UnknownAction),
            ("switchboard://:pw@open?id=a", LinkError::UnknownAction),
            ("switchboard://open?id=a#frag", LinkError::UnknownAction),
            ("switchboard://open?id=a&id=b", LinkError::BadParameter),
            ("switchboard://open?id=a&x=b", LinkError::BadParameter),
            ("switchboard://open?id=a&name=b", LinkError::BadParameter),
            ("switchboard://open?url=a.example", LinkError::BadParameter),
            ("switchboard://add?url=a.example&id=a", LinkError::BadParameter),
            ("switchboard://add?url=a.example&custom_js=1", LinkError::BadParameter),
            ("switchboard://add?url=a.example&custom_css=1", LinkError::BadParameter),
            ("switchboard://add?url=a.example&user_agent=1", LinkError::BadParameter),
            ("switchboard://open", LinkError::MissingParameter),
            ("switchboard://open?id=", LinkError::MissingParameter),
            ("switchboard://open?name=%00%20", LinkError::MissingParameter),
            ("switchboard://add?name=a", LinkError::MissingParameter),
            ("switchboard://add?url=", LinkError::Target(DomainError::EmptyUrl)),
        ];
        for (raw, expected) in cases {
            assert_eq!(parse_link(raw), Err(expected), "{raw}");
        }
    }

    #[test]
    fn limits_lengths() {
        let link = |name: usize| format!("switchboard://open?name={}", "é".repeat(name));
        assert_eq!(parse_link(&link(MAX_NAME_CHARS)), open_name(&"é".repeat(MAX_NAME_CHARS)));
        assert_eq!(parse_link(&link(MAX_NAME_CHARS + 1)), Err(LinkError::TooLong));
        assert_eq!(parse_link(&link(MAX_LINK_BYTES)), Err(LinkError::TooLong));
        let id = "a".repeat(MAX_NAME_CHARS + 1);
        assert_eq!(parse_link(&format!("switchboard://open?id={id}")), Err(LinkError::TooLong));
        let path = "a".repeat(MAX_URL_BYTES);
        assert_eq!(
            parse_link(&format!("switchboard://add?url=a.example/{path}")),
            Err(LinkError::TooLong)
        );
    }

    #[test]
    fn names_lose_control_and_direction_characters() {
        assert_eq!(
            parse_link("switchboard://add?url=a.example&name=%20Ba%00nk%1B%0A%E2%80%AE%E2%81%A6%C2%85%20"),
            add("https://a.example/", Some("Bank"))
        );
        assert_eq!(parse_link("switchboard://open?name=%FF"), open_name("\u{fffd}"));
    }

    fn state_with(services: &[(&str, &str, &str)]) -> AppState {
        let mut ids = ["home", "work"].into_iter();
        let mut state = AppState::initial_with_id(|| ids.next().unwrap().to_string());
        state.create_workspace("Work", "", "", || "work".to_string()).unwrap();
        for (id, name, workspace) in services {
            state
                .create_service(name, "a.example", Some(workspace), "", "", false, || id.to_string())
                .unwrap();
        }
        state
    }

    fn resolve(state: &AppState, service: ServiceRef) -> Option<&str> {
        service.resolve(state).map(|s| s.id.as_str())
    }

    #[test]
    fn resolves_ids_exactly_and_names_ignoring_case() {
        let state = state_with(&[("a1", "Équipe Chat", "home"), ("b2", "a1", "home")]);
        assert_eq!(resolve(&state, ServiceRef::Id("a1".to_string())), Some("a1"));
        assert_eq!(resolve(&state, ServiceRef::Id("A1".to_string())), None);
        assert_eq!(resolve(&state, ServiceRef::Name("éQUIPE chat".to_string())), Some("a1"));
        assert_eq!(resolve(&state, ServiceRef::Name("equipe".to_string())), None);
    }

    #[test]
    fn shared_names_prefer_the_active_workspace_then_the_first() {
        let mut state = state_with(&[("a", "Mail", "home"), ("b", "Mail", "home"), ("c", "mail", "work")]);
        let mail = || ServiceRef::Name("MAIL".to_string());
        state.activate_workspace("work").unwrap();
        assert_eq!(resolve(&state, mail()), Some("c"));
        state.activate_workspace("home").unwrap();
        assert_eq!(resolve(&state, mail()), Some("a"));
        state.create_workspace("Empty", "", "", || "empty".to_string()).unwrap();
        assert_eq!(resolve(&state, mail()), Some("a"));
    }
}
