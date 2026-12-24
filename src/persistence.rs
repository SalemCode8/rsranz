use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::domain::state::sanitize_loaded_state;
use crate::domain::types::AppState;

const STATE_FILE: &str = "state.json";

#[derive(Debug, Clone)]
pub struct SessionPaths {
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub favicon_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct StateStore {
    base_dir: PathBuf,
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
        Self { base_dir }
    }

    #[cfg(test)]
    pub fn with_base_dir(base_dir: impl Into<PathBuf>) -> Self {
        Self {
            base_dir: base_dir.into(),
        }
    }

    pub fn state_path(&self) -> PathBuf {
        self.base_dir.join(STATE_FILE)
    }

    pub fn session_paths(&self, service_id: &str) -> SessionPaths {
        let root = self.base_dir.join("sessions").join(service_id);
        SessionPaths {
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
            favicon_dir: root.join("favicons"),
        }
    }

    pub fn load(&self) -> AppState {
        self.read_loadable().unwrap_or_else(AppState::initial)
    }

    fn read_loadable(&self) -> Option<AppState> {
        let raw = fs::read_to_string(self.state_path()).ok()?;
        sanitize_loaded_state(serde_json::from_str(&raw).ok()?)
    }

    fn back_up_unloadable(&self) -> Result<()> {
        let target = self.state_path();
        let exists = target
            .try_exists()
            .with_context(|| format!("check {}", target.display()))?;
        if !exists || self.read_loadable().is_some() {
            return Ok(());
        }
        let backup = target.with_file_name(format!("{STATE_FILE}.{}.bak", uuid::Uuid::new_v4()));
        fs::rename(&target, &backup).with_context(|| {
            format!("back up unloadable state {} to {}", target.display(), backup.display())
        })
    }

    pub fn save(&self, state: &AppState) -> Result<()> {
        fs::create_dir_all(&self.base_dir)
            .with_context(|| format!("create {}", self.base_dir.display()))?;
        let serialized = serde_json::to_string_pretty(state).context("serialize app state")?;
        self.back_up_unloadable()?;
        let target = self.state_path();
        let tmp = unique_temp_path(&target);
        fs::write(&tmp, serialized)
            .with_context(|| format!("write temp state {}", tmp.display()))?;
        fs::rename(&tmp, &target).with_context(|| {
            format!("replace {} with {}", target.display(), tmp.display())
        })?;
        Ok(())
    }
}

fn unique_temp_path(target: &Path) -> PathBuf {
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
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir();
        let store = StateStore::with_base_dir(&dir);
        fs::write(store.state_path(), "{broken json").unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        let result = store.save(&AppState::initial());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let err = result.unwrap_err().to_string();
        assert!(err.starts_with("back up unloadable state"), "{err}");
        assert_eq!(fs::read(store.state_path()).unwrap(), b"{broken json");
        assert_eq!(dir_entries(&dir), [store.state_path()]);
        let _ = fs::remove_dir_all(dir);
    }
}
