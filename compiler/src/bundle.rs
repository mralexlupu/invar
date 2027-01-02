//! `sorrel build`: a copy of this program, which has the runtime in it, with the machine code of a Sorrel program at its
//! end. On start it finds that and runs it. So building needs no other tools, such as a linker.
//!
//! The end of the file is: the compiled program, their length, their checksum, and a mark. Signing a Windows program adds
//! more after it, so the mark is searched for and not expected at the very end.
//!
//! `sorrel build --library` does the same with the runtime as a shared library, which is in this program too. `elf.rs` also
//! tells the system which functions are new.

use crate::elf::Addition;
use sorrel::Compiled;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const MARK: &[u8; 17] = b"\x00sorrel program\x01\n";
/// Length, checksum and mark.
const TRAILER: usize = 8 + 8 + MARK.len();
/// How much a signature can add. Real ones are far smaller.
const SEARCHED: u64 = 1024 * 1024;

fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |sum, b| (sum ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// What is added to a copy of this program.
fn pack(program: &Compiled) -> Vec<u8> {
    let mut out = program.to_bytes();
    let trailer = trailer(&out);
    out.extend(trailer);
    out
}

/// What follows the bytes of a program.
fn trailer(program: &[u8]) -> Vec<u8> {
    let mut out = [(program.len() as u64).to_le_bytes(), checksum(program).to_le_bytes()].concat();
    out.extend(MARK);
    out
}

/// The packed bytes of a file that `build` made.
fn find(file: &mut File) -> std::io::Result<Option<Vec<u8>>> {
    let size = file.seek(SeekFrom::End(0))?;
    let start = size.saturating_sub(SEARCHED);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    for at in (TRAILER - MARK.len()..tail.len()).rev() {
        if !tail[at..].starts_with(MARK) {
            continue;
        }
        let number = |from: usize| u64::from_le_bytes(tail[from..from + 8].try_into().expect("eight bytes"));
        let (length, sum) = (number(at - 16), number(at - 8));
        // This program contains the mark too, as a constant.
        let Some(begin) = (start + at as u64 - 16).checked_sub(length) else { continue };
        file.seek(SeekFrom::Start(begin))?;
        let mut bytes = Vec::new();
        Read::by_ref(file).take(length).read_to_end(&mut bytes)?;
        if bytes.len() as u64 == length && checksum(&bytes) == sum {
            return Ok(Some(bytes));
        }
    }
    Ok(None)
}

/// The program inside the one that is running, if there is one.
pub fn own() -> Option<Result<Compiled, String>> {
    let path = std::env::current_exe().ok()?;
    let bytes = find(&mut File::open(&path).ok()?).ok()??;
    Some(Compiled::from_bytes(&bytes, path.parent()?.into()))
}

/// Prepares a Windows program: without its signature, which no longer fits, and without a console if it has a window.
/// Other files stay as they are.
fn prepare(program: &mut Vec<u8>, has_window: bool) {
    let number = |bytes: &[u8], at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize);
    let edit = |program: &mut Vec<u8>| -> Option<()> {
        if !program.starts_with(b"MZ") {
            return None;
        }
        let header = number(program, 0x3c)?;
        if program.get(header..header + 4)? != b"PE\0\0" {
            return None;
        }
        let optional = header + 24;
        let directories = match program.get(optional..optional + 2)? {
            [0x0b, 0x02] => optional + 112,
            [0x0b, 0x01] => optional + 96,
            _ => return None,
        };
        let signature = directories + 4 * 8;
        let place = number(program, signature)?;
        if has_window {
            // From a console program to a windowed one.
            program.get_mut(optional + 68..optional + 70)?.copy_from_slice(&[2, 0]);
        }
        if place > 0 {
            program.get_mut(signature..signature + 8)?.fill(0);
            program.truncate(place);
        }
        Some(())
    };
    edit(program);
}

/// Writes an executable. It replaces only files that `build` made.
pub fn build(program: &Compiled, output: &Path) -> Result<(), String> {
    check_place(output)?;
    let this = std::env::current_exe().map_err(|e| format!("cannot find sorrel itself: {e}"))?;
    let mut bytes = std::fs::read(&this).map_err(|e| format!("cannot read {}: {e}", this.display()))?;
    prepare(&mut bytes, program.has_window());
    bytes.extend(pack(program));
    let permissions = std::fs::metadata(&this).map_err(|e| format!("cannot read {}: {e}", this.display()))?.permissions();
    // So that it can be started.
    replace(output, &bytes, Some(permissions))
}

/// How a header that `build_library` made starts.
const HEADER: &str = "/* Made by `sorrel build --library`. Changes to this file will be lost. */\n";

/// Writes a shared library, and a header for C next to it, whose path this gives. It replaces only files that it made.
pub fn build_library(program: &Compiled, header: &str, output: &Path) -> Result<PathBuf, String> {
    let name = output.file_stem().ok_or_else(|| format!("{} is not a file name", output.display()))?.to_string_lossy().into_owned();
    let header_path = output.with_file_name(format!("{}.h", name.strip_prefix("lib").filter(|n| !n.is_empty()).unwrap_or(&name)));
    if header_path == output {
        return Err(format!("{} is the name of the header that comes with the library; choose another name with `-o`", output.display()));
    }
    check_place(output)?;
    if header_path.exists() && !std::fs::read(&header_path).is_ok_and(|text| text.starts_with(HEADER.as_bytes())) {
        return Err(format!("{} exists and was not made by `sorrel build`; remove it, or choose another name with `-o`", header_path.display()));
    }
    const RUNTIME: &[u8] = sorrel_runtime_library::runtime_library!();
    let bytes = program.to_bytes();
    let trailer = trailer(&bytes);
    let addition = Addition { names: program.exports(), kept: &["sorrel_free"], runtime: "sorrel_call", place: ".sorrel", program: bytes, trailer };
    let library = crate::elf::add(RUNTIME.to_vec(), &addition, |runtime| program.export_code(runtime))?;
    replace(output, &library, None)?;
    replace(&header_path, format!("{HEADER}{header}").as_bytes(), None)?;
    Ok(header_path)
}

/// Refuses to replace what `build` did not make.
fn check_place(output: &Path) -> Result<(), String> {
    let shown = output.display();
    if output.is_dir() {
        return Err(format!("{shown} is a folder; choose another name with `-o`"));
    }
    if output.exists() {
        let made = File::open(output).and_then(|mut f| find(&mut f)).map_err(|e| format!("cannot read {shown}: {e}"))?;
        if made.is_none() {
            return Err(format!("{shown} exists and was not made by `sorrel build`; remove it, or choose another name with `-o`"));
        }
    }
    Ok(())
}

/// Writes a file in one step, so that a failure leaves the old one as it was.
fn replace(output: &Path, bytes: &[u8], permissions: Option<std::fs::Permissions>) -> Result<(), String> {
    let shown = output.display();
    let explain = |e: std::io::Error| format!("cannot write {shown}: {e}");
    let mut name = output.file_name().ok_or_else(|| format!("{shown} is not a file name"))?.to_os_string();
    name.push(format!(".{}.new", std::process::id()));
    let next = output.with_file_name(name);
    let write = || {
        let mut file = File::create_new(&next)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if let Some(permissions) = permissions {
            std::fs::set_permissions(&next, permissions)?;
        }
        std::fs::rename(&next, output)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&next);
        explain(e)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sorrel::Sources;

    fn compiled() -> Compiled {
        let mut read = |path: &str| if path == "a/b.sor" { Ok("// a remark\npub Int f() => 41 // ș".to_string()) } else { Err("no".into()) };
        let sources = Sources::load("/home/someone/app.sor", "import a.b\nprint(\"{f() + 1}\")\nprint(\"{1 / (f() - 41)}\")".into(), String::new(), &mut read);
        match sorrel::compile(&sources) {
            Ok(program) => program,
            Err(report) => panic!("{:?}", report.errors),
        }
    }

    fn found(bytes: &[u8]) -> Option<Vec<u8>> {
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("sorrel_bundle_{}_{count}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let packed = find(&mut File::open(&path).unwrap()).unwrap();
        std::fs::remove_file(path).unwrap();
        packed
    }

    #[test]
    fn a_program_is_found_behind_another_and_before_a_signature() {
        let program = [&b"\x7fELF and so on "[..], MARK, b" more"].concat();
        assert!(found(&program).is_none() && found(b"").is_none() && found(MARK).is_none());
        let compiled = compiled();
        let built = [program, pack(&compiled)].concat();
        for end in [0, 1, 20_000] {
            assert!(found(&[built.clone(), vec![7; end]].concat()).unwrap() == compiled.to_bytes());
        }
        // A damaged one is not run.
        let mut damaged = built.clone();
        let at = built.len() - TRAILER - 5;
        damaged[at] ^= 1;
        assert!(found(&damaged).is_none());
    }

    #[test]
    fn a_packed_program_is_code_without_its_source() {
        let bytes = compiled().to_bytes();
        for secret in ["a remark", "print(", "someone", "f() + 1"] {
            assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()), "{secret}");
        }
        let (program, mut out) = (Compiled::from_bytes(&bytes, "".into()).unwrap(), Vec::new());
        let problem = program.run(vec!["app".into()], &mut out, &mut sorrel::ui::NoWindows).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "42\n");
        assert_eq!(program.render(&problem), "error: this divides by zero\n --> app.sor:3:9\n");
        assert!(Compiled::from_bytes(&bytes[..bytes.len() / 2], "".into()).is_err());
    }

    #[test]
    fn deep_constants_need_little_stack() {
        let source = "data Link(Link? next, Int n)\nconst Link CHAIN = chain(none, 0)\nLink chain(Link? next, Int n) => if n == 490 { Link(next, n) } else { chain(Link(next, n), n + 1) }\nprint(\"{CHAIN.next?.n}\")";
        let run = move || {
            let Ok(program) = sorrel::compile(&Sources::from(source)) else { panic!("it has mistakes") };
            let (read, mut out) = (Compiled::from_bytes(&program.to_bytes(), "".into()).unwrap(), Vec::new());
            assert!(read.run(vec!["app".into()], &mut out, &mut sorrel::ui::NoWindows).is_none());
            assert_eq!(out, b"489\n");
        };
        // Less than the first thread of a program has on Windows, which is 1 MB.
        std::thread::Builder::new().stack_size(512 * 1024).spawn(run).unwrap().join().unwrap();
    }

    #[test]
    fn windows_programs_lose_their_console_and_signature() {
        let mut program = vec![1; 700];
        program[..2].copy_from_slice(b"MZ");
        program[0x3c..0x40].copy_from_slice(&128u32.to_le_bytes());
        program[128..132].copy_from_slice(b"PE\0\0");
        program[152..154].copy_from_slice(&[0x0b, 0x02]);
        program[220..222].copy_from_slice(&[3, 0]);
        program[296..300].copy_from_slice(&600u32.to_le_bytes());
        let mut plain = program.clone();
        prepare(&mut plain, false);
        assert_eq!((plain.len(), plain[220], &plain[296..304]), (600, 3, &[0; 8][..]));
        prepare(&mut program, true);
        assert_eq!((program.len(), program[220]), (600, 2));
        // Anything else stays as it is, also if it is cut off.
        for other in [&b"\x7fELF"[..], b"MZ", b""] {
            let mut same = other.to_vec();
            prepare(&mut same, true);
            assert_eq!(same, other);
        }
    }
}
