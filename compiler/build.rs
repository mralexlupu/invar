//! Compiles the runtime of compiled programs, so that `invar` can carry it. So far only Linux has compiled programs.

use std::env::var;
use std::path::Path;
use std::process::Command;

const SOURCE: &str = "runtime/runtime.rs";
/// Its modules, some of which the interpreter uses too. Only those in `runtime` export functions.
const MORE: [&str; 19] = ["runtime/circles.rs", "runtime/collections.rs", "runtime/entities.rs", "runtime/json.rs", "runtime/numbers.rs", "runtime/sqlite.rs", "runtime/stores.rs", "runtime/windows.rs", "runtime/tasks.rs", "runtime/parcels.rs", "runtime/stacks.rs", "runtime/sha256.rs", "src/hub.rs", "src/walk.rs", "src/dates.rs", "src/decimal.rs", "src/json_text.rs", "src/shapes.rs", "src/storage.rs"];

/// What only the version with windows has.
const WINDOW: [&str; 6] = ["window/Cargo.toml", "window/Cargo.lock", "src/fields.rs", "src/ui.rs", "src/desktop.rs", "src/desktop/keyboard.rs"];

fn run(command: &mut Command) {
    let status = command.status().unwrap_or_else(|e| panic!("cannot start {command:?}: {e}"));
    assert!(status.success(), "{command:?} failed");
}

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed={SOURCE}");
    for file in MORE {
        println!("cargo::rerun-if-changed={file}");
    }
    if var("CARGO_CFG_TARGET_OS").unwrap() != "linux" {
        return;
    }
    let out = var("OUT_DIR").unwrap();
    let out = Path::new(&out);
    let library = out.join("runtime.a");
    let mut rustc = Command::new(var("RUSTC").unwrap());
    rustc.args(["--edition", "2024", "--crate-type", "staticlib", "--target", &var("TARGET").unwrap()]);
    rustc.args(["-O", "-C", "panic=abort", "-C", "lto=fat", "-C", "strip=debuginfo", SOURCE, "-o"]).arg(&library);
    run(&mut rustc);

    // Keeps only what the exported functions use: under 1 MB of more than 8.
    let source: String = [SOURCE].iter().chain(&MORE).map(|file| std::fs::read_to_string(file).unwrap()).collect();
    let exported: Vec<&str> = source.split("extern \"C\" fn ").skip(1).filter_map(|rest| rest.split(['(', '<']).next()).filter(|name| name.starts_with("invar_")).collect();
    let shrink = |library: &Path, to: &str| {
        let mut ld = Command::new("ld");
        ld.args(["-r", "--gc-sections", "-s", "--entry", "invar_start", "-u", "invar_cancels", "-u", "invar_cancelled"]);
        for name in &exported {
            ld.args(["-u", name]);
        }
        run(ld.arg(library).arg("-o").arg(out.join(to)));
    };
    shrink(&library, "runtime.o");

    // For programs with windows, there is a version with the toolkit, which needs other libraries.
    for file in WINDOW {
        println!("cargo::rerun-if-changed={file}");
    }
    let (target, folder) = (var("TARGET").unwrap(), out.join("window"));
    let profile = if var("PROFILE").unwrap() == "release" { "release" } else { "quick" };
    let mut cargo = Command::new(var("CARGO").unwrap());
    cargo.args(["build", "--profile", profile, "--locked", "--quiet", "--manifest-path", "window/Cargo.toml", "--target", &target, "--target-dir"]).arg(&folder);
    run(&mut cargo);
    shrink(&folder.join(&target).join(profile).join("libinvar_window.a"), "window.o");

    // For programs that keep stores in files. `libsqlite3-sys` has built it already.
    let sqlite = Path::new(&var("DEP_SQLITE3_LIB_DIR").expect("the folder of SQLite")).join("libsqlite3.a");
    run(Command::new("ld").args(["-r", "-S", "--whole-archive"]).arg(sqlite).arg("-o").arg(out.join("sqlite.o")));

    // `invar build` copies the compiler into each program, so these should be small in it.
    for name in ["runtime.o", "window.o", "sqlite.o"] {
        run(Command::new("gzip").args(["-9", "-n", "-f"]).arg(out.join(name)));
    }
}
