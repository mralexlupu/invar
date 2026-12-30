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
        ("sure_text(0)", "`sure_text` cannot be used: returned NULL; add `?` to the type of its result"),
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
