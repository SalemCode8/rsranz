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
    let _ = fs::remove_file(partial);
    // WebKit writes to a second file until it has everything.
    let _ = fs::remove_file(partial.with_extension("part.wkdownload"));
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
        }
        return moved.map(|()| target);
    }
    Err(ErrorKind::AlreadyExists.into())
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
    fn only_a_real_file_counts_as_there() {
        let dir = temp_dir();
        fs::write(dir.join("a.txt"), "x").unwrap();
        symlink(dir.join("a.txt"), dir.join("link")).unwrap();
        let there = |name: &str| is_there(dir.join(name).to_str().unwrap());
        assert!(there("a.txt") && !there("link") && !there("") && !there("missing"));
        let _ = fs::remove_dir_all(dir);
    }
}
