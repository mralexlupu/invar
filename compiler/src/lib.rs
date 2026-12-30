//! The Invar compiler. So far it checks source code and runs it with an interpreter.

pub mod ast;
pub mod check;
pub mod diag;
mod json;
pub mod lexer;
mod library;
pub mod parser;
mod patterns;
mod run;
mod storage;
mod testing;
mod types;
pub mod ui;
mod value;

pub use testing::TestResult;

use check::Report;
use diag::Diag;
use std::io::Write;
use ui::{Frontend, NoWindows};

/// A program's source.
#[derive(Clone, Copy, Default)]
pub struct Code<'s> {
    pub text: &'s str,
    /// The released versions of its stores, as `release` wrote them. Empty if there are none.
    pub versions: &'s str,
}
impl<'s> From<&'s str> for Code<'s> {
    fn from(text: &'s str) -> Self {
        Code { text, versions: "" }
    }
}
impl<'s> From<&'s String> for Code<'s> {
    fn from(text: &'s String) -> Self {
        text.as_str().into()
    }
}

/// Nested code uses the stack, so work on it happens on a thread with plenty.
const STACK_SIZE: usize = 256 * 1024 * 1024;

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

/// Parses a file and, if it is written correctly, checks its types.
pub fn check<'s>(code: impl Into<Code<'s>>) -> Report {
    let code = code.into();
    let (file, errors) = parse(code.text);
    if !errors.is_empty() {
        return Report { errors, skipped: Vec::new() };
    }
    with_stack(|| check::check(&file, code.text, code.versions).0, || {})
}

/// Records the current version of each store that a program opens. Returns the new text of the versions file,
/// and the name and version of each store in it that was not released before.
pub fn release(code: Code) -> Result<(String, Vec<(String, u32)>), Report> {
    let (file, errors) = parse(code.text);
    if !errors.is_empty() {
        return Err(Report { errors, skipped: Vec::new() });
    }
    with_stack(
        || {
            let (report, program) = check::check(&file, code.text, code.versions);
            if !report.errors.is_empty() || !report.skipped.is_empty() {
                return Err(report);
            }
            Ok(check::release(&program, code.versions))
        },
        || {},
    )
}

/// Checks a program and runs it. The first of `args` is the program's name.
/// Fails with a report, having run nothing, if there are errors or parts that cannot run yet.
/// Otherwise the result says why the program stopped early, if it did.
/// Windows open on the calling thread, because some systems allow them only on the first one.
pub fn run<'s>(code: impl Into<Code<'s>>, args: Vec<String>, out: &mut (dyn Write + Send), frontend: &mut dyn Frontend) -> Result<Option<Diag>, Report> {
    start(code.into(), args, out, frontend, |file, machine| {
        let problem = match machine.entry(file) {
            Ok(()) => None,
            Err(stop) => testing::problem(machine, stop, "the program"),
        };
        machine.finish(problem)
    })
}

/// Checks a program and runs its tests.
pub fn test<'s>(code: impl Into<Code<'s>>, out: &mut (dyn Write + Send)) -> Result<Vec<TestResult>, Report> {
    start(code.into(), vec!["test".into()], out, &mut NoWindows, testing::run_tests)
}

fn start<T: Send>(
    code: Code,
    args: Vec<String>,
    out: &mut (dyn Write + Send),
    frontend: &mut dyn Frontend,
    work: impl for<'a> FnOnce(&'a ast::File, &mut run::Machine<'a, '_>) -> T + Send,
) -> Result<T, Report> {
    let (file, errors) = parse(code.text);
    if !errors.is_empty() {
        return Err(Report { errors, skipped: Vec::new() });
    }
    let (link, ends) = ui::connect();
    with_stack(
        || {
            let (report, program) = check::check(&file, code.text, code.versions);
            if !report.errors.is_empty() || !report.skipped.is_empty() {
                return Err(report);
            }
            let mut machine = run::Machine::new(&file, &program, args, out, link);
            Ok(work(&file, &mut machine))
        },
        || ui::serve(ends, frontend),
    )
}
