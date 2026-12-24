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
        let path = self.state_path();
        let Ok(raw) = fs::read_to_string(&path) else {
            return AppState::initial();
        };
        let Ok(parsed) = serde_json::from_str::<AppState>(&raw) else {
            return AppState::initial();
        };
        sanitize_loaded_state(parsed)
    }

    pub fn save(&self, state: &AppState) -> Result<()> {
        fs::create_dir_all(&self.base_dir)
            .with_context(|| format!("create {}", self.base_dir.display()))?;
        let serialized = serde_json::to_string_pretty(state).context("serialize app state")?;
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
}
