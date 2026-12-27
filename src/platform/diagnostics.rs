use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use gtk::glib;
use thiserror::Error;

use crate::domain::downloads::DownloadList;
use crate::domain::types::AppState;
use crate::persistence::{names_one_folder, StateStore};

// Of everything WebKit keeps under cache/, only this is a download cache. CacheStorage holds
// files that sites stored themselves, and hsts-storage.sqlite keeps sites on https.
const HTTP_CACHE_DIR: &str = "WebKitCache";

#[derive(Debug, Error)]
pub enum CacheError {
    #[error("This service has an unusual id, so its cache was left alone.")]
    UnsafeId,
    #[error("The cache folder of this service is not a regular folder, so it was left alone.")]
    NotAFolder,
    #[error("Could not clear the cache: {0}")]
    Io(#[from] io::Error),
}

/// Bytes on disk. `cache` is what clearing the cache frees; `data` is everything else.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServiceUsage {
    pub data: u64,
    pub cache: u64,
}

pub fn versions() -> [(&'static str, String); 3] {
    // SAFETY: these take no arguments and return constants compiled into WebKitGTK.
    let (major, minor, micro) = unsafe {
        (
            webkit2gtk::ffi::webkit_get_major_version(),
            webkit2gtk::ffi::webkit_get_minor_version(),
            webkit2gtk::ffi::webkit_get_micro_version(),
        )
    };
    [
        ("Switchboard", env!("CARGO_PKG_VERSION").to_string()),
        (
            "GTK",
            format!("{}.{}.{}", gtk::major_version(), gtk::minor_version(), gtk::micro_version()),
        ),
        ("WebKitGTK", format!("{major}.{minor}.{micro}")),
    ]
}

/// The one folder that clearing may touch, or `None` if there is no cache yet.
pub fn http_cache_dir(store: &StateStore, service_id: &str) -> Result<Option<PathBuf>, CacheError> {
    if !names_one_folder(service_id) {
        return Err(CacheError::UnsafeId);
    }
    let cache = store.session_paths(service_id).cache_dir;
    let http = cache.join(HTTP_CACHE_DIR);
    for dir in cache.parent().into_iter().chain([cache.as_path(), http.as_path()]) {
        match fs::symlink_metadata(dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(CacheError::NotAFolder),
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        }
    }
    Ok(Some(http))
}

/// Only for a service without a live view: WebKit stops caching for the rest of the session
/// when its files disappear under it.
pub fn clear_stopped_cache(store: &StateStore, service_id: &str) -> Result<(), CacheError> {
    let Some(dir) = http_cache_dir(store, service_id)? else {
        return Ok(());
    };
    match fs::remove_dir_all(dir) {
        Err(err) if err.kind() != ErrorKind::NotFound => Err(err.into()),
        _ => Ok(()),
    }
}

pub fn service_usage(store: &StateStore, service_id: &str) -> ServiceUsage {
    let http = match http_cache_dir(store, service_id) {
        Err(CacheError::UnsafeId) => return ServiceUsage::default(),
        other => other.ok().flatten(),
    };
    let cache_dir = store.session_paths(service_id).cache_dir;
    ServiceUsage {
        data: cache_dir.parent().map_or(0, |root| disk_usage(root, http.as_deref())),
        cache: http.map_or(0, |dir| disk_usage(&dir, None)),
    }
}

/// Skips whatever cannot be read, because sites write and delete files during the scan.
fn disk_usage(root: &Path, skip: Option<&Path>) -> u64 {
    if !fs::symlink_metadata(root).is_ok_and(|meta| meta.is_dir()) {
        return 0;
    }
    let mut total = 0;
    // WebKit hard-links each cached body into two folders.
    let mut linked = HashSet::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                pending.extend(Some(entry.path()).filter(|path| Some(path.as_path()) != skip));
            } else if meta.nlink() < 2 || linked.insert((meta.dev(), meta.ino())) {
                total += meta.blocks() * 512;
            }
        }
    }
    total
}

/// `usage` is for each service, and then for the browser tabs. Services appear by position only:
/// the report must be safe to post in public.
pub fn report(state: &AppState, downloads: &DownloadList, usage: &[ServiceUsage]) -> String {
    let answers = state.services.iter().map(|s| s.options.permissions.len()).sum::<usize>();
    let mut lines = vec!["Switchboard diagnostic report".to_string()];
    lines.extend(versions().map(|(name, version)| format!("{name} version: {version}")));
    let sizes = |usage: ServiceUsage| {
        format!(
            "data {}, cache {}",
            glib::format_size(usage.data),
            glib::format_size(usage.cache)
        )
    };
    lines.extend([
        format!("Session type: {}", plain_label(std::env::var_os("XDG_SESSION_TYPE"))),
        format!("Desktop: {}", plain_label(std::env::var_os("XDG_CURRENT_DESKTOP"))),
        format!("Workspaces: {}", state.workspaces.len()),
        format!("Services: {}", state.services.len()),
        format!("Hibernated: {}", state.hibernated_ids.len()),
        format!("Popped out: {}", state.popped_out_ids.len()),
        format!("Browser tabs: {}", state.tabs.len()),
        format!("Saved permission answers: {answers}"),
        format!("Listed downloads: {}", downloads.entries().len()),
        format!(
            "Total storage: {}",
            sizes(ServiceUsage {
                data: usage.iter().map(|u| u.data).sum(),
                cache: usage.iter().map(|u| u.cache).sum(),
            })
        ),
    ]);
    lines.extend(usage.iter().enumerate().map(|(index, usage)| {
        if index < state.services.len() {
            format!("Service {}: {}", index + 1, sizes(*usage))
        } else {
            format!("Browser tab storage: {}", sizes(*usage))
        }
    }));
    lines.join("\n") + "\n"
}

fn plain_label(value: Option<OsString>) -> String {
    value
        .and_then(|v| v.into_string().ok())
        .filter(|v| (1..=64).contains(&v.len()))
        .filter(|v| v.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_')))
        .unwrap_or_else(|| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::types::PermissionKind;
    use std::os::unix::fs::{symlink, PermissionsExt};

    struct Fixture {
        dir: PathBuf,
        store: StateStore,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn fixture() -> Fixture {
        let dir = std::env::temp_dir().join(format!("switchboard-diagnostics-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let store = StateStore::with_base_dir(&dir);
        Fixture { dir, store }
    }

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![b'x'; bytes]).unwrap();
    }

    const KEPT: [&str; 6] = [
        "cache/CacheStorage/B50B/Version 16/Records/A2C1/6851",
        "cache/hsts-storage.sqlite",
        "data/databases/indexeddb/v1/site/IndexedDB.sqlite3",
        "data/localstorage/site.localstorage",
        "data/cookies.sqlite",
        "favicons/WebpageIcons.db",
    ];

    // Same layout as WebKitGTK 2.54 writes, including the hard-linked blobs.
    fn add_session(fx: &Fixture, id: &str) -> PathBuf {
        let root = fx.dir.join("sessions").join(id);
        for file in KEPT {
            write(&root.join(file), 10_000);
        }
        let http = root.join("cache/WebKitCache/Version 17");
        write(&http.join("Blobs/547B"), 1_000_000);
        write(&http.join("Records/1AE7/Resource/0F49"), 500);
        fs::hard_link(http.join("Blobs/547B"), http.join("Records/1AE7/Resource/0F49-blob")).unwrap();
        root
    }

    fn files_under(dir: &Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .map(|p| if p.is_dir() { files_under(&p) } else { 1 })
            .sum()
    }

    #[test]
    fn clearing_removes_only_the_http_cache_of_that_service() {
        let fx = fixture();
        let (a, b) = (add_session(&fx, "a"), add_session(&fx, "b"));
        clear_stopped_cache(&fx.store, "a").unwrap();
        assert!(!a.join("cache/WebKitCache").exists());
        for file in KEPT {
            assert_eq!(fs::read(a.join(file)).unwrap().len(), 10_000, "{file}");
        }
        assert_eq!(files_under(&b), KEPT.len() + 3);
        clear_stopped_cache(&fx.store, "a").unwrap();
        clear_stopped_cache(&fx.store, "never-opened").unwrap();
    }

    #[test]
    fn clearing_refuses_ids_that_are_not_one_folder_name() {
        let fx = fixture();
        let root = add_session(&fx, "a");
        add_session(&fx, "a/nested");
        let absolute = root.display().to_string();
        for id in ["", ".", "..", "../sessions/a", "a/../a", "a/", "a/.", "./a", "a/nested", "/", &absolute] {
            assert!(matches!(clear_stopped_cache(&fx.store, id), Err(CacheError::UnsafeId)), "{id}");
            assert_eq!(service_usage(&fx.store, id), ServiceUsage::default(), "{id}");
        }
        assert!(clear_stopped_cache(&fx.store, "a\0b").is_err());
        assert_eq!(files_under(&root), 2 * (KEPT.len() + 3));
    }

    #[test]
    fn clearing_refuses_symlinks_at_every_level() {
        let fx = fixture();
        let victim = add_session(&fx, "victim");
        let sessions = fx.dir.join("sessions");
        symlink(&victim, sessions.join("root-link")).unwrap();
        fs::create_dir_all(sessions.join("cache-link")).unwrap();
        symlink(victim.join("cache"), sessions.join("cache-link/cache")).unwrap();
        fs::create_dir_all(sessions.join("http-link/cache")).unwrap();
        symlink(victim.join("cache/WebKitCache"), sessions.join("http-link/cache/WebKitCache")).unwrap();
        write(&sessions.join("file/cache"), 1);
        for id in ["root-link", "cache-link", "http-link", "file"] {
            assert!(matches!(clear_stopped_cache(&fx.store, id), Err(CacheError::NotAFolder)), "{id}");
        }
        assert_eq!(files_under(&victim), KEPT.len() + 3);
    }

    #[test]
    fn clearing_removes_links_inside_the_cache_but_not_their_targets() {
        let fx = fixture();
        let root = add_session(&fx, "a");
        symlink(root.join("data"), root.join("cache/WebKitCache/link")).unwrap();
        clear_stopped_cache(&fx.store, "a").unwrap();
        assert_eq!(files_under(&root), KEPT.len());
    }

    #[test]
    fn a_symlinked_app_folder_still_works() {
        let fx = fixture();
        let root = add_session(&fx, "a");
        let alias = fx.dir.join("alias");
        symlink(&fx.dir, &alias).unwrap();
        let store = StateStore::with_base_dir(&alias);
        assert!(service_usage(&store, "a").cache > 0);
        clear_stopped_cache(&store, "a").unwrap();
        assert!(!root.join("cache/WebKitCache").exists());
    }

    #[test]
    fn usage_splits_data_from_cache_and_counts_hard_links_once() {
        let fx = fixture();
        add_session(&fx, "a");
        let usage = service_usage(&fx.store, "a");
        assert!((1_000_000..1_100_000).contains(&usage.cache), "{usage:?}");
        assert!((60_000..200_000).contains(&usage.data), "{usage:?}");
        assert_eq!(service_usage(&fx.store, "never-opened"), ServiceUsage::default());
    }

    #[test]
    fn usage_ignores_symlink_targets_and_unreadable_folders() {
        let fx = fixture();
        let root = add_session(&fx, "a");
        let before = service_usage(&fx.store, "a");
        assert!(before.data > 0);
        write(&fx.dir.join("outside/big"), 5_000_000);
        symlink(fx.dir.join("outside"), root.join("data/dir-link")).unwrap();
        symlink(fx.dir.join("outside/big"), root.join("data/file-link")).unwrap();
        symlink(&root, root.join("data/loop")).unwrap();
        let locked = root.join("data/locked");
        fs::create_dir_all(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let after = service_usage(&fx.store, "a");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(after.data - before.data < 50_000, "{before:?} {after:?}");
        assert_eq!(after.cache, before.cache);
        symlink(&root, fx.dir.join("sessions/link")).unwrap();
        assert_eq!(service_usage(&fx.store, "link"), ServiceUsage::default());
    }

    #[test]
    fn usage_survives_files_that_vanish_during_the_scan() {
        let fx = fixture();
        let root = add_session(&fx, "a");
        let busy = root.join("cache/WebKitCache/busy");
        let writer = std::thread::spawn(move || {
            for n in 0..300 {
                write(&busy.join(format!("{}/f", n % 7)), 10);
                let _ = fs::remove_dir_all(&busy);
            }
        });
        while !writer.is_finished() {
            assert!(service_usage(&fx.store, "a").cache >= 1_000_000);
        }
        writer.join().unwrap();
    }

    #[test]
    fn report_has_versions_counts_and_sizes_but_nothing_personal() {
        let mut state = AppState::initial();
        state.workspaces[0].name = "Secret Workspace".to_string();
        for (id, name) in [("id-aaa", "Payroll"), ("id-bbb", "Clinic")] {
            state
                .create_service(name, "private.example/token", None, "", "", true, || id.to_string())
                .unwrap();
        }
        state.hibernate_service("id-bbb").unwrap();
        state.open_tab("https://private.example/token", None, || "id-ccc".to_string()).unwrap();
        state.settings.translation.address = "https://private.example/token".to_string();
        let usage = [
            ServiceUsage { data: 3_000_000, cache: 0 },
            ServiceUsage { data: 0, cache: 7_000_000 },
            ServiceUsage { data: 5_000_000, cache: 0 },
        ];
        state.services[0].options.remember_permission(
            "https://private.example",
            &[PermissionKind::Camera, PermissionKind::Microphone],
            true,
        );
        let raw = br#"[{"id":"00000000-0000-0000-0000-000000000001","service_id":"id-aaa",
            "name":"Secret.pdf","status":"failed","reason":"token","url":"https://private.example/token"}]"#;
        let text = report(&state, &DownloadList::from_saved(raw), &usage);
        for wanted in [
            env!("CARGO_PKG_VERSION"),
            "GTK",
            "WebKitGTK",
            "Session type",
            "Desktop",
            "Workspaces: 1",
            "Services: 2",
            "Hibernated: 1",
            "Browser tabs: 1",
            "Saved permission answers: 2",
            "Listed downloads: 1",
            &format!("Browser tab storage: data {}", glib::format_size(5_000_000)),
            &glib::format_size(3_000_000),
            &glib::format_size(7_000_000),
        ] {
            assert!(text.contains(wanted), "{wanted} missing in\n{text}");
        }
        let home = std::env::var("HOME").unwrap_or_default();
        let private = [
            "Secret", "Payroll", "Clinic", "private", "example", "token", "http", "id-", &home,
            &state.workspaces[0].id, &state.workspaces[0].color,
        ];
        for word in private.into_iter().filter(|w| w.len() > 1) {
            assert!(!text.contains(word), "{word} leaked in\n{text}");
        }
    }

    #[test]
    fn environment_labels_drop_anything_that_is_not_a_plain_word() {
        assert_eq!(plain_label(Some("ubuntu:GNOME".into())), "ubuntu:GNOME");
        assert_eq!(plain_label(None), "unknown");
        for odd in ["", "/home/me", "a b", "me@host", "x\ny", &"a".repeat(65)] {
            assert_eq!(plain_label(Some(odd.into())), "unknown", "{odd}");
        }
    }
}
