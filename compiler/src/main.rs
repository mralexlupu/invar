mod desktop;

use invar::Code;
use invar::check::Report;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const MAX_SHOWN: usize = 20;

const USAGE: &str = "Usage:
  invar check <file.invar>...             look for mistakes
  invar run <file.invar> [arguments]...   run a program
  invar test <file.invar>...              run the tests in files
  invar release <file.invar>...           record the current versions of saved stores";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.split_first() {
        Some((command, files)) if !files.is_empty() => match command.as_str() {
            "check" => for_each(files, check),
            "test" => for_each(files, test),
            "release" => for_each(files, release),
            "run" => for_each(&files[..1], |file, code| run(file, code, files)),
            _ => usage(),
        },
        _ => usage(),
    };
    ExitCode::from(code)
}

fn usage() -> u8 {
    eprintln!("{USAGE}");
    2
}

/// Returns 0 if every file is fine, 1 if any has a problem and 2 if any cannot be read.
fn for_each(files: &[String], work: impl Fn(&str, Code) -> u8) -> u8 {
    let mut code = 0;
    for file in files {
        code = code.max(match read(file) {
            Ok((text, versions)) => work(file, Code { text: &text, versions: &versions }),
            Err(problem) => {
                eprintln!("error: {problem}");
                2
            }
        });
    }
    code
}

/// `app.versions` for `app.invar`
fn versions_path(file: &str) -> PathBuf {
    Path::new(file).with_extension("versions")
}

/// A program, and its released versions if it has any.
fn read(file: &str) -> Result<(String, String), String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
    let path = versions_path(file);
    match std::fs::read_to_string(&path) {
        Ok(versions) => Ok((text, versions)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((text, String::new())),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

fn release(file: &str, code: Code) -> u8 {
    let (text, added) = match invar::release(code) {
        Ok(done) => done,
        Err(report) => return refuse(file, code.text, "be released", &report),
    };
    if added.is_empty() {
        println!("{file}: nothing to release; every saved store is already recorded, or there is none");
        return 0;
    }
    let path = versions_path(file);
    // The file is replaced in one step, so that a crash cannot damage it.
    let next = path.with_extension("versions.new");
    if let Err(error) = std::fs::write(&next, text).and_then(|()| std::fs::rename(&next, &path)) {
        eprintln!("error: cannot write {}: {error}", path.display());
        return 2;
    }
    for (store, version) in added {
        println!("{}: recorded version {version} of `{store}`", path.display());
    }
    println!("Commit this file with the source.");
    0
}

fn check(file: &str, code: Code) -> u8 {
    let Report { errors, skipped } = invar::check(code);
    if !skipped.is_empty() {
        println!("{file}: only partly checked; not supported yet: {}", skipped.join(", "));
    } else if errors.is_empty() {
        println!("{file}: ok");
    }
    show_errors(file, code.text, &errors)
}

fn show_errors(file: &str, source: &str, errors: &[invar::diag::Diag]) -> u8 {
    if errors.is_empty() {
        return 0;
    }
    for error in errors.iter().take(MAX_SHOWN) {
        eprintln!("{}", error.render(file, source));
    }
    let plural = if errors.len() == 1 { "error" } else { "errors" };
    let hidden = errors.len().saturating_sub(MAX_SHOWN);
    let note = if hidden > 0 { format!(" ({hidden} not shown)") } else { String::new() };
    eprintln!("{file}: {} {plural}{note}", errors.len());
    1
}

/// Explains why nothing was done with a file.
fn refuse(file: &str, source: &str, what: &str, report: &Report) -> u8 {
    if report.errors.is_empty() {
        eprintln!("error: {file} cannot {what} yet, because it uses: {}", report.skipped.join(", "));
    }
    show_errors(file, source, &report.errors);
    1
}

fn run(file: &str, code: Code, args: &[String]) -> u8 {
    match invar::run(code, args.to_vec(), &mut std::io::stdout(), &mut desktop::Desktop) {
        Ok(None) => 0,
        Ok(Some(problem)) => {
            eprintln!("{}", problem.render(file, code.text));
            1
        }
        Err(report) => refuse(file, code.text, "run", &report),
    }
}

fn test(file: &str, code: Code) -> u8 {
    let results = match invar::test(code, &mut std::io::stdout()) {
        Ok(done) => done,
        Err(report) => return refuse(file, code.text, "run", &report),
    };
    let mut failed = 0;
    for result in &results {
        match &result.failure {
            None => println!("ok      {}", result.name),
            Some(failure) => {
                failed += 1;
                println!("FAILED  {}\n{}", result.name, failure.render(file, code.text));
            }
        }
    }
    println!("{file}: {} passed, {failed} failed", results.len() - failed);
    u8::from(failed > 0)
}
