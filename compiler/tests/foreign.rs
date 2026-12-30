//! Calls to C code.

use invar::Sources;
use invar::ui::NoWindows;
use std::path::PathBuf;

/// Where cargo puts `examples/c_library.rs`.
fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_invar")).with_file_name("examples")
}

/// Runs a program that has the library next to it.
fn run(source: &str) -> (String, Option<String>) {
    let mut sources = Sources::from(source);
    sources.folder = folder();
    let mut out = Vec::new();
    let result = invar::run_all(&sources, vec!["test".into()], &mut out, &mut NoWindows);
    let problem = result.unwrap_or_else(|r| panic!("{source}\n{:?} {:?}", r.errors, r.skipped));
    (String::from_utf8(out).unwrap(), problem.map(|p| p.message))
}

fn prints(source: &str, expected: &str) {
    assert_eq!(run(source), (format!("{expected}\n"), None), "{source}");
}

fn library(functions: &str, rest: &str) -> String {
    format!("extern \"C\" from \"c_library\" {{\n{functions}\n}}\n{rest}")
}

fn rejects(source: &str, expected: &str) {
    let errors = invar::check(source).errors;
    let found = errors.iter().any(|e| format!("{} {}", e.message, e.help.as_deref().unwrap_or_default()).contains(expected));
    assert!(found, "{source}\nexpected {expected}\nfound {errors:?}");
}

#[test]
fn numbers_keep_their_value() {
    for (ty, name) in [("Int8", "i8"), ("Int16", "i16"), ("Int32", "i32"), ("Int64", "i64"), ("UInt8", "u8"), ("UInt16", "u16"), ("UInt32", "u32"), ("UInt64", "u64")] {
        let source = library(&format!("{ty} same_{name}({ty} value)"), &format!("{ty}! low = {ty}.min\n{ty}! high = {ty}.max\nprint(\"{{unsafe {{ same_{name}(low) }} == low}} {{unsafe {{ same_{name}(high) }} == high}} {{unsafe {{ same_{name}(7) }}}}\")"));
        prints(&source, "true true 7");
    }
    let functions = "Float same_double(Float value)\nBool same_bool(Bool value)";
    prints(&library(functions, "print(\"{unsafe { same_double(-0.1) }} {unsafe { same_bool(true) }} {unsafe { same_bool(false) }}\")"), "-0.1 true false");
}

#[test]
fn many_arguments_arrive_in_order() {
    let function = "Float many(Int8 a, Float b, UInt16 c, Float d, Int32 e, Int64 f, UInt8 g, Float h, Int16 i, UInt32 j, Int64 k, Float l, Bool m, Int8 n)";
    // -1*1 + 2*2 + -3*3 + 4*4 + 5*5 + -6*6 + 7*7 + 8*8 + 1*9 + -9*10 = 31, and 0.5*1 + 1.5*2 + 2.5*3 + 3.5*4 = 25
    prints(&library(function, "print(\"{unsafe { many(-1, 0.5, 2, 1.5, -3, 4, 5, 2.5, -6, 7, 8, 3.5, true, -9) }}\")"), "25031.0");
}

#[test]
fn text_is_copied_both_ways() {
    let functions = "Int32 text_length(String? text)\nString? some_text(Int32 which)\nString sure_text(Int32 which) = \"some_text\"";
    prints(&library(functions, "print(\"{unsafe { text_length(\"grüße\") }} {unsafe { text_length(\"\") }} {unsafe { text_length(none) }}\")"), "7 0 -1");
    prints(&library(functions, "print(\"{unsafe { some_text(0) }} {unsafe { some_text(1) }} {unsafe { sure_text(1) }} {unsafe { sure_text(2) }.length}\")"), "none grüße grüße 0");
    for (call, expected) in [
        ("sure_text(0)", "`sure_text` cannot be used: gave NULL; add `?` to its type"),
        ("some_text(3)", "not UTF-8"),
        ("text_length(\"a\0b\")", "contains a zero character"),
    ] {
        let (_, problem) = run(&library(functions, &format!("print(\"start\")\nprint(\"{{unsafe {{ {call} }}}}\")")));
        assert!(problem.as_ref().is_some_and(|p| p.contains(expected)), "{call}: {problem:?}");
    }
}

#[test]
fn handles_go_back_to_c() {
    let functions = "Counter? counter_new(Int32 start) = \"CounterNew\"\nInt32 counter_add(Counter counter, Int32 n)\nvoid counter_free(Counter counter)";
    let source = library(functions, "type Counter = distinct Pointer\nInt32 count() {\n Counter! c = unsafe { counter_new(5) } ?? return 0\n defer unsafe { counter_free(c) }\n _ = unsafe { counter_add(c, 2) }\n return unsafe { counter_add(c, -10) }\n}\nprint(\"{count()} {unsafe { counter_new(-1) } == none}\")");
    prints(&source, "-3 true");
}

#[test]
fn what_c_does_not_have_is_refused() {
    for (function, expected) in [
        ("Int32 f(Int x)", "C's `int` is `Int32`"),
        ("Int f()", "C has no `Int`"),
        ("void f(Int32[] x)", "C has no `Int32[]`"),
        ("void f(Money x)", "C has no `Money`"),
        ("void f(Int32? x)", "only a `String` or a `Pointer` can be missing"),
        ("func f()", "states its result"),
        ("void f() fails IoError", "cannot fail with an error"),
        ("void f<T>(T x)", "type parameters"),
        ("void f(Int32 x = 1)", "cannot have a default"),
        ("pure Int32 f()", "must be pure"),
        ("@quick void f()", "no attribute `@quick`"),
        ("void f() = \"\"", "not the name of a C function"),
        ("@utf16 void f(Int32 x)", "`f` has no text"),
        ("void f(out String x)", "how much text fits"),
        ("void f(Int32 n, out String? x[n])", "never missing"),
        ("void f(Int32 n, out Int32 x[n])", "only a `String` has a size"),
        ("void f(out String x[n])", "`n` is not a parameter with a whole number"),
        ("void f(String n, out String x[n])", "`n` is not a parameter with a whole number"),
        ("void f(Int32 x, out Int32 x)", "two parameters named `x`"),
        ("void f(out Int x)", "C's `int` is `Int32`"),
        ("func f(out Int32 x, out Int32 y)", "states its result"),
        ("void f() { }", "only the signature belongs here"),
    ] {
        let source = format!("extern \"C\" {{\n {function}\n}}");
        let (_, errors) = invar::parse(&source);
        if errors.is_empty() {
            rejects(&source, expected);
        } else {
            assert!(errors.iter().any(|e| e.message.contains(expected)), "{function}: {errors:?}");
        }
    }
    rejects("extern \"D\" { void f() }", "write `extern \"C\"`");
    rejects("extern \"C\" from \"../a\" { void f() }", "not the name of a library");
    rejects("extern \"C\" { Int32 abs(Int32 x) }\nvar! f = unsafe { abs }\nprint(\"{f(1)}\")", "cannot be passed around");
    rejects("entity A(Pointer p) { }\nstore S {\n table A as\n}\nS! s = try S.open(\"x.db\")\nprint(\"{s.as.length}\")", "means nothing once the program has ended");
    assert!(!invar::parse("void f(out Int32 x) { }").1.is_empty());
    // Only foreign code has another name.
    assert!(!invar::parse("trait A {\n void f() = \"g\"\n}").1.is_empty());
}

#[test]
fn missing_things_are_named() {
    for (source, expected) in [
        ("extern \"C\" { void no_such_function() }\nunsafe { no_such_function() }".to_string(), "C's standard library has no function `no_such_function`"),
        (library("void f() = \"no_such\"", "unsafe { f() }"), "the library `c_library` has no function `no_such`"),
        ("extern \"C\" from \"no_such_library\" { void f() }\nunsafe { f() }".into(), "cannot load the library `no_such_library`"),
    ] {
        let (_, problem) = run(&source);
        assert!(problem.as_ref().is_some_and(|p| p.contains(expected)), "{source}: {problem:?}");
    }
    // A library that is not used need not exist, so one program can use those of several systems.
    prints("extern \"C\" from \"no_such_library\" { void f() }\nBool! wanted = false\nif wanted { unsafe { f() } }\nprint(\"ok\")", "ok");
}

#[test]
fn the_standard_library_and_the_sample() {
    prints("extern \"C\" {\n Int32 abs(Int32 value)\n Float cosine(Float x) = \"cos\"\n @blocking Int32 atoi(String text)\n}\nprint(\"{unsafe { abs(-5) }} {unsafe { cosine(0) }} {unsafe { atoi(\"42\") }}\")", "5 1.0 42");
    let sample = concat!(env!("CARGO_MANIFEST_DIR"), "/../samples/10_c_interop_and_tests.invar");
    let results = invar::test(&std::fs::read_to_string(sample).unwrap(), &mut Vec::new()).unwrap_or_else(|r| panic!("{:?}", r.errors));
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|r| r.failure.is_none()));
}

#[test]
fn what_c_fills_in_is_part_of_the_result() {
    let functions = "Bool halves(Int32 value, out Int8 small, out Float half)\nInt32 counter_open(Int32 start, out Counter? counter)\nInt32 counter_add(Counter counter, Int32 n)\nvoid counter_free(Counter counter)\nvoid only(out Int64 value) = \"fill_i64\"\nvoid sure(Int32 start, out Counter counter) = \"counter_open\"";
    let start = library(functions, "type Counter = distinct Pointer\n");
    prints(&format!("{start}print(\"{{unsafe {{ halves(-7) }}}}\")\nInt64! only_one = unsafe {{ only() }}\nprint(\"{{only_one}}\")"), "(true, -7, -3.5)\n-1234567890123");
    prints(&format!("{start}Int32 use_it(Int32 start) {{\n var! (code, found) = unsafe {{ counter_open(start) }}\n Counter! c = found ?? return code\n defer unsafe {{ counter_free(c) }}\n return unsafe {{ counter_add(c, 1) }}\n}}\nprint(\"{{use_it(4)}} {{use_it(-4)}}\")"), "5 -1");
    let (_, problem) = run(&format!("{start}_ = unsafe {{ sure(-1) }}"));
    assert!(problem.as_ref().is_some_and(|p| p.contains("gave NULL")), "{problem:?}");
}

#[test]
fn c_fills_text_buffers() {
    let functions = "Int32 copy_text(String from, out String text[size], Int32 size)\n@utf16 Int32 copy_wide(String from, out String text[size], Int32 size) = \"copy_text16\"";
    for name in ["copy_text", "copy_wide"] {
        let shown = |text: &str, size: i32| run(&library(functions, &format!("var! (n, text) = unsafe {{ {name}(\"{text}\", {size}) }}\nprint(\"{{n}} {{text}}\")")));
        assert_eq!(shown("abc", 10).0, "3 abc\n");
        assert_eq!(shown("abc", 0).0, "0 \n");
        // C filled all of it, without room for a zero.
        assert_eq!(shown("abcdef", 3).0, "3 abc\n");
        // Cut off within the last character, which takes four bytes in UTF-8 and two units in UTF-16.
        let cut = if name == "copy_text" { 5 } else { 3 };
        assert_eq!(shown("ab🙂", cut).0, format!("{cut} ab\n"));
        assert_eq!(shown("ab🙂", cut + 1).0, format!("{} ab🙂\n", cut + 1));
        assert!(shown("abc", -1).1.unwrap().contains("room for -1 characters"));
    }
}

#[test]
fn utf16_text() {
    let functions = "@utf16 Int32 wide_length(String? text)\n@utf16 String? some_wide(Int32 which)";
    prints(&library(functions, "print(\"{unsafe { wide_length(\"grüße 🙂\") }} {unsafe { wide_length(\"\") }} {unsafe { wide_length(none) }} {unsafe { some_wide(0) }} {unsafe { some_wide(1) }}\")"), "8 0 -1 none ș🙂");
    let (_, problem) = run(&library(functions, "print(\"{unsafe { some_wide(2) }}\")"));
    assert!(problem.as_ref().is_some_and(|p| p.contains("not UTF-16")), "{problem:?}");
}

/// The real thing: functions of Windows itself.
#[cfg(windows)]
#[test]
fn windows_functions() {
    let source = "extern \"C\" from \"kernel32\" {
 @utf16 UInt32 full_path(String name, UInt32 size, out String path[size], out Pointer? file) = \"GetFullPathNameW\"
 @utf16 Int32 compare(String a, Int32 a_size, String b, Int32 b_size, Int32 ignore_case) = \"CompareStringOrdinal\"
 @utf16 UInt32 attributes(String path) = \"GetFileAttributesW\"
 UInt32 last_error() = \"GetLastError\"
 UInt32 process_id() = \"GetCurrentProcessId\"
}
var! (length, path, _) = unsafe { full_path(\"C:\\\\a\\\\..\\\\ș🙂.txt\", 100) }
print(\"{length} {path}\")
print(\"{unsafe { compare(\"Ș\", -1, \"ș\", -1, 1) }} {unsafe { process_id() } > 0}\")
UInt32! found = unsafe { attributes(\"C:\\\\no such file\") }
print(\"{found}\")
print(\"{unsafe { last_error() }}\")";
    // 2: they are equal. 2: the file does not exist.
    prints(source, "10 C:\\ș🙂.txt\n2 true\n4294967295\n2");
}
