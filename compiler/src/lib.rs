//! The Invar compiler. It checks source code and runs it with an interpreter. Simple programs it can also turn into machine code.

pub mod ast;
pub mod check;
mod dates;
mod decimal;
pub mod diag;
mod fields;
mod files;
mod foreign;
mod hub;
mod json;
mod json_text;
pub mod lexer;
mod library;
mod native;
pub mod parser;
mod patterns;
// The program's side of it is only for the runtime of compiled programs.
#[allow(dead_code)]
pub mod remote;
mod run;
mod shapes;
pub mod sources;
/// The runtime of compiled programs has another one, with only what `storage` needs.
mod sqlite {
    pub use rusqlite::*;
}
mod storage;
mod tasks;
mod testing;
mod types;
pub mod ui;
mod value;
mod walk;
mod watch;

pub use testing::TestResult;

use check::Report;
use diag::Diag;
pub use sources::Sources;
use std::io::Write;
use std::sync::{Arc, Mutex};
use ui::{Frontend, NoWindows};

/// Nested code uses the stack, so work on it happens on a thread with plenty.
const STACK_SIZE: usize = 256 * 1024 * 1024;
/// There can be many tasks, so each gets less.
const TASK_STACK: usize = 64 * 1024 * 1024;

/// Runs `work` on such a thread, and `meanwhile` on this one.
fn with_stack<T: Send>(work: impl FnOnce() -> T + Send, meanwhile: impl FnOnce()) -> T {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(STACK_SIZE).spawn_scoped(scope, work);
        let thread = thread.expect("cannot start a thread");
        meanwhile();
        thread.join().expect("the compiler crashed; this is a bug in Invar")
    })
}

/// Parses a file. The tree is complete only when there are no errors.
pub fn parse(source: &str) -> (ast::File, Vec<Diag>) {
    with_stack(|| parser::parse(source), || {})
}

/// Checks the types of a program whose files are written correctly.
pub fn check(sources: impl Into<Sources>) -> Report {
    let sources = sources.into();
    check_all(&sources)
}

/// As `check`, but keeps the sources, which know the file that each message is about.
pub fn check_all(sources: &Sources) -> Report {
    checked(sources, |_| ()).err().unwrap_or(Report { errors: Vec::new(), skipped: Vec::new() })
}

/// Records the current version of each store that a program opens. Returns the new text of the versions file,
/// and the name and version of each store in it that was not released before.
pub fn release(sources: &Sources) -> Result<(String, Vec<(String, u32)>), Report> {
    checked(sources, |program| check::release(program, &sources.versions))
}

/// Whether a program opens a window. Fails with a report if it cannot run.
pub fn has_window(sources: &Sources) -> Result<bool, Report> {
    checked(sources, |program| program.has_window)
}

/// Turns a program into LLVM's text format. What cannot be compiled yet is an error in the report.
pub fn native(sources: &Sources) -> Result<String, Report> {
    checked(sources, |program| native::write(sources, program))?.map_err(|problem| Report { errors: vec![problem], skipped: Vec::new() })
}

/// Does something with a program that has no mistakes and uses nothing that is not supported yet.
fn checked<T: Send>(sources: &Sources, work: impl FnOnce(&check::Program) -> T + Send) -> Result<T, Report> {
    if !sources.errors.is_empty() {
        return Err(Report { errors: sources.errors.clone(), skipped: Vec::new() });
    }
    with_stack(
        || {
            let (report, program) = check::check(sources);
            if report.errors.is_empty() && report.skipped.is_empty() { Ok(work(&program)) } else { Err(report) }
        },
        || {},
    )
}

/// Checks a program and runs it. The first of `args` is the program's name.
/// Fails with a report, having run nothing, if there are errors or parts that cannot run yet.
/// Otherwise the result says why the program stopped early, if it did.
/// Windows open on the calling thread, because some systems allow them only on the first one.
pub fn run(sources: impl Into<Sources>, args: Vec<String>, out: &mut (dyn Write + Send), frontend: &mut dyn Frontend) -> Result<Option<Diag>, Report> {
    run_all(&sources.into(), args, out, frontend)
}

/// As `run`, but keeps the sources.
pub fn run_all(sources: &Sources, args: Vec<String>, out: &mut (dyn Write + Send), frontend: &mut dyn Frontend) -> Result<Option<Diag>, Report> {
    start(sources, args, out, frontend, |sources, machine| {
        let problem = match machine.entry(&sources.modules[0].file) {
            Ok(()) => None,
            Err(stop) => testing::problem(machine, stop, "the program"),
        };
        machine.finish(problem)
    })
}

/// Checks a program and runs its tests, also those in the modules it imports.
pub fn test(sources: impl Into<Sources>, out: &mut (dyn Write + Send)) -> Result<Vec<TestResult>, Report> {
    test_all(&sources.into(), out)
}

/// As `test`, but keeps the sources.
pub fn test_all(sources: &Sources, out: &mut (dyn Write + Send)) -> Result<Vec<TestResult>, Report> {
    start(sources, vec!["test".into()], out, &mut NoWindows, testing::run_tests)
}

fn start<T: Send>(
    sources: &Sources,
    args: Vec<String>,
    out: &mut (dyn Write + Send),
    frontend: &mut dyn Frontend,
    work: impl for<'a> FnOnce(&'a Sources, &mut run::Machine<'a, '_>) -> T + Send,
) -> Result<T, Report> {
    if !sources.errors.is_empty() {
        return Err(Report { errors: sources.errors.clone(), skipped: Vec::new() });
    }
    let (link, ends) = ui::connect(hub::Hub::new());
    with_stack(
        || {
            let (report, program) = check::check(sources);
            if !report.errors.is_empty() || !report.skipped.is_empty() {
                return Err(report);
            }
            let mut machine = run::Machine::new(sources, &program, args, Arc::new(Mutex::new(out)), link);
            Ok(work(sources, &mut machine))
        },
        || ui::serve(ends, frontend),
    )
}
