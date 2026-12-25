use url::Url;

use super::types::{PermissionKind, ServiceOptions, SitePermission};

/// Names of embedded sites that a question lists.
const MAX_NAMED: usize = 3;

/// Scheme, host and port of a web address, in ASCII, so that no letter can look like another one.
pub fn origin_of(uri: &str) -> Option<String> {
    let origin = Url::parse(uri).ok()?.origin();
    let origin = origin.is_tuple().then(|| origin.ascii_serialization())?;
    ["http://", "https://"].iter().any(|scheme| origin.starts_with(scheme)).then_some(origin)
}

/// What to do with the request of a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Deny,
    Ask,
}

/// The page that a view shows. WebKit says that a page asks for something but not which of its
/// frames does, so this notes the sites that were embedded in it.
#[derive(Debug, Default)]
pub struct AskingPage {
    origin: Option<String>,
    /// `None` when they are not known: a page that WebKit kept in memory comes back whole.
    embedded: Option<Vec<String>>,
    /// Whether the main document of the page to come was loaded and not kept in memory.
    next_is_fresh: bool,
    stopped: bool,
}

impl AskingPage {
    /// The page on screen stays until `committed`, whatever address the view reports meanwhile.
    pub fn load_started(&mut self) {
        self.next_is_fresh = false;
    }

    pub fn document_received(&mut self, uri: &str, is_main: bool) {
        if is_main {
            self.next_is_fresh = true;
            return;
        }
        let origin = origin_of(uri);
        if origin.is_some() && origin == self.origin {
            return;
        }
        let name = origin.unwrap_or_else(|| "an embedded document".to_string());
        if let Some(embedded) = &mut self.embedded {
            if embedded.len() <= MAX_NAMED && !embedded.contains(&name) {
                embedded.push(name);
            }
        }
    }

    pub fn committed(&mut self, uri: &str) {
        *self = Self {
            origin: origin_of(uri),
            embedded: std::mem::take(&mut self.next_is_fresh).then(Vec::new),
            next_is_fresh: false,
            stopped: false,
        };
    }

    /// The user ended the use of a device, so the page must not start it again by itself.
    pub fn stopped_by_user(&mut self) {
        self.stopped = true;
    }

    pub fn origin(&self) -> Option<&str> {
        self.origin.as_deref()
    }

    /// Whether another site could be the one that asks.
    pub fn may_be_embedded(&self) -> bool {
        self.embedded.as_ref().is_none_or(|sites| !sites.is_empty())
    }

    pub fn verdict(&self, remembered: &[SitePermission], kinds: &[PermissionKind]) -> Verdict {
        let Some(origin) = &self.origin else {
            return Verdict::Deny;
        };
        let answers = |kind| {
            let same = move |p: &&SitePermission| &p.origin == origin && p.kind == kind;
            remembered.iter().filter(same).map(|p| p.allowed)
        };
        if kinds.is_empty() || kinds.iter().any(|kind| answers(*kind).any(|allowed| !allowed)) {
            return Verdict::Deny;
        }
        let can_be_remembered = |kind: &PermissionKind| *kind != PermissionKind::Screen;
        let all_allowed =
            kinds.iter().all(|kind| can_be_remembered(kind) && answers(*kind).next().is_some());
        if all_allowed && !self.stopped && !self.may_be_embedded() {
            Verdict::Allow
        } else {
            Verdict::Ask
        }
    }

    /// Whether the page may read the names of the cameras and microphones.
    pub fn may_list_devices(&self, remembered: &[SitePermission]) -> bool {
        [PermissionKind::Camera, PermissionKind::Microphone]
            .into_iter()
            .any(|kind| self.verdict(remembered, &[kind]) == Verdict::Allow)
    }

    /// Whether an answer for good would be used the next time this page asks.
    pub fn can_always_allow(&self, kinds: &[PermissionKind]) -> bool {
        !kinds.contains(&PermissionKind::Screen) && !self.may_be_embedded()
    }

    pub fn question(&self, kinds: &[PermissionKind]) -> String {
        let site = self.origin.as_deref().unwrap_or("This page");
        format!("{site} wants to {}.", wish(kinds))
    }

    /// Tells the user when another site could be the one that asks.
    pub fn doubt(&self) -> Option<String> {
        match self.embedded.as_deref() {
            Some([]) => None,
            None => Some("It may also be a part of the page that comes from another site.".into()),
            Some(sites) => {
                let more = if sites.len() > MAX_NAMED { " and others" } else { "" };
                let named = sites[..sites.len().min(MAX_NAMED)].join(", ");
                Some(format!("It may also be a part of the page that comes from {named}{more}."))
            }
        }
    }
}

fn wish(kinds: &[PermissionKind]) -> &'static str {
    match kinds {
        [PermissionKind::Camera] => "use your camera",
        [PermissionKind::Microphone] => "use your microphone",
        [PermissionKind::Screen, ..] => "see your screen",
        [PermissionKind::Location] => "know your location",
        [PermissionKind::Clipboard] => "read your clipboard",
        _ => "use your camera and microphone",
    }
}

pub fn kind_label(kind: PermissionKind) -> &'static str {
    match kind {
        PermissionKind::Camera => "Camera",
        PermissionKind::Microphone => "Microphone",
        PermissionKind::Screen => "Screen sharing",
        PermissionKind::Location => "Location",
        PermissionKind::Clipboard => "Clipboard",
    }
}

impl SitePermission {
    /// A screen is never shared without asking, and an unreadable site fits no page.
    pub fn is_valid(&self) -> bool {
        origin_of(&self.origin).as_ref() == Some(&self.origin)
            && !(self.allowed && self.kind == PermissionKind::Screen)
    }
}

impl ServiceOptions {
    pub fn remember_permission(&mut self, origin: &str, kinds: &[PermissionKind], allowed: bool) {
        self.permissions.retain(|p| p.origin != origin || !kinds.contains(&p.kind));
        let answers = kinds.iter().map(|&kind| SitePermission {
            origin: origin.to_string(),
            kind,
            allowed,
        });
        self.permissions.extend(answers.filter(SitePermission::is_valid));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PermissionKind::{Camera, Clipboard, Location, Microphone, Screen};

    const MAIL: &str = "https://mail.test";

    fn page(uri: &str) -> AskingPage {
        let mut page = AskingPage::default();
        page.load_started();
        page.document_received(uri, true);
        page.committed(uri);
        page
    }

    fn remembered(origin: &str, answers: &[(PermissionKind, bool)]) -> Vec<SitePermission> {
        let mut options = ServiceOptions::default();
        for (kind, allowed) in answers {
            options.remember_permission(origin, &[*kind], *allowed);
        }
        options.permissions
    }

    #[test]
    fn an_origin_is_scheme_host_and_port_in_ascii() {
        for (uri, origin) in [
            ("https://mail.test/a?b#c", Some("https://mail.test")),
            ("https://user:pw@mail.test:443/", Some("https://mail.test")),
            ("http://127.0.0.1:8080/x", Some("http://127.0.0.1:8080")),
            ("https://m\u{430}il.test/", Some("https://xn--mil-6cd.test")),
            ("blob:https://mail.test/1-2", Some("https://mail.test")),
            ("about:blank", None),
            ("data:text/html,x", None),
            ("file:///etc/passwd", None),
            ("ftp://mail.test/", None),
            ("a\0b", None),
        ] {
            assert_eq!(origin_of(uri).as_deref(), origin, "{uri:?}");
        }
    }

    #[test]
    fn an_answer_counts_for_its_own_site_and_kind_only() {
        let answers = remembered(MAIL, &[(Camera, true), (Location, false)]);
        let mail = page("https://mail.test/inbox");
        assert_eq!(mail.verdict(&answers, &[Camera]), Verdict::Allow);
        assert_eq!(mail.verdict(&answers, &[Location]), Verdict::Deny);
        assert_eq!(mail.verdict(&answers, &[Clipboard]), Verdict::Ask);
        assert_eq!(mail.verdict(&[], &[Camera]), Verdict::Ask);
        for other in ["http://mail.test/", "https://mail.test:444/", "https://a.mail.test/"] {
            assert_eq!(page(other).verdict(&answers, &[Camera]), Verdict::Ask, "{other}");
            assert_eq!(page(other).verdict(&answers, &[Location]), Verdict::Ask, "{other}");
        }
        assert_eq!(page("about:blank").verdict(&answers, &[Camera]), Verdict::Deny);
        assert_eq!(mail.verdict(&answers, &[]), Verdict::Deny);
    }

    #[test]
    fn both_devices_need_both_answers() {
        let mail = page(MAIL);
        let both = [Camera, Microphone];
        let one = remembered(MAIL, &[(Camera, true)]);
        assert_eq!(mail.verdict(&one, &both), Verdict::Ask);
        let two = remembered(MAIL, &[(Camera, true), (Microphone, true)]);
        assert_eq!(mail.verdict(&two, &both), Verdict::Allow);
        let blocked = remembered(MAIL, &[(Camera, true), (Microphone, false)]);
        assert_eq!(mail.verdict(&blocked, &both), Verdict::Deny);
    }

    #[test]
    fn a_page_with_another_site_in_it_is_always_asked() {
        let answers = remembered(MAIL, &[(Camera, true), (Location, false)]);
        let mut mail = page(MAIL);
        mail.document_received("https://mail.test/frame", false);
        assert!(!mail.may_be_embedded() && mail.doubt().is_none());
        assert_eq!(mail.verdict(&answers, &[Camera]), Verdict::Allow);

        mail.document_received("https://ads.test/x", false);
        assert_eq!(mail.verdict(&answers, &[Camera]), Verdict::Ask);
        assert_eq!(mail.verdict(&answers, &[Location]), Verdict::Deny);
        assert!(!mail.may_list_devices(&answers) && !mail.can_always_allow(&[Camera]));
        assert!(mail.doubt().unwrap().contains("https://ads.test"));

        // Until the next page is there, which a download never is.
        mail.load_started();
        mail.document_received("https://mail.test/file.zip", true);
        assert_eq!(mail.verdict(&answers, &[Camera]), Verdict::Ask);
        mail.committed(MAIL);
        assert_eq!(mail.verdict(&answers, &[Camera]), Verdict::Allow);

        for number in 0..9 {
            mail.document_received(&format!("https://ad{number}.test/"), false);
        }
        assert!(mail.doubt().unwrap().ends_with("https://ad2.test and others."));
        let mut mail = page(MAIL);
        mail.document_received("data:text/html,x", false);
        assert_eq!(mail.verdict(&answers, &[Camera]), Verdict::Ask);
    }

    #[test]
    fn a_page_from_memory_may_have_other_sites_in_it() {
        let answers = remembered(MAIL, &[(Camera, true)]);
        let mut mail = page("https://other.test/");
        // Loaded but never shown, so it says nothing about the page that comes back.
        mail.load_started();
        mail.document_received("https://other.test/file.zip", true);
        mail.load_started();
        mail.committed(MAIL);
        assert_eq!(mail.verdict(&answers, &[Camera]), Verdict::Ask);
        assert!(mail.doubt().is_some());
    }

    #[test]
    fn an_address_that_is_only_loading_gets_no_answer() {
        let answers = remembered(MAIL, &[(Camera, true)]);
        let mut evil = page("https://evil.test/");
        evil.load_started();
        evil.document_received(MAIL, true);
        assert_eq!(evil.verdict(&answers, &[Camera]), Verdict::Ask);
        assert!(evil.question(&[Camera]).starts_with("https://evil.test wants"));
    }

    #[test]
    fn a_stopped_device_is_asked_for_again_until_the_next_page() {
        let answers = remembered(MAIL, &[(Microphone, true)]);
        let mut mail = page(MAIL);
        assert!(mail.may_list_devices(&answers));
        mail.stopped_by_user();
        assert_eq!(mail.verdict(&answers, &[Microphone]), Verdict::Ask);
        mail.load_started();
        mail.document_received(MAIL, true);
        mail.committed(MAIL);
        assert_eq!(mail.verdict(&answers, &[Microphone]), Verdict::Allow);
    }

    #[test]
    fn sharing_the_screen_is_never_remembered_as_allowed() {
        let mut options = ServiceOptions::default();
        options.remember_permission(MAIL, &[Screen], true);
        assert!(options.permissions.is_empty());
        let mail = page(MAIL);
        assert!(!mail.can_always_allow(&[Screen]));
        options.permissions =
            vec![SitePermission { origin: MAIL.to_string(), kind: Screen, allowed: true }];
        assert_eq!(mail.verdict(&options.permissions, &[Screen]), Verdict::Ask);
        assert!(options.clone().sanitized().permissions.is_empty());
        options.remember_permission(MAIL, &[Screen], false);
        assert_eq!(mail.verdict(&options.permissions, &[Screen]), Verdict::Deny);
        assert_eq!(options.clone().sanitized(), options);
    }

    #[test]
    fn a_new_answer_replaces_the_old_one_of_that_site_only() {
        let mut options = ServiceOptions::default();
        options.remember_permission(MAIL, &[Camera, Microphone], true);
        options.remember_permission("https://other.test", &[Camera], true);
        options.remember_permission(MAIL, &[Camera], false);
        let kept: Vec<_> =
            options.permissions.iter().map(|p| (p.origin.as_str(), p.kind, p.allowed)).collect();
        let other = ("https://other.test", Camera, true);
        assert_eq!(kept, [(MAIL, Microphone, true), other, (MAIL, Camera, false)]);
    }

    #[test]
    fn saved_answers_for_something_that_is_no_site_are_dropped() {
        let mut options = ServiceOptions::default();
        for origin in ["", "mail.test", "https://mail.test/", "HTTPS://mail.test", "https://a\0b", MAIL]
        {
            let origin = origin.to_string();
            options.permissions.push(SitePermission { origin, kind: Camera, allowed: true });
        }
        assert_eq!(options.sanitized().permissions, remembered(MAIL, &[(Camera, true)]));
    }
}
