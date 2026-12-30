//! The Invar compiler. So far it reads source code, and reports mistakes in how it is written and in its types.

pub mod ast;
pub mod check;
pub mod diag;
pub mod lexer;
pub mod parser;
mod patterns;
mod types;

/// Nested code uses the stack, so work on it happens on a thread with plenty.
const STACK_SIZE: usize = 256 * 1024 * 1024;

fn with_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(STACK_SIZE).spawn_scoped(scope, work);
        thread.expect("cannot start a thread").join().expect("the compiler crashed; this is a bug in Invar")
    })
}

/// Parses a file. The tree is complete only when there are no errors.
pub fn parse(source: &str) -> (ast::File, Vec<diag::Diag>) {
    with_stack(|| parser::parse(source))
}

/// Parses a file and, if it is written correctly, checks its types.
pub fn check(source: &str) -> check::Report {
    let (file, errors) = parse(source);
    if !errors.is_empty() {
        return check::Report { errors, skipped: Vec::new() };
    }
    with_stack(|| check::check(&file))
}
