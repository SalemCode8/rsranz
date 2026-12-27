//! The only place with SQL.

mod snippets;
mod todos;

use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OpenFlags, Row};
use thiserror::Error;

use crate::persistence::unique_temp_path;

const COPY_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Each step runs once. A step that was released never changes.
const MIGRATIONS: &[&str] = &[
    "
    CREATE TABLE todo_lists (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        name TEXT NOT NULL
    ) STRICT;
    CREATE TABLE todos (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        list_id INTEGER NOT NULL REFERENCES todo_lists(id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        title TEXT NOT NULL,
        due TEXT, -- local wall clock 'YYYY-MM-DD HH:MM'
        reminded INTEGER NOT NULL DEFAULT 0,
        done_at INTEGER,
        source_service TEXT,
        source_url TEXT
    ) STRICT;
    INSERT INTO todo_lists (name) VALUES ('Todos');
",
    "
    CREATE TABLE snippets (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL CHECK (name <> ''),
        body TEXT NOT NULL CHECK (body <> '')
    ) STRICT;
",
];

/// The texts are for the user.
#[derive(Debug, Error)]
pub enum DatabaseError {
    #[error(
        "Your todos and snippets were saved by a newer version of Switchboard. \
         Update Switchboard to use them."
    )]
    Newer,
    #[error(
        "The file with your todos and snippets is damaged. \
         Start Switchboard again to repair it."
    )]
    Damaged,
    #[error("Cannot save: the disk is full.")]
    DiskFull,
    #[error("The file with your todos and snippets cannot be used: {0}")]
    Io(io::Error),
    #[error("The file with your todos and snippets cannot be used: {0}")]
    Sqlite(rusqlite::Error),
}

impl From<io::Error> for DatabaseError {
    fn from(err: io::Error) -> Self {
        match err.kind() {
            ErrorKind::StorageFull => Self::DiskFull,
            _ => Self::Io(err),
        }
    }
}

impl From<rusqlite::Error> for DatabaseError {
    fn from(err: rusqlite::Error) -> Self {
        match err.sqlite_error_code() {
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => Self::Damaged,
            Some(ErrorCode::DiskFull) => Self::DiskFull,
            _ => Self::Sqlite(err),
        }
    }
}

/// What took the place of a damaged file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovered {
    /// The daily copy, from this time.
    FromCopy(SystemTime),
    Empty,
}

pub struct Database {
    connection: Connection,
}

impl Database {
    /// Opens the file or makes a new one. A damaged file is kept under another name.
    pub fn open(path: &Path) -> Result<(Self, Option<Recovered>), DatabaseError> {
        if !is_lost(path)? {
            match Self::open_checked(path, MIGRATIONS) {
                Err(DatabaseError::Damaged) => {}
                opened => return Ok((opened?, None)),
            }
        }
        let new = unique_temp_path(path);
        let replaced = Self::replace(path, &new);
        if replaced.is_err() {
            for suffix in ["", "-wal", "-shm"] {
                let _ = fs::remove_file(with_suffix(&new, suffix));
            }
        }
        let (database, recovered) = replaced?;
        Ok((database, Some(recovered)))
    }

    /// Puts the daily copy in the place of a damaged file, or an empty one.
    fn replace(path: &Path, new: &Path) -> Result<(Self, Recovered), DatabaseError> {
        let recovered = match restore_copy(path, new) {
            Ok(time) => Recovered::FromCopy(time),
            Err(DatabaseError::Damaged) => Recovered::Empty,
            Err(DatabaseError::Io(err)) if err.kind() == ErrorKind::NotFound => Recovered::Empty,
            Err(err) => return Err(err),
        };
        if recovered == Recovered::Empty {
            let _ = fs::remove_file(new);
            drop(Self::open_checked(new, MIGRATIONS)?);
        }
        let kept = set_aside(path)?;
        let opened = fs::rename(new, path)
            .map_err(DatabaseError::from)
            .and_then(|()| Self::open_checked(path, MIGRATIONS));
        if opened.is_err() {
            // The next opening must find the damage again, or the user never hears of it.
            put_back(path, &kept);
        }
        Ok((opened?, recovered))
    }

    fn open_checked(path: &Path, migrations: &[&str]) -> Result<Self, DatabaseError> {
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        // SQLite takes some failures of the disk for a damaged file.
        match fs::File::open(path) {
            Ok(mut file) => drop(io::copy(&mut file, &mut io::sink())?),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        let has_journal = with_suffix(path, "-wal").exists();
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut connection = Connection::open_with_flags(path, flags)?;
        // A file that is not used below stays as it is, and so does its journal.
        connection.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, has_journal)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;

        let version: i64 =
            connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let version = usize::try_from(version).unwrap_or(0);
        if version > migrations.len() {
            return Err(DatabaseError::Newer);
        }
        let health: String =
            connection.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        if health != "ok" {
            return Err(DatabaseError::Damaged);
        }
        connection.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)?;
        connection.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;",
        )?;
        for (number, sql) in (1..).zip(migrations).skip(version) {
            let step = connection.transaction()?;
            step.execute_batch(sql)?;
            step.pragma_update(None, "user_version", number)?;
            step.commit()?;
        }
        Ok(Self { connection })
    }

    /// Makes a copy for the day on which the file is damaged. It has its own connection, so it can
    /// run in another thread. After a recovery the last copy stays: it may be better than the file.
    pub fn copy_if_old(path: &Path, recovered: Option<&Recovered>) -> Result<(), DatabaseError> {
        let copy = with_suffix(path, ".bak");
        let made = fs::metadata(&copy).and_then(|metadata| metadata.modified());
        let is_young = made.is_ok_and(|time| time.elapsed().is_ok_and(|age| age < COPY_AGE));
        if is_young || recovered.is_some() {
            return Ok(());
        }
        let new = unique_temp_path(path);
        let saved = write_copy(path, &new)
            .and_then(|()| fs::rename(&new, &copy).map_err(DatabaseError::from));
        if saved.is_err() {
            let _ = fs::remove_file(&new);
        }
        saved
    }
}

fn write_copy(path: &Path, new: &Path) -> Result<(), DatabaseError> {
    // For SQLite an emptied file is a healthy one.
    if fs::metadata(path)?.len() == 0 {
        return Err(DatabaseError::Damaged);
    }
    let target = new.to_str().ok_or_else(|| io::Error::from(ErrorKind::InvalidFilename))?;
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = Connection::open_with_flags(path, flags)?;
    // SQLite accepts an empty file, but makes its own readable for everyone.
    let file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(new)?;
    connection.execute("VACUUM INTO ?1", [target])?;
    file.sync_all()?;
    Ok(())
}

/// Puts the daily copy at `target` if it is healthy, and returns its time.
fn restore_copy(path: &Path, target: &Path) -> Result<SystemTime, DatabaseError> {
    let copy = with_suffix(path, ".bak");
    let metadata = fs::metadata(&copy)?;
    if metadata.len() == 0 {
        return Err(DatabaseError::Damaged);
    }
    fs::copy(copy, target)?;
    fs::File::open(target)?.sync_all()?;
    drop(Database::open_checked(target, MIGRATIONS)?);
    Ok(metadata.modified()?)
}

/// A file that is missing or empty is new only if nothing is left of an older one.
fn is_lost(path: &Path) -> io::Result<bool> {
    let has_content = |suffix| match fs::metadata(with_suffix(path, suffix)) {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        metadata => metadata.map(|metadata| metadata.len() > 0),
    };
    Ok(!has_content("")? && (has_content("-wal")? || with_suffix(path, ".bak").try_exists()?))
}

/// Returns the new name of the file, if there was one.
fn set_aside(path: &Path) -> io::Result<PathBuf> {
    let kept = with_suffix(path, &format!(".{}.damaged", uuid::Uuid::new_v4()));
    match fs::rename(with_suffix(path, "-wal"), with_suffix(&kept, "-wal")) {
        Err(err) if err.kind() != ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    match fs::rename(path, &kept) {
        Err(err) if err.kind() != ErrorKind::NotFound => Err(err),
        _ => Ok(kept),
    }
}

/// Undoes `set_aside`. The journal comes last, because it must not meet the file of another one.
fn put_back(path: &Path, kept: &Path) {
    for suffix in ["", "-wal"] {
        let place = with_suffix(path, suffix);
        if fs::rename(with_suffix(kept, suffix), &place).is_err() {
            let _ = fs::remove_file(place);
        }
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// Text for a widget: GTK panics if it contains a NUL.
fn text(row: &Row, column: usize) -> rusqlite::Result<Option<String>> {
    let raw = row.get_ref(column)?.as_bytes_or_null()?;
    Ok(raw.map(|raw| String::from_utf8_lossy(raw).replace('\0', "")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATH: &str = "new/switchboard.db";

    /// Deletes itself at the end.
    pub(super) struct Scratch(PathBuf);

    impl Scratch {
        pub(super) fn new() -> Self {
            let name = format!("switchboard-native-test-{}", uuid::Uuid::new_v4());
            let dir = std::env::temp_dir().join(name);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        pub(super) fn path(&self) -> PathBuf {
            self.0.join(PATH)
        }

        fn files(&self) -> Vec<(String, Vec<u8>)> {
            let entries = fs::read_dir(self.path().parent().unwrap()).unwrap();
            let read = |entry: io::Result<fs::DirEntry>| {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                (name, fs::read(entry.path()).unwrap())
            };
            let mut files: Vec<_> = entries.map(read).collect();
            files.sort();
            files
        }

        fn names(&self) -> Vec<String> {
            self.files().into_iter().map(|(name, _)| name).collect()
        }

        /// A closed file with `count` todos.
        fn with_todos(count: usize) -> Self {
            let scratch = Self::new();
            add(&open(&scratch.path()), 0..count);
            scratch
        }

        /// Copies the file as the app does it once a day.
        fn copy(&self, age: Duration) -> SystemTime {
            Database::copy_if_old(&self.path(), None).unwrap();
            let time = SystemTime::now() - age;
            let copy = fs::File::open(with_suffix(&self.path(), ".bak")).unwrap();
            copy.set_modified(time).unwrap();
            copy.metadata().unwrap().modified().unwrap()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(super) fn open(path: &Path) -> Database {
        let (database, recovered) = Database::open(path).unwrap();
        assert_eq!(recovered, None);
        database
    }

    fn add(database: &Database, numbers: std::ops::Range<usize>) {
        let list = database.lists().unwrap()[0].id;
        for number in numbers {
            let title = format!("{number} {}", "x".repeat(400));
            database.add_todo(list, &title, None).unwrap();
        }
    }

    fn count(database: &Database) -> usize {
        let list = database.lists().unwrap()[0].id;
        let todos = database.todos(list).unwrap();
        for (number, todo) in todos.iter().enumerate() {
            assert!(todo.title.starts_with(&format!("{number} ")), "{}", todo.title);
        }
        todos.len()
    }

    fn damage(kind: &str, raw: &mut Vec<u8>) {
        let (page, len) = (4096, raw.len());
        assert!(len > 8 * page);
        match kind {
            "text" => *raw = b"not a database, but long enough to look at".repeat(200),
            "cut short" => raw.truncate(len / 2),
            "middle page" => raw[len / page / 2 * page..][..page].fill(0xA5),
            "last page" => raw[len - page..].fill(0xA5),
            "header" => raw[..64].fill(0xA5),
            "emptied" => raw.clear(),
            _ => unreachable!(),
        }
    }

    const DAMAGES: [&str; 5] = ["text", "cut short", "middle page", "last page", "header"];

    #[test]
    fn a_new_file_is_private_and_keeps_its_todos_in_one_file() {
        let scratch = Scratch::new();
        let database = open(&scratch.path());
        add(&database, 0..3);
        let names = ["switchboard.db", "switchboard.db-shm", "switchboard.db-wal"];
        assert_eq!(scratch.names(), names);
        for name in names {
            let file = scratch.path().with_file_name(name);
            assert_eq!(fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o600, "{name}");
        }
        drop(database);
        assert_eq!(scratch.names(), ["switchboard.db"]);
        assert_eq!(count(&open(&scratch.path())), 3);
    }

    #[test]
    fn an_empty_file_counts_as_a_new_one() {
        let scratch = Scratch::new();
        fs::create_dir_all(scratch.path().parent().unwrap()).unwrap();
        fs::write(scratch.path(), "").unwrap();
        assert_eq!(count(&open(&scratch.path())), 0);
        let mode = fs::metadata(scratch.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_damaged_file_is_kept_and_an_empty_one_takes_its_place() {
        for kind in DAMAGES {
            let scratch = Scratch::with_todos(100);
            let mut raw = fs::read(scratch.path()).unwrap();
            damage(kind, &mut raw);
            fs::write(scratch.path(), &raw).unwrap();

            let (database, recovered) = Database::open(&scratch.path()).unwrap();
            assert_eq!(recovered, Some(Recovered::Empty), "{kind}");
            assert_eq!(count(&database), 0, "{kind}");
            add(&database, 0..2);
            drop(database);
            assert_eq!(count(&open(&scratch.path())), 2, "{kind}");
            let files = scratch.files();
            assert_eq!(files.len(), 2, "{kind}");
            let (name, kept) = &files[1];
            assert!(name.starts_with("switchboard.db.") && name.ends_with(".damaged"), "{name}");
            assert!(*kept == raw, "{kind}");
        }
    }

    #[test]
    fn the_daily_copy_takes_the_place_of_a_damaged_file() {
        for kind in DAMAGES.into_iter().chain(["emptied"]) {
            let scratch = Scratch::with_todos(100);
            let time = scratch.copy(COPY_AGE * 3);
            add(&open(&scratch.path()), 100..110);
            let mut raw = fs::read(scratch.path()).unwrap();
            damage(kind, &mut raw);
            fs::write(scratch.path(), &raw).unwrap();
            let copy = with_suffix(&scratch.path(), ".bak");
            let before = fs::read(&copy).unwrap();

            let (database, recovered) = Database::open(&scratch.path()).unwrap();
            assert_eq!(recovered, Some(Recovered::FromCopy(time)), "{kind}");
            assert_eq!(count(&database), 100, "{kind}");
            let mode = fs::metadata(scratch.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            drop(database);
            assert_eq!(count(&open(&scratch.path())), 100, "{kind}");
            let files = scratch.files();
            assert_eq!(files.len(), 3, "{kind}: {:?}", scratch.names());
            assert!(files.iter().any(|(name, kept)| name.ends_with(".damaged") && *kept == raw));
            assert!(fs::read(&copy).unwrap() == before, "{kind}");
        }
    }

    #[test]
    fn a_damaged_copy_is_not_used() {
        for kind in DAMAGES.into_iter().chain(["emptied"]) {
            let scratch = Scratch::with_todos(100);
            scratch.copy(COPY_AGE);
            let copy = with_suffix(&scratch.path(), ".bak");
            for file in [scratch.path(), copy.clone()] {
                let mut raw = fs::read(&file).unwrap();
                damage(kind, &mut raw);
                fs::write(&file, raw).unwrap();
            }
            let before = fs::read(&copy).unwrap();
            let (database, recovered) = Database::open(&scratch.path()).unwrap();
            assert_eq!(recovered, Some(Recovered::Empty), "{kind}");
            assert_eq!(count(&database), 0, "{kind}");
            drop(database);
            assert_eq!(scratch.files().len(), 3, "{kind}: {:?}", scratch.names());
            assert!(fs::read(&copy).unwrap() == before, "{kind}");
        }
    }

    #[test]
    fn a_damaged_file_is_kept_with_what_its_journal_holds() {
        for kind in ["middle page", "emptied"] {
            let scratch = Scratch::with_todos(100);
            let crashed = crash(&scratch, 100..105);
            let mut raw = fs::read(crashed.path()).unwrap();
            damage(kind, &mut raw);
            fs::write(crashed.path(), &raw).unwrap();
            let journal = fs::read(with_suffix(&crashed.path(), "-wal")).unwrap();

            let (database, recovered) = Database::open(&crashed.path()).unwrap();
            assert_eq!(recovered, Some(Recovered::Empty), "{kind}");
            assert_eq!(count(&database), 0, "{kind}");
            drop(database);
            let files = crashed.files();
            let names = crashed.names();
            assert_eq!(files.len(), 3, "{names:?}");
            assert_eq!(names[2], format!("{}-wal", names[1]));
            assert!(files[1].1 == raw && files[2].1 == journal, "{kind}");
        }
    }

    #[test]
    fn the_daily_copy_takes_the_place_of_a_missing_file() {
        let scratch = Scratch::with_todos(100);
        let time = scratch.copy(COPY_AGE * 3);
        // A crash between the two steps of a recovery leaves the same.
        set_aside(&scratch.path()).unwrap();
        let before = scratch.files();
        assert_eq!(before.len(), 2);

        let (database, recovered) = Database::open(&scratch.path()).unwrap();
        assert_eq!(recovered, Some(Recovered::FromCopy(time)));
        assert_eq!(count(&database), 100);
        drop(database);
        assert_eq!(scratch.files().len(), 3);
        assert!(before.iter().all(|file| scratch.files().contains(file)));
    }

    #[test]
    fn a_recovery_that_fails_is_reported_when_it_works() {
        for has_copy in [true, false] {
            let scratch = Scratch::with_todos(100);
            let mut expected = Recovered::Empty;
            if has_copy {
                expected = Recovered::FromCopy(scratch.copy(COPY_AGE));
            }
            fs::write(scratch.path(), "damaged").unwrap();
            // SQLite refuses a link, but needs this file only for the one in its final place.
            let blocked = with_suffix(&scratch.path(), "-shm");
            std::os::unix::fs::symlink("nowhere", &blocked).unwrap();
            let opened = Database::open(&scratch.path()).map(drop);
            assert!(matches!(opened, Err(DatabaseError::Sqlite(_))), "{opened:?}");
            fs::remove_file(&blocked).unwrap();
            assert!(fs::read(scratch.path()).unwrap() == b"damaged");
            assert_eq!(scratch.files().len(), 1 + usize::from(has_copy), "{:?}", scratch.names());

            let (database, recovered) = Database::open(&scratch.path()).unwrap();
            assert_eq!(recovered, Some(expected));
            assert_eq!(count(&database), if has_copy { 100 } else { 0 });
        }
    }

    #[test]
    fn a_file_of_a_newer_version_is_left_alone() {
        let scratch = Scratch::with_todos(3);
        let newer = MIGRATIONS.len() + 1;
        let set_version = format!("PRAGMA user_version = {newer}");
        open(&scratch.path()).connection.execute_batch(&set_version).unwrap();
        let before = scratch.files();
        for _ in 0..2 {
            assert!(matches!(Database::open(&scratch.path()), Err(DatabaseError::Newer)));
            assert!(scratch.files() == before);
        }

        // It ended without closing the file.
        let crashed = Scratch::new();
        let database = open(&crashed.path());
        database.connection.execute_batch(&set_version).unwrap();
        let crashed = snapshot(&crashed);
        drop(database);
        let content = |scratch: &Scratch| -> Vec<_> {
            scratch.files().into_iter().filter(|(name, _)| !name.ends_with("-shm")).collect()
        };
        let before = content(&crashed);
        assert_eq!(before.len(), 2);
        assert!(matches!(Database::open(&crashed.path()), Err(DatabaseError::Newer)));
        assert!(content(&crashed) == before);
    }

    #[test]
    fn a_copy_of_a_newer_version_is_neither_used_nor_lost() {
        let scratch = Scratch::with_todos(100);
        scratch.copy(COPY_AGE);
        let copy = Connection::open(with_suffix(&scratch.path(), ".bak")).unwrap();
        copy.pragma_update(None, "user_version", 99).unwrap();
        drop(copy);
        fs::write(scratch.path(), "damaged").unwrap();
        let before = scratch.files();
        assert!(matches!(Database::open(&scratch.path()), Err(DatabaseError::Newer)));
        assert!(scratch.files() == before);
    }

    #[test]
    fn a_file_of_the_first_version_keeps_its_todos() {
        let scratch = Scratch::new();
        for has_copy in [false, true] {
            let first = Database::open_checked(&scratch.path(), &MIGRATIONS[..1]).unwrap();
            assert!(first.snippets().is_err());
            add(&first, 0..100);
            drop(first);
            if has_copy {
                scratch.copy(COPY_AGE);
                fs::write(scratch.path(), "damaged").unwrap();
            }
            let (database, recovered) = Database::open(&scratch.path()).unwrap();
            assert_eq!(recovered.is_some(), has_copy);
            assert_eq!(count(&database), 100);
            assert_eq!(database.snippets().unwrap(), []);
            drop(database);
            fs::remove_file(scratch.path()).unwrap();
        }
    }

    #[test]
    fn a_failing_migration_changes_nothing() {
        let scratch = Scratch::with_todos(3);
        let steps = |last| [MIGRATIONS, &[last]].concat();
        let failing = steps("CREATE TABLE extra (a TEXT) STRICT; DELETE FROM todos; SELECT nothing;");
        assert!(matches!(
            Database::open_checked(&scratch.path(), &failing),
            Err(DatabaseError::Sqlite(_))
        ));
        assert_eq!(count(&open(&scratch.path())), 3);

        let working = steps("CREATE TABLE extra (a TEXT) STRICT;");
        assert_eq!(count(&Database::open_checked(&scratch.path(), &working).unwrap()), 3);
        assert!(matches!(Database::open(&scratch.path()), Err(DatabaseError::Newer)));
    }

    #[test]
    fn a_full_disk_loses_nothing() {
        let scratch = Scratch::with_todos(3);
        let database = open(&scratch.path());
        let pages: i64 =
            database.connection.query_row("PRAGMA page_count", [], |row| row.get(0)).unwrap();
        let limit = |pages: i64| {
            database.connection.query_row(&format!("PRAGMA max_page_count = {pages}"), [], |_| Ok(()))
        };
        limit(pages).unwrap();
        let list = database.lists().unwrap()[0].id;
        let big = "x".repeat(100_000);
        assert!(matches!(database.add_todo(list, &big, None), Err(DatabaseError::DiskFull)));
        assert_eq!(count(&database), 3);
        limit(1_000_000).unwrap();
        add(&database, 3..4);
        drop(database);
        assert_eq!(count(&open(&scratch.path())), 4);
    }

    #[test]
    fn a_file_that_cannot_be_used_stays_in_its_place() {
        let mode = |path: &Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        let scratch = Scratch::with_todos(3);
        let folder = scratch.path().parent().unwrap().to_path_buf();
        let before = scratch.files();
        mode(&folder, 0o500);
        let opened = Database::open(&scratch.path()).map(drop);
        mode(&folder, 0o700);
        assert!(matches!(opened, Err(DatabaseError::Io(_) | DatabaseError::Sqlite(_))), "{opened:?}");
        assert!(scratch.files() == before);

        mode(&scratch.path(), 0o000);
        let opened = Database::open(&scratch.path()).map(drop);
        mode(&scratch.path(), 0o600);
        assert!(matches!(opened, Err(DatabaseError::Io(_))), "{opened:?}");
        assert!(scratch.files() == before);
        assert_eq!(count(&open(&scratch.path())), 3);
    }

    #[test]
    fn text_of_another_program_is_safe_for_gtk() {
        let scratch = Scratch::with_todos(0);
        let database = open(&scratch.path());
        database
            .connection
            .execute_batch(
                "INSERT INTO todos (list_id, position, title, due, source_service, source_url)
                 VALUES (1, 1, CAST(X'6100FF62' AS TEXT), CAST(X'0031' AS TEXT),
                         CAST(X'00' AS TEXT), CAST(X'FE' AS TEXT));
                 UPDATE todo_lists SET name = CAST(X'570000' AS TEXT);",
            )
            .unwrap();
        assert_eq!(database.lists().unwrap()[0].name, "W");
        let todo = database.todos(1).unwrap().remove(0);
        assert_eq!((todo.title.as_str(), todo.due.as_deref()), ("a\u{FFFD}b", Some("1")));
        let source = todo.source.unwrap();
        assert_eq!((source.service_id.as_deref(), source.url.as_str()), (Some(""), "\u{FFFD}"));
    }

    /// The files as they are while the database is open, as after a crash.
    fn snapshot(scratch: &Scratch) -> Scratch {
        let crashed = Scratch::new();
        fs::create_dir_all(crashed.path().parent().unwrap()).unwrap();
        for (name, raw) in scratch.files() {
            if !name.ends_with("-shm") {
                fs::write(crashed.path().with_file_name(name), raw).unwrap();
            }
        }
        crashed
    }

    fn crash(scratch: &Scratch, numbers: std::ops::Range<usize>) -> Scratch {
        let database = open(&scratch.path());
        add(&database, numbers);
        snapshot(scratch)
    }

    #[test]
    fn a_journal_that_was_cut_leaves_whole_todos() {
        let scratch = Scratch::with_todos(5);
        let crashed = crash(&scratch, 5..25);
        let (raw, journal) = (
            fs::read(crashed.path()).unwrap(),
            fs::read(with_suffix(&crashed.path(), "-wal")).unwrap(),
        );
        let mut counts = Vec::new();
        for part in 0..=90 {
            let cut = Scratch::new();
            fs::create_dir_all(cut.path().parent().unwrap()).unwrap();
            fs::write(cut.path(), &raw).unwrap();
            fs::write(with_suffix(&cut.path(), "-wal"), &journal[..journal.len() * part / 90]).unwrap();
            counts.push(count(&open(&cut.path())));
            assert_eq!(cut.names(), ["switchboard.db"]);
        }
        assert!(counts.is_sorted(), "{counts:?}");
        assert_eq!((counts[0], counts[90]), (5, 25));
    }

    #[test]
    fn the_file_is_copied_once_a_day() {
        let scratch = Scratch::with_todos(3);
        let copy = with_suffix(&scratch.path(), ".bak");
        let in_copy = || {
            let saved = Connection::open_with_flags(&copy, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            saved.query_row("SELECT count(*) FROM todos", [], |row| row.get::<_, i64>(0)).unwrap()
        };
        let database = open(&scratch.path());
        scratch.copy(COPY_AGE - Duration::from_secs(60));
        assert_eq!(fs::metadata(&copy).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(in_copy(), 3);

        add(&database, 3..5);
        Database::copy_if_old(&scratch.path(), None).unwrap();
        assert_eq!(in_copy(), 3);
        let day_ago = SystemTime::now() - COPY_AGE;
        fs::File::open(&copy).unwrap().set_modified(day_ago).unwrap();
        Database::copy_if_old(&scratch.path(), None).unwrap();
        assert_eq!(in_copy(), 5);
        let names = ["switchboard.db", "switchboard.db-shm", "switchboard.db-wal", "switchboard.db.bak"];
        assert_eq!(scratch.names(), names);

        add(&database, 5..6);
        drop(database);
        assert_eq!(count(&open(&scratch.path())), 6);
    }

    #[test]
    fn no_copy_is_made_right_after_a_recovery() {
        let scratch = Scratch::with_todos(100);
        scratch.copy(COPY_AGE);
        let copy = with_suffix(&scratch.path(), ".bak");
        for file in [scratch.path(), copy.clone()] {
            let mut raw = fs::read(&file).unwrap();
            damage("middle page", &mut raw);
            fs::write(&file, raw).unwrap();
        }
        let day_ago = SystemTime::now() - COPY_AGE;
        fs::File::open(&copy).unwrap().set_modified(day_ago).unwrap();
        let before = fs::read(&copy).unwrap();

        let (database, recovered) = Database::open(&scratch.path()).unwrap();
        assert_eq!(recovered, Some(Recovered::Empty));
        Database::copy_if_old(&scratch.path(), recovered.as_ref()).unwrap();
        assert!(fs::read(&copy).unwrap() == before);
        drop(database);

        let (_database, recovered) = Database::open(&scratch.path()).unwrap();
        Database::copy_if_old(&scratch.path(), recovered.as_ref()).unwrap();
        assert!(fs::read(&copy).unwrap() != before);
    }

    #[test]
    fn a_copy_that_fails_leaves_the_last_one() {
        let scratch = Scratch::with_todos(100);
        scratch.copy(COPY_AGE);
        fs::write(scratch.path(), "damaged").unwrap();
        let before = scratch.files();
        assert!(Database::copy_if_old(&scratch.path(), None).is_err());
        assert!(scratch.files() == before);
        fs::remove_file(scratch.path()).unwrap();
        assert!(Database::copy_if_old(&scratch.path(), None).is_err());
        assert_eq!(scratch.names(), ["switchboard.db.bak"]);
    }

    #[test]
    fn a_file_that_is_damaged_while_it_is_open_does_not_replace_its_copy() {
        for kind in DAMAGES.into_iter().chain(["emptied"]) {
            let scratch = Scratch::with_todos(100);
            scratch.copy(COPY_AGE);
            let mut raw = fs::read(scratch.path()).unwrap();
            damage(kind, &mut raw);
            fs::write(scratch.path(), raw).unwrap();
            let before = scratch.files();
            assert!(Database::copy_if_old(&scratch.path(), None).is_err(), "{kind}");
            assert!(scratch.files() == before, "{kind}");
        }
    }
}
