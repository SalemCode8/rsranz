use std::collections::{HashSet, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

pub const MAX_ENTRIES: usize = 200;
/// File systems allow 255 bytes; the rest is room for a number.
const MAX_NAME_BYTES: usize = 200;
const MAX_EXTENSION_BYTES: usize = 16;
const MAX_REASON_CHARS: usize = 200;
const MAX_URL_BYTES: usize = 8192;
const SPEED_SAMPLES: usize = 7;

/// File types that a program could run, whatever their content looks like.
const RUNNABLE_EXTENSIONS: &[&str] = &[
    "apk", "app", "appimage", "awk", "bash", "bat", "bin", "cmd", "com", "command", "cpl", "csh",
    "deb", "desktop", "docm", "dotm", "elf", "exe", "fish", "flatpak", "flatpakref", "flatpakrepo",
    "gadget", "hta", "inf", "ins", "jar", "jnlp", "jse", "ksh", "lnk", "lua", "msc", "msi", "msix",
    "msp", "out", "php", "pif", "pkg", "pl", "potm", "ppam", "ppsm", "pptm", "ps1", "psm1", "py",
    "pyc", "pyw", "pyz", "rb", "reg", "rpm", "run", "scf", "scr", "service", "sh", "sldm", "snap",
    "so", "tcl", "url", "vb", "vbe", "vbs", "webloc", "ws", "wsf", "wsh", "xlam", "xlsm", "xltm",
    "zsh",
];

const RUNNABLE_TYPES: &[&str] = &[
    "application/java-archive",
    "application/vnd.android.package-archive",
    "application/vnd.appimage",
    "application/vnd.debian.binary-package",
    "application/vnd.flatpak",
    "application/vnd.flatpak.ref",
    "application/vnd.flatpak.repo",
    "application/vnd.microsoft.portable-executable",
    "application/vnd.snap",
    "application/x-bat",
    "application/x-desktop",
    "application/x-executable",
    "application/x-iso9660-appimage",
    "application/x-java-archive",
    "application/x-java-jnlp-file",
    "application/x-ms-dos-executable",
    "application/x-ms-shortcut",
    "application/x-msdownload",
    "application/x-msi",
    "application/x-mswinurl",
    "application/x-perl",
    "application/x-php",
    "application/x-pie-executable",
    "application/x-rpm",
    "application/x-ruby",
    "application/x-sharedlib",
    "application/x-shellscript",
    "text/x-python",
    "text/x-python3",
];

/// The pictures that WebKit can show.
const IMAGE_TYPES: &[&str] = &[
    "image/avif",
    "image/bmp",
    "image/gif",
    "image/jpeg",
    "image/png",
    "image/svg+xml",
    "image/vnd.microsoft.icon",
    "image/webp",
];

const TEXT_TYPES: &[&str] = &[
    "application/ecmascript",
    "application/javascript",
    "application/json",
    "application/sql",
    "application/toml",
    "application/x-yaml",
    "application/xhtml+xml",
    "application/xml",
    "application/yaml",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadStatus {
    Running,
    Finished,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Download {
    /// A UUID, because the name of the unfinished file is made from it.
    pub id: String,
    pub service_id: String,
    pub name: String,
    pub status: DownloadStatus,
    /// The finished file.
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub size: u64,
    /// Why it stopped, if there is more to say than its status.
    #[serde(default)]
    pub reason: String,
    /// Only until the file is there: a query string can hold a secret.
    #[serde(default)]
    pub url: Option<String>,
}

impl Download {
    fn sanitized(mut self) -> Option<Self> {
        uuid::Uuid::try_parse(&self.id).ok()?;
        self.name = safe_file_name(&self.name);
        self.path = self.path.filter(|path| path.starts_with('/') && !path.contains('\0'));
        self.reason = plain_line(&self.reason, MAX_REASON_CHARS);
        self.url = self.url.and_then(|url| retry_address(&url, None));
        if self.status == DownloadStatus::Running {
            self.status = DownloadStatus::Failed;
            self.reason = "Switchboard stopped before it was finished.".to_string();
        }
        Some(self)
    }
}

/// The history, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DownloadList(Vec<Download>);

impl DownloadList {
    /// Leaves out what it cannot read.
    pub fn from_saved(raw: &[u8]) -> Self {
        let items: Vec<Value> = serde_json::from_slice(raw).unwrap_or_default();
        let mut seen = HashSet::new();
        let entries = items
            .into_iter()
            .filter_map(|item| serde_json::from_value::<Download>(item).ok()?.sanitized())
            .filter(|entry| seen.insert(entry.id.clone()))
            .take(MAX_ENTRIES);
        Self(entries.collect())
    }

    pub fn entries(&self) -> &[Download] {
        &self.0
    }

    pub fn get(&self, id: &str) -> Option<&Download> {
        self.0.iter().find(|entry| entry.id == id)
    }

    fn running_mut(&mut self, id: &str) -> Option<&mut Download> {
        self.0.iter_mut().find(|entry| entry.id == id && entry.status == DownloadStatus::Running)
    }

    pub fn add(&mut self, entry: Download) {
        self.0.insert(0, entry);
        if self.0.len() > MAX_ENTRIES {
            let oldest = self.0.iter().rposition(|entry| entry.status != DownloadStatus::Running);
            if let Some(oldest) = oldest {
                self.0.remove(oldest);
            }
        }
    }

    pub fn rename(&mut self, id: &str, name: String) {
        if let Some(entry) = self.running_mut(id) {
            entry.name = name;
        }
    }

    /// Returns whether the download was still running.
    pub fn finish(&mut self, id: &str, path: String, size: u64) -> bool {
        let Some(entry) = self.running_mut(id) else {
            return false;
        };
        if let Some((_, name)) = path.rsplit_once('/') {
            entry.name = name.to_string();
        }
        entry.status = DownloadStatus::Finished;
        entry.path = Some(path);
        entry.size = size;
        entry.url = None;
        true
    }

    /// Returns whether the download was still running.
    pub fn stop(&mut self, id: &str, status: DownloadStatus, reason: String) -> bool {
        let Some(entry) = self.running_mut(id) else {
            return false;
        };
        entry.status = status;
        entry.reason = reason;
        true
    }

    pub fn remove(&mut self, id: &str) {
        self.0.retain(|entry| entry.id != id);
    }

    pub fn remove_service(&mut self, service_id: &str) {
        self.0.retain(|entry| entry.service_id != service_id);
    }

    pub fn clear(&mut self) {
        self.0.retain(|entry| entry.status == DownloadStatus::Running);
    }
}

fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{61c}'
                | '\u{115f}'
                | '\u{1160}'
                | '\u{200b}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{feff}'
                | '\u{ffa0}'
        )
}

fn plain_line(raw: &str, max_chars: usize) -> String {
    let words = raw.split(|c: char| c.is_whitespace() || is_hidden(c));
    let line = words.filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// Splits off the extension, with its dot. "tar.gz" and the like count as one.
fn split_extension(name: &str) -> (&str, &str) {
    let is_extension = |at: usize| {
        let extension = &name[at + 1..];
        at > 0
            && (1..=MAX_EXTENSION_BYTES).contains(&extension.len())
            && !extension.contains(char::is_whitespace)
    };
    let Some(mut at) = name.rfind('.').filter(|at| is_extension(*at)) else {
        return (name, "");
    };
    if name[..at].ends_with(".tar") && at > ".tar".len() {
        at -= ".tar".len();
    }
    name.split_at(at)
}

/// Makes a file name out of what a page or server suggests, which can be anything.
pub fn safe_file_name(suggested: &str) -> String {
    let last = suggested.rsplit(['/', '\\']).next().unwrap_or_default();
    let visible: String = last.chars().filter(|c| c.is_whitespace() || !is_hidden(*c)).collect();
    // Many spaces in a row could push the real extension out of sight.
    let name = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    let edge = |c: char| c == '.' || c == ' ';
    let name = name.trim_matches(edge);
    let (stem, extension) = split_extension(name);
    let mut end = stem.len().min(MAX_NAME_BYTES - extension.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let name = format!("{}{extension}", &stem[..end]);
    if name.is_empty() {
        "download".to_string()
    } else {
        name
    }
}

/// The name to try after `number` files with that name.
pub fn numbered(name: &str, number: u32) -> String {
    if number == 0 {
        return name.to_string();
    }
    let (stem, extension) = split_extension(name);
    format!("{stem} ({number}){extension}")
}

/// The address to save for a retry. A form or a file that the page made cannot be asked for again.
pub fn retry_address(url: &str, method: Option<&str>) -> Option<String> {
    let mut url = Url::parse(url).ok()?;
    if !matches!(url.scheme(), "http" | "https") || method.is_some_and(|method| method != "GET") {
        return None;
    }
    url.set_fragment(None);
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    Some(url.to_string()).filter(|url| url.len() <= MAX_URL_BYTES)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    /// With its content type.
    Image(&'static str),
    Text,
    Pdf,
}

impl PreviewKind {
    pub fn max_bytes(self) -> u64 {
        match self {
            Self::Image(_) => 50_000_000,
            Self::Text => 5_000_000,
            Self::Pdf => 100_000_000,
        }
    }
}

/// What a click on a finished download does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opening {
    /// It could run something, so it is only shown in its folder.
    OnlyFolder,
    Preview(PreviewKind),
    Program,
}

/// `runs` is whether the desktop counts the content type as a kind of program.
pub fn opening(name: &str, content_type: &str, runs: bool) -> Opening {
    let extension = name.rsplit_once('.').map(|(_, end)| end.to_ascii_lowercase());
    let by_name = extension.is_some_and(|end| RUNNABLE_EXTENSIONS.contains(&end.as_str()));
    if by_name || RUNNABLE_TYPES.contains(&content_type) {
        return Opening::OnlyFolder;
    }
    if let Some(image) = IMAGE_TYPES.iter().find(|image| **image == content_type) {
        Opening::Preview(PreviewKind::Image(image))
    } else if content_type == "application/pdf" {
        Opening::Preview(PreviewKind::Pdf)
    } else if TEXT_TYPES.contains(&content_type)
        || (content_type.starts_with("text/") && content_type != "text/rtf")
    {
        // Only the text is shown, so not even a script can do anything here.
        Opening::Preview(PreviewKind::Text)
    } else if runs {
        Opening::OnlyFolder
    } else {
        Opening::Program
    }
}

pub fn failure_reason(http_status: Option<u32>, message: &str) -> String {
    match http_status {
        Some(status @ (401 | 403)) => format!("The server refused it (error {status})."),
        Some(status @ (404 | 410)) => format!("The file is not on the server (error {status})."),
        Some(status @ 500..) => format!("The server had a problem (error {status})."),
        Some(status @ 400..) => format!("The server sent an error ({status})."),
        _ => Some(plain_line(message, MAX_REASON_CHARS))
            .filter(|line| !line.is_empty())
            .unwrap_or_else(|| "The download stopped.".to_string()),
    }
}

/// Whether less arrived than the server promised, which WebKit does not tell for every connection.
/// The total of a packed file says nothing about what is written after unpacking.
pub fn is_cut_off(received: u64, total: Option<u64>, is_packed: bool) -> bool {
    !is_packed && total.is_some_and(|total| received < total)
}

/// The speed over the last few samples.
#[derive(Debug, Default)]
pub struct Speed(VecDeque<(f64, u64)>);

impl Speed {
    pub fn add(&mut self, seconds: f64, received: u64) {
        if self.0.len() == SPEED_SAMPLES {
            self.0.pop_front();
        }
        self.0.push_back((seconds, received));
    }

    pub fn per_second(&self) -> u64 {
        let (Some((start, first)), Some((end, last))) = (self.0.front(), self.0.back()) else {
            return 0;
        };
        if end <= start {
            return 0;
        }
        (last.saturating_sub(*first) as f64 / (end - start)) as u64
    }
}

/// How much of all running downloads is there, unless the size of one is unknown.
pub fn percent(received_and_total: &[(u64, Option<u64>)]) -> Option<u8> {
    let (mut all_received, mut all) = (0.0, 0.0);
    for &(received, total) in received_and_total {
        let total = total?;
        all_received += received.min(total) as f64;
        all += total as f64;
    }
    (all > 0.0).then(|| (all_received / all * 100.0) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(n: u32, status: DownloadStatus) -> Download {
        Download {
            id: uuid::Uuid::from_u128(u128::from(n)).to_string(),
            service_id: "svc".to_string(),
            name: format!("file-{n}.txt"),
            status,
            path: None,
            size: 0,
            reason: String::new(),
            url: Some("https://example.com/file?token=secret".to_string()),
        }
    }

    fn names(list: &DownloadList) -> Vec<&str> {
        list.entries().iter().map(|entry| entry.name.as_str()).collect()
    }

    #[test]
    fn a_file_name_has_no_path_and_no_hidden_characters() {
        for (raw, safe) in [
            ("report.pdf", "report.pdf"),
            ("../../etc/passwd", "passwd"),
            ("..\\..\\evil.txt", "evil.txt"),
            ("/", "download"),
            ("..", "download"),
            ("", "download"),
            (" \t ", "download"),
            (".bashrc", "bashrc"),
            ("... .profile", "profile"),
            ("a\0b\u{7f}\u{1b}c.txt", "abc.txt"),
            ("two\nlines.txt", "two lines.txt"),
            ("invoice\u{202e}fdp.exe", "invoicefdp.exe"),
            ("\u{2066}\u{200f}\u{61c}\u{feff}\u{200b}x\u{2060}.txt", "x.txt"),
            ("invoice.pdf          .exe", "invoice.pdf .exe"),
            ("invoice.pdf\u{2800}\u{3164}\u{115f}\u{1160}\u{ffa0}\u{ad}.exe", "invoice.pdf.exe"),
            ("name.txt. . ", "name.txt"),
            ("Übung 写真.png", "Übung 写真.png"),
        ] {
            assert_eq!(safe_file_name(raw), safe, "{raw:?}");
        }
    }

    #[test]
    fn a_long_name_keeps_its_extension_and_fits_the_file_system() {
        for (raw, end) in [
            (format!("{}.pdf", "a".repeat(5000)), "a.pdf"),
            (format!("{}.tar.gz", "写".repeat(500)), "写.tar.gz"),
            (format!("x.{}", "e".repeat(5000)), "e"),
            (".".repeat(5000) + &"b".repeat(5000), "b"),
        ] {
            let name = safe_file_name(&raw);
            assert!(name.len() <= MAX_NAME_BYTES && name.ends_with(end), "{name}");
            assert!(numbered(&name, 1000).len() < 255);
        }
    }

    #[test]
    fn a_number_goes_before_the_extension() {
        assert_eq!(numbered("a.txt", 0), "a.txt");
        assert_eq!(numbered("a.txt", 2), "a (2).txt");
        assert_eq!(numbered("a.tar.gz", 1), "a (1).tar.gz");
        assert_eq!(numbered("Makefile", 1), "Makefile (1)");
        assert_eq!(numbered("v1. all my notes", 1), "v1. all my notes (1)");
    }

    #[test]
    fn only_a_plain_web_address_is_kept_for_a_retry() {
        let kept = |url| retry_address(url, Some("GET"));
        assert_eq!(kept("https://a.example/f?sig=1#part").as_deref(), Some("https://a.example/f?sig=1"));
        assert_eq!(kept("https://me:pass@a.example/f").as_deref(), Some("https://a.example/f"));
        assert_eq!(kept("blob:https://a.example/1"), None);
        assert_eq!(kept("data:text/plain,secret"), None);
        assert_eq!(kept("file:///etc/passwd"), None);
        assert_eq!(kept(&format!("https://a.example/{}", "x".repeat(10_000))), None);
        assert_eq!(retry_address("https://a.example/f", Some("POST")), None);
    }

    #[test]
    fn files_that_could_run_are_never_opened() {
        for name in [
            "setup.exe", "Setup.EXE", "a.sh", "a.desktop", "a.jar", "a.AppImage", "a.deb", "a.py",
            "a.txt.bat", "a.flatpakref", "a.docm", "a.run",
        ] {
            assert_eq!(opening(name, "text/plain", false), Opening::OnlyFolder, "{name}");
        }
        for kind in ["application/x-executable", "application/x-shellscript", "application/x-desktop"] {
            assert_eq!(opening("notes", kind, false), Opening::OnlyFolder, "{kind}");
        }
        assert_eq!(opening("thing", "application/x-new-script", true), Opening::OnlyFolder);
    }

    #[test]
    fn pictures_text_and_pdf_are_previewed_and_the_rest_goes_to_a_program() {
        use Opening::{Preview, Program};
        for (name, kind, expected) in [
            ("a.png", "image/png", Preview(PreviewKind::Image("image/png"))),
            ("a.svg", "image/svg+xml", Preview(PreviewKind::Image("image/svg+xml"))),
            ("a.pdf", "application/pdf", Preview(PreviewKind::Pdf)),
            ("a.txt", "text/plain", Preview(PreviewKind::Text)),
            ("a.html", "text/html", Preview(PreviewKind::Text)),
            ("a.xhtml", "application/xhtml+xml", Preview(PreviewKind::Text)),
            ("a.json", "application/json", Preview(PreviewKind::Text)),
            ("a.rs", "text/rust", Preview(PreviewKind::Text)),
            ("a.js", "text/javascript", Preview(PreviewKind::Text)),
            ("a.heic", "image/heic", Program),
            ("a.rtf", "text/rtf", Program),
            ("a.odt", "application/vnd.oasis.opendocument.text", Program),
        ] {
            let runs = kind == "text/javascript";
            assert_eq!(opening(name, kind, runs), expected, "{name}");
        }
    }

    #[test]
    fn the_newest_download_is_first_and_a_running_one_is_never_dropped() {
        let mut list = DownloadList::default();
        for n in 0..250 {
            let status = if n == 3 { DownloadStatus::Running } else { DownloadStatus::Finished };
            list.add(entry(n, status));
        }
        assert_eq!(list.entries().len(), MAX_ENTRIES);
        assert_eq!(list.entries()[0].name, "file-249.txt");
        assert_eq!(list.entries()[MAX_ENTRIES - 1].name, "file-3.txt");
        list.clear();
        assert_eq!(names(&list), ["file-3.txt"]);
    }

    #[test]
    fn an_ended_download_keeps_its_address_only_when_a_retry_needs_it() {
        let mut list = DownloadList::default();
        for n in 1..=3 {
            list.add(entry(n, DownloadStatus::Running));
        }
        let ids: Vec<String> = list.entries().iter().map(|entry| entry.id.clone()).collect();
        assert!(list.finish(&ids[0], "/d/file-3 (1).txt".to_string(), 12));
        assert!(list.stop(&ids[1], DownloadStatus::Failed, "No connection.".to_string()));
        assert!(list.stop(&ids[2], DownloadStatus::Cancelled, String::new()));
        // The first end counts: WebKit reports a cancelled download as failed too.
        assert!(!list.stop(&ids[2], DownloadStatus::Failed, "x".to_string()));
        assert!(!list.finish(&ids[2], "/d/x".to_string(), 1));

        let [done, failed, cancelled] = list.entries() else { panic!() };
        assert_eq!((done.name.as_str(), done.size), ("file-3 (1).txt", 12));
        assert_eq!(done.url, None);
        assert_eq!(failed.reason, "No connection.");
        assert!(failed.url.is_some() && cancelled.url.is_some());
        assert_eq!(cancelled.status, DownloadStatus::Cancelled);
    }

    #[test]
    fn deleting_a_service_removes_only_its_downloads() {
        let mut list = DownloadList::default();
        list.add(entry(1, DownloadStatus::Finished));
        list.add(Download { service_id: "other".to_string(), ..entry(2, DownloadStatus::Running) });
        list.remove_service("svc");
        assert_eq!(names(&list), ["file-2.txt"]);
        list.remove("not there");
        list.remove(&entry(2, DownloadStatus::Running).id);
        assert!(list.entries().is_empty());
    }

    #[test]
    fn history_loads_without_its_damaged_entries() {
        let mut list = DownloadList::default();
        list.add(Download {
            path: Some("/d/file-1.txt".to_string()),
            url: None,
            ..entry(1, DownloadStatus::Finished)
        });
        list.add(entry(2, DownloadStatus::Failed));
        let mut saved = serde_json::to_value(&list).unwrap();
        assert_eq!(DownloadList::from_saved(saved.to_string().as_bytes()), list);

        let items = saved.as_array_mut().unwrap();
        let mut unusual = items[1].clone();
        unusual["id"] = "../../x".into();
        let mut future = items[1].clone();
        future["status"] = "paused".into();
        let duplicate = items[0].clone();
        items.extend([unusual, future, duplicate, 7.into(), serde_json::Value::Null]);
        assert_eq!(DownloadList::from_saved(saved.to_string().as_bytes()), list);

        for damaged in [&b"{broken"[..], b"", b"{}", b"\xff\0", b"null"] {
            assert_eq!(DownloadList::from_saved(damaged), DownloadList::default());
        }
    }

    #[test]
    fn loaded_values_are_checked_again() {
        let mut odd = entry(1, DownloadStatus::Finished);
        odd.name = "../\u{202e}a\0.txt".to_string();
        odd.path = Some("relative/a.txt".to_string());
        odd.url = Some("file:///etc/passwd".to_string());
        odd.reason = format!("a\0b\n{}", "c".repeat(5000));
        let saved = serde_json::to_vec(&[odd]).unwrap();
        let list = DownloadList::from_saved(&saved);
        let loaded = &list.entries()[0];
        assert_eq!((loaded.name.as_str(), &loaded.path, &loaded.url), ("a.txt", &None, &None));
        assert!(loaded.reason.starts_with("a b c") && loaded.reason.chars().count() <= 201);
    }

    #[test]
    fn a_download_that_a_crash_cut_off_can_be_tried_again() {
        let saved = serde_json::to_vec(&[entry(1, DownloadStatus::Running)]).unwrap();
        let list = DownloadList::from_saved(&saved);
        assert_eq!(list.entries()[0].status, DownloadStatus::Failed);
        assert!(!list.entries()[0].reason.is_empty() && list.entries()[0].url.is_some());
    }

    #[test]
    fn a_failure_is_told_in_plain_words() {
        assert_eq!(failure_reason(Some(403), "Forbidden"), "The server refused it (error 403).");
        assert_eq!(failure_reason(Some(404), "x"), "The file is not on the server (error 404).");
        assert_eq!(failure_reason(Some(500), "x"), "The server had a problem (error 500).");
        assert_eq!(failure_reason(Some(418), "x"), "The server sent an error (418).");
        assert_eq!(failure_reason(Some(200), "No <b>\0space\u{202e}"), "No <b> space");
        assert_eq!(failure_reason(None, " \n"), "The download stopped.");
    }

    #[test]
    fn a_download_is_cut_off_when_less_arrived_than_the_server_promised() {
        assert!(is_cut_off(1_000_000, Some(5_000_000), false));
        assert!(is_cut_off(0, Some(1), false));
        assert!(!is_cut_off(5_000_000, Some(5_000_000), false));
        assert!(!is_cut_off(10, Some(5), false));
        assert!(!is_cut_off(10, None, false));
        // The server tells the packed size, and the unpacked file can be smaller.
        assert!(!is_cut_off(3, Some(23), true));
    }

    #[test]
    fn speed_is_that_of_the_last_seconds() {
        let mut speed = Speed::default();
        assert_eq!(speed.per_second(), 0);
        for second in 0..10 {
            speed.add(f64::from(second), 1000 * second as u64);
        }
        assert_eq!(speed.per_second(), 1000);
        for second in 10..20 {
            speed.add(f64::from(second), 9000);
        }
        assert_eq!(speed.per_second(), 0);
    }

    #[test]
    fn a_percentage_needs_every_total() {
        assert_eq!(percent(&[(50, Some(100)), (0, Some(100))]), Some(25));
        assert_eq!(percent(&[(50, Some(100)), (10, None)]), None);
        // The server can claim less than it sends.
        assert_eq!(percent(&[(500, Some(100))]), Some(100));
        assert_eq!(percent(&[(0, Some(0))]), None);
        assert_eq!(percent(&[]), None);
        assert_eq!(percent(&[(u64::MAX, Some(u64::MAX)), (0, Some(u64::MAX))]), Some(50));
    }
}
