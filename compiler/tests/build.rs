//! Programs made by `invar build`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("invar_build_{}_{name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }
    fn write(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    fn invar(&self, args: &[&str]) -> (Option<i32>, String, String) {
        shown(Command::new(env!("CARGO_BIN_EXE_invar")).args(args).current_dir(&self.0).output().unwrap())
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn shown(out: Output) -> (Option<i32>, String, String) {
    (out.status.code(), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
}

fn program(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn start(path: &Path, args: &[&str], within: &Path) -> (Option<i32>, String, String) {
    shown(Command::new(path).args(args).current_dir(within).output().unwrap())
}

#[test]
fn a_built_program_runs_alone() {
    let folder = Folder::new("alone");
    folder.write("app.invar", "import parts.greet\nString! first = env.args.get(1) ?? \"-\"\nString! second = env.args.get(2) ?? \"-\"\nprint(greet(\"{first}+{second}\"))");
    folder.write("parts/greet.invar", "pub String greet(String s) => \"hi {s}\"");
    assert_eq!(folder.invar(&["build", "app.invar"]), (Some(0), format!("{}\n", program("app")), String::new()));
    // It needs neither its source nor Invar, and takes words that `invar` would understand as its own arguments.
    std::fs::remove_dir_all(folder.0.join("parts")).unwrap();
    std::fs::remove_file(folder.0.join("app.invar")).unwrap();
    let elsewhere = folder.0.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let built = elsewhere.join(program("renamed"));
    std::fs::rename(folder.0.join(program("app")), &built).unwrap();
    assert_eq!(start(&built, &["run", "x.invar"], &elsewhere), (Some(0), "hi run+x.invar\n".into(), String::new()));
}

#[test]
fn building_twice_gives_the_same_file() {
    let folder = Folder::new("twice");
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../samples/12_invoicing_app.invar"), folder.0.join("app.invar")).unwrap();
    for name in ["one", "two"] {
        assert_eq!(folder.invar(&["build", "app.invar", "-o", name]).0, Some(0));
    }
    let read = |name: &str| std::fs::read(folder.0.join(name)).unwrap();
    assert!(read("one") == read("two"));
}

#[test]
fn a_built_program_keeps_its_stores_and_their_versions() {
    let folder = Folder::new("stores");
    let source = |fields: &str, version: &str, rest: &str| {
        format!("entity A({fields}) {{ }}\nstore S{version} {{\n    {rest}\n    table A as\n    action add() {{ as.add(A(1)) }}\n}}\nS! s = try S.open(\"s.db\")\n")
    };
    folder.write("app.invar", &(source("Int n", "", "") + "try s.add()\nprint(\"{s.as.length}\")"));
    assert_eq!(folder.invar(&["release", "app.invar"]).0, Some(0));
    assert_eq!(folder.invar(&["build", "app.invar", "-o", "one"]).0, Some(0));
    let one = folder.0.join("one");
    assert_eq!(start(&one, &[], &folder.0).1, "1\n");
    assert_eq!(start(&one, &[], &folder.0).1, "2\n");
    folder.write("app.invar", &(source("Int n, Int twice", " version 2", "upgrade 2 { A.twice = old => old.n * 2 }").replace("A(1)", "A(1, 2)") + "print(\"{s.as.map(a => a.twice)}\")\ntry s.add()"));
    assert_eq!(folder.invar(&["build", "app.invar", "-o", "two"]), (Some(0), "two\n".into(), String::new()));
    assert_eq!(start(&folder.0.join("two"), &[], &folder.0), (Some(0), "[2, 2]\n".into(), String::new()));
}

#[test]
fn a_crash_names_the_line_but_not_the_folders_of_the_builder() {
    let folder = Folder::new("crash");
    folder.write("app.invar", "Int zero = 0\nprint(\"{1 / zero}\")");
    let path = folder.0.join("app.invar");
    assert_eq!(folder.invar(&["build", path.to_str().unwrap()]).0, Some(0));
    let (code, _, problem) = start(&folder.0.join(program("app")), &[], &std::env::temp_dir());
    assert!(code == Some(1) && problem.contains("--> app.invar:2:"), "{problem}");
    let bytes = std::fs::read(folder.0.join(program("app"))).unwrap();
    let secret = folder.0.to_str().unwrap().as_bytes();
    // What was added is at the end.
    let bytes = &bytes[bytes.len() - 100_000..];
    assert!(!bytes.windows(secret.len()).any(|w| w == secret));
}

#[test]
fn building_replaces_only_what_it_made() {
    let folder = Folder::new("replace");
    folder.write("app.invar", "print(\"one\")");
    folder.write("mine", "a file of the user");
    let (code, _, problem) = folder.invar(&["build", "app.invar", "-o", "mine"]);
    assert!(code == Some(1) && problem.contains("mine exists and was not made by `invar build`"), "{problem}");
    assert_eq!(std::fs::read_to_string(folder.0.join("mine")).unwrap(), "a file of the user");
    assert_eq!(folder.invar(&["build", "app.invar", "-o", "app.invar"]).0, Some(1));
    std::fs::create_dir(folder.0.join("folder")).unwrap();
    assert!(folder.invar(&["build", "app.invar", "-o", "folder"]).2.contains("is a folder"));
    assert_eq!(folder.invar(&["build", "app.invar", "-o", "out"]).0, Some(0));
    folder.write("app.invar", "print(\"two\")");
    assert_eq!(folder.invar(&["build", "app.invar", "-o", "out"]).0, Some(0));
    assert_eq!(start(&folder.0.join("out"), &[], &folder.0).1, "two\n");
    // A program with a mistake leaves the last good one alone, and nothing else behind.
    folder.write("app.invar", "print(1 + )");
    assert_eq!(folder.invar(&["build", "app.invar", "-o", "out"]).0, Some(1));
    assert_eq!(start(&folder.0.join("out"), &[], &folder.0).1, "two\n");
    let mut names: Vec<_> = std::fs::read_dir(&folder.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["app.invar", "folder", "mine", "out"]);
    for wrong in [&["build"][..], &["build", "a", "b"], &["build", "a", "-o"]] {
        assert_eq!(folder.invar(wrong).0, Some(2));
    }
}

#[test]
fn a_built_program_finds_the_library_next_to_it() {
    let folder = Folder::new("library");
    let name = format!("{}c_library{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    let made = Path::new(env!("CARGO_BIN_EXE_invar")).with_file_name("examples").join(&name);
    folder.write("app.invar", "extern \"C\" from \"c_library\" { Int32 same_i32(Int32 value) }\nprint(\"{unsafe { same_i32(3) }}\")");
    assert_eq!(folder.invar(&["build", "app.invar"]).0, Some(0));
    let (built, elsewhere) = (folder.0.join(program("app")), folder.0.join("elsewhere"));
    std::fs::create_dir(&elsewhere).unwrap();
    // The folder that the program is started from does not count: anyone may have put something there.
    std::fs::copy(&made, elsewhere.join(&name)).unwrap();
    let (code, _, problem) = start(&built, &[], &elsewhere);
    assert!(code == Some(1) && problem.contains("cannot load the library `c_library`"), "{problem}");
    std::fs::copy(&made, folder.0.join(&name)).unwrap();
    assert_eq!(start(&built, &[], &elsewhere), (Some(0), "3\n".into(), String::new()));
}

/// The runtime works on one thread only, so this has to end the program before it does harm.
#[test]
fn a_callback_from_another_thread_ends_the_program() {
    let folder = Folder::new("elsewhere");
    let name = format!("{}c_library{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    std::fs::copy(Path::new(env!("CARGO_BIN_EXE_invar")).with_file_name("examples").join(&name), folder.0.join(&name)).unwrap();
    folder.write("app.invar", "extern \"C\" from \"c_library\" { Int32 call_elsewhere((Int32) => Int32 call) }\nprint(\"{unsafe { call_elsewhere(n => n) }}\")");
    let (code, out, problem) = folder.invar(&["run", "app.invar"]);
    assert!(code != Some(0) && out.is_empty() && problem.contains("from another thread"), "{code:?} {out} {problem}");
}

#[test]
fn a_built_program_has_its_embedded_files() {
    let folder = Folder::new("embedded");
    folder.write("app.invar", "const String HELP = embed_text(\"texts/help.txt\")\nprint(HELP)");
    folder.write("texts/help.txt", "some help");
    assert_eq!(folder.invar(&["run", "app.invar"]), (Some(0), "some help\n".into(), String::new()));
    assert_eq!(folder.invar(&["build", "app.invar"]).0, Some(0));
    std::fs::remove_dir_all(folder.0.join("texts")).unwrap();
    assert_eq!(start(&folder.0.join(program("app")), &[], &folder.0), (Some(0), "some help\n".into(), String::new()));
    // The name is as the folder has it, on every system.
    folder.write("texts/Help.txt", "x");
    let (code, _, problem) = folder.invar(&["check", "app.invar"]);
    assert!(code == Some(1) && problem.contains("its name is written `Help.txt`"), "{problem}");
}
