//! Libraries made by `sorrel build --library`, used as C uses them.
#![cfg(target_os = "linux")]
// `function!` is also used inside `unsafe`.
#![allow(unused_unsafe)]

use libloading::Library;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("sorrel_library_{}_{name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }
    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }
    fn sorrel(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_sorrel")).args(args).current_dir(&self.0).output().unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
    }
    /// Builds `app.sor` and loads it.
    fn load(&self, source: &str) -> Library {
        self.write("app.sor", source);
        assert_eq!(self.sorrel(&["build", "--library", "app.sor"]), (Some(0), "libapp.so\napp.h\n".into(), String::new()));
        unsafe { Library::new(self.0.join("libapp.so")).unwrap() }
    }
    /// What is wrong with a library.
    fn problem(&self, source: &str) -> String {
        self.write("app.sor", source);
        let (code, _, problem) = self.sorrel(&["build", "--library", "app.sor"]);
        assert_eq!(code, Some(1), "{source}");
        assert!(!self.0.join("libapp.so").exists() && !self.0.join("app.h").exists());
        problem
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A function of a library, by its type in C.
macro_rules! function {
    ($library:expr, $name:literal, ($($param:ty),*) $(-> $result:ty)?) => {
        *unsafe { $library.get::<unsafe extern "C" fn($($param),*) $(-> $result)?>($name) }.unwrap()
    };
}

/// Takes over text from a library.
fn text(library: &Library, text: *mut c_char) -> Option<String> {
    if text.is_null() {
        return None;
    }
    let copy = unsafe { CStr::from_ptr(text) }.to_str().unwrap().to_string();
    unsafe { function!(library, b"sorrel_free", (*mut c_char))(text) };
    Some(copy)
}

#[test]
fn all_types_go_in_and_out() {
    let folder = Folder::new("types");
    let sizes = ["Int8", "Int16", "Int32", "Int64", "UInt8", "UInt16", "UInt32", "UInt64", "Float", "Bool"];
    let mut source: String = sizes.iter().map(|ty| format!("pub ext {ty} same_{}({ty} x) => x\n", ty.to_lowercase())).collect();
    source += "pub ext type Handle = distinct Pointer\n\
        pub ext Handle? same_handle(Handle? h) => h\n\
        pub ext String greet(String name, String? title) => if title == none { \"Hi {name}\" } else { \"Hi {title} {name}\" }\n\
        pub ext String? maybe(Bool yes) => if yes { \"grüße\" } else { none }\n\
        pub ext String many(Int8 a, Float b, UInt16 c, Float d, Int32 e, Int64 f, UInt8 g, Bool h, Int16 i, UInt32 j, UInt64 k) => \"{a} {b} {c} {d} {e} {f} {g} {h} {i} {j} {k}\"\n\
        pub ext void nothing() { }\n\
        pub ext Bool can_ask() {\n    _ = ui.ask_open_path() catch _e { return false }\n    return true\n}\n\
        pub Int not_for_c(Int n) => n\n";
    let library = folder.load(&source);
    macro_rules! same {
        ($($name:literal: $ty:ty),*) => { $(
            let same = function!(library, $name, ($ty) -> $ty);
            for n in [<$ty>::MIN, <$ty>::MAX, 0 as $ty, 7 as $ty] {
                assert_eq!(unsafe { same(n) }, n);
            }
        )* };
    }
    same!(b"same_int8": i8, b"same_int16": i16, b"same_int32": i32, b"same_int64": i64, b"same_uint8": u8, b"same_uint16": u16);
    same!(b"same_uint32": u32, b"same_uint64": u64, b"same_float": f64);
    let flag = function!(library, b"same_bool", (bool) -> bool);
    assert!(unsafe { flag(true) && !flag(false) });
    let handle = function!(library, b"same_handle", (*const c_void) -> *const c_void);
    for address in [std::ptr::null(), (&raw const folder).cast()] {
        assert_eq!(unsafe { handle(address) }, address);
    }
    let greet = function!(library, b"greet", (*const c_char, *const c_char) -> *mut c_char);
    assert_eq!(text(&library, unsafe { greet(c"Ana".as_ptr(), std::ptr::null()) }).unwrap(), "Hi Ana");
    assert_eq!(text(&library, unsafe { greet(c"Ana".as_ptr(), c"Dr".as_ptr()) }).unwrap(), "Hi Dr Ana");
    let maybe = function!(library, b"maybe", (bool) -> *mut c_char);
    assert_eq!([true, false].map(|yes| text(&library, unsafe { maybe(yes) })), [Some("grüße".into()), None]);
    let many = function!(library, b"many", (i8, f64, u16, f64, i32, i64, u8, bool, i16, u32, u64) -> *mut c_char);
    let all = unsafe { many(-5, 1.5, 65535, 2.0, -7, -8, 255, true, -9, 4_000_000_000, u64::MAX) };
    assert_eq!(text(&library, all).unwrap(), "-5 1.5 65535 2.0 -7 -8 255 true -9 4000000000 18446744073709551615");
    unsafe { function!(library, b"nothing", ())() };
    // There is no window to ask in.
    assert!(!unsafe { function!(library, b"can_ask", () -> bool)() });
    assert!(unsafe { library.get::<unsafe extern "C" fn()>(b"not_for_c") }.is_err());
}

#[test]
fn the_header_declares_every_function() {
    let folder = Folder::new("header");
    drop(folder.load("pub ext {\n    void go() { }\n    String? name(String int, UInt8 n) => if n == 0 { none } else { int }\n}\npub Int32 inner() => 1"));
    let header = std::fs::read_to_string(folder.0.join("app.h")).unwrap();
    let (_, functions) = header.split_once("void sorrel_free(char *text);\n\n").unwrap();
    let expected = "/* void go() */\nvoid go(void);\n\n/* String? name(String int, UInt8 n) */\nchar *name(const char *int_, uint8_t n);\n\n#ifdef __cplusplus\n}\n#endif\n";
    assert_eq!(functions, expected);
}

#[test]
fn calls_from_many_threads_do_not_meet() {
    let folder = Folder::new("threads");
    let library = folder.load("entity Counter(Int32 n) { action add() { n += 1 } }\n\
        pub ext Int32 count(Int32 times) {\n    Counter! c = Counter(0)\n    var left = times\n    while left > 0 {\n        c.add() catch _e { }\n        left -= 1\n    }\n    return c.n\n}");
    let count = function!(library, b"count", (i32) -> i32);
    std::thread::scope(|scope| {
        for thread in 0..8 {
            // Small stacks, because the library has its own.
            std::thread::Builder::new().stack_size(64 * 1024).spawn_scoped(scope, move || {
                for round in 0..50 {
                    assert_eq!(unsafe { count(thread + round) }, thread + round);
                }
            }).unwrap();
        }
    });
}

#[test]
fn a_store_is_saved_before_the_call_returns() {
    let folder = Folder::new("store");
    let library = folder.load("entity Note(String text) { }\nstore Notes {\n    table Note all\n    action add(String text) { all.add(Note(text)) }\n}\n\
        pub ext Int64 note(String path, String text) {\n    Notes! notes = Notes.open(path) catch _e { return -1 }\n    notes.add(text) catch _e { return -2 }\n    return if notes.all.length == 1 { 1 } else { 2 }\n}");
    let note = function!(library, b"note", (*const c_char, *const c_char) -> i64);
    let path = CString::new(folder.0.join("notes.db").to_str().unwrap()).unwrap();
    assert_eq!([0; 2].map(|_| unsafe { note(path.as_ptr(), c"a".as_ptr()) }), [1, 2]);
    assert_eq!(unsafe { note(c"/no/such/folder/x.db".as_ptr(), c"a".as_ptr()) }, -1);
}

#[test]
fn two_libraries_keep_apart() {
    let (one, two) = (Folder::new("one"), Folder::new("two"));
    let [one, two] = [(one, 1), (two, 2)].map(|(folder, n)| {
        folder.write("app.sor", &format!("pub ext Int32 which() => {n}"));
        assert_eq!(folder.sorrel(&["build", "--library", "app.sor"]).0, Some(0));
        // Everyone sees all their names, as if both were given to a linker.
        let library = unsafe { libloading::os::unix::Library::open(Some(folder.0.join("libapp.so")), libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_GLOBAL).unwrap() };
        (Library::from(library), folder)
    });
    let call = |library: &Library| unsafe { function!(library, b"which", () -> i32)() };
    assert_eq!((call(&one.0), call(&two.0), call(&one.0)), (1, 2, 1));
}

/// C code that a call uses can itself call the library. That library is found next to this one.
#[test]
fn a_library_uses_others_and_is_called_from_there() {
    let folder = Folder::new("nested");
    let made = Path::new(env!("CARGO_BIN_EXE_sorrel")).with_file_name("examples").join("libc_library.so");
    std::fs::copy(made, folder.0.join("libc_library.so")).unwrap();
    let library = folder.load("extern \"C\" from \"c_library\" {\n    Int32 call_remembered(Int32 n)\n}\n\
        pub ext Int32 outer(Int32 n) => unsafe { call_remembered(n) } + 1\n\
        pub ext Int32 inner(Int32 n) => if n == 0 { 0 } else { outer(n - 1) + 1 }");
    let other = unsafe { Library::new(folder.0.join("libc_library.so")).unwrap() };
    let inner = function!(library, b"inner", (i32) -> i32);
    unsafe { function!(other, b"remember", (Option<unsafe extern "C" fn(i32) -> i32>))(Some(inner)) };
    assert_eq!(unsafe { function!(library, b"outer", (i32) -> i32)(10) }, 21);
}

#[test]
fn what_c_cannot_use_is_refused() {
    let folder = Folder::new("refused");
    for (source, expected) in [
        ("pub Int32 f() => 1", "this library would be empty"),
        ("pub ext Int32 f() => 1\nprint(\"a\")", "a library has no statements outside functions"),
        ("pub ext Int f() => 1", "C's `int` is `Int32`"),
        ("pub ext void f(Int32[] all) { print(\"{all.length}\") }", "C cannot pass `all` to `f`"),
        ("pub ext void f((Int32) => Int32 g) { print(\"{g(1)}\") }", "C cannot give a function"),
        ("pub ext T f<T>(T x) => x", "it has type parameters"),
        ("pub ext data Bad()\npub ext Int32 f(Int32 n) fails Bad {\n    if n == 0 { fail Bad() }\n    return n\n}", "C cannot handle its errors"),
        ("pub ext Int32 double(Int32 n) => n * 2", "a library cannot have a function named `double`"),
        ("pub ext void sorrel_free() { }", "a library cannot have a function named `sorrel_free`"),
        ("pub ext void read() { }", "the system has one that the library itself needs"),
        ("entity E {\n    view { Text(\"a\") }\n}\npub ext void f() { ui.run(\"a\", E()) catch _e { } }", "a library cannot open windows"),
        ("extern \"C\" {\n    pub ext data P(Int32 x)\n}\npub ext void f(P p) { print(\"{p.x}\") }", ""),
        ("pub ext Int32 f() => 1 +", "error"),
    ] {
        let problem = folder.problem(source);
        assert!(problem.contains(expected) && !problem.contains("bug in Sorrel"), "{source}\n{problem}");
    }
}

#[test]
fn building_replaces_only_what_it_made() {
    let folder = Folder::new("replace");
    drop(folder.load("pub ext Int32 f() => 1"));
    drop(folder.load("pub ext Int32 f() => 2"));
    assert_eq!(folder.sorrel(&["build", "--library", "app.sor", "-o", "other.so"]), (Some(0), "other.so\nother.h\n".into(), String::new()));
    assert!(std::fs::read(folder.0.join("other.so")).unwrap() == std::fs::read(folder.0.join("libapp.so")).unwrap());
    folder.write("mine.h", "a file of the user");
    for (name, expected) in [("libmine.so", "mine.h exists and was not made by"), ("mine.h", "is the name of the header"), ("app.sor", "app.sor exists and was not made by")] {
        let (code, _, problem) = folder.sorrel(&["build", "--library", "app.sor", "-o", name]);
        assert!(code == Some(1) && problem.contains(expected), "{problem}");
    }
    assert_eq!(std::fs::read_to_string(folder.0.join("mine.h")).unwrap(), "a file of the user");
    assert!(!folder.0.join("libmine.so").exists());
    for wrong in [&["build", "--library"][..], &["build", "--library", "app.sor", "-o"]] {
        assert_eq!(folder.sorrel(wrong).0, Some(2));
    }
}

/// C could not tell a result after a panic from a real one. The test starts itself again, because this ends the process.
#[test]
fn a_panic_ends_the_process_and_says_why() {
    const WHICH: &str = "SORREL_TEST_PANIC";
    if let Some(given) = std::env::var_os(WHICH) {
        let given = given.into_string().unwrap();
        let (which, path) = given.split_once(':').unwrap();
        let library = unsafe { Library::new(path).unwrap() };
        unsafe {
            match which {
                "divide" => _ = function!(library, b"divide", (i32, i32) -> i32)(1, 0),
                "deep" => _ = function!(library, b"deep", (i64) -> i64)(1 << 40),
                _ => function!(library, b"show", (*const c_char))(if which == "null" { std::ptr::null() } else { c"\xff".as_ptr() }),
            }
        }
        println!("it went on");
        return;
    }
    let folder = Folder::new("panic");
    drop(folder.load("pub ext Int32 divide(Int32 a, Int32 b) => a / b\n\
        pub ext Int64 deep(Int64 n) => if n == 0 { 0 } else { 1 + deep(n - 1) }\n\
        pub ext void show(String s) { print(s) }"));
    for (which, expected) in [
        ("divide", "error: this divides by zero\n --> app.sor:1:"),
        ("deep", "functions call each other too deeply"),
        ("null", "C calls `show` wrongly: it gave NULL"),
        ("text", "text that is not UTF-8"),
    ] {
        let given = format!("{which}:{}", folder.0.join("libapp.so").display());
        let out = Command::new(std::env::current_exe().unwrap()).args(["--exact", "a_panic_ends_the_process_and_says_why", "--nocapture"]).env(WHICH, given).output().unwrap();
        let (said, problem) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.code().is_none() && problem.contains(expected) && !said.contains("it went on"), "{which}: {said}{problem}");
    }
}
