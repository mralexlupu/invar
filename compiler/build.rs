//! Compiles the runtime of compiled programs, so that `invar` can carry it. So far only Linux has compiled programs.

use std::env::var;
use std::path::Path;
use std::process::Command;

const SOURCE: &str = "runtime/runtime.rs";
const MORE: &str = "runtime/collections.rs";

fn run(command: &mut Command) {
    let status = command.status().unwrap_or_else(|e| panic!("cannot start {command:?}: {e}"));
    assert!(status.success(), "{command:?} failed");
}

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed={SOURCE}");
    println!("cargo::rerun-if-changed={MORE}");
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
    let source = std::fs::read_to_string(SOURCE).unwrap() + &std::fs::read_to_string(MORE).unwrap();
    let exported = source.split("extern \"C\" fn ").skip(1).filter_map(|rest| rest.split('(').next()).filter(|name| name.starts_with("invar_"));
    let mut ld = Command::new("ld");
    ld.args(["-r", "--gc-sections", "-s", "--entry", "invar_start", "-u", "invar_stack_end"]);
    for name in exported {
        ld.args(["-u", name]);
    }
    run(ld.arg(&library).arg("-o").arg(out.join("runtime.o")));
}
