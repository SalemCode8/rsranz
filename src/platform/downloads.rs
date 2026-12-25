use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::domain::downloads::{numbered, opening, Opening};

const MAX_NUMBER: u32 = 9999;
const FILE_MANAGER: &str = "org.freedesktop.FileManager1";
const FILE_MANAGER_PATH: &str = "/org/freedesktop/FileManager1";
const CALL_TIMEOUT_MS: i32 = 5000;
/// WebKit writes the whole address of a download into this attribute of the file.
const ORIGIN: &str = "xattr::xdg.origin.url";

/// The download folder of the user, created if it is missing.
pub fn download_folder() -> io::Result<PathBuf> {
    let folder = glib::user_special_dir(glib::UserDirectory::Downloads)
        .unwrap_or_else(|| glib::home_dir().join("Downloads"));
    fs::create_dir_all(&folder)?;
    Ok(folder)
}

/// Hidden and with another name, so that an unfinished file does not look like a finished one. The
/// id is random, so nothing can lie in wait at this path.
pub fn partial_path(folder: &Path, id: &str) -> PathBuf {
    folder.join(format!(".switchboard-{id}.part"))
}

/// Deletes what is left of a download that did not finish.
pub fn remove_partial(partial: &Path) {
    for file in unfinished_files(partial) {
        let _ = fs::remove_file(file);
    }
}

/// WebKit writes to a second file until it has everything.
fn unfinished_files(partial: &Path) -> [PathBuf; 2] {
    [partial.to_path_buf(), partial.with_extension("part.wkdownload")]
}

/// Gives a finished download its name, or the next free one like it.
pub fn place(partial: &Path, folder: &Path, name: &str) -> io::Result<PathBuf> {
    for number in 0..=MAX_NUMBER {
        let target = folder.join(numbered(name, number));
        // Claims the name. This fails for a symlink too, and no two downloads can get the same name.
        match fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            claimed => drop(claimed?),
        }
        let moved = fs::rename(partial, &target);
        if moved.is_err() {
            let _ = fs::remove_file(&target);
        } else {
            // The address can hold a secret, which would go wherever the file is copied.
            let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
            let file = gio::File::for_path(&target);
            let _ = file.set_attribute_string(ORIGIN, "", flags, gio::Cancellable::NONE);
        }
        return moved.map(|()| target);
    }
    Err(ErrorKind::AlreadyExists.into())
}

/// The process of WebKit that writes a download. WebKit runs one for each session and does not
/// tell which, but only that one has the file open.
pub fn writing_process(partial: &Path) -> Option<u32> {
    only_process_with(&unfinished_files(partial))
}

/// The process of WebKit for a session, known by the files in its folder. There is none while an
/// old one still ends beside the new one.
pub fn session_process(folder: &Path) -> Option<u32> {
    only_process_with(&[folder.to_path_buf()])
}

fn only_process_with(places: &[PathBuf]) -> Option<u32> {
    let places: Vec<_> = places.iter().filter_map(|place| place.canonicalize().ok()).collect();
    let entries = fs::read_dir("/proc").ok()?.flatten();
    let ids = entries.filter_map(|entry| entry.file_name().to_str()?.parse().ok());
    let mut ids = ids.filter(|id| is_network_process_running(*id) && has_open(*id, &places));
    let id = ids.next()?;
    ids.next().is_none().then_some(id)
}

/// Whether the process has one of these files open, or one inside of these folders.
fn has_open(id: u32, places: &[PathBuf]) -> bool {
    let open = fs::read_dir(format!("/proc/{id}/fd")).into_iter().flatten().flatten();
    open.filter_map(|file| fs::read_link(file.path()).ok())
        .any(|path| places.iter().any(|place| path.starts_with(place)))
}

pub fn is_network_process_running(id: u32) -> bool {
    let stat = fs::read(format!("/proc/{id}/stat")).unwrap_or_default();
    is_network_process(&String::from_utf8_lossy(&stat), std::process::id())
}

/// Reads "id (name) state parent …", where Linux cuts the name to 15 letters.
fn is_network_process(stat: &str, parent: u32) -> bool {
    let Some((name, rest)) = stat.rsplit_once(')') else {
        return false;
    };
    let mut rest = rest.split_whitespace();
    let is_running = rest.next().is_some_and(|state| !matches!(state, "Z" | "X"));
    let has_parent = rest.next().is_some_and(|id| id.parse() == Ok(parent));
    name.split_once('(').is_some_and(|(_, name)| name == "WebKitNetworkPr") && is_running && has_parent
}

/// Whether the file is still there, and still a file.
pub fn is_there(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
}

/// What a click on the file should do, by its name and its content.
pub fn opening_of(path: &str) -> Result<Opening, glib::Error> {
    let file = gio::File::for_path(path);
    let attribute = gio::FILE_ATTRIBUTE_STANDARD_CONTENT_TYPE;
    let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
    let info = file.query_info(attribute, flags, gio::Cancellable::NONE)?;
    let content_type = info.content_type().unwrap_or_default();
    let name = path.rsplit('/').next().unwrap_or_default();
    let runs = gio::content_type_is_a(&content_type, "application/x-executable");
    Ok(opening(name, &content_type, runs))
}

pub fn open_with_default_program(path: &str) -> Result<(), glib::Error> {
    let uri = gio::File::for_path(path).uri();
    gio::AppInfo::launch_default_for_uri(&uri, gio::AppLaunchContext::NONE)
}

/// Selects the file in the file manager, or only opens its folder if that is not possible.
pub async fn show_in_folder(
    bus: Option<gio::DBusConnection>,
    path: String,
) -> Result<(), glib::Error> {
    let file = gio::File::for_path(&path);
    if let Some(bus) = bus {
        let args = (vec![file.uri().to_string()], "").to_variant();
        let shown = bus
            .call_future(
                Some(FILE_MANAGER),
                FILE_MANAGER_PATH,
                FILE_MANAGER,
                "ShowItems",
                Some(&args),
                None,
                gio::DBusCallFlags::NONE,
                CALL_TIMEOUT_MS,
            )
            .await;
        if shown.is_ok() {
            return Ok(());
        }
    }
    let folder = file.parent().map(|folder| folder.uri()).unwrap_or_default();
    gio::AppInfo::launch_default_for_uri(&folder, gio::AppLaunchContext::NONE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("switchboard-downloads-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn partial(folder: &Path, id: &str) -> PathBuf {
        let path = partial_path(folder, id);
        fs::write(&path, id).unwrap();
        path
    }

    #[test]
    fn a_finished_file_never_replaces_another() {
        let dir = temp_dir();
        for (id, name) in [("1", "a.txt"), ("2", "a (1).txt"), ("3", "a (2).txt")] {
            let placed = place(&partial(&dir, id), &dir, "a.txt").unwrap();
            assert_eq!(placed, dir.join(name));
        }
        for (id, name) in [("1", "a.txt"), ("2", "a (1).txt"), ("3", "a (2).txt")] {
            assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), id);
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_symlink_or_folder_with_the_name_is_left_alone() {
        let (dir, outside) = (temp_dir(), temp_dir());
        fs::write(outside.join("kept"), "kept").unwrap();
        symlink(outside.join("kept"), dir.join("a.txt")).unwrap();
        symlink(outside.join("missing"), dir.join("a (1).txt")).unwrap();
        fs::create_dir(dir.join("a (2).txt")).unwrap();
        let placed = place(&partial(&dir, "1"), &dir, "a.txt").unwrap();
        assert_eq!(placed, dir.join("a (3).txt"));
        assert_eq!(fs::read_to_string(outside.join("kept")).unwrap(), "kept");
        assert!(!outside.join("missing").exists());
        let _ = (fs::remove_dir_all(dir), fs::remove_dir_all(outside));
    }

    #[test]
    fn downloads_that_finish_together_get_their_own_files() {
        let dir = temp_dir();
        let workers: Vec<_> = (0..16)
            .map(|n| {
                let (dir, partial) = (dir.clone(), partial(&dir, &n.to_string()));
                std::thread::spawn(move || place(&partial, &dir, "a.txt").unwrap())
            })
            .collect();
        let bodies: std::collections::HashSet<String> = workers
            .into_iter()
            .map(|worker| fs::read_to_string(worker.join().unwrap()).unwrap())
            .collect();
        assert_eq!(bodies.len(), 16);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_partial_leaves_no_empty_file() {
        let dir = temp_dir();
        assert!(place(&partial_path(&dir, "1"), &dir, "a.txt").is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn what_is_left_of_a_download_is_removed_with_the_file_of_webkit() {
        let dir = temp_dir();
        let path = partial(&dir, "1");
        fs::write(dir.join(".switchboard-1.part.wkdownload"), "x").unwrap();
        fs::write(dir.join("a.txt"), "x").unwrap();
        remove_partial(&path);
        remove_partial(&path);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_finished_file_does_not_carry_its_address() {
        let dir = temp_dir();
        let partial = partial(&dir, "1");
        let address = |path: &Path| {
            let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
            let info = gio::File::for_path(path).query_info(ORIGIN, flags, gio::Cancellable::NONE);
            info.unwrap().attribute_string(ORIGIN).unwrap_or_default()
        };
        let secret = "https://example.com/a?token=secret";
        let marked = gio::File::for_path(&partial).set_attribute_string(
            ORIGIN,
            secret,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        );
        // Not every file system can hold it.
        if marked.is_ok() {
            assert_eq!(address(&partial), secret);
        }
        assert_eq!(address(&place(&partial, &dir, "a.txt").unwrap()), "");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_process_is_the_one_that_downloads_only_while_it_runs_for_this_app() {
        let stat = |name: &str, state: &str, parent: u32| {
            format!("71 ({name}) {state} {parent} 71 71 0 -1 4194304")
        };
        assert!(is_network_process(&stat("WebKitNetworkPr", "S", 7), 7));
        assert!(!is_network_process(&stat("WebKitNetworkPr", "Z", 7), 7));
        assert!(!is_network_process(&stat("WebKitNetworkPr", "S", 8), 7));
        assert!(!is_network_process(&stat("WebKitWebProces", "S", 7), 7));
        assert!(!is_network_process(&stat("a) S 7 (WebKitNetworkPr", "S", 8), 7));
        assert!(!is_network_process("", 7));
    }

    #[test]
    fn a_process_is_known_by_the_file_it_has_open() {
        let dir = temp_dir();
        let (partial, other) = (partial_path(&dir, "one"), partial_path(&dir, "other"));
        let [_, second] = unfinished_files(&partial);
        let _open = fs::File::create(&second).unwrap();
        fs::write(&other, "").unwrap();
        let id = std::process::id();
        assert!(has_open(id, &[partial.clone(), second.canonicalize().unwrap()]));
        assert!(!has_open(id, &unfinished_files(&other)) && !has_open(id, &[]));
        let session = dir.join("session");
        fs::create_dir_all(session.join("data")).unwrap();
        fs::create_dir_all(dir.join("session-2")).unwrap();
        let _cookies = fs::File::create(session.join("data/cookies.sqlite")).unwrap();
        assert!(has_open(id, std::slice::from_ref(&session)));
        assert!(!has_open(id, &[dir.join("session-2")]));
        // Only a process of WebKit counts.
        assert_eq!((writing_process(&partial), session_process(&session)), (None, None));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn only_a_real_file_counts_as_there() {
        let dir = temp_dir();
        fs::write(dir.join("a.txt"), "x").unwrap();
        symlink(dir.join("a.txt"), dir.join("link")).unwrap();
        let there = |name: &str| is_there(dir.join(name).to_str().unwrap());
        assert!(there("a.txt") && !there("link") && !there("") && !there("missing"));
        let _ = fs::remove_dir_all(dir);
    }
}
