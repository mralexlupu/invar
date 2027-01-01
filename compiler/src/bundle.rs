//! `invar build`: a copy of this program with an Invar program at its end. On start it finds that and runs it.
//!
//! The end of the file is: the packed sources, their length, their checksum, and a mark. Signing a Windows program adds
//! more after it, so the mark is searched for and not expected at the very end.

use invar::Sources;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

const MARK: &[u8; 16] = b"\x00invar program\x01\n";
/// Comes before the path of an embedded file, which no module has in its name.
const EMBEDDED: char = '\0';
/// Length, checksum and mark.
const TRAILER: usize = 8 + 8 + MARK.len();
/// How much a signature can add. Real ones are far smaller.
const SEARCHED: u64 = 1024 * 1024;

/// A program that was packed by `build`.
pub struct Packed {
    pub sources: Sources,
    pub has_window: bool,
}

fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |sum, b| (sum ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

fn pack(sources: &Sources, has_window: bool) -> Vec<u8> {
    let mut out = vec![u8::from(has_window)];
    let mut add = |bytes: &[u8]| {
        out.extend((bytes.len() as u64).to_le_bytes());
        out.extend(bytes);
    };
    add(sources.versions.as_bytes());
    for (i, module) in sources.modules.iter().enumerate() {
        // Whoever gets the program should not see the folders of whoever built it.
        let name = if i == 0 { module.path.rsplit(['/', '\\']).next().unwrap_or_default().to_string() } else { format!("{}.invar", module.name.replace('.', "/")) };
        add(name.as_bytes());
        add(module.text.as_bytes());
    }
    for (path, bytes) in &sources.files {
        if let Ok(bytes) = bytes {
            add(format!("{EMBEDDED}{path}").as_bytes());
            add(bytes);
        }
    }
    let trailer = [(out.len() as u64).to_le_bytes(), checksum(&out).to_le_bytes()].concat();
    out.extend(trailer);
    out.extend(MARK);
    out
}

fn unpack(bytes: &[u8]) -> Option<Packed> {
    let (has_window, mut rest) = bytes.split_first()?;
    let mut pieces = Vec::new();
    while !rest.is_empty() {
        let (length, after) = rest.split_first_chunk::<8>()?;
        let length = usize::try_from(u64::from_le_bytes(*length)).ok()?;
        pieces.push(after.get(..length)?.to_vec());
        rest = &after[length..];
    }
    let mut pieces = pieces.into_iter();
    let text = |bytes: Option<Vec<u8>>| String::from_utf8(bytes?).ok();
    let (versions, name, entry) = (text(pieces.next())?, text(pieces.next())?, text(pieces.next())?);
    let (mut modules, mut files) = (std::collections::HashMap::new(), std::collections::HashMap::new());
    while let (Some(name), Some(bytes)) = (pieces.next(), pieces.next()) {
        let name = String::from_utf8(name).ok()?;
        match name.strip_prefix(EMBEDDED) {
            Some(path) => drop(files.insert(path.to_string(), bytes)),
            None => drop(modules.insert(name, String::from_utf8(bytes).ok()?)),
        }
    }
    let mut read = |path: &str| modules.remove(path).ok_or_else(|| "it is not in this program".to_string());
    let mut sources = Sources::load(&name, entry, versions, &mut read);
    sources.embed(&mut |path| files.remove(path).ok_or_else(|| "it is not in this program".to_string()));
    Some(Packed { sources, has_window: *has_window != 0 })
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
pub fn own() -> Option<Packed> {
    let mut file = File::open(std::env::current_exe().ok()?).ok()?;
    let mut packed = unpack(&find(&mut file).ok()??)?;
    packed.sources.folder = std::env::current_exe().ok()?.parent()?.into();
    Some(packed)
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
pub fn build(sources: &Sources, has_window: bool, output: &Path) -> Result<(), String> {
    let shown = output.display();
    let explain = |e: std::io::Error| format!("cannot write {shown}: {e}");
    if output.is_dir() {
        return Err(format!("{shown} is a folder; choose another name with `-o`"));
    }
    if output.exists() {
        let made = File::open(output).and_then(|mut f| find(&mut f)).map_err(|e| format!("cannot read {shown}: {e}"))?;
        if made.is_none() {
            return Err(format!("{shown} exists and was not made by `invar build`; remove it, or choose another name with `-o`"));
        }
    }
    let this = std::env::current_exe().map_err(|e| format!("cannot find invar itself: {e}"))?;
    let mut program = std::fs::read(&this).map_err(|e| format!("cannot read {}: {e}", this.display()))?;
    prepare(&mut program, has_window);
    program.extend(pack(sources, has_window));

    let mut name = output.file_name().ok_or_else(|| format!("{shown} is not a file name"))?.to_os_string();
    name.push(format!(".{}.new", std::process::id()));
    let next = output.with_file_name(name);
    let write = || {
        let mut file = File::create_new(&next)?;
        file.write_all(&program)?;
        file.sync_all()?;
        drop(file);
        // So that it can be started.
        std::fs::set_permissions(&next, std::fs::metadata(&this)?.permissions())?;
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

    fn sources() -> Sources {
        let mut read = |path: &str| if path == "a/b.invar" { Ok("pub Int f() => 1 // ș".to_string()) } else { Err("no".into()) };
        Sources::load("/home/someone/app.invar", "import a.b\nprint(\"{f()}\")".into(), "# v\n".into(), &mut read)
    }

    fn found(bytes: &[u8]) -> Option<Packed> {
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("invar_bundle_{}_{count}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let packed = find(&mut File::open(&path).unwrap()).unwrap();
        std::fs::remove_file(path).unwrap();
        packed.and_then(|b| unpack(&b))
    }

    #[test]
    fn a_program_is_found_behind_another_and_before_a_signature() {
        let program = [&b"\x7fELF and so on "[..], MARK, b" more"].concat();
        assert!(found(&program).is_none() && found(b"").is_none() && found(MARK).is_none());
        let built = [program, pack(&sources(), true)].concat();
        for end in [0, 1, 20_000] {
            let packed = found(&[built.clone(), vec![7; end]].concat()).unwrap();
            let modules: Vec<_> = packed.sources.modules.iter().map(|m| (m.path.as_str(), m.text.as_str())).collect();
            assert_eq!(modules, [("app.invar", "import a.b\nprint(\"{f()}\")"), ("a/b.invar", "pub Int f() => 1 // ș")]);
            assert_eq!((packed.sources.versions.as_str(), packed.has_window), ("# v\n", true));
        }
        // A damaged one is not run.
        let mut damaged = built.clone();
        let at = built.len() - TRAILER - 5;
        damaged[at] ^= 1;
        assert!(found(&damaged).is_none());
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
