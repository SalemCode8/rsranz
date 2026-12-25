use std::net::Ipv4Addr;
use std::ops::Range;

use url::{Host, Position, Url};

use super::notification::one_line;
use super::types::{
    is_safe_external_url, normalize_service_url, AppState, BrowserTab, DomainError, SearchEngine,
};

/// Session folder of the tabs without a service. A loaded service never keeps this id.
pub const TABS_SESSION: &str = "browser-tabs";

const MAX_LABEL: usize = 100;
/// Pages can make addresses of any length. A longer one is shown cut off and is not saved.
const MAX_ADDRESS: usize = 4096;

impl SearchEngine {
    pub const ALL: [Self; 7] = [
        Self::DuckDuckGo,
        Self::Google,
        Self::Kagi,
        Self::Brave,
        Self::Startpage,
        Self::Ecosia,
        Self::Bing,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Google => "Google",
            Self::Kagi => "Kagi",
            Self::Brave => "Brave Search",
            Self::Startpage => "Startpage",
            Self::Ecosia => "Ecosia",
            Self::Bing => "Bing",
        }
    }

    fn search_url(self, query: &str) -> Result<String, DomainError> {
        let (page, name) = match self {
            Self::DuckDuckGo => ("https://duckduckgo.com/", "q"),
            Self::Google => ("https://www.google.com/search", "q"),
            Self::Kagi => ("https://kagi.com/search", "q"),
            Self::Brave => ("https://search.brave.com/search", "q"),
            Self::Startpage => ("https://www.startpage.com/sp/search", "query"),
            Self::Ecosia => ("https://www.ecosia.org/search", "q"),
            Self::Bing => ("https://www.bing.com/search", "q"),
        };
        Url::parse_with_params(page, [(name, query)])
            .map(String::from)
            .map_err(|_| DomainError::InvalidUrl)
    }
}

/// What to load for the text of an address bar: the address in it, or else a search for it.
pub fn address_to_open(input: &str, engine: SearchEngine) -> Result<String, DomainError> {
    let text = input.trim();
    if text.is_empty() {
        return Err(DomainError::EmptyUrl);
    }
    // A search would tell the search engine about local files, so these do nothing at all.
    if let Some((scheme, rest)) = text.split_once(':') {
        let refused = ["file", "data", "javascript"].iter().any(|s| scheme.eq_ignore_ascii_case(s));
        if refused && !rest.starts_with(char::is_whitespace) {
            return Err(DomainError::DisallowedScheme);
        }
    }
    match written_address(text).or_else(|| bare_address(text)) {
        Some(url) => Ok(url.into()),
        None => engine.search_url(text),
    }
}

fn written_address(text: &str) -> Option<Url> {
    let is_web = ["http://", "https://"]
        .iter()
        .any(|scheme| text.get(..scheme.len()).is_some_and(|s| s.eq_ignore_ascii_case(scheme)));
    Url::parse(text).ok().filter(|_| is_web)
}

/// An address without `https://`: a name with a dot, a name with a port, or an IP address.
fn bare_address(text: &str) -> Option<Url> {
    if text.contains(char::is_whitespace) {
        return None;
    }
    let mut url = Url::parse(&format!("https://{text}")).ok()?;
    // Mail addresses.
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let is_local = match url.host()? {
        // Any number is an IP address to a URL parser, but `3.14` is not one to people.
        Host::Ipv4(_) => {
            let end = text.find([':', '/', '?', '#']).unwrap_or(text.len());
            text[..end].parse::<Ipv4Addr>().ok()?;
            true
        }
        Host::Ipv6(_) => true,
        Host::Domain(name) => {
            let mut labels = name.strip_suffix('.').unwrap_or(name).split('.');
            let is_label = |label: &str| {
                !label.is_empty()
                    && label.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            };
            if !labels.clone().all(is_label) {
                return None;
            }
            let last = labels.next_back()?;
            let has_dot = labels.next().is_some();
            let is_local = last == "localhost" || !has_dot;
            let has_port = url[Position::AfterHost..Position::AfterPort].len() > 1;
            let is_ending = last.len() > 1 && !last.starts_with(|c: char| c.is_ascii_digit());
            if !(last == "localhost" || has_dot && is_ending || !has_dot && has_port) {
                return None;
            }
            is_local
        }
    };
    // Servers in the own network rarely have a certificate.
    if is_local {
        url.set_scheme("http").ok()?;
    }
    Some(url)
}

/// Whether both have the same scheme, host and port.
pub fn same_site(a: &str, b: &str) -> bool {
    is_safe_external_url(a)
        && is_safe_external_url(b)
        && matches!((Url::parse(a), Url::parse(b)), (Ok(a), Ok(b)) if a.origin() == b.origin())
}

/// Where the saved address of a service leads. Only the first load of a new view counts: the app
/// starts that one, so no page on screen and no click can name another site.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Landing {
    #[default]
    Unknown,
    Requested(String),
    Loading { saved: String, at: String },
    Reached { saved: String, landed: String },
}

impl Landing {
    pub fn started(&mut self, url: &str) {
        match self {
            Self::Requested(saved) if saved == url => {
                *self = Self::Loading { saved: url.to_string(), at: url.to_string() };
            }
            Self::Requested(_) | Self::Loading { .. } => *self = Self::Unknown,
            _ => {}
        }
    }

    pub fn redirected(&mut self, url: &str) {
        match self {
            // Anyone on the way could have chosen where it goes from there.
            Self::Loading { at, .. } if loses_encryption(at, url) => *self = Self::Unknown,
            Self::Loading { at, .. } => *at = url.to_string(),
            _ => {}
        }
    }

    pub fn committed(&mut self, url: &str) {
        if let Self::Loading { saved, .. } = self {
            *self = Self::Reached { saved: std::mem::take(saved), landed: url.to_string() };
        }
    }

    /// After a load that failed, WebKit shows a page of its own.
    pub fn finished(&mut self) {
        if matches!(self, Self::Loading { .. }) {
            *self = Self::Unknown;
        }
    }

    /// The address to offer instead of the saved one, for a link to the site where that one leads.
    pub fn new_address(&self, saved: &str, link: &str) -> Option<String> {
        let landed = match self {
            Self::Reached { saved: from, landed } if from == saved => landed,
            _ => return None,
        };
        let is_offered = landed.len() < MAX_ADDRESS
            && same_site(landed, link)
            && !same_site(landed, saved)
            && !loses_encryption(saved, landed);
        let mut url = Url::parse(landed).ok().filter(|url| is_offered && !names_an_address(url))?;
        let _ = (url.set_username(""), url.set_password(None));
        // These parts can hold secrets.
        url.set_query(None);
        url.set_fragment(None);
        Some(url.to_string())
    }
}

fn loses_encryption(from: &str, to: &str) -> bool {
    from.starts_with("https:") && to.starts_with("http:")
}

/// Whether an address holds another one. Sign-in pages do, to know where to go back to.
fn names_an_address(url: &Url) -> bool {
    let mut rest = url[Position::BeforePath..].to_ascii_lowercase();
    while rest.contains("%25") {
        rest = rest.replace("%25", "%");
    }
    // The second one is packed, with the address inside.
    rest.replace("%3a", ":").replace("%2f", "/").contains("://") || rest.contains("samlrequest=")
}

/// An address to show. It is plain ASCII, so it holds no look-alike letters of other scripts and
/// nothing that changes the direction of the text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShownAddress {
    pub text: String,
    /// The part of `text` with the host and port.
    pub site: Range<usize>,
}

impl ShownAddress {
    pub fn new(raw: &str) -> Self {
        let Some(mut url) = Url::parse(raw).ok().filter(|url| url.has_host()) else {
            let text = raw.chars().filter(char::is_ascii_graphic).take(MAX_ADDRESS).collect();
            return Self { text, site: 0..0 };
        };
        // `https://bank.test@evil.test/` must not look like the bank.
        let _ = url.set_username("");
        let _ = url.set_password(None);
        let site = url[..Position::BeforeHost].len()..url[..Position::AfterPort].len();
        let mut text = String::from(url);
        if !text.is_ascii() {
            text.retain(|c| c.is_ascii_graphic());
        }
        // A host has at most 255 letters, so the cut is behind it.
        text.truncate(MAX_ADDRESS);
        Self { text, site }
    }

    pub fn site(&self) -> &str {
        self.text.get(self.site.clone()).unwrap_or_default()
    }
}

/// A page title on one line, without the characters that change the direction of the text.
pub fn page_label(title: &str) -> String {
    let is_direction = |c: char| {
        matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    one_line(&title.replace(is_direction, ""), MAX_LABEL)
}

/// What was on screen before each tab opened: another tab, or none for a service.
#[derive(Debug, Default)]
pub struct TabOrigins(Vec<(String, Option<String>)>);

impl TabOrigins {
    pub fn opened(&mut self, tab_id: &str, before: Option<String>) {
        self.0.push((tab_id.to_string(), before));
    }

    /// Forgets a tab. The tabs that were opened from it go back to where it came from.
    pub fn ended(&mut self, tab_id: &str) -> Option<Option<String>> {
        let index = self.0.iter().position(|(id, _)| id == tab_id)?;
        let (_, before) = self.0.remove(index);
        for (_, other) in self.0.iter_mut().filter(|(_, other)| other.as_deref() == Some(tab_id)) {
            other.clone_from(&before);
        }
        Some(before)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageProblem {
    /// The address that did not load, and why.
    Load { url: String, reason: String },
    Crash,
}

/// What a view outside the services shows, told by its events.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageStatus {
    /// Asked for by the app. Empty when a page opened the view: that page can write into it before
    /// anything has loaded, so the address must not look like the one it asked for.
    requested: String,
    shown: String,
    waiting: bool,
    problem: Option<PageProblem>,
}

impl PageStatus {
    pub fn new(requested: &str) -> Self {
        Self { requested: requested.to_string(), ..Self::default() }
    }

    /// The address of what is on screen. While the next page loads that is still the last one, so
    /// a page cannot borrow the address of a site that never answers.
    pub fn address(&self) -> &str {
        match &self.problem {
            Some(PageProblem::Load { url, .. }) => url,
            _ if !self.shown.is_empty() => &self.shown,
            _ if !self.requested.is_empty() => &self.requested,
            _ => "about:blank",
        }
    }

    /// Whether the view has not shown anything yet, as when its first address became a download.
    pub fn is_unused(&self) -> bool {
        self.shown.is_empty() && self.problem.is_none()
    }

    pub fn problem(&self) -> Option<&PageProblem> {
        self.problem.as_ref()
    }

    pub fn started(&mut self) {
        self.waiting = true;
        self.problem = None;
    }

    /// The new page is on screen.
    pub fn committed(&mut self, url: &str) {
        self.waiting = false;
        self.shown = url.to_string();
    }

    /// The view has another address. That can be one it only waits for, so it counts only as a
    /// move inside the site of the page on screen.
    pub fn moved(&mut self, url: &str) {
        if !self.waiting && self.problem.is_none() && same_site(&self.shown, url) {
            self.shown = url.to_string();
        }
    }

    /// Nothing loads any more, so the view has the address of the page on screen again.
    pub fn settled(&mut self, url: &str) {
        self.waiting = false;
        if !self.shown.is_empty() {
            self.shown = url.to_string();
        }
    }

    pub fn failed(&mut self, url: &str, reason: &str) {
        self.waiting = false;
        self.problem = Some(PageProblem::Load { url: url.to_string(), reason: reason.to_string() });
    }

    pub fn crashed(&mut self) {
        self.waiting = false;
        self.problem = Some(PageProblem::Crash);
    }

    /// Whether reloading has to start with the address again.
    pub fn has_no_page(&self) -> bool {
        self.problem.is_some() || self.shown.is_empty()
    }

    /// Whether the page from before a failed load is still there to go back to.
    pub fn can_dismiss_problem(&self) -> bool {
        matches!(self.problem, Some(PageProblem::Load { .. })) && !self.shown.is_empty()
    }

    pub fn dismiss_problem(&mut self) {
        self.problem = None;
    }
}

impl AppState {
    pub fn active_tab(&self) -> Option<&BrowserTab> {
        let id = self.active_tab_id.as_deref()?;
        self.tabs.iter().find(|tab| tab.id == id)
    }

    pub fn tabs_in_workspace(&self, workspace_id: &str) -> Vec<&BrowserTab> {
        self.tabs.iter().filter(|tab| tab.workspace_id == workspace_id).collect()
    }

    /// The service whose logins a link gets: the one it comes from, and only for its own site.
    pub fn link_service(&self, from_service: Option<&str>, url: &str) -> Option<String> {
        let service = self.services.iter().find(|s| Some(s.id.as_str()) == from_service)?;
        same_site(&service.url, url).then(|| service.id.clone())
    }

    /// Opens a tab in the active workspace, beside the active one. An empty address is a new tab.
    pub fn open_tab(
        &mut self,
        url: &str,
        from_service: Option<&str>,
        make_id: impl FnOnce() -> String,
    ) -> Result<String, DomainError> {
        if !url.is_empty() && !is_safe_external_url(url) {
            return Err(DomainError::DisallowedScheme);
        }
        let id = make_id();
        let active = self.active_tab().map(|tab| tab.id.clone());
        let beside = self.tabs.iter().position(|tab| Some(&tab.id) == active.as_ref());
        let tab = BrowserTab {
            id: id.clone(),
            workspace_id: self.active_workspace_id.clone(),
            service_id: self.link_service(from_service, url),
            url: url.to_string(),
            title: String::new(),
        };
        self.tabs.insert(beside.map_or(self.tabs.len(), |index| index + 1), tab);
        self.active_tab_id = Some(id.clone());
        Ok(id)
    }

    pub fn activate_tab(&mut self, tab_id: &str) {
        if self.tabs.iter().any(|t| t.id == tab_id && t.workspace_id == self.active_workspace_id) {
            self.active_tab_id = Some(tab_id.to_string());
        }
    }

    /// Closing the active tab opens the one after it, or else the one before it.
    pub fn close_tab(&mut self, tab_id: &str) {
        if self.active_tab_id.as_deref() == Some(tab_id) {
            let open = self.tabs_in_workspace(&self.active_workspace_id);
            let index = open.iter().position(|tab| tab.id == tab_id).unwrap_or_default();
            let next = open.get(index + 1).or_else(|| open.get(index.checked_sub(1)?));
            self.active_tab_id = next.map(|tab| tab.id.clone());
        }
        self.tabs.retain(|tab| tab.id != tab_id);
    }

    /// Closes a tab that ended by itself, and goes back to what was on screen before it opened.
    /// `before` is the tab that was active then, or none for a service.
    pub fn close_tab_and_return(&mut self, tab_id: &str, before: Option<&str>) {
        let was_active = self.active_tab_id.as_deref() == Some(tab_id);
        self.close_tab(tab_id);
        if was_active {
            match before {
                Some(before) => self.activate_tab(before),
                None => self.active_tab_id = None,
            }
        }
    }

    /// Loads another address in a tab. On another site it goes on without the logins of its service.
    pub fn set_tab_address(&mut self, tab_id: &str, url: &str) {
        let service_id = self.tabs.iter().find(|t| t.id == tab_id).and_then(|t| t.service_id.clone());
        let service_id = self.link_service(service_id.as_deref(), url);
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            tab.url = url.to_string();
            tab.service_id = service_id;
        }
    }

    /// Remembers what a tab shows. Returns whether that is new.
    pub fn record_tab(&mut self, tab_id: &str, url: &str, title: &str) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
            return false;
        };
        let before = tab.clone();
        tab.title = page_label(title);
        let url = ShownAddress::new(url).text;
        if is_safe_external_url(&url) && url.len() < MAX_ADDRESS {
            tab.url = url;
        }
        *tab != before
    }

    /// Takes the logins of a service from every tab that is not on its site.
    pub(super) fn separate_foreign_tabs(&mut self) {
        for index in 0..self.tabs.len() {
            let tab = &self.tabs[index];
            let service_id = self.link_service(tab.service_id.as_deref(), &tab.url);
            self.tabs[index].service_id = service_id;
        }
    }

    /// Moves a service to another address. Its tabs that are not on the new site lose its logins.
    pub fn set_service_address(&mut self, service_id: &str, url: &str) -> Result<(), DomainError> {
        let url = normalize_service_url(url)?;
        let service = self.services.iter_mut().find(|service| service.id == service_id);
        service.ok_or(DomainError::ServiceNotFound)?.url = url;
        self.separate_foreign_tabs();
        Ok(())
    }

    /// The tabs of a deleted workspace come after those of the one that takes them.
    pub(super) fn move_tabs(&mut self, from_workspace: &str, to_workspace: &str) {
        let (mut moved, mut tabs): (Vec<_>, Vec<_>) =
            self.tabs.drain(..).partition(|tab| tab.workspace_id == from_workspace);
        for tab in &mut moved {
            tab.workspace_id = to_workspace.to_string();
        }
        tabs.append(&mut moved);
        self.tabs = tabs;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::state::{sanitize_loaded_state, ServiceUpdate};
    use crate::domain::types::ServiceOptions;

    fn opened(input: &str) -> String {
        address_to_open(input, SearchEngine::DuckDuckGo).unwrap()
    }

    #[test]
    fn addresses_are_opened() {
        for (input, url) in [
            ("https://example.test/a?b#c", "https://example.test/a?b#c"),
            ("  HTTP://Example.test ", "http://example.test/"),
            ("example.com", "https://example.com/"),
            ("example.com.", "https://example.com./"),
            ("example.com:8443/x", "https://example.com:8443/x"),
            ("sub.example.co.uk/path?q=a:b", "https://sub.example.co.uk/path?q=a:b"),
            ("münchen.de", "https://xn--mnchen-3ya.de/"),
            ("localhost", "http://localhost/"),
            ("localhost:3000/x", "http://localhost:3000/x"),
            ("app.localhost", "http://app.localhost/"),
            ("nas:8080", "http://nas:8080/"),
            ("127.0.0.1:8080", "http://127.0.0.1:8080/"),
            ("192.168.1.1", "http://192.168.1.1/"),
            ("[::1]:80/x", "http://[::1]/x"),
            ("https://example.test/a b", "https://example.test/a%20b"),
        ] {
            assert_eq!(opened(input), url, "{input}");
        }
    }

    #[test]
    fn anything_else_is_searched() {
        for input in [
            "weather", "what is rust?", "example.com is down", "3.14", "1.2.3", "12:30", "e.g.",
            "ann@example.com", "mailto:ann@example.com", "tel:+123", "c++", "a..b", ".com", "a/b",
            "about:blank", "view-source:https://a.test", "https://", "http://a b", "ftp://a.test",
            "example.com:99999", "javascript: how to", "0x7f.1", "blob:https://a.test/1", "\u{202e}moc.elpmaxe",
        ] {
            let url = opened(input);
            assert!(url.starts_with("https://duckduckgo.com/?q="), "{input} opened {url}");
        }
        assert_eq!(opened("a&b=c d#é"), "https://duckduckgo.com/?q=a%26b%3Dc+d%23%C3%A9");
    }

    #[test]
    fn local_and_script_addresses_are_neither_opened_nor_searched() {
        for input in ["file:///etc/passwd", "FILE:/x", "data:text/html,x", " javascript:alert(1)"] {
            let refused = address_to_open(input, SearchEngine::Google);
            assert_eq!(refused, Err(DomainError::DisallowedScheme), "{input}");
        }
        assert_eq!(address_to_open(" \n", SearchEngine::Google), Err(DomainError::EmptyUrl));
    }

    #[test]
    fn every_search_engine_gets_the_query() {
        for engine in SearchEngine::ALL {
            let url = Url::parse(&address_to_open("two words", engine).unwrap()).unwrap();
            assert_eq!(url.scheme(), "https");
            assert_eq!(url.query_pairs().next().unwrap().1, "two words", "{}", engine.label());
        }
    }

    #[test]
    fn a_stopped_load_leaves_the_address_of_the_page_on_screen() {
        let mut page = PageStatus::new("https://a.test/");
        page.committed("https://a.test/");
        // WebKit names the next address first and takes it back when the load is stopped.
        page.started();
        page.moved("https://a.test/slow");
        assert_eq!(page.address(), "https://a.test/");
        page.settled("https://a.test/");
        assert_eq!(page.address(), "https://a.test/");

        page.started();
        page.settled("https://a.test/#part");
        assert_eq!(page.address(), "https://a.test/#part");
    }

    #[test]
    fn a_page_cannot_move_to_the_address_of_another_site() {
        let mut page = PageStatus::new("https://a.test/");
        page.committed("https://a.test/");
        page.moved("https://bank.test/");
        assert_eq!(page.address(), "https://a.test/");
        page.moved("https://a.test/next");
        assert_eq!(page.address(), "https://a.test/next");
    }

    #[test]
    fn a_site_is_scheme_host_and_port() {
        let site = "https://mail.test/inbox";
        assert!(same_site(site, "https://mail.test:443/other"));
        for other in [
            "http://mail.test/", "https://mail.test:8443/", "https://a.mail.test/", "https://evil.test/",
            "https://mail.test@evil.test/", "about:blank", "blob:https://mail.test/1", "",
        ] {
            assert!(!same_site(site, other) && !same_site(other, site), "{other}");
        }
        assert!(!same_site("file:///a", "file:///a"));
    }

    fn landing(saved: &str, landed: &str) -> Landing {
        let mut landing = Landing::Requested(saved.to_string());
        landing.started(saved);
        landing.committed(landed);
        landing
    }

    #[test]
    fn only_the_load_of_the_saved_address_tells_where_it_leads() {
        let (saved, new) = ("https://old.test/", "https://new.test/");
        let new_address = |landing: &Landing| landing.new_address(saved, "https://new.test/a");
        assert_eq!(new_address(&landing(saved, new)).as_deref(), Some(new));

        let mut later = landing(saved, new);
        later.started("https://other.test/");
        later.committed("https://other.test/");
        assert_eq!(new_address(&later).as_deref(), Some(new));

        // A page that starts a load still has its own address then, which can be the saved one.
        for first in ["", "https://other.test/"] {
            let mut later = Landing::Requested(saved.to_string());
            later.committed(new);
            later.started(first);
            later.committed(saved);
            later.started(saved);
            later.committed(new);
            assert_eq!(new_address(&later), None);
        }
        for leave in [|l: &mut Landing| l.started("https://new.test/"), Landing::finished] {
            let mut left = Landing::Requested(saved.to_string());
            left.started(saved);
            leave(&mut left);
            left.committed(new);
            assert_eq!(new_address(&left), None);
        }
    }

    #[test]
    fn a_redirect_that_was_not_encrypted_on_its_way_is_not_trusted() {
        let new = "https://new.test/";
        for (saved, hops, offered) in [
            ("https://old.test/", vec!["https://hop.test/", new], Some(new)),
            ("https://old.test/", vec!["http://hop.test/", new], None),
            ("http://old.test/", vec!["http://hop.test/", new], Some(new)),
            ("http://old.test/", vec!["https://old.test/", "http://hop.test/", new], None),
        ] {
            let mut landing = Landing::Requested(saved.to_string());
            landing.started(saved);
            hops.iter().for_each(|hop| landing.redirected(hop));
            landing.committed(new);
            assert_eq!(landing.new_address(saved, new).as_deref(), offered, "{saved} {hops:?}");
        }
        let long = format!("{new}{}", "%25".repeat(MAX_ADDRESS));
        assert_eq!(self::landing("https://old.test/", &long).new_address("https://old.test/", new), None);
    }

    #[test]
    fn a_new_address_is_only_offered_for_a_link_to_a_safe_new_site() {
        let link = "https://new.test/a";
        for (saved, landed, link, offered) in [
            ("https://old.test/", "https://new.test/in?token=1#part", link, Some("https://new.test/in")),
            ("https://old.test/", "https://me:pw@new.test/", link, Some("https://new.test/")),
            ("http://old.test/", "https://new.test/", link, Some("https://new.test/")),
            ("http://new.test/", "https://new.test/", link, Some("https://new.test/")),
            ("http://old.test/", "http://new.test/", "http://new.test/a", Some("http://new.test/")),
            // Another site than the link, no other site at all, or one without encryption.
            ("https://old.test/", "https://new.test/", "https://www.new.test/", None),
            ("https://old.test/", "https://new.test/", "https://old.test/a", None),
            ("https://new.test/", "https://new.test/home", link, None),
            ("https://old.test/", "http://new.test/", "http://new.test/a", None),
            ("https://old.test/", "about:blank", "about:blank", None),
            // Sign-in pages name the address to go back to.
            ("https://old.test/", "https://new.test/in?next=https%3A%2F%2Fold.test%2F", link, None),
            ("https://old.test/", "https://new.test/in?next=https://old.test/", link, None),
            ("https://old.test/", "https://new.test/in?q=a%3Dhttps%253A%252F%252Fold.test", link, None),
            ("https://old.test/", "https://new.test/in#next=https://old.test/", link, None),
            ("https://old.test/", "https://new.test/saml?SAMLRequest=fZJNT8Mw", link, None),
        ] {
            let found = landing(saved, landed).new_address(saved, link);
            assert_eq!(found.as_deref(), offered, "{saved} {landed} {link}");
        }
        let edited = landing("https://old.test/", "https://new.test/");
        assert_eq!(edited.new_address("https://edited.test/", link), None);
    }

    #[test]
    fn a_service_with_a_new_address_gives_its_logins_only_to_the_new_site() {
        let mut state = state();
        open(&mut state, "old", "https://mail.test/a", Some("mail"));
        open(&mut state, "other", "https://chat.test/a", Some("chat"));
        assert!(state.set_service_address("mail", "ftp://new.test/").is_err());
        assert!(state.set_service_address("gone", "https://new.test/").is_err());
        state.set_service_address("mail", "https://new.test/").unwrap();
        open(&mut state, "new", "https://new.test/a", Some("mail"));
        let owner = |id: &str| state.tabs.iter().find(|tab| tab.id == id).unwrap().service_id.clone();
        assert_eq!(owner("old"), None);
        assert_eq!(owner("other").as_deref(), Some("chat"));
        assert_eq!(owner("new").as_deref(), Some("mail"));
        assert_eq!(state.services.iter().find(|s| s.id == "mail").unwrap().url, "https://new.test/");
    }

    #[test]
    fn a_shown_address_names_the_real_host_in_plain_letters() {
        for (raw, text, site) in [
            ("https://mail.test:8443/a", "https://mail.test:8443/a", "mail.test:8443"),
            ("https://bank.test:pw@evil.test/", "https://evil.test/", "evil.test"),
            // Cyrillic letters that look like Latin ones.
            ("https://аррӏе.com/", "https://xn--80ak6aa92e.com/", "xn--80ak6aa92e.com"),
            ("https://evil.test/\u{202e}tset.knab", "https://evil.test/%E2%80%AEtset.knab", "evil.test"),
            ("about:blank", "about:blank", ""),
            ("\u{202e}x\0y", "xy", ""),
        ] {
            let shown = ShownAddress::new(raw);
            assert_eq!((shown.text.as_str(), shown.site()), (text, site), "{raw}");
        }
        let long = ShownAddress::new(&format!("https://evil.test/{}", "é".repeat(9_000)));
        assert_eq!((long.text.len(), long.site()), (MAX_ADDRESS, "evil.test"));
        for raw in ["https://a.test/ü?ü#ü", "https://a.test/\u{2066}#\u{2066}"] {
            assert!(ShownAddress::new(raw).text.is_ascii());
        }
    }

    #[test]
    fn page_labels_are_one_plain_line() {
        assert_eq!(page_label("a\0b\n\u{202e}c\u{2066} "), "a b c");
        assert_eq!(page_label(&"é".repeat(500)).chars().count(), MAX_LABEL + 1);
    }

    #[test]
    fn the_address_changes_only_with_the_page() {
        let mut page = PageStatus::new("https://a.test/");
        page.started();
        assert_eq!(page.address(), "https://a.test/");
        page.committed("https://a.test/start");
        page.settled("https://a.test/start");
        page.moved("https://a.test/start#x");
        assert_eq!(page.address(), "https://a.test/start#x");

        page.started();
        page.moved("https://bank.test/");
        assert_eq!(page.address(), "https://a.test/start#x");
        page.settled("https://a.test/start#x");
        assert_eq!(page.address(), "https://a.test/start#x");
    }

    #[test]
    fn a_window_opened_by_a_page_has_no_borrowed_address() {
        let mut page = PageStatus::new("");
        page.moved("https://bank.test/");
        page.started();
        page.moved("https://bank.test/");
        assert_eq!(page.address(), "about:blank");
        page.committed("https://bank.test/");
        assert_eq!(page.address(), "https://bank.test/");
    }

    #[test]
    fn a_view_is_unused_until_it_shows_a_page_or_a_problem() {
        let mut status = PageStatus::new("https://a.example/file.zip");
        status.started();
        status.settled("https://a.example/file.zip");
        assert!(status.is_unused());
        let mut failed = status.clone();
        failed.failed("https://a.example/file.zip", "No answer");
        assert!(!failed.is_unused());
        status.committed("https://a.example/");
        status.started();
        assert!(!status.is_unused());
    }

    #[test]
    fn a_failed_page_shows_its_address_until_it_is_left() {
        let mut page = PageStatus::new("https://a.test/");
        page.started();
        page.failed("https://a.test/", "no answer");
        page.settled("https://a.test/");
        assert!(page.problem().is_some() && !page.can_dismiss_problem());

        page.started();
        page.committed("https://a.test/");
        page.started();
        page.failed("https://b.test/", "no answer");
        page.moved("https://a.test/#x");
        assert_eq!(page.address(), "https://b.test/");
        assert!(page.can_dismiss_problem());
        page.dismiss_problem();
        assert_eq!((page.address(), page.problem()), ("https://a.test/", None));

        page.crashed();
        assert_eq!(page.problem(), Some(&PageProblem::Crash));
        assert!(!page.can_dismiss_problem());
    }

    /// Two workspaces, `ws` with the services `mail` and `chat`, and the active one.
    fn state() -> AppState {
        let mut n = 0;
        let mut make_id = || {
            n += 1;
            format!("id{n}")
        };
        let mut state = AppState::initial_with_id(&mut make_id);
        for id in ["mail", "chat"] {
            let url = format!("https://{id}.test/");
            state.create_service(id, &url, None, "", "", true, || id.to_string()).unwrap();
        }
        state
    }

    fn open(state: &mut AppState, id: &str, url: &str, from: Option<&str>) {
        state.open_tab(url, from, || id.to_string()).unwrap();
    }

    fn ids(state: &AppState) -> Vec<&str> {
        state.tabs.iter().map(|tab| tab.id.as_str()).collect()
    }

    #[test]
    fn tabs_open_beside_the_active_one_and_close_to_a_neighbour() {
        let mut state = state();
        for id in ["one", "two", "three"] {
            open(&mut state, id, "", None);
        }
        state.activate_tab("one");
        open(&mut state, "link", "https://a.test/", None);
        assert_eq!(ids(&state), ["one", "link", "two", "three"]);
        assert_eq!(sanitize_loaded_state(state.clone()).unwrap(), state);

        state.close_tab("two");
        for next in ["three", "one"] {
            let closed = state.active_tab_id.clone().unwrap();
            state.close_tab(&closed);
            assert_eq!(state.active_tab_id.as_deref(), Some(next));
        }
        state.close_tab("one");
        assert_eq!((state.tabs.len(), &state.active_tab_id), (0, &None));
        assert!(state.open_tab("file:///etc/passwd", None, || "x".to_string()).is_err());
        assert!(state.tabs.is_empty());
    }

    #[test]
    fn a_tab_that_ends_by_itself_goes_back_to_what_was_on_screen() {
        let mut base = state();
        for id in ["one", "two", "three"] {
            open(&mut base, id, "", None);
        }
        for (before, expected) in [(None, None), (Some("one"), Some("one")), (Some("gone"), Some("two"))] {
            let mut state = base.clone();
            state.close_tab_and_return("three", before);
            assert_eq!(state.active_tab_id.as_deref(), expected);
            assert_eq!(ids(&state), ["one", "two"]);
        }
        base.close_tab_and_return("one", None);
        assert_eq!(base.active_tab_id.as_deref(), Some("three"));
    }

    #[test]
    fn tabs_that_opened_one_another_go_back_to_the_place_of_the_first() {
        for order in [["one", "two", "three"], ["three", "two", "one"], ["two", "one", "three"]] {
            let mut state = state();
            open(&mut state, "old", "", None);
            state.active_tab_id = None;
            let mut origins = TabOrigins::default();
            for id in ["one", "two", "three"] {
                origins.opened(id, state.active_tab_id.clone());
                open(&mut state, id, "", None);
            }
            for id in order {
                let before = origins.ended(id).expect(id);
                state.close_tab_and_return(id, before.as_deref());
            }
            assert_eq!((state.active_tab_id.as_deref(), ids(&state)), (None, vec!["old"]), "{order:?}");
            assert!(origins.ended("one").is_none() && origins.ended("old").is_none());
        }
    }

    #[test]
    fn choosing_a_service_a_split_or_a_workspace_leaves_the_tab() {
        let mut base = state();
        base.enable_split("mail", "chat", None).unwrap();
        open(&mut base, "tab", "https://a.test/", None);
        assert!(base.split.enabled);

        let mut state = base.clone();
        state.activate_service("chat").unwrap();
        assert!(state.active_tab_id.is_none() && state.split.enabled);

        let mut state = base.clone();
        state.enable_split("chat", "mail", None).unwrap();
        assert_eq!(state.active_tab_id, None);

        let mut state = base.clone();
        let home = state.active_workspace_id.clone();
        let other = state.create_workspace("Other", "", "", || "other".to_string()).unwrap();
        assert_eq!(state.active_tab_id, None);
        state.activate_tab("tab");
        assert_eq!(state.active_tab_id, None);
        state.activate_workspace(&home).unwrap();
        state.activate_tab("tab");
        state.activate_workspace(&home).unwrap();
        assert_eq!(state.active_tab_id.as_deref(), Some("tab"));
        state.activate_workspace(&other).unwrap();
        assert_eq!(state.active_tab_id, None);

        let mut state = base;
        state.create_service("New", "new.test", None, "", "", true, || "new".to_string()).unwrap();
        assert_eq!(state.active_tab_id, None);
    }

    #[test]
    fn a_tab_has_the_logins_of_a_service_only_on_its_site() {
        let mut state = state();
        open(&mut state, "own", "https://mail.test/1", Some("mail"));
        open(&mut state, "other", "https://evil.test/", Some("mail"));
        open(&mut state, "none", "https://mail.test/1", None);
        let service = |state: &AppState, id: &str| {
            state.tabs.iter().find(|tab| tab.id == id).unwrap().service_id.clone()
        };
        assert_eq!(service(&state, "own").as_deref(), Some("mail"));
        assert_eq!((service(&state, "other"), service(&state, "none")), (None, None));

        state.set_tab_address("own", "https://mail.test/2");
        assert_eq!(service(&state, "own").as_deref(), Some("mail"));
        let mut left = state.clone();
        left.set_tab_address("own", "https://evil.test/");
        assert_eq!(service(&left, "own"), None);
        left.set_tab_address("own", "https://mail.test/");
        assert_eq!(service(&left, "own"), None);

        let mut edited = state.clone();
        let workspace_id = edited.active_workspace_id.clone();
        let update = ServiceUpdate {
            name: "Mail",
            raw_url: "https://new.test/",
            workspace_id: &workspace_id,
            color: "",
            initials: "",
            muted: false,
            options: ServiceOptions::default(),
        };
        edited.update_service("mail", update).unwrap();
        assert_eq!((service(&edited, "own"), edited.tabs.len()), (None, 3));

        let own = state.tabs.iter_mut().find(|tab| tab.id == "own").unwrap();
        own.url = "https://evil.test/".to_string();
        let loaded = sanitize_loaded_state(state).unwrap();
        assert_eq!((service(&loaded, "own"), loaded.tabs.len()), (None, 3));
    }

    #[test]
    fn a_tab_remembers_safe_addresses_only() {
        let mut state = state();
        open(&mut state, "tab", "https://a.test/", None);
        assert!(state.record_tab("tab", "https://me:pw@a.test/b", "New\0 title"));
        assert!(!state.record_tab("tab", "https://a.test/b", "New title"));
        assert_eq!(state.tabs[0].url, "https://a.test/b");
        assert_eq!(state.tabs[0].title, "New title");
        let long = format!("https://a.test/{}", "x".repeat(MAX_ADDRESS));
        for url in ["about:blank", "", &long] {
            assert!(!state.record_tab("tab", url, "New title"), "{url}");
        }
        assert!(!state.record_tab("gone", "https://a.test/", ""));
    }

    #[test]
    fn tabs_go_with_their_service_and_move_with_their_workspace() {
        let mut state = state();
        let home = state.active_workspace_id.clone();
        open(&mut state, "home", "https://a.test/", None);
        let other = state.create_workspace("Other", "", "", || "other".to_string()).unwrap();
        open(&mut state, "mail-tab", "https://mail.test/", Some("mail"));
        open(&mut state, "plain", "https://b.test/", None);
        state.tabs.swap(0, 2);

        let mut deleted = state.clone();
        deleted.delete_workspace(&other).unwrap();
        assert_eq!(ids(&deleted), ["home", "plain", "mail-tab"]);
        assert!(deleted.tabs.iter().all(|tab| tab.workspace_id == home));
        assert_eq!(deleted.active_tab_id.as_deref(), Some("plain"));

        let mut deleted = state.clone();
        deleted.delete_workspace(&home).unwrap();
        assert_eq!(ids(&deleted), ["plain", "mail-tab", "home"]);
        assert_eq!(deleted.active_tab_id.as_deref(), Some("plain"));

        state.activate_tab("mail-tab");
        state.delete_service("mail").unwrap();
        assert_eq!(ids(&state), ["plain", "home"]);
        assert_eq!(state.active_tab_id, None);
    }

    #[test]
    fn no_service_can_use_the_session_of_the_tabs() {
        for id in [TABS_SESSION, "./browser-tabs", "x/../browser-tabs", "browser-tabs/data"] {
            let mut state = state();
            state.services[0].id = id.to_string();
            let loaded = sanitize_loaded_state(state).unwrap();
            assert_eq!(loaded.services.len(), 2);
            assert!(!loaded.services[0].id.contains(TABS_SESSION), "{id}");
        }
    }
}
