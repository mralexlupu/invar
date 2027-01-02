//! The Sorrel compiler. It checks source code and turns it into machine code, which it can run or put in a file.

// Values use `Arc` so that threads can share them, but one that holds an entity stays on its thread. `value::Plain` checks it.
#![allow(clippy::arc_with_non_send_sync)]

pub mod ast;
pub mod check;
mod compile;
mod decimal;
pub mod diag;
mod export;
mod files;
mod foreign;
mod image;
mod json;
pub mod lexer;
mod library;
mod native;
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
use diag::{Diag, Span};
pub use sources::Sources;
use std::io::Write;
use std::sync::{Arc, Mutex};
use ui::{Frontend, NoWindows};

/// Nested code uses the stack, so work on it happens on a thread with plenty.
const STACK_SIZE: usize = 256 * 1024 * 1024;
/// There can be many tasks, so each gets less.
const TASK_STACK: usize = 64 * 1024 * 1024;
/// How much of `TASK_STACK` a call into a library may use. The rest is for the runtime.
const MAX_LIBRARY_STACK: usize = 40 * 1024 * 1024;

/// Runs `work` on such a thread, and `meanwhile` on this one.
fn with_stack<T: Send>(work: impl FnOnce() -> T + Send, meanwhile: impl FnOnce()) -> T {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(STACK_SIZE).spawn_scoped(scope, work);
        let thread = thread.expect("cannot start a thread");
        meanwhile();
        thread.join().expect("the compiler crashed; this is a bug in Sorrel")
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

/// Does something with a program that has no mistakes and uses nothing that is not supported yet.
fn checked<T: Send>(sources: &Sources, work: impl FnOnce(&check::Program) -> T + Send) -> Result<T, Report> {
    if !sources.errors.is_empty() {
        return Err(Report { errors: sources.errors.clone(), skipped: Vec::new() });
    }
    with_stack(
        || {
            let (report, program) = check::check(sources);
            let report = with_constants(sources, &program, report);
            if report.errors.is_empty() && report.skipped.is_empty() { Ok(work(&program)) } else { Err(report) }
        },
        || {},
    )
}

/// Runs what can be computed while compiling, if the program has no other mistakes, and adds what goes wrong there.
fn with_constants(sources: &Sources, program: &check::Program, mut report: Report) -> Report {
    if report.errors.is_empty() && report.skipped.is_empty() && (!program.certain.is_empty() || !program.asserts.is_empty() || !program.constants.is_empty()) {
        report.errors = match compile::compile(sources, program) {
            Ok(image) => certain_problems(image, sources),
            Err(problem) => vec![problem],
        };
    }
    report
}

fn certain_problems(image: image::Image, sources: &Sources) -> Vec<Diag> {
    let loaded = match native::Loaded::new(image, sources.folder.clone()) {
        Ok(loaded) => loaded,
        Err(problem) => return vec![Diag::new(Span::default(), problem)],
    };
    compute(&loaded).0
}

/// Runs the code that the compiler itself needs. Gives what went wrong, and the values of the constants.
fn compute(loaded: &native::Loaded) -> (Vec<Diag>, Vec<Option<value::Frozen>>) {
    let (link, _ends) = ui::connect(tasks::Hub::new());
    let mut nowhere = std::io::sink();
    let out: &mut (dyn Write + Send) = &mut nowhere;
    let (mut errors, values) = run::Machine::new(loaded, Vec::new(), Arc::new(Mutex::new(out)), link).compute();
    // One mistake can stop several constants.
    let mut seen = std::collections::HashSet::new();
    errors.retain(|d| seen.insert((d.span.start, d.message.clone())));
    errors.sort_by_key(|d| d.span.start);
    (errors, values)
}

/// Checks a program and compiles it, on a thread with enough stack. `also` can look at the program, refuse it, and add to
/// the image.
fn prepared(sources: &Sources, also: impl FnOnce(&check::Program, &mut image::Image) -> Result<(), Vec<Diag>> + Send) -> Result<native::Loaded, Report> {
    let one = |problem: Diag| Report { errors: vec![problem], skipped: Vec::new() };
    let image = with_stack(
        || {
            let (report, program) = check::check(sources);
            if !report.errors.is_empty() || !report.skipped.is_empty() {
                return Err(report);
            }
            let mut image = compile::compile(sources, &program).map_err(one)?;
            also(&program, &mut image).map_err(|errors| Report { errors, skipped: Vec::new() })?;
            Ok(image)
        },
        || {},
    )?;
    let mut loaded = native::Loaded::new(image, sources.folder.clone()).map_err(|problem| one(Diag::new(Span::default(), problem)))?;
    let (errors, values) = with_stack(|| compute(&loaded), || {});
    if !errors.is_empty() {
        return Err(Report { errors, skipped: Vec::new() });
    }
    let image = &mut loaded.image;
    image.constants.iter_mut().zip(values).for_each(|(constant, value)| constant.value = value);
    if image.constants.iter().all(|c| c.value.is_some()) {
        // Only constants embed files, and now they hold them.
        image.embedded.clear();
    }
    with_stack(|| loaded.read_constants(), || {});
    Ok(loaded)
}

/// A program as machine code, with all that it needs to run except for the runtime.
pub struct Compiled(native::Loaded);

/// Checks a program and compiles it.
pub fn compile(sources: &Sources) -> Result<Compiled, Report> {
    if !sources.errors.is_empty() {
        return Err(Report { errors: sources.errors.clone(), skipped: Vec::new() });
    }
    prepared(sources, |_, _| Ok(())).map(Compiled)
}

/// Checks a program whose `pub ext` functions C will call, and compiles it. Also gives the text of a header for C.
pub fn compile_library(sources: &Sources) -> Result<(Compiled, String), Report> {
    if !sources.errors.is_empty() {
        return Err(Report { errors: sources.errors.clone(), skipped: Vec::new() });
    }
    let mut header = String::new();
    let compiled = prepared(sources, |program, image| {
        image.exports = export::exports(sources, program)?;
        header = export::header(sources, &program.types, &image.exports);
        Ok(())
    })?;
    Ok((Compiled(compiled), header))
}

impl Compiled {
    /// Reads what `to_bytes` made, with the same version of this library. `folder` is where the libraries are that come
    /// with the program.
    pub fn from_bytes(bytes: &[u8], folder: std::path::PathBuf) -> Result<Self, String> {
        // Constants can be values deep inside each other, and the first thread has little stack on Windows.
        let read = || native::Loaded::new(postcard::from_bytes(bytes).map_err(|_| "this program is damaged")?, folder).map(Compiled);
        with_stack(read, || {})
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        with_stack(|| postcard::to_stdvec(&self.0.image).expect("everything in an image can be written"), || {})
    }
    /// The names of the functions that C can call.
    pub fn exports(&self) -> Vec<&str> {
        self.0.image.exports.iter().map(|e| e.name.as_str()).collect()
    }
    /// Code for the functions that C can call, and where each starts in it. It calls the runtime's `sorrel_call`, which
    /// is this far from its first byte.
    pub fn export_code(&self, runtime: i64) -> Result<(Vec<u8>, Vec<u32>), String> {
        compile::compile_exports(&self.0.image, runtime)
    }
    /// Whether it opens a window.
    pub fn has_window(&self) -> bool {
        self.0.image.has_window
    }
    /// A message as the program itself shows it, without the source.
    pub fn render(&self, diag: &Diag) -> String {
        self.0.image.render(diag)
    }

    /// Runs it. The first of `args` is the program's name. The result says why it stopped early, if it did.
    /// Windows open on the calling thread, because some systems allow them only on the first one.
    pub fn run(&self, args: Vec<String>, out: &mut (dyn Write + Send), frontend: &mut dyn Frontend) -> Option<Diag> {
        self.start(args, out, frontend, |machine| {
            let problem = match machine.entry() {
                Ok(()) => None,
                Err(stop) => testing::problem(machine, stop, "the program"),
            };
            machine.finish(problem)
        })
    }

    /// Runs its tests, also those in the modules it imports.
    pub fn test(&self, out: &mut (dyn Write + Send)) -> Vec<TestResult> {
        self.start(vec!["test".into()], out, &mut NoWindows, testing::run_tests)
    }

    fn start<T: Send>(&self, args: Vec<String>, out: &mut (dyn Write + Send), frontend: &mut dyn Frontend, work: impl FnOnce(&mut run::Machine<'_, '_>) -> T + Send) -> T {
        let (link, ends) = ui::connect(tasks::Hub::new());
        with_stack(|| work(&mut run::Machine::new(&self.0, args, Arc::new(Mutex::new(out)), link)), || ui::serve(ends, frontend))
    }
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
    Ok(compile(sources)?.run(args, out, frontend))
}

/// Checks a program and runs its tests, also those in the modules it imports.
pub fn test(sources: impl Into<Sources>, out: &mut (dyn Write + Send)) -> Result<Vec<TestResult>, Report> {
    test_all(&sources.into(), out)
}

/// As `test`, but keeps the sources.
pub fn test_all(sources: &Sources, out: &mut (dyn Write + Send)) -> Result<Vec<TestResult>, Report> {
    Ok(compile(sources)?.test(out))
}
