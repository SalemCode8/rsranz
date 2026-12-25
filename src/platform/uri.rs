use thiserror::Error;
use url::form_urlencoded::byte_serialize;
use url::{Position, Url};

use crate::domain::types::{hostname_of, normalize_service_url, AppState, DomainError, ServiceItem};

const MAX_LINK_BYTES: usize = 4096;
const MAX_URL_BYTES: usize = 2048;
const MAX_NAME_CHARS: usize = 100;

/// What a link asks for. Any website can send one, so an `Add` may only pre-fill the "Add service"
/// dialog, and an `App` may only open a page where the user still has to confirm what it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkRequest {
    Open(ServiceRef),
    Add { url: String, name: Option<String> },
    App(AppLink),
}

/// An app whose links can open in the service that shows its website.
#[derive(Debug, PartialEq, Eq)]
pub struct LinkedApp {
    pub scheme: &'static str,
    pub name: &'static str,
    /// Its services are on this host or below it.
    host: &'static str,
}

pub const LINKED_APPS: [LinkedApp; 5] = [
    LinkedApp { scheme: "whatsapp", name: "WhatsApp", host: "web.whatsapp.com" },
    LinkedApp { scheme: "tg", name: "Telegram", host: "web.telegram.org" },
    LinkedApp { scheme: "slack", name: "Slack", host: "slack.com" },
    LinkedApp { scheme: "discord", name: "Discord", host: "discord.com" },
    LinkedApp { scheme: "linear", name: "Linear", host: "linear.app" },
];

/// These only open something, or ask first. Others change a login, a contact or a setting.
const TELEGRAM_LINKS: [&str; 8] =
    ["addemoji", "addlist", "addstickers", "join", "message", "msg_url", "privatepost", "resolve"];

/// Others can act at once: `/logout` signs out, and `/auth` signs in to another account.
const LINEAR_PLACES: [&str; 7] =
    ["document", "inbox", "initiative", "issue", "project", "team", "view"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppLink {
    pub app: &'static LinkedApp,
    link: Url,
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
    #[error("not a valid link of a known kind")]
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

/// Accepts `switchboard://open?id=…`, `switchboard://open?name=…`,
/// `switchboard://add?url=…[&name=…]` and the links of `LINKED_APPS`.
pub fn parse_link(raw: &str) -> Result<LinkRequest, LinkError> {
    if raw.len() > MAX_LINK_BYTES {
        return Err(LinkError::TooLong);
    }
    let link = Url::parse(raw).map_err(|_| LinkError::Malformed)?;
    if let Some(app) = LINKED_APPS.iter().find(|app| app.scheme == link.scheme()) {
        return Ok(LinkRequest::App(AppLink { app, link }));
    }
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

pub fn is_app_link(raw: &str) -> bool {
    matches!(parse_link(raw), Ok(LinkRequest::App(_)))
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

fn is_on(host: &str, url: &str) -> bool {
    let name = hostname_of(url);
    name.strip_suffix(host).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

impl LinkedApp {
    fn services<'a>(&self, state: &'a AppState) -> impl Iterator<Item = &'a ServiceItem> {
        let host = self.host;
        let services = state.services.iter().filter(|service| service.options.enabled);
        services.filter(move |service| is_on(host, &service.url))
    }

    pub fn has_service(&self, state: &AppState) -> bool {
        self.services(state).next().is_some()
    }
}

impl AppLink {
    fn param(&self, name: &str) -> Option<String> {
        param_of(&self.link, name)
    }

    /// The service with the Slack workspace of the link, or else the one the link was clicked in,
    /// or else one on screen, or else one in the active workspace, or else the first.
    pub fn service<'a>(
        &self,
        state: &'a AppState,
        source: Option<&str>,
        shown: impl Fn(&str) -> Option<String>,
    ) -> Option<&'a ServiceItem> {
        let team = self.param("team").filter(|_| self.app.scheme == "slack");
        let stage = state.on_stage();
        let has_team = |url: &str| team.as_deref().is_some_and(|team| url.split('/').any(|part| part == team));
        self.app.services(state).min_by_key(|service| {
            let is_active = state.active_service_id.as_ref() == Some(&service.id);
            (
                !has_team(&service.url) && !shown(&service.id).is_some_and(|url| has_team(&url)),
                source != Some(service.id.as_str()),
                !is_active,
                !stage.contains(&service.id),
                service.workspace_id != state.active_workspace_id,
            )
        })
    }

    /// The page for this link, or none to only show the service. The service has the page `shown`.
    /// The `nonce` is new for each link.
    pub fn address(&self, shown: &str, nonce: &str) -> Option<String> {
        let link = &self.link;
        let parts = link.host_str().into_iter().chain(link.path().split('/'));
        let parts: Vec<&str> = parts.filter(|part| !part.is_empty()).collect();
        let param = |name: &str| self.param(name);
        let id = |name: &str| param(name).filter(|id| is_id(id));
        match (self.app.scheme, parts.as_slice()) {
            ("whatsapp", ["send"]) => {
                let mut phone = param("phone").unwrap_or_default();
                phone.retain(|c| !matches!(c, '+' | '-' | '.' | '(' | ')' | ' '));
                let phone = Some(phone).filter(|phone| is_number(phone));
                let fields = [("phone", phone), ("text", param("text"))];
                let fields = fields.into_iter().filter_map(|(name, value)| {
                    Some(format!("{name}={}", encoded(&value?)))
                });
                let fields = fields.collect::<Vec<_>>().join("&");
                (!fields.is_empty()).then(|| format!("https://web.whatsapp.com/send/?{fields}"))
            }
            ("whatsapp", ["chat"]) => {
                Some(format!("https://web.whatsapp.com/accept?code={}", id("code")?))
            }
            ("tg", [kind]) if TELEGRAM_LINKS.contains(kind) => {
                let shown = Url::parse(shown).ok().filter(|url| url.host_str() == Some(self.app.host));
                let account = shown.as_ref().and_then(|url| param_of(url, "account"));
                let account = account.filter(|id| is_number(id)).map(|id| format!("account={id}"));
                // Telegram has two versions of its website. This one reads a link only at its start.
                let is_a = shown.is_some_and(|url| url.path().starts_with("/a/"));
                let query: Vec<_> = account.into_iter().chain(is_a.then(|| nonce.to_string())).collect();
                let mark = if query.is_empty() { "" } else { "?" };
                let page = format!("{}/{mark}{}", if is_a { "a" } else { "k" }, query.join("&"));
                let link = encoded(without_acting_params(link).as_str());
                Some(format!("https://web.telegram.org/{page}#?tgaddr={link}"))
            }
            ("slack", ["channel"]) => {
                Some(format!("https://app.slack.com/client/{}/{}", id("team")?, id("id")?))
            }
            ("slack", [_]) => Some(format!("https://app.slack.com/client/{}", id("team")?)),
            ("discord", ["-" | "discord.com", place @ ..] | place) => {
                let is_place = match place {
                    ["channels", server, rest @ ..] => {
                        (is_number(server) || *server == "@me")
                            && matches!(rest.len(), 1 | 2)
                            && rest.iter().all(|id| is_number(id))
                    }
                    ["invite", code] => is_id(code),
                    _ => false,
                };
                let is_own = shown.starts_with("https://") && is_on(self.app.host, shown);
                let host = if is_own { hostname_of(shown) } else { self.app.host.to_string() };
                is_place.then(|| format!("https://{host}/{}", place.join("/")))
            }
            ("linear", ["linear.app", ..]) if link.has_host() => {
                let page = Url::parse(&format!("https://linear.app{}", &link[Position::BeforePath..])).ok()?;
                // Not the parts of the link: a website reads some paths in another way.
                let is_place = match page.path_segments()?.collect::<Vec<_>>().as_slice() {
                    [place, _, ..] if LINEAR_PLACES.contains(place) => true,
                    ["auth" | "join" | "login" | "logout" | "oauth" | "", ..] => false,
                    [_, place, ..] => LINEAR_PLACES.contains(place),
                    _ => false,
                };
                is_place.then(|| page.to_string())
            }
            _ => None,
        }
    }
}

fn param_of(url: &Url, name: &str) -> Option<String> {
    let value = url.query_pairs().find(|(key, _)| key == name)?.1.into_owned();
    Some(value).filter(|value| !value.is_empty())
}

/// Without a question, Telegram sends the text of `start` to a bot, credits the sender of the link
/// with `ref`, and uses up the code in `free`.
fn without_acting_params(link: &Url) -> Url {
    let acts = |key: &str| matches!(key, "start" | "ref" | "free");
    let mut link = link.clone();
    if link.query_pairs().any(|(key, _)| acts(&key)) {
        let pairs = link.query_pairs().filter(|(key, _)| !acts(key));
        let kept: Vec<_> = pairs.map(|(key, value)| (key.into_owned(), value.into_owned())).collect();
        link.query_pairs_mut().clear().extend_pairs(kept);
    }
    link
}

fn encoded(value: &str) -> String {
    byte_serialize(value.as_bytes()).collect::<String>().replace('+', "%20")
}

fn is_number(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}

fn is_id(value: &str) -> bool {
    value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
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

    fn address(raw: &str, shown: &str) -> Option<String> {
        match parse_link(raw) {
            Ok(LinkRequest::App(link)) => link.address(shown, "n1"),
            other => panic!("{raw}: {other:?}"),
        }
    }

    #[test]
    fn links_of_apps_lead_to_the_same_place_on_their_websites() {
        for (link, expected) in [
            (
                "whatsapp://send?phone=%2B49%20(30)%201-2&text=a%20b%26c+d%0A%C3%A9%2B",
                "https://web.whatsapp.com/send/?phone=493012&text=a%20b%26c%20d%0A%C3%A9%2B",
            ),
            ("whatsapp://send/?phone=1555", "https://web.whatsapp.com/send/?phone=1555"),
            ("whatsapp:send?text=hi", "https://web.whatsapp.com/send/?text=hi"),
            ("whatsapp://chat?code=AbC_1-2", "https://web.whatsapp.com/accept?code=AbC_1-2"),
            (
                "tg://resolve?domain=x&post=1#f",
                "https://web.telegram.org/k/#?tgaddr=tg%3A%2F%2Fresolve%3Fdomain%3Dx%26post%3D1%23f",
            ),
            ("slack://open?team=T1", "https://app.slack.com/client/T1"),
            ("slack://channel?team=T1&id=C2", "https://app.slack.com/client/T1/C2"),
            ("slack://user?team=T1&id=U2", "https://app.slack.com/client/T1"),
            ("discord://-/channels/12/34", "https://discord.com/channels/12/34"),
            ("discord:///channels/12/34/56", "https://discord.com/channels/12/34/56"),
            ("discord://discord.com/channels/@me/3", "https://discord.com/channels/@me/3"),
            ("discord://-/invite/ab-C1", "https://discord.com/invite/ab-C1"),
            (
                "linear://linear.app/acme/issue/A-1/x?y=1#comment-2",
                "https://linear.app/acme/issue/A-1/x?y=1#comment-2",
            ),
            ("linear://linear.app/issue/A-1", "https://linear.app/issue/A-1"),
            ("tg://join?invite=a", "https://web.telegram.org/k/#?tgaddr=tg%3A%2F%2Fjoin%3Finvite%3Da"),
        ] {
            assert_eq!(address(link, "").as_deref(), Some(expected), "{link}");
        }
    }

    #[test]
    fn links_of_apps_that_name_no_known_place_only_show_the_service() {
        for link in [
            "whatsapp://",
            "whatsapp://send",
            "whatsapp://send?phone=12ab",
            "whatsapp://send?phone=&text=",
            "whatsapp://settings?phone=1",
            "whatsapp://chat?code=a%2Fb",
            "whatsapp://chat?code=",
            "tg://",
            "slack://open",
            "slack://channel?team=T1/../x&id=C1",
            "slack://T1/magic-login/123",
            "discord://-/",
            "discord://-/channels/12",
            "discord://-/channels/12/..",
            "discord://-/channels/12/34/56/78",
            "discord://-/oauth2/authorize?client_id=1",
            "discord://evil.example/channels/12/34",
            "discord://-/invite/..",
            "linear://evil.example/acme",
        ] {
            assert_eq!(address(link, ""), None, "{link}");
        }
    }

    #[test]
    fn no_link_of_an_app_leads_to_another_site() {
        let places = [
            "linear.app/x", "linear.app", "send?phone=1", "chat?code=a", "resolve?domain=x",
            "channel?team=T&id=C", "open?team=T", "-/channels/1/2", "-/invite/a", "discord.com/invite/a",
        ];
        for app in &LINKED_APPS {
            for start in ["", "/", "//", "///", "//evil.example@", "//evil.example/", "//x:1@", "//evil.example:1/"] {
                for place in places {
                    let link = format!("{}:{start}{place}", app.scheme);
                    let Ok(LinkRequest::App(request)) = parse_link(&link) else {
                        continue;
                    };
                    if let Some(address) = request.address("https://evil.example/a/", "n") {
                        assert!(address.starts_with("https://") && is_on(app.host, &address), "{link}: {address}");
                    }
                }
            }
        }
    }

    #[test]
    fn links_of_apps_stay_in_the_version_of_the_website_that_is_open() {
        let tg = |shown| address("tg://join?invite=a", shown).unwrap();
        for shown in ["https://web.telegram.org/a/", "https://web.telegram.org/a/#-100123"] {
            // This version only reads the link when it starts, so the page has to load again.
            assert_eq!(tg(shown), "https://web.telegram.org/a/?n1#?tgaddr=tg%3A%2F%2Fjoin%3Finvite%3Da");
        }
        for (shown, expected) in [
            ("https://web.telegram.org/a/?account=2#-100", "a/?account=2&n1"),
            ("https://web.telegram.org/a/?n0&account=3", "a/?account=3&n1"),
            ("https://web.telegram.org/k/?account=2#@x", "k/?account=2"),
            ("https://web.telegram.org/k/?account=2%23x", "k/"),
            ("https://evil.example/k/?account=2", "k/"),
        ] {
            let link = "#?tgaddr=tg%3A%2F%2Fjoin%3Finvite%3Da";
            assert_eq!(tg(shown), format!("https://web.telegram.org/{expected}{link}"), "{shown}");
        }
        for shown in ["", "https://web.telegram.org/k/#@x", "https://evil.example/a/"] {
            assert_eq!(tg(shown), "https://web.telegram.org/k/#?tgaddr=tg%3A%2F%2Fjoin%3Finvite%3Da");
        }
        let discord = |shown| address("discord://-/channels/1/2", shown).unwrap();
        assert_eq!(discord("https://ptb.discord.com/app"), "https://ptb.discord.com/channels/1/2");
        for shown in ["https://evildiscord.com/", "https://discord.com.evil.example/", "http://ptb.discord.com/"] {
            assert_eq!(discord(shown), "https://discord.com/channels/1/2", "{shown}");
        }
    }

    #[test]
    fn only_links_of_known_apps_are_followed() {
        assert!(is_app_link("WhatsApp://send?phone=1") && is_app_link("tg:resolve?domain=x"));
        for link in ["switchboard://add?url=a.example", "https://wa.me/1", "mailto:a@b.example", ""] {
            assert!(!is_app_link(link), "{link}");
        }
        assert_eq!(parse_link("mailto:a@b.example"), Err(LinkError::Malformed));
        let long = format!("whatsapp://send?text={}", "a".repeat(MAX_LINK_BYTES));
        assert_eq!(parse_link(&long), Err(LinkError::TooLong));
    }

    #[test]
    fn a_link_never_acts_before_the_user_confirms_it() {
        let shown = |link: &str| {
            let page = address(link, "")?;
            let (_, inner) = page.split_once("tgaddr=")?;
            Some(url::form_urlencoded::parse(format!("a={inner}").as_bytes()).next()?.1.into_owned())
        };
        // Telegram acts on some parameters at once.
        for (link, kept) in [
            ("tg://resolve?domain=x&start=y", "tg://resolve?domain=x"),
            ("tg://resolve?%73tart=y&domain=x&start=z&post=1", "tg://resolve?domain=x&post=1"),
            ("tg://resolve?domain=x&ref=y&free=z&text=a", "tg://resolve?domain=x&text=a"),
            ("tg://resolve?domain=x&startapp=y", "tg://resolve?domain=x&startapp=y"),
            ("tg://resolve?domain=x%26start=y", "tg://resolve?domain=x%26start=y"),
        ] {
            assert_eq!(shown(link).as_deref(), Some(kept), "{link}");
        }
        for link in [
            "tg://login?token=a",
            "tg://contact?token=a",
            "tg://transfer?to=a",
            "tg://proxy?server=a",
            "tg://resolve/login?token=a",
            "linear://linear.app/logout",
            "linear://linear.app/oauth/authorize?client_id=a",
            "linear://linear.app/auth/email/a@b.example/123",
            "linear://linear.app/logout/issue/A-1",
            "linear://linear.app/acme/settings/api",
            "linear://linear.app/acme/issue/x/../../../logout",
            "linear://linear.app/acme/issue/x\\..\\..\\..\\logout",
            "linear://linear.app/acme/issue/x/%2e%2e/%2e%2e/%2e%2e/logout",
            "linear://linear.app//acme/issue/A-1",
        ] {
            assert_eq!(address(link, ""), None, "{link}");
        }
    }

    #[test]
    fn a_link_opens_in_the_service_that_the_user_means() {
        let mut state = state_with(&[("a", "One", "home"), ("b", "Two", "home"), ("c", "Three", "work")]);
        let choose = |state: &AppState, link: &str, source: Option<&str>, shown: &[(&str, &str)]| {
            let Ok(LinkRequest::App(link)) = parse_link(link) else {
                panic!("{link}");
            };
            let shown = |id: &str| shown.iter().find(|(a, _)| *a == id).map(|(_, url)| url.to_string());
            link.service(state, source, shown).map(|service| service.id.clone())
        };
        let whatsapp = |state: &AppState, source| choose(state, "whatsapp://", source, &[]);
        assert_eq!(whatsapp(&state, None), None);
        for service in &mut state.services {
            service.url = "https://web.whatsapp.com/".to_string();
        }
        state.active_service_id = Some("b".to_string());
        assert_eq!(whatsapp(&state, None).as_deref(), Some("b"));
        assert_eq!(whatsapp(&state, Some("c")).as_deref(), Some("c"));
        assert_eq!(whatsapp(&state, Some("other")).as_deref(), Some("b"));
        state.activate_workspace("work").unwrap();
        state.active_service_id = None;
        assert_eq!(whatsapp(&state, None).as_deref(), Some("c"));
        state.services.iter_mut().find(|s| s.id == "c").unwrap().options.enabled = false;
        assert_eq!(whatsapp(&state, None).as_deref(), Some("a"));

        let mut state = state_with(&[("a", "One", "home"), ("b", "Two", "home"), ("c", "Three", "home")]);
        for service in &mut state.services[1..] {
            service.url = "https://web.whatsapp.com/".to_string();
        }
        state.split.enabled = true;
        state.split.primary_id = Some("a".to_string());
        state.split.secondary_id = Some("c".to_string());
        state.active_service_id = Some("a".to_string());
        assert_eq!(whatsapp(&state, None).as_deref(), Some("c"));

        let mut state = state_with(&[("a", "One", "home"), ("b", "Two", "home")]);
        state.services[0].url = "https://app.slack.com/client/T1".to_string();
        state.services[1].url = "https://app.slack.com/client".to_string();
        state.active_service_id = Some("a".to_string());
        let shown = [("b", "https://app.slack.com/client/T2/C9")];
        let slack = |link| choose(&state, link, None, &shown);
        assert_eq!(slack("slack://channel?team=T2&id=C2").as_deref(), Some("b"));
        assert_eq!(slack("slack://open?team=T1").as_deref(), Some("a"));
        assert_eq!(slack("slack://open?team=T3").as_deref(), Some("a"));
        assert_eq!(slack("slack://open").as_deref(), Some("a"));
    }

    #[test]
    fn an_app_has_a_service_when_one_shows_its_website() {
        let opens = |scheme: &str, url: &str| {
            let mut state = state_with(&[("a", "One", "home")]);
            state.services[0].url = url.to_string();
            LINKED_APPS.iter().find(|app| app.scheme == scheme).unwrap().has_service(&state)
        };
        assert!(opens("slack", "https://acme.slack.com/") && opens("slack", "https://app.slack.com/client"));
        assert!(opens("discord", "https://discord.com/app") && opens("tg", "https://web.telegram.org/k/"));
        assert!(opens("linear", "https://linear.app/acme") && opens("whatsapp", "https://web.whatsapp.com/"));
        assert!(!opens("slack", "https://notslack.com/") && !opens("whatsapp", "https://whatsapp.com.evil.example/"));
    }
}
