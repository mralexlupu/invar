mod bundle;
mod desktop;

use invar::Sources;
use invar::check::Report;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const MAX_SHOWN: usize = 20;

const USAGE: &str = "Usage:
  invar check <file.invar>...             look for mistakes
  invar run <file.invar> [arguments]...   run a program
  invar test <file.invar>...              run the tests in files
  invar release <file.invar>...           record the current versions of saved stores
  invar build [--native] <file.invar> [-o <output>]
                                          make a program that runs without Invar; with `--native`, of machine code";

fn main() -> ExitCode {
    if let Some(packed) = bundle::own() {
        return ExitCode::from(run_packed(&packed));
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.split_first() {
        Some((command, files)) if !files.is_empty() => match command.as_str() {
            "check" => for_each(files, check),
            "test" => for_each(files, test),
            "release" => for_each(files, release),
            "run" => for_each(&files[..1], |file, sources| run(file, sources, files)),
            "build" => {
                let native = files[0] == "--native";
                match &files[usize::from(native)..] {
                    [file] => for_each(std::slice::from_ref(file), |_, sources| build(file, sources, native, None)),
                    [file, option, output] if option == "-o" => for_each(std::slice::from_ref(file), |_, sources| build(file, sources, native, Some(output))),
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

/// `app.versions` for `app.invar`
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
    Ok(Sources::load(file, text, versions, &mut |module| read_module(&folder, module)))
}

/// Reads `notes/storage.invar` in a folder.
fn read_module(folder: &Path, module: &str) -> Result<String, String> {
    let mut path = folder.to_path_buf();
    for part in module.split('/') {
        // Windows finds `Storage.invar` too, but other systems do not, so the name must be exact everywhere.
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
    std::fs::read_to_string(&path).map_err(|e| e.to_string())
}

fn release(file: &str, sources: &Sources) -> u8 {
    let (text, added) = match invar::release(sources) {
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
    let Report { errors, skipped } = invar::check_all(sources);
    if !skipped.is_empty() {
        println!("{file}: only partly checked; not supported yet: {}", skipped.join(", "));
    } else if errors.is_empty() {
        println!("{file}: ok");
    }
    show_errors(file, sources, &errors)
}

fn show_errors(file: &str, sources: &Sources, errors: &[invar::diag::Diag]) -> u8 {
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
    match invar::run_all(sources, args.to_vec(), &mut std::io::stdout(), &mut desktop::Desktop) {
        Ok(None) => 0,
        Ok(Some(problem)) => {
            eprintln!("{}", sources.render(&problem));
            1
        }
        Err(report) => refuse(file, sources, "run", &report),
    }
}

/// Runs the program that was built into this one.
fn run_packed(packed: &bundle::Packed) -> u8 {
    let sources = &packed.sources;
    let problem = match invar::run_all(sources, std::env::args().collect(), &mut std::io::stdout(), &mut desktop::Desktop) {
        Ok(None) => return 0,
        Ok(Some(problem)) => sources.render(&problem),
        // `build` has checked it with this same version.
        Err(_) => "this program is damaged".into(),
    };
    eprintln!("{problem}");
    if packed.has_window && cfg!(windows) {
        // There is no console to read it in.
        desktop::show_problem(&problem);
    }
    1
}

fn build(file: &str, sources: &Sources, native: bool, output: Option<&String>) -> u8 {
    if cfg!(target_os = "macos") {
        eprintln!("error: `invar build` does not work on macOS yet");
        return 1;
    }
    let output = output.map_or_else(|| Path::new(file).with_extension(std::env::consts::EXE_EXTENSION), PathBuf::from);
    let built = if native {
        invar::native(sources).map(|code| bundle::build_native(&code, &output))
    } else {
        invar::has_window(sources).map(|has_window| bundle::build(sources, has_window, &output))
    };
    let result = match built {
        Ok(result) => result,
        Err(report) => return refuse(file, sources, "be built", &report),
    };
    match result {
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

fn test(file: &str, sources: &Sources) -> u8 {
    let results = match invar::test_all(sources, &mut std::io::stdout()) {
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
