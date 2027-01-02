//! Stores on disk. Each is a SQLite file with one table per entity type, and one for the store itself.
//!
//! This file knows nothing about running programs. It moves plain rows in and out, and saves on its own thread.

use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, params_from_iter};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

pub(crate) use rusqlite::types::Value as Cell;

/// Names with a space cannot clash with those of a Sorrel program.
const INFO: &str = "\"sorrel store\"";
/// Its name in files from when the language was called Invar.
const OLD_INFO: &str = "\"invar store\"";
/// Rows keep the order in which they were added.
const ORDER: &str = "\"row number\"";
const FORMAT: &str = "1";
const BUSY_WAIT: Duration = Duration::from_secs(2);
const RETRY_WAIT: Duration = Duration::from_secs(1);
/// How often to try once more when the program is ending.
const LAST_TRIES: usize = 3;

/// The table of an entity type.
#[derive(Clone, Debug)]
pub(crate) struct Table {
    pub name: String,
    pub columns: Vec<String>,
}

/// A change to one row. The first number is the table's place in the list of tables.
#[derive(Clone, Debug)]
pub(crate) enum Op {
    Put(usize, u64, Vec<Cell>),
    Delete(usize, u64),
}

/// Everything that one action changed.
#[derive(Clone, Debug)]
pub(crate) struct Batch {
    pub ops: Vec<Op>,
    /// The next entity gets this `id`.
    pub next_id: u64,
}

/// What a file says about itself.
pub(crate) struct Header {
    pub store: String,
    /// Which version of the store saved it.
    pub version: u32,
    /// The types it was saved with, one line for each part.
    pub shape: Vec<String>,
    pub next_id: u64,
}

/// A row's `id` and its cells. A cell is `None` if the file has no such column.
pub(crate) type Row = (u64, Vec<Option<Cell>>);

/// An open file. Nobody else can use it meanwhile.
pub(crate) struct File {
    db: Connection,
}

fn explain(error: rusqlite::Error) -> String {
    match error.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => "it is already open, here or in another program".into(),
        Some(ErrorCode::NotADatabase) => "it is not a store".into(),
        Some(ErrorCode::DiskFull) => "the disk is full".into(),
        Some(ErrorCode::ReadOnly) => "it cannot be changed".into(),
        Some(ErrorCode::CannotOpen) => "the file cannot be opened or created".into(),
        _ => error.to_string(),
    }
}

impl File {
    /// Opens a file, or creates it.
    pub fn open(path: &str) -> Result<File, String> {
        // Without `SQLITE_OPEN_URI`, a path is always just a path.
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        // SQLite would make these a temporary database that disappears.
        if path.is_empty() || path == ":memory:" {
            return Err("this is not the path of a file".into());
        }
        let start = || {
            let db = Connection::open_with_flags(path, flags)?;
            db.busy_timeout(BUSY_WAIT)?;
            // The lock is kept until the file closes. `FULL` means that a finished save survives a power cut.
            db.execute_batch("PRAGMA locking_mode = EXCLUSIVE; PRAGMA synchronous = FULL; BEGIN EXCLUSIVE; COMMIT;")?;
            let file = File { db };
            if file.has_table(OLD_INFO)? && !file.has_table(INFO)? {
                file.db.execute_batch(&format!("ALTER TABLE {OLD_INFO} RENAME TO {INFO}"))?;
            }
            Ok(file)
        };
        start().map_err(explain)
    }

    /// `None` for a new file.
    pub fn header(&self) -> Result<Option<Header>, String> {
        let names: i64 = self.db.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0)).map_err(explain)?;
        if names == 0 {
            return Ok(None);
        }
        if !self.has_table(INFO).map_err(explain)? {
            return Err("it is a database, but not a store".into());
        }
        let info = |key: &str| {
            let found = self.db.query_row(&format!("SELECT value FROM {INFO} WHERE key = ?"), [key], |r| r.get::<_, String>(0));
            found.optional().map_err(explain)?.ok_or_else(|| "it is damaged".to_string())
        };
        if info("format")? != FORMAT {
            return Err("it was made by a newer version of Sorrel".into());
        }
        let mut shape: Vec<String> = info("shape")?.lines().map(String::from).collect();
        crate::check::rename_money(&mut shape);
        Ok(Some(Header {
            store: info("store")?,
            // Early files do not say.
            version: info("version").unwrap_or_else(|_| "1".into()).parse().map_err(|_| "it is damaged")?,
            shape,
            next_id: info("next id")?.parse().map_err(|_| "it is damaged")?,
        }))
    }

    fn has_table(&self, name: &str) -> rusqlite::Result<bool> {
        let find = "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?";
        Ok(self.db.query_row(find, [name.trim_matches('"')], |_| Ok(())).optional()?.is_some())
    }

    /// The rows of a table, in the order they were added. There are none if the file has no such table.
    pub fn rows(&self, table: &Table) -> Result<Vec<Row>, String> {
        if !self.has_table(&table.name).map_err(explain)? {
            return Ok(Vec::new());
        }
        let read = || {
            let mut statement = self.db.prepare(&format!("SELECT * FROM \"{}\" ORDER BY {ORDER}", table.name))?;
            let id = statement.column_index("id")?;
            let places: Vec<Option<usize>> = table.columns.iter().map(|c| statement.column_index(c).ok()).collect();
            let rows = statement.query_map([], |row| {
                let cells = places.iter().map(|p| p.map(|p| row.get(p)).transpose()).collect::<Result<_, _>>()?;
                Ok((row.get::<_, i64>(id)? as u64, cells))
            })?;
            rows.collect::<rusqlite::Result<Vec<Row>>>()
        };
        read().map_err(explain)
    }

    /// Replaces everything in the file in one step.
    pub fn rewrite(&mut self, header: &Header, old_tables: &[String], tables: &[Table], batch: &Batch) -> Result<(), String> {
        let write = |db: &mut Connection| {
            let change = db.transaction()?;
            for name in old_tables.iter().chain(tables.iter().map(|t| &t.name)) {
                change.execute_batch(&format!("DROP TABLE IF EXISTS \"{name}\""))?;
            }
            for table in tables {
                let columns: String = table.columns.iter().map(|c| format!(", \"{c}\"")).collect();
                let id = "\"id\" INTEGER NOT NULL UNIQUE";
                change.execute_batch(&format!("CREATE TABLE \"{}\" ({ORDER} INTEGER PRIMARY KEY, {id}{columns})", table.name))?;
            }
            change.execute_batch(&format!("CREATE TABLE IF NOT EXISTS {INFO} (key TEXT PRIMARY KEY, value TEXT NOT NULL)"))?;
            let next_id = header.next_id.to_string();
            let version = header.version.to_string();
            let info = [("format", FORMAT), ("store", &header.store), ("version", &version), ("shape", &header.shape.join("\n")), ("next id", &next_id)];
            for (key, value) in info {
                change.execute(&format!("INSERT OR REPLACE INTO {INFO} VALUES (?, ?)"), [key, value])?;
            }
            apply(&change, tables, batch)?;
            change.commit()
        };
        write(&mut self.db).map_err(explain)
    }

    /// Hands the file to a thread that saves in the background.
    pub fn start(self, tables: Vec<Table>) -> Saver {
        let shared = Arc::new(Shared::default());
        let (to, from) = channel();
        let theirs = shared.clone();
        let guard = Arc::new(());
        let alive = Arc::downgrade(&guard);
        let thread = std::thread::spawn(move || {
            let _guard = guard;
            save_all(self.db, &tables, &from, &theirs);
        });
        Saver { to: Some(to), shared, sent: 0, thread: Some(thread), alive }
    }
}

fn apply(db: &Connection, tables: &[Table], batch: &Batch) -> rusqlite::Result<()> {
    for op in &batch.ops {
        match op {
            Op::Put(table, id, cells) => {
                let Table { name, columns } = &tables[*table];
                let names: String = columns.iter().map(|c| format!(", \"{c}\"")).collect();
                let marks = ", ?".repeat(columns.len());
                let sets: String = columns.iter().map(|c| format!(", \"{c}\" = excluded.\"{c}\"")).collect();
                let sql = format!("INSERT INTO \"{name}\" (id{names}) VALUES (?{marks}) ON CONFLICT (id) DO UPDATE SET id = id{sets}");
                let id = Cell::Integer(*id as i64);
                db.prepare_cached(&sql)?.execute(params_from_iter(std::iter::once(&id).chain(cells)))?;
            }
            Op::Delete(table, id) => {
                db.prepare_cached(&format!("DELETE FROM \"{}\" WHERE id = ?", tables[*table].name))?.execute([*id as i64])?;
            }
        }
    }
    let sql = format!("UPDATE {INFO} SET value = ? WHERE key = 'next id'");
    db.prepare_cached(&sql)?.execute([batch.next_id.to_string()])?;
    Ok(())
}

#[derive(Default)]
struct Progress {
    /// How many batches are on disk.
    saved: u64,
    /// Why the last try failed. Empty again once saving works.
    problem: Option<String>,
    /// The program is ending, so do not try forever.
    closing: bool,
}

#[derive(Default)]
struct Shared {
    progress: Mutex<Progress>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Saves batches in order until there are no more. A batch that fails is tried again, and later ones wait.
fn save_all(mut db: Connection, tables: &[Table], from: &Receiver<Batch>, shared: &Shared) {
    while let Ok(first) = from.recv() {
        // Whatever arrived meanwhile goes to the disk in the same step.
        let batches: Vec<Batch> = std::iter::once(first).chain(from.try_iter()).collect();
        let mut write = || {
            let change = db.transaction()?;
            for batch in &batches {
                apply(&change, tables, batch)?;
            }
            change.commit()
        };
        let mut last_tries = 0;
        loop {
            let result = write().map_err(explain);
            let mut progress = shared.lock();
            progress.problem = result.err();
            if progress.problem.is_none() {
                progress.saved += batches.len() as u64;
            }
            shared.changed.notify_all();
            if progress.problem.is_none() {
                break;
            }
            last_tries += usize::from(progress.closing);
            if last_tries >= LAST_TRIES {
                return;
            }
            drop(shared.changed.wait_timeout(progress, RETRY_WAIT));
        }
    }
}

/// The program's side of a file that is being saved.
pub(crate) struct Saver {
    to: Option<Sender<Batch>>,
    shared: Arc<Shared>,
    sent: u64,
    thread: Option<JoinHandle<()>>,
    /// Empty once the thread has ended.
    alive: Weak<()>,
}

impl Saver {
    pub fn send(&mut self, batch: Batch) {
        self.sent += 1;
        if let Some(to) = &self.to {
            // This fails only if the thread is gone, and then `saved` never catches up with `sent`.
            let _ = to.send(batch);
        }
    }

    /// Why saving does not work at the moment.
    pub fn problem(&self) -> Option<String> {
        self.shared.lock().problem.clone()
    }

    /// Something that waits until everything so far is on disk, or a try fails. It can run on another thread.
    pub fn waiter(&self) -> impl FnOnce() -> Result<(), String> + Send + 'static {
        let (shared, alive, sent) = (self.shared.clone(), self.alive.clone(), self.sent);
        move || {
            let mut progress = shared.lock();
            while progress.saved < sent {
                if let Some(problem) = &progress.problem {
                    return Err(problem.clone());
                }
                if alive.strong_count() == 0 {
                    return Err("saving stopped unexpectedly".into());
                }
                let waited = shared.changed.wait_timeout(progress, RETRY_WAIT);
                progress = waited.unwrap_or_else(|e| e.into_inner()).0;
            }
            Ok(())
        }
    }

    #[cfg(test)]
    fn wait(&self) -> Result<(), String> {
        self.waiter()()
    }

    /// Saves what is left and closes the file.
    pub fn close(&mut self) -> Result<(), String> {
        self.to = None;
        self.shared.lock().closing = true;
        self.shared.changed.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let progress = self.shared.lock();
        match &progress.problem {
            _ if progress.saved >= self.sent => Ok(()),
            Some(problem) => Err(problem.clone()),
            None => Err("saving stopped unexpectedly".into()),
        }
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(String);
    impl Temp {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("sorrel_{}_{name}.db", std::process::id()));
            let _ = std::fs::remove_file(&path);
            Temp(path.to_str().unwrap().into())
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn table() -> Table {
        Table { name: "Note".into(), columns: vec!["text".into()] }
    }
    fn put(id: u64, text: &str) -> Batch {
        Batch { ops: vec![Op::Put(0, id, vec![Cell::Text(text.into())])], next_id: id + 1 }
    }
    fn fresh(path: &str) -> File {
        let mut file = File::open(path).unwrap();
        assert!(file.header().unwrap().is_none());
        let header = Header { store: "Notes".into(), version: 1, shape: vec!["a".into(), "b".into()], next_id: 1 };
        file.rewrite(&header, &[], &[table()], &Batch { ops: vec![], next_id: 1 }).unwrap();
        file
    }

    #[test]
    fn batches_are_saved_in_order() {
        let temp = Temp::new("order");
        let mut saver = fresh(&temp.0).start(vec![table()]);
        for i in 1..=500 {
            saver.send(put(i, "x"));
        }
        saver.send(put(3, "changed"));
        saver.send(Batch { ops: vec![Op::Delete(0, 2)], next_id: 501 });
        saver.wait().unwrap();
        saver.close().unwrap();
        let file = File::open(&temp.0).unwrap();
        let header = file.header().unwrap().unwrap();
        assert_eq!((header.store.as_str(), header.shape.len(), header.next_id), ("Notes", 2, 501));
        let rows = file.rows(&table()).unwrap();
        assert_eq!((rows.len(), rows[0].0, rows[1].0), (499, 1, 3));
        assert_eq!(rows[1].1, [Some(Cell::Text("changed".into()))]);
        let more = Table { name: "Note".into(), columns: vec!["new".into(), "text".into()] };
        assert_eq!(file.rows(&more).unwrap()[0].1[0], None);
    }

    #[test]
    fn a_failed_save_is_tried_again_and_later_ones_wait() {
        let temp = Temp::new("full");
        let file = fresh(&temp.0);
        // A database that may not grow behaves like a full disk.
        file.db.execute_batch("CREATE TABLE gate (n); CREATE TRIGGER stop BEFORE INSERT ON Note WHEN NOT EXISTS (SELECT 1 FROM gate) BEGIN SELECT RAISE(ABORT, 'no space'); END;").unwrap();
        file.db.execute_batch("PRAGMA max_page_count = 1").unwrap();
        let mut saver = file.start(vec![table()]);
        saver.send(put(1, "a"));
        assert!(saver.wait().unwrap_err().contains("no space"));
        saver.send(put(2, "b"));
        assert!(saver.problem().is_some() && saver.wait().is_err());
        assert!(saver.close().unwrap_err().contains("no space"));
        // Nothing of it was written, not even in part.
        assert!(File::open(&temp.0).unwrap().rows(&table()).unwrap().is_empty());
    }

    #[test]
    fn a_full_disk_recovers() {
        let temp = Temp::new("recovers");
        let file = fresh(&temp.0);
        let pages: i64 = file.db.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
        let limit = |db: &Connection, n: i64| db.query_row(&format!("PRAGMA max_page_count = {n}"), [], |r| r.get::<_, i64>(0)).unwrap();
        limit(&file.db, pages);
        let (big, tables) = ("x".repeat(100_000), [table()]);
        let shared = Arc::new(Shared::default());
        let (to, from) = channel();
        to.send(put(1, &big)).unwrap();
        to.send(put(2, "small")).unwrap();
        drop(to);
        shared.lock().closing = true;
        let mut db = file.db;
        // The first try fails for want of space.
        assert_eq!(explain(apply_once(&mut db, &tables, &put(1, &big)).unwrap_err()), "the disk is full");
        limit(&db, 1_000_000);
        save_all(db, &tables, &from, &shared);
        let progress = shared.lock();
        assert_eq!((progress.saved, &progress.problem), (2, &None));
        assert_eq!(File::open(&temp.0).unwrap().rows(&table()).unwrap().len(), 2);
    }

    fn apply_once(db: &mut Connection, tables: &[Table], batch: &Batch) -> rusqlite::Result<()> {
        let change = db.transaction()?;
        apply(&change, tables, batch)?;
        change.commit()
    }

    #[test]
    fn other_files_are_refused_and_kept() {
        let temp = Temp::new("other");
        std::fs::write(&temp.0, "these are my notes, and not a database at all").unwrap();
        assert_eq!(File::open(&temp.0).err().unwrap(), "it is not a store");
        assert!(std::fs::read_to_string(&temp.0).unwrap().starts_with("these are my notes"));
        std::fs::remove_file(&temp.0).unwrap();
        Connection::open(&temp.0).unwrap().execute_batch("CREATE TABLE a (b)").unwrap();
        assert_eq!(File::open(&temp.0).unwrap().header().err().unwrap(), "it is a database, but not a store");
        assert!(File::open("/no/such/folder/a.db").is_err() && File::open("").is_err() && File::open(":memory:").is_err());
    }

    #[test]
    fn a_file_opens_once() {
        let temp = Temp::new("once");
        let first = fresh(&temp.0);
        assert!(File::open(&temp.0).err().unwrap().contains("already open"));
        drop(first);
        assert!(File::open(&temp.0).is_ok());
    }
}
