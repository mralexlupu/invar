//! Open files. Each belongs to the task that opened it. Reading and writing happen on other threads, so that tasks which
//! take turns with this one can go on.

use crate::run::{Eval, Machine, crash, unsupported};
use crate::value::Value;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

pub(crate) struct OpenFile {
    path: String,
    /// `None` once it is closed.
    handle: Arc<Mutex<Option<Handle>>>,
}

enum Handle {
    Reading(BufReader<File>),
    Writing(File),
}

/// What went wrong.
enum Trouble {
    Closed,
    /// It was opened for the other purpose.
    OnlyReads,
    OnlyWrites,
    Failed(String),
}

impl From<std::io::Error> for Trouble {
    fn from(error: std::io::Error) -> Self {
        Trouble::Failed(error.to_string())
    }
}

fn text(mut bytes: Vec<u8>, is_line: bool) -> Result<String, Trouble> {
    if is_line && bytes.last() == Some(&b'\n') {
        bytes.pop();
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    }
    String::from_utf8(bytes).map_err(|_| Trouble::Failed("it is not text in UTF-8".into()))
}

/// What came out of a file.
enum Found {
    Nothing,
    End,
    Text(String),
    Bytes(Vec<u8>),
}

impl<'a> Machine<'a, '_> {
    /// `fs.open(path)`, `fs.create(path)` or `fs.append(path)`
    pub fn open_file(&mut self, name: &str, path: &str) -> Eval<'a> {
        let (reads, truncates) = (name == "open", name == "create");
        let opened = self.blocking({
            let path = path.to_string();
            move || match (reads, truncates) {
                (true, _) => File::open(path).map(|f| Handle::Reading(BufReader::new(f))),
                (_, true) => File::create(path).map(Handle::Writing),
                _ => OpenOptions::new().append(true).create(true).open(path).map(Handle::Writing),
            }
        });
        match opened {
            Ok(handle) => Ok(Value::File(Rc::new(OpenFile { path: path.into(), handle: Arc::new(Mutex::new(Some(handle))) }))),
            Err(error) => self.failure("IoError", format!("cannot open {path}: {error}")),
        }
    }

    pub fn call_file(&mut self, file: &OpenFile, name: &str, arg: &Value<'a>, span: crate::diag::Span) -> Eval<'a> {
        let writes = matches!(name, "write" | "write_bytes");
        let result = match (name, arg) {
            ("close", _) => self.with_file(file, |handle| {
                *handle = None;
                Ok(Found::Nothing)
            }),
            ("read_line", _) => self.with_file(file, |handle| {
                let mut line = Vec::new();
                let count = reader(handle)?.read_until(b'\n', &mut line)?;
                if count == 0 { Ok(Found::End) } else { text(line, true).map(Found::Text) }
            }),
            ("read_text", _) => self.with_file(file, |handle| {
                let mut rest = Vec::new();
                reader(handle)?.read_to_end(&mut rest)?;
                text(rest, false).map(Found::Text)
            }),
            ("read_bytes", Value::Int(most)) => {
                let Ok(most) = u64::try_from(*most) else {
                    return crash(span, format!("`read_bytes` needs a count of 0 or more, and this is {most}"));
                };
                self.with_file(file, move |handle| {
                    let mut bytes = Vec::new();
                    reader(handle)?.take(most).read_to_end(&mut bytes)?;
                    Ok(Found::Bytes(bytes))
                })
            }
            ("write", Value::Str(text)) => self.write_file(file, text.as_bytes().to_vec()),
            ("write_bytes", Value::Bytes(bytes)) => self.write_file(file, bytes.to_vec()),
            _ => return unsupported(span, "this"),
        };
        match result {
            Ok(Found::Nothing) => Ok(Value::Void),
            Ok(Found::End) => Ok(Value::None),
            Ok(Found::Text(text)) => Ok(Value::text(text)),
            Ok(Found::Bytes(bytes)) => Ok(Value::Bytes(bytes.into())),
            Err(Trouble::Closed) => crash(span, format!("the file {} is closed", file.path)),
            Err(Trouble::OnlyReads) => crash(span, format!("the file {} was opened for reading; use `fs.create` or `fs.append` to write", file.path)),
            Err(Trouble::OnlyWrites) => crash(span, format!("the file {} was opened for writing; use `fs.open` to read", file.path)),
            Err(Trouble::Failed(why)) => {
                self.failure("IoError", format!("cannot {} {}: {why}", if writes { "write" } else { "read" }, file.path))
            }
        }
    }

    fn write_file(&mut self, file: &OpenFile, bytes: Vec<u8>) -> Result<Found, Trouble> {
        self.with_file(file, move |handle| match handle {
            None => Err(Trouble::Closed),
            Some(Handle::Reading(_)) => Err(Trouble::OnlyReads),
            Some(Handle::Writing(file)) => {
                file.write_all(&bytes)?;
                Ok(Found::Nothing)
            }
        })
    }

    fn with_file(&mut self, file: &OpenFile, work: impl FnOnce(&mut Option<Handle>) -> Result<Found, Trouble> + Send + 'static) -> Result<Found, Trouble> {
        let handle = file.handle.clone();
        self.blocking(move || work(&mut handle.lock().unwrap_or_else(|e| e.into_inner())))
    }
}

fn reader(handle: &mut Option<Handle>) -> Result<&mut BufReader<File>, Trouble> {
    match handle {
        None => Err(Trouble::Closed),
        Some(Handle::Writing(_)) => Err(Trouble::OnlyWrites),
        Some(Handle::Reading(file)) => Ok(file),
    }
}
