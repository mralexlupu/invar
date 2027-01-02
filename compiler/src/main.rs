mod bundle;
mod desktop;
mod elf;

use sorrel::{Compiled, Sources};
use sorrel::check::Report;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const MAX_SHOWN: usize = 20;

const USAGE: &str = "Usage:
  sorrel check <file.sor>...             look for mistakes
  sorrel run <file.sor> [arguments]...   compile a program and run it
  sorrel test <file.sor>...              compile the tests in files and run them
  sorrel release <file.sor>...           record the current versions of saved stores
  sorrel build <file.sor> [-o <output>]  compile to a program that runs without Sorrel
  sorrel build --library <file.sor> [-o <output>]
                                         compile to a shared library, and a header for C";

fn main() -> ExitCode {
    if let Some(program) = bundle::own() {
        return ExitCode::from(run_packed(program));
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.split_first() {
        Some((command, files)) if !files.is_empty() => match command.as_str() {
            "check" => for_each(files, check),
            "test" => for_each(files, test),
            "release" => for_each(files, release),
            "run" => for_each(&files[..1], |file, sources| run(file, sources, files)),
            "build" => {
                let (is_library, files) = if files[0] == "--library" { (true, &files[1..]) } else { (false, files) };
                let build = if is_library { build_library } else { build };
                match files {
                    [file] => for_each(&files[..1], |_, sources| build(file, sources, None)),
                    [file, option, output] if option == "-o" => for_each(&files[..1], |_, sources| build(file, sources, Some(output))),
                    _ => usage(),
                }
            }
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
fn for_each(files: &[String], work: impl Fn(&str, &Sources) -> u8) -> u8 {
    let mut code = 0;
    for file in files {
        code = code.max(match read(file) {
            Ok(sources) => work(file, &sources),
            Err(problem) => {
                eprintln!("error: {problem}");
                2
            }
        });
    }
    code
}

/// `app.versions` for `app.sor`
fn versions_path(file: &str) -> PathBuf {
    Path::new(file).with_extension("versions")
}

/// A program with the modules it imports, and its released versions if it has any.
fn read(file: &str) -> Result<Sources, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
    let path = versions_path(file);
    let versions = match std::fs::read_to_string(&path) {
        Ok(versions) => versions,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let folder = Path::new(file).parent().unwrap_or(Path::new("")).to_path_buf();
    let mut sources = Sources::load(file, text, versions, &mut |module| read_module(&folder, module));
    sources.embed(&mut |path| {
        let found = find_inside(&folder, path)?;
        std::fs::read(found).map_err(|e| e.to_string())
    });
    Ok(sources)
}

/// Reads `notes/storage.sor` in a folder.
fn read_module(folder: &Path, module: &str) -> Result<String, String> {
    std::fs::read_to_string(find_inside(folder, module)?).map_err(|e| e.to_string())
}

/// Finds a file by its path from a folder.
fn find_inside(folder: &Path, inside: &str) -> Result<PathBuf, String> {
    let mut path = folder.to_path_buf();
    for part in inside.split('/') {
        // Windows finds `Storage.sor` too, but other systems do not, so the name must be exact everywhere.
        let place = if path.as_os_str().is_empty() { Path::new(".") } else { &path };
        let entries = std::fs::read_dir(place).map_err(|e| e.to_string())?;
        let names: Vec<_> = entries.flatten().map(|e| e.file_name()).collect();
        if !names.iter().any(|n| n == part) {
            return Err(match names.iter().find(|n| n.to_string_lossy().eq_ignore_ascii_case(part)) {
                Some(other) => format!("its name is written `{}`", other.to_string_lossy()),
                None => "it does not exist".into(),
            });
        }
        path.push(part);
    }
    Ok(path)
}

fn release(file: &str, sources: &Sources) -> u8 {
    let (text, added) = match sorrel::release(sources) {
        Ok(done) => done,
        Err(report) => return refuse(file, sources, "be released", &report),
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

fn check(file: &str, sources: &Sources) -> u8 {
    let Report { errors, skipped } = sorrel::check_all(sources);
    if !skipped.is_empty() {
        println!("{file}: only partly checked; not supported yet: {}", skipped.join(", "));
    } else if errors.is_empty() {
        println!("{file}: ok");
    }
    show_errors(file, sources, &errors)
}

fn show_errors(file: &str, sources: &Sources, errors: &[sorrel::diag::Diag]) -> u8 {
    if errors.is_empty() {
        return 0;
    }
    for error in errors.iter().take(MAX_SHOWN) {
        eprintln!("{}", sources.render(error));
    }
    let plural = if errors.len() == 1 { "error" } else { "errors" };
    let hidden = errors.len().saturating_sub(MAX_SHOWN);
    let note = if hidden > 0 { format!(" ({hidden} not shown)") } else { String::new() };
    eprintln!("{file}: {} {plural}{note}", errors.len());
    1
}

/// Explains why nothing was done with a file.
fn refuse(file: &str, sources: &Sources, what: &str, report: &Report) -> u8 {
    if report.errors.is_empty() {
        eprintln!("error: {file} cannot {what} yet, because it uses: {}", report.skipped.join(", "));
    }
    show_errors(file, sources, &report.errors);
    1
}

fn run(file: &str, sources: &Sources, args: &[String]) -> u8 {
    match sorrel::run_all(sources, args.to_vec(), &mut std::io::stdout(), &mut desktop::Desktop) {
        Ok(None) => 0,
        Ok(Some(problem)) => {
            eprintln!("{}", sources.render(&problem));
            1
        }
        Err(report) => refuse(file, sources, "run", &report),
    }
}

/// Runs the program that was built into this one.
fn run_packed(program: Result<Compiled, String>) -> u8 {
    let (problem, has_window) = match program {
        Ok(program) => match program.run(std::env::args().collect(), &mut std::io::stdout(), &mut desktop::Desktop) {
            None => return 0,
            Some(problem) => (program.render(&problem), program.has_window()),
        },
        Err(problem) => (format!("error: {problem}"), false),
    };
    eprintln!("{problem}");
    if has_window && cfg!(windows) {
        // There is no console to read it in.
        desktop::show_problem(&problem);
    }
    1
}

fn build(file: &str, sources: &Sources, output: Option<&String>) -> u8 {
    if cfg!(target_os = "macos") {
        eprintln!("error: `sorrel build` does not work on macOS yet");
        return 1;
    }
    let program = match sorrel::compile(sources) {
        Ok(program) => program,
        Err(report) => return refuse(file, sources, "be built", &report),
    };
    let output = output.map_or_else(|| Path::new(file).with_extension(std::env::consts::EXE_EXTENSION), PathBuf::from);
    match bundle::build(&program, &output) {
        Ok(()) => {
            println!("{}", output.display());
            0
        }
        Err(problem) => {
            eprintln!("error: {problem}");
            1
        }
    }
}

fn build_library(file: &str, sources: &Sources, output: Option<&String>) -> u8 {
    if !cfg!(target_os = "linux") {
        eprintln!("error: `sorrel build --library` works only on Linux yet");
        return 1;
    }
    let (program, header) = match sorrel::compile_library(sources) {
        Ok(made) => made,
        Err(report) => return refuse(file, sources, "be built", &report),
    };
    let output = output.map_or_else(|| {
        let name = Path::new(file).file_stem().unwrap_or_default().to_string_lossy();
        Path::new(file).with_file_name(format!("{}{name}{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX))
    }, PathBuf::from);
    match bundle::build_library(&program, &header, &output) {
        Ok(header) => {
            println!("{}\n{}", output.display(), header.display());
            0
        }
        Err(problem) => {
            eprintln!("error: {problem}");
            1
        }
    }
}

fn test(file: &str, sources: &Sources) -> u8 {
    let results = match sorrel::test_all(sources, &mut std::io::stdout()) {
        Ok(done) => done,
        Err(report) => return refuse(file, sources, "run", &report),
    };
    let mut failed = 0;
    for result in &results {
        match &result.failure {
            None => println!("ok      {}", result.name),
            Some(failure) => {
                failed += 1;
                println!("FAILED  {}\n{}", result.name, sources.render(failure));
            }
        }
    }
    println!("{file}: {} passed, {failed} failed", results.len() - failed);
    u8::from(failed > 0)
}
