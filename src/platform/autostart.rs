use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use gtk::glib;
use thiserror::Error;

const ENTRY_FILE: &str = "switchboard-native.desktop";
const ENTRY_GROUP: &str = "Desktop Entry";

#[derive(Debug, Error)]
pub enum AutostartError {
    #[error("Cannot find your configuration folder: HOME is not set.")]
    NoConfigDir,
    #[error("Cannot find the Switchboard program file: {0}")]
    CurrentExe(#[source] io::Error),
    #[error("Switchboard was moved or updated while running. Restart it and try again.")]
    ExeReplaced,
    #[error("Launch at login cannot start a program at this path: {}", .0.display())]
    UnsupportedPath(PathBuf),
    #[error("Cannot {action} {}: {source}", .path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
}

pub fn enable() -> Result<(), AutostartError> {
    let exe = std::env::current_exe().map_err(AutostartError::CurrentExe)?;
    if !exe.is_file() {
        return Err(AutostartError::ExeReplaced);
    }
    enable_in(&config_dir()?, &exe)
}

pub fn disable() -> Result<(), AutostartError> {
    disable_in(&config_dir()?)
}

pub fn is_enabled() -> Result<bool, AutostartError> {
    is_enabled_in(&config_dir()?)
}

fn config_dir() -> Result<PathBuf, AutostartError> {
    config_dir_from(std::env::var_os("XDG_CONFIG_HOME"), std::env::var_os("HOME"))
}

fn config_dir_from(
    xdg_config_home: Option<OsString>,
    home: Option<OsString>,
) -> Result<PathBuf, AutostartError> {
    let absolute = |value: Option<OsString>| value.map(PathBuf::from).filter(|p| p.is_absolute());
    absolute(xdg_config_home)
        .or_else(|| absolute(home).map(|home| home.join(".config")))
        .ok_or(AutostartError::NoConfigDir)
}

fn entry_path(config_dir: &Path) -> PathBuf {
    config_dir.join("autostart").join(ENTRY_FILE)
}

fn io_error(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> AutostartError {
    let path = path.to_path_buf();
    move |source| AutostartError::Io { action, path, source }
}

fn enable_in(config_dir: &Path, exe: &Path) -> Result<(), AutostartError> {
    let exec = exec_value(exe)?;
    let target = entry_path(config_dir);
    let dir = config_dir.join("autostart");
    fs::create_dir_all(&dir).map_err(io_error("create", &dir))?;
    // The name must not end in .desktop, or the session could start a leftover temp file.
    let tmp = dir.join(format!(".{ENTRY_FILE}.{}.tmp", uuid::Uuid::new_v4()));
    let entry = format!("[{ENTRY_GROUP}]\nType=Application\nName=Switchboard\nExec={exec}\n");
    fs::write(&tmp, entry)
        .and_then(|()| fs::rename(&tmp, &target))
        .map_err(|source| {
            let _ = fs::remove_file(&tmp);
            io_error("write", &target)(source)
        })
}

fn disable_in(config_dir: &Path) -> Result<(), AutostartError> {
    let target = entry_path(config_dir);
    match fs::remove_file(&target) {
        Err(err) if err.kind() != ErrorKind::NotFound => Err(io_error("remove", &target)(err)),
        _ => Ok(()),
    }
}

fn is_enabled_in(config_dir: &Path) -> Result<bool, AutostartError> {
    let target = entry_path(config_dir);
    let raw = match fs::read(&target) {
        Ok(raw) => raw,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(io_error("read", &target)(err)),
    };
    let entry = glib::KeyFile::new();
    Ok(entry
        .load_from_data(&String::from_utf8_lossy(&raw), glib::KeyFileFlags::NONE)
        .is_ok()
        && entry.string(ENTRY_GROUP, "Exec").is_ok()
        && !entry.boolean(ENTRY_GROUP, "Hidden").unwrap_or(false))
}

fn exec_value(exe: &Path) -> Result<String, AutostartError> {
    let path = exe
        .to_str()
        .filter(|path| exe.is_absolute() && !path.contains(|c: char| c == '=' || c.is_control()))
        .ok_or_else(|| AutostartError::UnsupportedPath(exe.to_path_buf()))?;
    let mut value = String::from('"');
    for c in path.chars() {
        match c {
            // Escaped once for the quoted argument, and that backslash again for the string value.
            '\\' => value.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                value.push_str(r"\\");
                value.push(c);
            }
            '%' => value.push_str("%%"),
            _ => value.push(c),
        }
    }
    value.push('"');
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "/opt/switchboard";

    fn temp_config() -> PathBuf {
        std::env::temp_dir().join(format!("switchboard-autostart-test-{}", uuid::Uuid::new_v4()))
    }

    fn write_entry(config: &Path, content: &str) {
        fs::create_dir_all(entry_path(config).parent().unwrap()).unwrap();
        fs::write(entry_path(config), content).unwrap();
    }

    #[test]
    fn enable_creates_the_directory_and_disable_removes_the_entry() {
        let config = temp_config();
        assert!(!is_enabled_in(&config).unwrap());
        enable_in(&config, Path::new(EXE)).unwrap();
        assert!(is_enabled_in(&config).unwrap());
        let names: Vec<_> = fs::read_dir(config.join("autostart"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["switchboard-native.desktop"]);
        disable_in(&config).unwrap();
        assert!(!is_enabled_in(&config).unwrap());
        disable_in(&config).unwrap();
        let _ = fs::remove_dir_all(config);
    }

    #[test]
    fn hidden_or_unusable_entries_count_as_off() {
        let config = temp_config();
        for off in [
            "[Desktop Entry]\nType=Application\nExec=/a\nHidden=true\n",
            "[Desktop Entry]\nType=Application\n",
            "not a desktop entry",
            "",
        ] {
            write_entry(&config, off);
            assert!(!is_enabled_in(&config).unwrap(), "{off:?}");
        }
        for on in [
            "[Desktop Entry]\nExec=/a\nHidden=false\n",
            "[Desktop Entry]\nExec=/a\n[Other]\nHidden=true\n",
        ] {
            write_entry(&config, on);
            assert!(is_enabled_in(&config).unwrap(), "{on:?}");
        }
        let _ = fs::remove_dir_all(config);
    }

    #[test]
    fn enable_replaces_a_hidden_entry() {
        let config = temp_config();
        write_entry(&config, "[Desktop Entry]\nExec=/a\nHidden=true\n");
        enable_in(&config, Path::new(EXE)).unwrap();
        assert!(is_enabled_in(&config).unwrap());
        let _ = fs::remove_dir_all(config);
    }

    #[test]
    fn exec_value_follows_the_desktop_entry_quoting_rules() {
        let exec = |path: &str| exec_value(Path::new(path)).unwrap();
        assert_eq!(exec("/opt/my app"), r#""/opt/my app""#);
        assert_eq!(exec("/o/a\"b"), r#""/o/a\\"b""#);
        assert_eq!(exec("/o/a\\b"), r#""/o/a\\\\b""#);
        assert_eq!(exec("/o/$a`b"), r#""/o/\\$a\\`b""#);
        assert_eq!(exec("/o/100%u"), r#""/o/100%%u""#);
    }

    #[test]
    fn exec_survives_an_independent_key_file_and_shell_parse() {
        let config = temp_config();
        let exe = r#"/opt/a b/"q"/back\slash/$HOME/`id`/'s'/50%/é/switchboard"#;
        enable_in(&config, Path::new(exe)).unwrap();
        let entry = glib::KeyFile::new();
        entry
            .load_from_file(entry_path(&config), glib::KeyFileFlags::NONE)
            .unwrap();
        let exec = entry.string("Desktop Entry", "Exec").unwrap();
        let argv = glib::shell_parse_argv(exec.as_str()).unwrap();
        assert_eq!(argv, [OsString::from(exe.replace('%', "%%"))]);
        let _ = fs::remove_dir_all(config);
    }

    #[test]
    fn enable_rejects_paths_an_entry_cannot_express() {
        use std::os::unix::ffi::OsStringExt;
        let config = temp_config();
        let not_utf8 = PathBuf::from(OsString::from_vec(b"/opt/\xff".to_vec()));
        for exe in [Path::new("bin/app"), Path::new("/a\nb"), Path::new("/a=b"), &not_utf8] {
            assert!(
                matches!(enable_in(&config, exe), Err(AutostartError::UnsupportedPath(_))),
                "{exe:?}"
            );
        }
        assert!(!config.exists());
    }

    #[test]
    fn failures_are_reported_with_the_path() {
        let config = temp_config();
        fs::write(&config, "a file where the directory should be").unwrap();
        for err in [
            enable_in(&config, Path::new(EXE)).unwrap_err(),
            disable_in(&config).unwrap_err(),
            is_enabled_in(&config).unwrap_err(),
        ] {
            assert!(matches!(err, AutostartError::Io { .. }), "{err}");
            assert!(err.to_string().contains(config.to_str().unwrap()), "{err}");
        }
        let _ = fs::remove_file(config);
    }

    #[test]
    fn a_failed_enable_keeps_the_target_and_leaves_no_temp_file() {
        let config = temp_config();
        fs::create_dir_all(entry_path(&config).join("occupied")).unwrap();
        assert!(enable_in(&config, Path::new(EXE)).is_err());
        assert_eq!(fs::read_dir(config.join("autostart")).unwrap().count(), 1);
        let _ = fs::remove_dir_all(config);
    }

    #[test]
    fn config_dir_ignores_a_relative_or_empty_xdg_value() {
        let dir = |xdg: Option<&str>, home: Option<&str>| {
            config_dir_from(xdg.map(OsString::from), home.map(OsString::from)).ok()
        };
        assert_eq!(dir(Some("/x"), Some("/h")), Some(PathBuf::from("/x")));
        for ignored in [None, Some(""), Some("rel/dir")] {
            assert_eq!(dir(ignored, Some("/h")), Some(PathBuf::from("/h/.config")));
            assert_eq!(dir(ignored, None), None);
            assert_eq!(dir(ignored, Some("")), None);
        }
    }
}
