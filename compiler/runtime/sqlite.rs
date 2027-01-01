//! As much of the `rusqlite` library as `storage.rs` uses. The runtime is a single crate without any others, so it talks to
//! SQLite itself.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ops::{BitOr, Deref};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::time::Duration;

unsafe extern "C" {
    fn sqlite3_open_v2(path: *const c_char, db: *mut *mut c_void, flags: c_int, vfs: *const c_char) -> c_int;
    fn sqlite3_close_v2(db: *mut c_void) -> c_int;
    fn sqlite3_extended_result_codes(db: *mut c_void, on: c_int) -> c_int;
    fn sqlite3_busy_timeout(db: *mut c_void, millis: c_int) -> c_int;
    fn sqlite3_errmsg(db: *mut c_void) -> *const c_char;
    fn sqlite3_errstr(code: c_int) -> *const c_char;
    fn sqlite3_get_autocommit(db: *mut c_void) -> c_int;
    fn sqlite3_prepare_v2(db: *mut c_void, sql: *const c_char, length: c_int, statement: *mut *mut c_void, rest: *mut *const c_char) -> c_int;
    fn sqlite3_finalize(statement: *mut c_void) -> c_int;
    fn sqlite3_reset(statement: *mut c_void) -> c_int;
    fn sqlite3_step(statement: *mut c_void) -> c_int;
    fn sqlite3_bind_null(statement: *mut c_void, i: c_int) -> c_int;
    fn sqlite3_bind_int64(statement: *mut c_void, i: c_int, n: i64) -> c_int;
    fn sqlite3_bind_double(statement: *mut c_void, i: c_int, n: f64) -> c_int;
    fn sqlite3_bind_text(statement: *mut c_void, i: c_int, text: *const c_char, length: c_int, done: isize) -> c_int;
    fn sqlite3_bind_blob(statement: *mut c_void, i: c_int, bytes: *const c_void, length: c_int, done: isize) -> c_int;
    fn sqlite3_column_count(statement: *mut c_void) -> c_int;
    fn sqlite3_column_name(statement: *mut c_void, i: c_int) -> *const c_char;
    fn sqlite3_column_type(statement: *mut c_void, i: c_int) -> c_int;
    fn sqlite3_column_int64(statement: *mut c_void, i: c_int) -> i64;
    fn sqlite3_column_double(statement: *mut c_void, i: c_int) -> f64;
    fn sqlite3_column_blob(statement: *mut c_void, i: c_int) -> *const c_void;
    fn sqlite3_column_text(statement: *mut c_void, i: c_int) -> *const c_void;
    fn sqlite3_column_bytes(statement: *mut c_void, i: c_int) -> c_int;
}

const OK: c_int = 0;
const ROW: c_int = 100;
const DONE: c_int = 101;
/// SQLite copies what it gets.
const COPY: isize = -1;

pub mod types {
    #[derive(Clone, Debug, PartialEq)]
    pub enum Value {
        Null,
        Integer(i64),
        Real(f64),
        Text(String),
        Blob(Vec<u8>),
    }
}
use types::Value;

#[derive(Debug)]
pub enum Error {
    Failure(c_int, String),
    NoRow,
    NoColumn(String),
    WrongType(usize),
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, PartialEq)]
pub enum ErrorCode {
    DatabaseBusy,
    DatabaseLocked,
    ReadOnly,
    DiskFull,
    CannotOpen,
    NotADatabase,
    Other,
}

impl Error {
    pub fn sqlite_error_code(&self) -> Option<ErrorCode> {
        let Error::Failure(code, _) = self else { return None };
        Some(match code & 0xff {
            5 => ErrorCode::DatabaseBusy,
            6 => ErrorCode::DatabaseLocked,
            8 => ErrorCode::ReadOnly,
            13 => ErrorCode::DiskFull,
            14 => ErrorCode::CannotOpen,
            26 => ErrorCode::NotADatabase,
            _ => ErrorCode::Other,
        })
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Failure(_, message) => f.write_str(message),
            Error::NoRow => f.write_str("Query returned no rows"),
            Error::NoColumn(name) => write!(f, "Invalid column name: {name}"),
            Error::WrongType(i) => write!(f, "Invalid column type at index: {i}"),
        }
    }
}

pub trait OptionalExtension<T> {
    fn optional(self) -> Result<Option<T>>;
}
impl<T> OptionalExtension<T> for Result<T> {
    fn optional(self) -> Result<Option<T>> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(Error::NoRow) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

#[derive(Clone, Copy)]
pub struct OpenFlags(c_int);
impl OpenFlags {
    pub const SQLITE_OPEN_READ_WRITE: OpenFlags = OpenFlags(2);
    pub const SQLITE_OPEN_CREATE: OpenFlags = OpenFlags(4);
    pub const SQLITE_OPEN_NO_MUTEX: OpenFlags = OpenFlags(0x8000);
}
impl BitOr for OpenFlags {
    type Output = OpenFlags;
    fn bitor(self, other: OpenFlags) -> OpenFlags {
        OpenFlags(self.0 | other.0)
    }
}

// ---------------------------------------------------------------- Parameters

pub trait ToSql {
    unsafe fn bind(&self, statement: *mut c_void, i: c_int) -> c_int;
}
impl ToSql for str {
    unsafe fn bind(&self, statement: *mut c_void, i: c_int) -> c_int {
        unsafe { sqlite3_bind_text(statement, i, self.as_ptr().cast(), self.len() as c_int, COPY) }
    }
}
impl ToSql for String {
    unsafe fn bind(&self, statement: *mut c_void, i: c_int) -> c_int {
        unsafe { self.as_str().bind(statement, i) }
    }
}
impl ToSql for i64 {
    unsafe fn bind(&self, statement: *mut c_void, i: c_int) -> c_int {
        unsafe { sqlite3_bind_int64(statement, i, *self) }
    }
}
impl ToSql for Value {
    unsafe fn bind(&self, statement: *mut c_void, i: c_int) -> c_int {
        unsafe {
            match self {
                Value::Null => sqlite3_bind_null(statement, i),
                Value::Integer(n) => n.bind(statement, i),
                Value::Real(n) => sqlite3_bind_double(statement, i, *n),
                Value::Text(text) => text.bind(statement, i),
                Value::Blob(bytes) => sqlite3_bind_blob(statement, i, bytes.as_ptr().cast(), bytes.len() as c_int, COPY),
            }
        }
    }
}
impl<T: ToSql + ?Sized> ToSql for &T {
    unsafe fn bind(&self, statement: *mut c_void, i: c_int) -> c_int {
        unsafe { (**self).bind(statement, i) }
    }
}

pub trait Params {
    fn bind_all(self, statement: &Statement) -> Result<()>;
}
impl Params for [&str; 0] {
    fn bind_all(self, _: &Statement) -> Result<()> {
        Ok(())
    }
}
macro_rules! params {
    ($($count:literal)*) => { $(
        impl<T: ToSql> Params for [T; $count] {
            fn bind_all(self, statement: &Statement) -> Result<()> {
                statement.bind(self)
            }
        }
    )* };
}
params!(1 2);
pub struct ParamsFromIter<I>(I);
pub fn params_from_iter<I: IntoIterator<Item: ToSql>>(all: I) -> ParamsFromIter<I> {
    ParamsFromIter(all)
}
impl<I: IntoIterator<Item: ToSql>> Params for ParamsFromIter<I> {
    fn bind_all(self, statement: &Statement) -> Result<()> {
        statement.bind(self.0)
    }
}

// ---------------------------------------------------------------- Connections

/// The open database, which closes when nothing uses it any more.
struct Handle(*mut c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { sqlite3_close_v2(self.0) };
    }
}
impl Handle {
    fn check(&self, code: c_int) -> Result<()> {
        if matches!(code, OK | ROW | DONE) {
            return Ok(());
        }
        let message = unsafe { CStr::from_ptr(sqlite3_errmsg(self.0)) };
        Err(Error::Failure(code, message.to_string_lossy().into_owned()))
    }
}

pub struct Connection {
    /// These use the handle, so they come first.
    cached: RefCell<HashMap<String, Rc<Raw>>>,
    handle: Rc<Handle>,
}
// Everything that shares the handle moves along with the connection.
unsafe impl Send for Connection {}

impl Connection {
    pub fn open_with_flags(path: &str, flags: OpenFlags) -> Result<Connection> {
        let Ok(path) = CString::new(path) else { return Err(Error::Failure(14, "the path has a zero in it".into())) };
        let mut db = null_mut();
        let code = unsafe { sqlite3_open_v2(path.as_ptr(), &mut db, flags.0, null()) };
        let handle = Rc::new(Handle(db));
        if db.is_null() {
            let message = unsafe { CStr::from_ptr(sqlite3_errstr(code)) };
            return Err(Error::Failure(code, message.to_string_lossy().into_owned()));
        }
        handle.check(code)?;
        unsafe { sqlite3_extended_result_codes(db, 1) };
        Ok(Connection { cached: RefCell::default(), handle })
    }

    pub fn busy_timeout(&self, time: Duration) -> Result<()> {
        self.handle.check(unsafe { sqlite3_busy_timeout(self.handle.0, time.as_millis() as c_int) })
    }

    /// Prepares the first statement in some text. Returns it, unless there is none, and what follows.
    fn first<'s>(&self, sql: &'s str) -> Result<(Option<Raw>, &'s str)> {
        let (mut statement, mut rest) = (null_mut(), null());
        let start = sql.as_ptr().cast::<c_char>();
        self.handle.check(unsafe { sqlite3_prepare_v2(self.handle.0, start, sql.len() as c_int, &mut statement, &mut rest) })?;
        let used = rest as usize - start as usize;
        Ok(((!statement.is_null()).then(|| Raw { statement, handle: self.handle.clone() }), &sql[used..]))
    }

    pub fn execute_batch(&self, mut sql: &str) -> Result<()> {
        while !sql.trim().is_empty() {
            let (statement, rest) = self.first(sql)?;
            sql = rest;
            if let Some(statement) = statement {
                while statement.step()? {}
            }
        }
        Ok(())
    }

    pub fn prepare(&self, sql: &str) -> Result<Statement> {
        match self.first(sql)?.0 {
            Some(raw) => Ok(Statement(Rc::new(raw))),
            None => Err(Error::Failure(21, "there is no statement".into())),
        }
    }
    pub fn prepare_cached(&self, sql: &str) -> Result<Statement> {
        if let Some(raw) = self.cached.borrow().get(sql) {
            return Ok(Statement(raw.clone()));
        }
        let statement = self.prepare(sql)?;
        self.cached.borrow_mut().insert(sql.into(), statement.0.clone());
        Ok(statement)
    }
    pub fn execute(&self, sql: &str, params: impl Params) -> Result<usize> {
        self.prepare(sql)?.execute(params)
    }
    pub fn query_row<T>(&self, sql: &str, params: impl Params, read: impl FnOnce(&Row) -> Result<T>) -> Result<T> {
        let statement = self.prepare(sql)?;
        params.bind_all(&statement)?;
        if statement.0.step()? { read(&Row(&statement)) } else { Err(Error::NoRow) }
    }
    pub fn transaction(&mut self) -> Result<Transaction<'_>> {
        self.execute_batch("BEGIN DEFERRED")?;
        Ok(Transaction(self))
    }
}

/// Is undone if it is dropped before `commit`.
pub struct Transaction<'c>(&'c Connection);
impl Transaction<'_> {
    pub fn commit(self) -> Result<()> {
        self.0.execute_batch("COMMIT")
    }
}
impl Deref for Transaction<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.0
    }
}
impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if unsafe { sqlite3_get_autocommit(self.0.handle.0) } == 0 {
            let _ = self.0.execute_batch("ROLLBACK");
        }
    }
}

struct Raw {
    statement: *mut c_void,
    handle: Rc<Handle>,
}
impl Raw {
    /// Whether there is a row.
    fn step(&self) -> Result<bool> {
        let code = unsafe { sqlite3_step(self.statement) };
        self.handle.check(code)?;
        Ok(code == ROW)
    }
}
impl Drop for Raw {
    fn drop(&mut self) {
        unsafe { sqlite3_finalize(self.statement) };
    }
}

pub struct Statement(Rc<Raw>);
impl Statement {
    fn bind(&self, all: impl IntoIterator<Item: ToSql>) -> Result<()> {
        for (i, value) in all.into_iter().enumerate() {
            self.0.handle.check(unsafe { value.bind(self.0.statement, i as c_int + 1) })?;
        }
        Ok(())
    }
    pub fn execute(&mut self, params: impl Params) -> Result<usize> {
        params.bind_all(self)?;
        let result = self.0.step();
        // It can be used again.
        unsafe { sqlite3_reset(self.0.statement) };
        result.map(|_| 0)
    }
    pub fn column_index(&self, name: &str) -> Result<usize> {
        let count = unsafe { sqlite3_column_count(self.0.statement) };
        let found = (0..count).find(|i| {
            let other = unsafe { CStr::from_ptr(sqlite3_column_name(self.0.statement, *i)) };
            other.to_bytes().eq_ignore_ascii_case(name.as_bytes())
        });
        found.map(|i| i as usize).ok_or_else(|| Error::NoColumn(name.into()))
    }
    pub fn query_map<'s, T>(&'s mut self, params: impl Params, read: impl Fn(&Row) -> Result<T> + 's) -> Result<impl Iterator<Item = Result<T>> + 's> {
        params.bind_all(self)?;
        let statement: &'s Statement = self;
        Ok(std::iter::from_fn(move || match statement.0.step() {
            Ok(true) => Some(read(&Row(statement))),
            Ok(false) => None,
            Err(error) => Some(Err(error)),
        }))
    }
}

pub struct Row<'s>(&'s Statement);
impl Row<'_> {
    pub fn get<I, T: FromSql>(&self, i: I) -> Result<T>
    where
        I: TryInto<usize>,
    {
        let i = i.try_into().unwrap_or(usize::MAX);
        let (statement, place) = (self.0.0.statement, i as c_int);
        let value = unsafe {
            let bytes = |start: *const c_void| {
                let length = sqlite3_column_bytes(statement, place) as usize;
                if start.is_null() { Vec::new() } else { std::slice::from_raw_parts(start.cast::<u8>(), length).to_vec() }
            };
            match sqlite3_column_type(statement, place) {
                1 => Value::Integer(sqlite3_column_int64(statement, place)),
                2 => Value::Real(sqlite3_column_double(statement, place)),
                3 => Value::Text(String::from_utf8(bytes(sqlite3_column_text(statement, place))).map_err(|_| Error::WrongType(i))?),
                4 => Value::Blob(bytes(sqlite3_column_blob(statement, place))),
                _ => Value::Null,
            }
        };
        T::read(value).ok_or(Error::WrongType(i))
    }
}

pub trait FromSql: Sized {
    fn read(value: Value) -> Option<Self>;
}
impl FromSql for Value {
    fn read(value: Value) -> Option<Self> {
        Some(value)
    }
}
impl FromSql for i64 {
    fn read(value: Value) -> Option<Self> {
        if let Value::Integer(n) = value { Some(n) } else { None }
    }
}
impl FromSql for String {
    fn read(value: Value) -> Option<Self> {
        if let Value::Text(text) = value { Some(text) } else { None }
    }
}
