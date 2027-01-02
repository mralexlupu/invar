//! Calls to C code.

use sorrel::Sources;
use sorrel::ui::NoWindows;
use std::path::PathBuf;

/// Where cargo puts `examples/c_library.rs`.
fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_sorrel")).with_file_name("examples")
}

/// Runs a program that has the library next to it.
fn run(source: &str) -> (String, Option<String>) {
    let mut sources = Sources::from(source);
    sources.folder = folder();
    let mut out = Vec::new();
    let result = sorrel::run_all(&sources, vec!["test".into()], &mut out, &mut NoWindows);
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
    let errors = sorrel::check(source).errors;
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
        ("Int f()", "cannot take or give `Int`"),
        ("void f(Int32[] x)", "cannot take or give `Int32[]`"),
        ("void f(Decimal x)", "cannot take or give `Decimal`"),
        ("void f(Int32? x)", "a function can be missing in C"),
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
        let (_, errors) = sorrel::parse(&source);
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
    assert!(!sorrel::parse("void f(out Int32 x) { }").1.is_empty());
    // Only foreign code has another name.
    assert!(!sorrel::parse("trait A {\n void f() = \"g\"\n}").1.is_empty());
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
    let sample = concat!(env!("CARGO_MANIFEST_DIR"), "/../samples/10_c_interop_and_tests.sor");
    let results = sorrel::test(&std::fs::read_to_string(sample).unwrap(), &mut Vec::new()).unwrap_or_else(|r| panic!("{:?}", r.errors));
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

const SHAPES: &str = "data Point(Int32 x, Int32 y)
data Mixed(Int8 a, Float b, Int16 c, Point inner, Bool d)";

#[test]
fn data_goes_to_c_and_back() {
    let functions = format!("{SHAPES}\nPoint swap(Point p)\nMixed change_mixed(Int32 before, Mixed m, Int32 after)\nInt32 sum_at(in Point? p)\nvoid grow(ref Int32 count, ref Point p, out Mixed made)");
    prints(&library(&functions, "print(\"{unsafe { swap(Point(1, -2)) }}\")"), "Point(x: -2, y: 1)");
    prints(
        &library(&functions, "print(\"{unsafe { change_mixed(8, Mixed(1, 1.25, -5, Point(100, 0), false), 9) }}\")"),
        "Mixed(a: 2, b: 2.5, c: -6, inner: Point(x: 8, y: 109), d: true)",
    );
    prints(&library(&functions, "print(\"{unsafe { sum_at(Point(4, 5)) }} {unsafe { sum_at(none) }}\")"), "9 -1");
    prints(
        &library(&functions, "Point! start = Point(1, 2)\nvar! (count, p, made) = unsafe { grow(6, start) }\nprint(\"{start} {count} {p} {made}\")"),
        "Point(x: 1, y: 2) 7 Point(x: 10, y: 2) Mixed(a: -1, b: 0.5, c: -300, inner: Point(x: 10, y: 2), d: true)",
    );
}

#[test]
fn text_inside_data() {
    // 4 for the size, 12 for the name, 8 for the note, 6 for the code and 2 at the end.
    let functions = "@utf16 data Card(UInt32 size, String name[6], String? note, String code[3] = \"\")\nBool turn_card(ref Card card)";
    prints(&library(functions, "print(\"{unsafe { turn_card(Card(32, \"abcdș\", \"grüße\")) }}\")"), "(true, Card(size: 32, name: \"șdcba\", note: \"grüße\", code: \"ABC\"))");
    prints(&library(functions, "var! (ok, _) = unsafe { turn_card(Card(31, \"\", none)) }\nprint(\"{ok}\")"), "false");
    let (_, problem) = run(&library(functions, "_ = unsafe { turn_card(Card(32, \"abcdef\", none)) }"));
    assert!(problem.as_ref().is_some_and(|p| p.contains("the text for `name` has a length of 6 in C, and only 5 fits")), "{problem:?}");
}

#[test]
fn c_calls_back() {
    let functions = format!("{SHAPES}\nInt32 each(Int32 count, (Int32) => Int32 visit)\nFloat ask_all((Int8, UInt16, Float, Bool, String, Pointer?, Point) => Float ask)\nInt32 small_answers(() => Int8 a, () => Bool b, () => UInt16 c)");
    // A closure changes what it captured, and each call to C inside another has its own callbacks.
    prints(
        &library(&functions, "Int32 total\nInt32! calls = unsafe { each(5, i => {\n total += i + unsafe { each(3, j => if j < 1 { 1 } else { 0 }) }\n return if i < 3 { 1 } else { 0 }\n}) }\nprint(\"{calls} {total}\")"),
        "4 14",
    );
    prints(&library(&functions, "Int32 even(Int32 n) => if n % 2 == 0 { 1 } else { 0 }\nprint(\"{unsafe { each(9, even) }}\")"), "2");
    prints(
        &library(&functions, "Float! answer = unsafe { ask_all((a, b, c, d, e, f, g) => {\n print(\"{a} {b} {c} {d} {e} {f} {g}\")\n return 1.5\n}) }\nprint(\"{answer}\")"),
        "-5 65535 0.25 true grüße none Point(x: 3, y: -4)\n3.0",
    );
    prints(&library(&functions, "print(\"{unsafe { small_answers(() => -7, () => true, () => 65535) }}\")"), "66528");
}

#[test]
fn a_problem_in_a_callback_waits_for_c() {
    let functions = "Int32 each(Int32 count, (Int32) => Int32 visit)";
    let (out, problem) = run(&library(functions, "Int zero\n_ = unsafe { each(5, i => {\n print(\"{i}\")\n if i == 2 { print(\"{1 / zero}\") }\n return 1\n}) }\nprint(\"after\")"));
    assert_eq!((out.as_str(), problem.as_deref()), ("0\n1\n2\n", Some("this divides by zero")));
}

#[test]
fn c_keeps_functions() {
    let functions = "data Handler(Int32 factor, (Int32) => Int32 call, ((Int32) => Int32)? other)\nvoid remember(keep ((Int32) => Int32)? call)\nInt32 call_remembered(Int32 n)\nInt32 set_handler(in Handler handler)";
    // One test, because the library remembers one function for the whole process.
    let source = "void start(Int32 plus) {\n unsafe { remember(n => n + plus) }\n}\nstart(100)\nprint(\"{unsafe { call_remembered(1) }}\")\nunsafe { remember(none) }\nprint(\"{unsafe { call_remembered(1) }}\")\nprint(\"{unsafe { set_handler(Handler(3, n => n * 5, none)) }} {unsafe { call_remembered(4) }}\")\nscope s { print(\"{s.start(() => unsafe { slowly(5) }).join()}\") }";
    prints(&library(&format!("{functions}\n@blocking Int32 slowly(Int32 n) = \"call_remembered\""), source), "101\n-1\n3 20\n25");
}

const SIGNALS: &str = "void signal(Int32 which)\n@blocking Bool wait_for_signal(Int32 which)\n@blocking Int32 each(Int32 count, (Int32) => Int32 visit)\nInt32 each_here(Int32 count, (Int32) => Int32 visit) = \"each\"";

#[test]
fn others_go_on_during_blocking_calls() {
    // Each would wait in vain if the call held up the task that gives the signal. The signals have different numbers,
    // because all tests share the library.
    prints(&library(SIGNALS, "scope s {\n var! t = s.start(() => unsafe { wait_for_signal(1) })\n s.start(() => unsafe { signal(1) })\n print(\"{t.join()}\")\n}"), "true");
    // The code that started the tasks waits in C itself.
    prints(&library(SIGNALS, "scope s {\n s.start(() => unsafe { signal(2) })\n print(\"{unsafe { wait_for_signal(2) }}\")\n}"), "true");
    // More parallel tasks than threads that may compute at once.
    prints(&library(SIGNALS, "scope s {\n Task<Bool>[] all\n while all.length < 100 { all += [s.spawn(() => unsafe { wait_for_signal(3) })] }\n s.spawn(() => unsafe { signal(3) })\n print(\"{all.map(t => t.join()).filter(b => b).length}\")\n}"), "100");
    // Nobody else is there.
    prints(&library(SIGNALS, "unsafe { signal(4) }\nprint(\"{unsafe { wait_for_signal(4) }}\")"), "true");
    // What C returns after the task was cancelled is dropped, and `defer` still runs.
    prints(
        &library(SIGNALS, "scope s {\n var! t = s.start(() => {\n defer print(\"end\")\n _ = unsafe { wait_for_signal(5) }\n while true { _ = 1 }\n })\n s.start(() => {\n t.cancel()\n unsafe { signal(5) }\n })\n}\nprint(\"after\")"),
        "end\nafter",
    );
}

#[test]
fn c_calls_back_during_blocking_calls() {
    // The function changes what it captured, waits for another task, and calls C again.
    let source = "var! (to, from) = channel<Int32>(capacity: 1)\nInt32 total\nscope s {\n var! t = s.start(() => unsafe { each(4, i => {\n total += from.receive() ?? 0\n total += unsafe { each(3, _j => 1) }\n return if i < 2 { 1 } else { 0 }\n }) })\n Int32[]! numbers = [10, 20, 30]\n s.start(() => { for n in numbers { to.send(n) } })\n print(\"{t.join()} {total}\")\n}";
    prints(&library(SIGNALS, source), "3 69");
    // In a parallel task.
    prints(&library(SIGNALS, "scope s {\n var! t = s.spawn(() => {\n Int32 n = 0\n _ = unsafe { each(5, i => {\n n += i\n return 1\n }) }\n return n\n })\n print(\"{t.join()}\")\n}"), "10");
    let (out, problem) = run(&library(SIGNALS, "Int zero\nscope s { s.start(() => { _ = unsafe { each(5, i => {\n print(\"{i}\")\n if i == 2 { print(\"{1 / zero}\") }\n return 1\n}) } }) }\nprint(\"after\")"));
    assert_eq!((out.as_str(), problem.as_deref()), ("0\n1\n2\n", Some("this divides by zero")));
}

#[test]
fn calls_to_c_end_in_any_order() {
    // The first call ends while a function of the second one waits.
    let source = "var! (to_a, a) = channel<Int>(capacity: 9)\nvar! (to_b, b) = channel<Int>(capacity: 9)\nscope s {\n s.start(() => { _ = unsafe { each_here(1, _i => {\n _ = a.receive()\n return 1\n }) }\n print(\"a\")\n to_b.send(1)\n to_b.send(2) })\n s.start(() => { _ = unsafe { each_here(2, _i => {\n to_a.send(1)\n _ = b.receive()\n return 1\n }) }\n print(\"b\") })\n}";
    prints(&library(SIGNALS, source), "a\nb");
}

/// The way to read what is at an address: C copies it.
#[test]
fn data_at_an_address() {
    let source = "extern \"C\" {\n void read_point(out Point to, Pointer from, UInt64 size) = \"memcpy\"\n}\nPoint at(Pointer p) => unsafe { read_point(p, 8) }\nprint(\"{unsafe { largest((a, b) => at(a).x - at(b).x) }} {unsafe { largest((a, b) => at(a).y - at(b).y) }}\")";
    prints(&library(&format!("{SHAPES}\nPoint largest((Pointer, Pointer) => Int32 compare)"), source), "Point(x: 7, y: 2) Point(x: 1, y: 9)");
}

#[test]
fn data_and_functions_that_c_cannot_have() {
    for (inside, expected) in [
        ("data A(Int x)", "C's `int` is `Int32`"),
        ("data A(Int32[] x)", "use a sized number"),
        ("data A()", "needs a field"),
        ("data A(Int32 x[3])", "only a `String` has a size"),
        ("data A(String x[0])", "the size is from 1 to 65536"),
        ("@utf16 data A(Int32 x)", "`A` has no text"),
        ("@blocking data A(Int32 x)", "no attribute `@blocking`"),
        ("data A(Int32 x, A next)", "contains itself"),
        ("void f(B b)", "declare `B` inside `extern \"C\""),
        ("data A(Int32 x)\n void f(A? a)", "can be missing in C"),
        ("void f(keep Int32 x)", "`keep` is only for functions"),
        ("void f(in String x)", "text is already an address"),
        ("void f(ref String x)", "use `out String text[size]`"),
        ("void f(in () => void x)", "a function is already an address"),
        ("void f(out () => void x)", "C cannot give a function"),
        ("data A(() => void f)\n A g()", "C cannot give a function"),
        ("void f(() => String x)", "a function for C gives a number"),
        ("void f((Int) => void x)", "C's `int` is `Int32`"),
        ("void f((() => void) => void x)", "C cannot give a function"),
        ("void f(() => void fails IoError x)", "C cannot handle errors"),
    ] {
        rejects(&format!("data B(Int32 x)\nextern \"C\" {{\n {inside}\n}}"), expected);
    }
    // Text with a size of its own exists only in C.
    assert!(!sorrel::parse("data A(String x[3])").1.is_empty());
    assert!(!sorrel::parse("void f(ref Int32 x) { }").1.is_empty());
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

#[cfg(windows)]
#[test]
fn windows_data_and_callbacks() {
    let source = "extern \"C\" from \"user32\" {
 data Rect(Int32 left, Int32 top, Int32 right, Int32 bottom)
 data MonitorInfo(UInt32 size, Rect all, Rect work, UInt32 flags)
 Int32 each_monitor(Pointer? dc, in Rect? clip, (Pointer, Pointer?, Pointer, Int64) => Int32 visit, Int64 extra) = \"EnumDisplayMonitors\"
 Int32 monitor_info(Pointer monitor, ref MonitorInfo info) = \"GetMonitorInfoW\"
 Int32 offset_rect(ref Rect rect, Int32 x, Int32 y) = \"OffsetRect\"
}
Rect! none_yet = Rect(0, 0, 0, 0)
print(\"{unsafe { offset_rect(Rect(1, 2, 3, 4), 10, 20) }}\")
Bool fine = true
_ = unsafe { each_monitor(none, none, (monitor, _, _, _) => {
 var! (ok, info) = unsafe { monitor_info(monitor, MonitorInfo(40, none_yet, none_yet, 0)) }
 fine = fine and ok != 0 and info.all.right > info.all.left
 return 1
}, 0) }
print(\"{fine}\")";
    prints(source, "(1, Rect(left: 11, top: 22, right: 13, bottom: 24))\ntrue");
}
