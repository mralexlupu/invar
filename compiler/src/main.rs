use invar::check::Report;
use std::process::ExitCode;

const MAX_SHOWN: usize = 20;

const USAGE: &str = "Usage:
  invar check <file.invar>...             look for mistakes
  invar run <file.invar> [arguments]...   run a program
  invar test <file.invar>...              run the tests in files";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.split_first() {
        Some((command, files)) if !files.is_empty() => match command.as_str() {
            "check" => for_each(files, check),
            "test" => for_each(files, test),
            "run" => for_each(&files[..1], |file, source| run(file, source, files)),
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
fn for_each(files: &[String], work: impl Fn(&str, &str) -> u8) -> u8 {
    let mut code = 0;
    for file in files {
        code = code.max(match std::fs::read_to_string(file) {
            Ok(source) => work(file, &source),
            Err(error) => {
                eprintln!("error: cannot read {file}: {error}");
                2
            }
        });
    }
    code
}

fn check(file: &str, source: &str) -> u8 {
    let Report { errors, skipped } = invar::check(source);
    if !skipped.is_empty() {
        println!("{file}: only partly checked; not supported yet: {}", skipped.join(", "));
    } else if errors.is_empty() {
        println!("{file}: ok");
    }
    show_errors(file, source, &errors)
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

/// Explains why a file was not run at all.
fn refuse(file: &str, source: &str, report: &Report) -> u8 {
    if report.errors.is_empty() {
        eprintln!("error: {file} cannot run yet, because it uses: {}", report.skipped.join(", "));
    }
    show_errors(file, source, &report.errors);
    1
}

fn run(file: &str, source: &str, args: &[String]) -> u8 {
    match invar::run(source, args.to_vec(), &mut std::io::stdout()) {
        Ok(None) => 0,
        Ok(Some(problem)) => {
            eprintln!("{}", problem.render(file, source));
            1
        }
        Err(report) => refuse(file, source, &report),
    }
}

fn test(file: &str, source: &str) -> u8 {
    let (results, skipped) = match invar::test(source, &mut std::io::stdout()) {
        Ok(done) => done,
        Err(report) => return refuse(file, source, &report),
    };
    let mut failed = 0;
    for result in &results {
        match &result.failure {
            None => println!("ok      {}", result.name),
            Some(failure) => {
                failed += 1;
                println!("FAILED  {}\n{}", result.name, failure.render(file, source));
            }
        }
    }
    println!("{file}: {} passed, {failed} failed", results.len() - failed);
    if !skipped.is_empty() {
        println!("{file}: not covered, because they cannot run yet: {}", skipped.join(", "));
    }
    u8::from(failed > 0)
}
