//! Puts the shared library that Cargo makes of `sorrel`'s own library into the `sorrel` command, so that
//! `sorrel build --library` has it wherever the command is installed.
//!
//! Cargo has no stable way to say this. But it makes the shared library together with the `rlib`, in the same folder, and
//! tells the Rust compiler where that is.

use proc_macro::TokenStream;
use std::path::{Path, PathBuf};

/// The file as `&[u8]`. It is empty if nothing is really built, as with `cargo check`, and on
/// systems that `sorrel build --library` does not support yet.
#[proc_macro]
pub fn runtime_library(_: TokenStream) -> TokenStream {
    let given = std::env::args().find_map(|arg| {
        let arg = arg.strip_prefix("--extern=").unwrap_or(&arg).to_string();
        arg.strip_prefix("sorrel=").map(PathBuf::from)
    });
    let code = match given {
        Some(path) if cfg!(target_os = "linux") && path.extension().is_some_and(|e| e == "rlib") => found(&path),
        _ => "&[]".into(),
    };
    code.parse().expect("this is an expression")
}

fn found(rlib: &Path) -> String {
    let name = format!("{}sorrel{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    let path = std::path::absolute(rlib.with_file_name(name)).expect("the folder of the library");
    match path.to_str() {
        Some(text) if path.is_file() => format!("include_bytes!({text:?})"),
        _ => format!("compile_error!({:?})", format!("the runtime for libraries is not at {}", path.display())),
    }
}
