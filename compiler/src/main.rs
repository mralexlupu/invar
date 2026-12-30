use std::process::ExitCode;

const MAX_SHOWN: usize = 20;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.split_first() {
        Some((command, files)) if command == "check" && !files.is_empty() => check(files),
        _ => {
            eprintln!("Usage: invar check <file.invar>...");
            ExitCode::from(2)
        }
    }
}

/// Exits with 0 if every file is fine, 1 if any has mistakes and 2 if any cannot be read.
fn check(files: &[String]) -> ExitCode {
    let mut code = 0;
    for file in files {
        let source = match std::fs::read_to_string(file) {
            Ok(source) => source,
            Err(error) => {
                eprintln!("error: cannot read {file}: {error}");
                code = 2;
                continue;
            }
        };
        let invar::check::Report { errors, skipped } = invar::check(&source);
        if !skipped.is_empty() {
            println!("{file}: only partly checked; not supported yet: {}", skipped.join(", "));
        } else if errors.is_empty() {
            println!("{file}: ok");
        }
        if errors.is_empty() {
            continue;
        }
        for error in errors.iter().take(MAX_SHOWN) {
            eprintln!("{}", error.render(file, &source));
        }
        let plural = if errors.len() == 1 { "error" } else { "errors" };
        let hidden = errors.len().saturating_sub(MAX_SHOWN);
        let note = if hidden > 0 { format!(" ({hidden} not shown)") } else { String::new() };
        eprintln!("{file}: {} {plural}{note}", errors.len());
        code = code.max(1);
    }
    ExitCode::from(code)
}
