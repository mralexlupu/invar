//! The Invar compiler. So far it checks source code and runs it with an interpreter.

// Values use `Arc` so that threads can share them, but one that holds an entity stays on its thread. `value::Plain` checks it.
#![allow(clippy::arc_with_non_send_sync)]

pub mod ast;
pub mod check;
mod decimal;
pub mod diag;
mod files;
mod foreign;
mod json;
pub mod lexer;
mod library;
pub mod parser;
mod patterns;
mod run;
pub mod sources;
mod storage;
mod tasks;
mod testing;
mod time;
mod types;
pub mod ui;
mod value;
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

/// Does something with a program that has no mistakes and uses nothing that is not supported yet.
fn checked<T: Send>(sources: &Sources, work: impl FnOnce(&check::Program) -> T + Send) -> Result<T, Report> {
    if !sources.errors.is_empty() {
        return Err(Report { errors: sources.errors.clone(), skipped: Vec::new() });
    }
    with_stack(
        || {
            let (report, program) = check::check(sources);
            let (report, _) = with_constants(sources, &program, report);
            if report.errors.is_empty() && report.skipped.is_empty() { Ok(work(&program)) } else { Err(report) }
        },
        || {},
    )
}

/// Runs what can be computed while compiling, if the program has no other mistakes, and adds what goes wrong there.
fn with_constants<'a>(sources: &'a Sources, program: &'a check::Program<'a>, mut report: Report) -> (Report, run::Computed<'a>) {
    let has_any = !program.certain.is_empty() || !program.asserts.is_empty() || !program.constants.is_empty();
    if !has_any || !report.errors.is_empty() || !report.skipped.is_empty() {
        return (report, run::Computed::default());
    }
    let (link, _ends) = ui::connect(tasks::Hub::new());
    let mut nowhere = std::io::sink();
    let out: &mut (dyn Write + Send) = &mut nowhere;
    let (mut errors, computed) = run::Machine::new(sources, program, Vec::new(), Arc::new(Mutex::new(out)), link).compute();
    // One mistake can stop several constants.
    let mut seen = std::collections::HashSet::new();
    errors.retain(|d| seen.insert((d.span.start, d.message.clone())));
    errors.sort_by_key(|d| d.span.start);
    report.errors = errors;
    (report, computed)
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
    let (link, ends) = ui::connect(tasks::Hub::new());
    with_stack(
        || {
            let (report, program) = check::check(sources);
            let (report, computed) = with_constants(sources, &program, report);
            if !report.errors.is_empty() || !report.skipped.is_empty() {
                return Err(report);
            }
            let mut machine = run::Machine::new(sources, &program, args, Arc::new(Mutex::new(out)), link);
            machine.use_computed(computed);
            Ok(work(sources, &mut machine))
        },
        || ui::serve(ends, frontend),
    )
}
