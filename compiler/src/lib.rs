//! The Invar compiler. So far it reads source code and reports mistakes in how it is written.

pub mod ast;
pub mod diag;
pub mod lexer;
pub mod parser;

/// Parses a file. The tree is complete only when there are no errors.
pub fn parse(source: &str) -> (ast::File, Vec<diag::Diag>) {
    parser::parse(source)
}
