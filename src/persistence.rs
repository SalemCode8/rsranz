use std::cell::RefCell;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};

use crate::domain::downloads::DownloadList;
use crate::domain::state::sanitize_loaded_state;
use crate::domain::tabs::TABS_SESSION;
use crate::domain::types::AppState;

const STATE_FILE: &str = "state.json";
const DATABASE_FILE: &str = "switchboard.db";
const DOWNLOADS_FILE: &str = "downloads.json";
const DELETED_DIR: &str = "deleted";
const ICON_FILE: &str = "icon.png";

#[derive(Debug, Clone)]
pub struct SessionPaths {
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub favicon_dir: PathBuf,
    pub cookie_file: PathBuf,
}

#[derive(Debug, Clone)]
pub struct StateStore {
    base_dir: PathBuf,
    // State file content that can be overwritten without losing anything.
    replaceable: RefCell<Option<Vec<u8>>>,
}

impl StateStore {
    pub fn from_env() -> Self {
        let base_dir = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|home| PathBuf::from(home).join(".local/share"))
            })
            .unwrap_or_else(|| PathBuf::from("."))
            .join("switchboard-native");
        Self {
            base_dir,
            replaceable: RefCell::default(),
        }
    }

    #[cfg(test)]
    pub fn with_base_dir(base_dir: impl Into<PathBuf>) -> Self {
        Self {
            base_dir: base_dir.into(),
            replaceable: RefCell::default(),
        }
    }

    pub fn state_path(&self) -> PathBuf {
        self.base_dir.join(STATE_FILE)
    }

    pub fn database_path(&self) -> PathBuf {
        self.base_dir.join(DATABASE_FILE)
    }

    pub fn session_paths(&self, service_id: &str) -> SessionPaths {
        let root = self.base_dir.join("sessions").join(service_id);
        SessionPaths {
            cookie_file: root.join("data/cookies.sqlite"),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
            favicon_dir: root.join("favicons"),
        }
    }

    /// Creates the folders of a session. The data folder holds logins, so only its owner may open it.
    pub fn create_session(&self, service_id: &str) -> io::Result<SessionPaths> {
        let paths = self.session_paths(service_id);
        for dir in [&paths.data_dir, &paths.cache_dir, &paths.favicon_dir] {
            fs::create_dir_all(dir)?;
        }
        fs::set_permissions(&paths.data_dir, fs::Permissions::from_mode(0o700))?;
        Ok(paths)
    }

    /// The icon the user chose for a service. It lives in the session folder, so it is deleted with it.
    pub fn read_icon(&self, service_id: &str) -> io::Result<Vec<u8>> {
        fs::read(self.icon_path(service_id)?)
    }

    pub fn save_icon(&self, service_id: &str, png: &[u8]) -> io::Result<()> {
        let path = self.icon_path(service_id)?;
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let tmp = unique_temp_path(&path);
        fs::write(&tmp, png)?;
        fs::rename(&tmp, &path)
    }

    pub fn remove_icon(&self, service_id: &str) -> io::Result<()> {
        match fs::remove_file(self.icon_path(service_id)?) {
            Err(err) if err.kind() != ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        }
    }

    pub fn load_downloads(&self) -> DownloadList {
        DownloadList::from_saved(&fs::read(self.base_dir.join(DOWNLOADS_FILE)).unwrap_or_default())
    }

    /// The addresses in it can hold secrets, so only its owner may read the file.
    pub fn save_downloads(&self, downloads: &DownloadList) -> io::Result<()> {
        fs::create_dir_all(&self.base_dir)?;
        let raw = serde_json::to_vec_pretty(downloads)?;
        replace_private(&self.base_dir.join(DOWNLOADS_FILE), &raw)
    }

    fn icon_path(&self, service_id: &str) -> io::Result<PathBuf> {
        if !names_one_folder(service_id) {
            return Err(io::Error::new(ErrorKind::InvalidInput, "unusual service id"));
        }
        Ok(self.base_dir.join("sessions").join(service_id).join(ICON_FILE))
    }

    /// Makes the next start delete the data of a service, if the state file no longer names it.
    pub fn note_deletion(&self, service_id: &str) -> io::Result<()> {
        if !names_one_folder(service_id) {
            return Err(io::Error::new(ErrorKind::InvalidInput, "unusual service id"));
        }
        let notes = self.base_dir.join(DELETED_DIR);
        fs::create_dir_all(&notes)?;
        fs::write(notes.join(service_id), "")
    }

    /// Permanently deletes the logins, site data and cache of a service. WebKit may still be
    /// writing to the folder, so a note for `finish_deletions` stays behind.
    pub fn remove_session(&self, service_id: &str) -> io::Result<()> {
        if !names_one_folder(service_id) {
            return Err(io::Error::new(ErrorKind::InvalidInput, "unusual service id"));
        }
        let noted = self.note_deletion(service_id);
        match fs::remove_dir_all(self.base_dir.join("sessions").join(service_id)) {
            Err(err) if err.kind() != ErrorKind::NotFound => Err(err),
            _ => noted,
        }
    }

    /// Deletes the logins, site data and cache of the browser tabs, while no view uses them.
    pub fn remove_tabs_session(&self) -> io::Result<()> {
        match fs::remove_dir_all(self.base_dir.join("sessions").join(TABS_SESSION)) {
            Err(err) if err.kind() != ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        }
    }

    /// Finishes the deletions of earlier runs. Call it before any page is loaded. A service that the
    /// state file names again came back with a backup, so its data is kept.
    pub fn finish_deletions(&self) -> io::Result<()> {
        let notes = match fs::read_dir(self.base_dir.join(DELETED_DIR)) {
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            notes => notes?,
        };
        let state = match fs::read(self.state_path()) {
            Err(err) if err.kind() == ErrorKind::NotFound => Vec::new(),
            raw => raw?,
        };
        let state = String::from_utf8_lossy(&state);
        let mut outcome = Ok(());
        for note in notes {
            let note = note?;
            let name = note.file_name();
            let id = name.to_string_lossy();
            let deleted = if id == TABS_SESSION || state.contains(&format!("\"{id}\"")) {
                Ok(())
            } else {
                self.remove_session(&id)
            };
            let finished = deleted.and_then(|()| fs::remove_file(note.path()));
            if finished.is_err() {
                outcome = finished;
            }
        }
        outcome
    }

    pub fn load(&self) -> AppState {
        self.read_loadable().unwrap_or_else(AppState::initial)
    }

    fn read_loadable(&self) -> Option<AppState> {
        let raw = fs::read(self.state_path()).ok()?;
        let state = sanitize_loaded_state(serde_json::from_slice(&raw).ok()?)?;
        let on_disk: serde_json::Value = serde_json::from_slice(&raw).ok()?;
        if serde_json::to_value(&state).is_ok_and(|kept| kept == on_disk) {
            self.replaceable.replace(Some(raw));
        }
        Some(state)
    }

    fn back_up_unknown(&self) -> Result<()> {
        let target = self.state_path();
        let current = match fs::read(&target) {
            Ok(raw) => Some(raw),
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err).with_context(|| format!("read {}", target.display())),
        };
        if current == *self.replaceable.borrow() {
            return Ok(());
        }
        let backup = target.with_file_name(format!("{STATE_FILE}.{}.bak", uuid::Uuid::new_v4()));
        // Not a rename: the state file must stay in place if a later step of the save fails.
        fs::hard_link(&target, &backup)
            .or_else(|_| fs::copy(&target, &backup).map(drop))
            .with_context(|| {
                format!("back up state {} to {}", target.display(), backup.display())
            })?;
        self.replaceable.replace(current);
        Ok(())
    }

    pub fn save(&self, state: &AppState) -> Result<()> {
        fs::create_dir_all(&self.base_dir)
            .with_context(|| format!("create {}", self.base_dir.display()))?;
        let serialized = serde_json::to_string_pretty(state).context("serialize app state")?;
        self.back_up_unknown()?;
        let target = self.state_path();
        // It names the pages open in tabs, and an address can hold a login.
        replace_private(&target, serialized.as_bytes())
            .with_context(|| format!("replace {}", target.display()))?;
        self.replaceable.replace(Some(serialized.into_bytes()));
        Ok(())
    }
}

/// Ids come from a file the user can edit. Any other id could point outside its session folder.
pub fn names_one_folder(service_id: &str) -> bool {
    let first = Path::new(service_id).components().next();
    !service_id.contains('/') && matches!(first, Some(Component::Normal(_)))
}

/// Replaces a file as a whole, or leaves it as it was. Only its owner can read the new one.
fn replace_private(target: &Path, raw: &[u8]) -> io::Result<()> {
    let tmp = unique_temp_path(target);
    let saved = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut file| file.write_all(raw))
        .and_then(|()| fs::rename(&tmp, target));
    if saved.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    saved
}

pub fn unique_temp_path(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(STATE_FILE);
    target.with_file_name(format!(".{name}.{}.tmp", uuid::Uuid::new_v4()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("switchboard-native-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn load_returns_initial_state_when_missing() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        let state = store.load();
        assert_eq!(state.workspaces.len(), 1);
        assert!(state.services.is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn save_and_load_round_trips_atomically() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        let mut n = 0usize;
        let mut make_id = || {
            n += 1;
            format!("id-{n}")
        };
        let mut state = AppState::initial_with_id(&mut make_id);
        state
            .create_service("Linear", "linear.app", None, "", "", true, &mut make_id)
            .unwrap();
        store.save(&state).unwrap();
        assert_eq!(store.load(), state);
        assert_eq!(fs::metadata(store.state_path()).unwrap().permissions().mode() & 0o777, 0o600);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_icon_is_replaced_removed_and_deleted_with_its_service() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        store.remove_icon("svc").unwrap();
        for png in [b"one", b"two"] {
            store.save_icon("svc", png).unwrap();
            assert_eq!(store.read_icon("svc").unwrap(), png);
        }
        assert_eq!(dir_entries(&dir.join("sessions/svc")), [dir.join("sessions/svc/icon.png")]);
        store.remove_icon("svc").unwrap();
        assert!(store.read_icon("svc").is_err());

        store.save_icon("svc", b"one").unwrap();
        store.remove_session("svc").unwrap();
        assert!(!dir.join("sessions/svc").exists());

        for id in ["", ".", "..", "../svc", "a/b", "/svc"] {
            assert!(store.save_icon(id, b"one").is_err(), "{id}");
            assert!(store.read_icon(id).is_err() && store.remove_icon(id).is_err(), "{id}");
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn downloads_are_saved_for_the_owner_only_and_apart_from_the_state() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(dir.join("new"));
        assert_eq!(store.load_downloads(), DownloadList::default());

        let raw = br#"[{"id":"00000000-0000-0000-0000-000000000001","service_id":"svc","name":"a.txt",
            "status":"failed","reason":"No connection.","url":"https://example.com/a?key=1"}]"#;
        let downloads = DownloadList::from_saved(raw);
        assert_eq!(downloads.entries().len(), 1);
        for _ in 0..2 {
            store.save_downloads(&downloads).unwrap();
            assert_eq!(store.load_downloads(), downloads);
        }
        let file = dir.join("new/downloads.json");
        assert_eq!(dir_entries(&dir.join("new")), [dir.join("new/downloads.json")]);
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);

        fs::write(&file, "{broken").unwrap();
        assert_eq!(store.load_downloads(), DownloadList::default());
        store.save_downloads(&downloads).unwrap();
        assert_eq!(store.load_downloads(), downloads);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_save_leaves_nothing_behind() {
        let dir = temp_dir();
        // A folder in the place of the file lets the write work and the rename fail.
        let target = dir.join("target");
        fs::create_dir_all(target.join("full")).unwrap();
        assert!(replace_private(&target, b"secret").is_err());
        assert_eq!(dir_entries(&dir), [target]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn load_falls_back_on_corrupt_json() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        fs::write(store.state_path(), "{broken json").unwrap();
        let state = store.load();
        assert_eq!(state.workspaces.len(), 1);
        assert!(state.services.is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    fn dir_entries(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()).collect()
    }

    fn backup_contents(store: &StateStore, dir: &Path) -> Vec<Vec<u8>> {
        dir_entries(dir)
            .into_iter()
            .filter(|path| *path != store.state_path())
            .map(|path| fs::read(path).unwrap())
            .collect()
    }

    #[test]
    fn save_preserves_unloadable_state_byte_for_byte() {
        let mut newer = AppState::initial();
        newer.version = 2;
        let mut no_workspaces = AppState::initial();
        no_workspaces.workspaces.clear();
        let cases = [
            ("corrupt json", b"{broken json\r\n".to_vec()),
            ("not utf-8", vec![0xff, 0x00, 0xfe]),
            ("unknown version", serde_json::to_vec(&newer).unwrap()),
            ("no workspaces", serde_json::to_vec(&no_workspaces).unwrap()),
        ];
        for (case, original) in cases {
            let dir = temp_dir();
            let store = StateStore::with_base_dir(&dir);
            fs::write(store.state_path(), &original).unwrap();
            let state = store.load();
            store.save(&state).unwrap();
            assert_eq!(backup_contents(&store, &dir), [original], "{case}");
            assert_eq!(store.load(), state, "{case}");
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn save_keeps_one_backup_per_corruption() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        for raw in ["{first", "{second"] {
            fs::write(store.state_path(), raw).unwrap();
            store.save(&store.load()).unwrap();
        }
        let mut backups = backup_contents(&store, &dir);
        backups.sort();
        assert_eq!(backups, [b"{first".to_vec(), b"{second".to_vec()]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn save_makes_no_backup_on_first_run_or_repeated_saves() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        for _ in 0..3 {
            store.save(&store.load()).unwrap();
            assert_eq!(dir_entries(&dir), [store.state_path()]);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn save_fails_and_keeps_original_when_backup_fails() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        fs::write(store.state_path(), "{broken json").unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        let result = store.save(&AppState::initial());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let err = result.unwrap_err().to_string();
        assert!(err.starts_with("back up state"), "{err}");
        assert_eq!(fs::read(store.state_path()).unwrap(), b"{broken json");
        assert_eq!(dir_entries(&dir), [store.state_path()]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn save_fails_and_keeps_valid_state_that_cannot_be_read() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        store.save(&AppState::initial()).unwrap();
        let original = fs::read(store.state_path()).unwrap();
        fs::set_permissions(store.state_path(), fs::Permissions::from_mode(0o000)).unwrap();
        let result = store.save(&AppState::initial());
        assert_eq!(dir_entries(&dir), [store.state_path()]);
        fs::set_permissions(store.state_path(), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(result.is_err());
        assert_eq!(fs::read(store.state_path()).unwrap(), original);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn backup_leaves_state_in_place_and_is_made_once() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        fs::write(store.state_path(), "{broken json").unwrap();
        store.back_up_unknown().unwrap();
        store.back_up_unknown().unwrap();
        assert_eq!(fs::read(store.state_path()).unwrap(), b"{broken json");
        assert_eq!(backup_contents(&store, &dir), [b"{broken json"]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn save_backs_up_state_that_became_loadable_after_load() {
        let good = serde_json::to_vec(&AppState::initial()).unwrap();

        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        fs::write(store.state_path(), "{broken json").unwrap();
        let state = store.load();
        fs::write(store.state_path(), &good).unwrap();
        store.save(&state).unwrap();
        assert_eq!(backup_contents(&store, &dir), std::slice::from_ref(&good), "restored while open");
        let _ = fs::remove_dir_all(dir);

        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        fs::write(store.state_path(), &good).unwrap();
        fs::set_permissions(store.state_path(), fs::Permissions::from_mode(0o000)).unwrap();
        let state = store.load();
        fs::set_permissions(store.state_path(), fs::Permissions::from_mode(0o644)).unwrap();
        store.save(&state).unwrap();
        assert_eq!(backup_contents(&store, &dir), [good], "unreadable at load");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn save_backs_up_state_whose_entries_were_discarded_on_load() {
        let mut valid = AppState::initial();
        valid
            .create_service("Mail", "mail.example.com", None, "", "", true, || "mail".to_string())
            .unwrap();
        let mut rejected_url = valid.clone();
        rejected_url.services[0].url = "ftp://x".to_string();
        let mut duplicate_id = valid.clone();
        duplicate_id.services.push(valid.services[0].clone());
        let mut blank_workspace = valid.clone();
        blank_workspace.workspaces.push(valid.workspaces[0].clone());
        blank_workspace.workspaces[1].name.clear();
        let mut unknown_field = serde_json::to_value(&valid).unwrap();
        unknown_field["services"][0]["zoom"] = 1.5.into();
        let cases = [
            ("rejected url", serde_json::to_vec(&rejected_url).unwrap()),
            ("duplicate id", serde_json::to_vec(&duplicate_id).unwrap()),
            ("blank workspace", serde_json::to_vec(&blank_workspace).unwrap()),
            ("unknown field", serde_json::to_vec(&unknown_field).unwrap()),
        ];
        for (case, original) in cases {
            let dir = temp_dir();
            let store = StateStore::with_base_dir(&dir);
            fs::write(store.state_path(), &original).unwrap();
            for _ in 0..2 {
                store.save(&store.load()).unwrap();
            }
            assert_eq!(backup_contents(&store, &dir), [original], "{case}");
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn save_makes_no_backup_of_state_written_by_an_earlier_run() {
        let dir = temp_dir();
        let mut state = AppState::initial();
        let mut ids = Vec::new();
        for name in ["Mail", "Chat", "Docs", "Board"] {
            let id = state
                .create_service(name, "example.com/a", None, "", "", true, || name.to_string())
                .unwrap();
            ids.push(id);
        }
        state.enable_split(&ids[0], &ids[1], Some(0.1 + 0.2)).unwrap();
        state.hibernate_service(&ids[2]).unwrap();
        state.popout_service(&ids[3]).unwrap();
        StateStore::with_base_dir(&dir).save(&state).unwrap();
        for _ in 0..3 {
            let store = StateStore::with_base_dir(&dir);
            let mut state = store.load();
            state.toggle_theme();
            store.save(&state).unwrap();
            store.save(&state).unwrap();
            assert_eq!(dir_entries(&dir), [store.state_path()]);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn session_data_is_private_even_when_the_folder_already_existed() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        let data = store.session_paths("svc").data_dir;
        fs::create_dir_all(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
        let paths = store.create_session("svc").unwrap();
        assert_eq!(fs::metadata(&data).unwrap().permissions().mode() & 0o777, 0o700);
        assert!(paths.cache_dir.is_dir() && paths.favicon_dir.is_dir());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn remove_session_deletes_everything_of_that_service_only() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        store.remove_session("never-opened").unwrap();
        for id in ["gone", "kept"] {
            let paths = store.create_session(id).unwrap();
            fs::write(&paths.cookie_file, "db").unwrap();
            fs::write(paths.cache_dir.join("page"), "x").unwrap();
        }
        store.remove_session("gone").unwrap();
        assert_eq!(dir_entries(&dir.join("sessions")), [dir.join("sessions/kept")]);
        assert!(store.session_paths("kept").cookie_file.is_file());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn finish_deletions_removes_what_was_written_after_a_deletion() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        store.finish_deletions().unwrap();
        store.create_session("kept").unwrap();
        store.create_session("gone").unwrap();
        store.remove_session("gone").unwrap();
        let late = store.create_session("gone").unwrap();
        fs::write(&late.cookie_file, "db").unwrap();
        store.finish_deletions().unwrap();
        assert_eq!(dir_entries(&dir.join("sessions")), [dir.join("sessions/kept")]);

        store.create_session("gone").unwrap();
        store.finish_deletions().unwrap();
        assert!(dir.join("sessions/gone").is_dir(), "a finished deletion must not run again");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn finish_deletions_spares_a_service_restored_from_a_backup() {
        let mut state = AppState::initial();
        state
            .create_service("Linear", "linear.app", None, "", "", true, || "back".to_string())
            .unwrap();
        let listed = serde_json::to_string(&state).unwrap();
        // The second one is cut off, so the app cannot load it.
        for restored in [listed.as_str(), &listed[..listed.len() - 1]] {
            let dir = temp_dir();
            let store = StateStore::with_base_dir(&dir);
            store.remove_session("back").unwrap();
            let paths = store.create_session("back").unwrap();
            fs::write(&paths.cookie_file, "db").unwrap();
            fs::write(store.state_path(), restored).unwrap();
            store.finish_deletions().unwrap();
            assert!(paths.cookie_file.is_file());

            fs::remove_file(store.state_path()).unwrap();
            store.finish_deletions().unwrap();
            assert!(paths.cookie_file.is_file(), "the note must be gone");
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn finish_deletions_never_deletes_the_session_of_the_tabs() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        store.save(&AppState::initial()).unwrap();
        let cookies = store.create_session(TABS_SESSION).unwrap().cookie_file;
        fs::write(&cookies, "db").unwrap();
        store.note_deletion(TABS_SESSION).unwrap();
        store.finish_deletions().unwrap();
        assert!(cookies.is_file());
        assert!(dir_entries(&dir.join(DELETED_DIR)).is_empty());

        store.create_session("svc").unwrap();
        for _ in 0..2 {
            store.remove_tabs_session().unwrap();
            assert_eq!(dir_entries(&dir.join("sessions")), [dir.join("sessions/svc")]);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn finish_deletions_keeps_trying_after_a_failure() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        for id in ["a", "stuck", "z"] {
            let paths = store.create_session(id).unwrap();
            fs::write(&paths.cookie_file, "db").unwrap();
        }
        let stuck = store.session_paths("stuck").data_dir;
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(store.remove_session("stuck").is_err());
        for id in ["a", "z"] {
            store.remove_session(id).unwrap();
            store.create_session(id).unwrap();
        }
        assert!(store.finish_deletions().is_err());
        assert_eq!(dir_entries(&dir.join("sessions")), [dir.join("sessions/stuck")]);

        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).unwrap();
        store.finish_deletions().unwrap();
        assert!(dir_entries(&dir.join("sessions")).is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn remove_session_refuses_ids_that_name_other_folders() {
        let dir = temp_dir();
        let store = StateStore::with_base_dir(dir.join("app"));
        store.save(&AppState::initial()).unwrap();
        let victim = dir.join("victim");
        fs::create_dir_all(&victim).unwrap();
        store.create_session("kept").unwrap();
        let absolute = victim.to_string_lossy().into_owned();
        for id in ["", ".", "..", "../..", "../../victim", "kept/..", "kept/data", "./kept", &absolute] {
            assert!(store.remove_session(id).is_err(), "{id:?}");
        }
        assert!(victim.is_dir() && store.state_path().is_file());
        assert!(store.session_paths("kept").data_dir.is_dir());

        std::os::unix::fs::symlink(&victim, dir.join("app/sessions/link")).unwrap();
        store.remove_session("link").unwrap();
        assert!(victim.is_dir());
        let _ = fs::remove_dir_all(dir);
    }
}
