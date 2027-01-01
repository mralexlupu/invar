//! What the type checker accepts, rejects and says.

fn errors(source: &str) -> Vec<String> {
    let report = invar::check(source);
    assert!(report.skipped.is_empty(), "skipped {:?} in\n{source}", report.skipped);
    let describe = |d: invar::diag::Diag| format!("{}: {} | {}", d.position(source).0, d.message, d.help.unwrap_or_default());
    report.errors.into_iter().map(describe).collect()
}

fn accepts(cases: &[&str]) {
    for source in cases {
        assert_eq!(errors(source), Vec::<String>::new(), "in\n{source}");
    }
}

/// Each case has exactly one mistake, and the report contains the given text.
fn rejects(cases: &[(&str, &str)]) {
    let mut wrong = String::new();
    for (source, expected) in cases {
        let found = errors(source);
        if found.len() != 1 || !found[0].contains(expected) {
            wrong += &format!("\n---\n{source}\nexpected: {expected}\nfound: {found:#?}\n");
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

#[test]
fn fully_supported_samples_are_correct() {
    for name in ["01_hello", "02_word_count", "03_shapes", "04_config", "05_traits", "06_parallel_hash", "07_counter_app", "08_todo_app", "09_file_search_app", "11_notes_app", "12_invoicing_app", "10_c_interop_and_tests", "13_staff"] {
        let path = format!("{}/../samples/{name}.invar", env!("CARGO_MANIFEST_DIR"));
        accepts(&[&std::fs::read_to_string(path).unwrap()]);
    }
}

#[test]
fn buffers_stay_where_they_are_tracked() {
    let shared = "uses a `Buffer` that other code can change";
    accepts(&[
        "pure Int[] f(Int[] a) {\n var! b = Buffer(a)\n for x in b { b[0] += x }\n b.add(b.length)\n return b.freeze()\n}\nprint(\"{f([1])}\")",
        "entity E(Int n) {\n Int total => sum(n)\n}\nInt sum(Int n) {\n var! b = Buffer<Int>()\n b.resize(3, n)\n return b[0] + b[1]\n}\nprint(\"{E(1).total}\")",
    ]);
    rejects(&[
        ("pure void f(Buffer<Int> b) { b.add(1) }", shared),
        ("pure Int f(Buffer<Int> b) => b[0]", shared),
        ("pure Int f(Buffer<Int> b) => b.length", shared),
        // Another name for it, a function that gets it, and a field that keeps it.
        ("pure Int f() {\n var! b = Buffer([1])\n var! c = b\n b[0] = 2\n return c.length\n}", shared),
        ("pure Buffer<Int> f() {\n var! b = Buffer([1])\n b.add(2)\n return b\n}", shared),
        ("pure Int f(Buffer<Int> a) {\n var b = Buffer([1])\n b = a\n b.add(2)\n return 1\n}", shared),
        ("entity E(Buffer<Int> b) {\n rule \"few\": b.length < 3\n}", shared),
        ("store S {\n Buffer<Int> b = Buffer()\n action go() { b.add(1) }\n}", "cannot be undone"),
        ("store S {\n Buffer<Int> b = Buffer()\n}\n_ = S.open(\"x\") catch return", "`freeze` it and keep the list"),
        ("var! b = Buffer([1])\nscope s { s.spawn(() => b.add(1)) }", "`freeze` it and send the list"),
        ("Buffer<Int> b\nprint(\"{b.length}\")", "has no default"),
        ("var! b = Buffer()\nb.add(1)", "is not clear"),
        ("void f(Buffer _b) {}", "`Buffer` needs the type of its elements"),
        ("void f(Buffer<Int?> _b) {}", "a buffer cannot hold optional values"),
        ("var! b = Buffer([1])\nb[0] = \"a\"", "expected `Int`"),
        ("var! b = Buffer([1])\nfor var x in b { x = 2 }", "assign `buffer[i]`"),
        ("var! b = Buffer([1])\nprint(\"{b}\")", "cannot be written as text"),
        ("var! b = Buffer([1])\nprint(\"{b == b}\")", "cannot be compared"),
        ("var! b = Buffer([1])\nvar! f = b.add\nf(1)", "must be called"),
        // Still noticed when the target is an ordinary list.
        ("var l = [1]\nl[0] = 2", "`l` is never used"),
    ]);
}

#[test]
fn same_is_written_as_equals() {
    rejects(&[("entity D {}\nvar! a = D()\nprint(\"{same(a, a)}\")", "`a == b` tells whether")]);
}

#[test]
fn shortcuts_and_enter_in_views() {
    let view = |widget: &str| format!("entity S {{\n String s\n Int n\n func f() {{ n += 1 }}\n view {{ {widget} }}\n}}");
    for (widget, expected) in [
        ("Button(\"a\", f, shortcut: \"S\")", "add `Ctrl`"),
        ("Button(\"a\", f, shortcut: \"Ctrl+s\")", "the key is a capital letter"),
        ("Button(\"a\", f, shortcut: \"Strg+S\")", "write it like `Ctrl+S`"),
        ("Button(\"a\", f, shortcut: \"Ctrl+Ctrl+S\")", "`Ctrl` is there twice"),
        ("Button(\"a\", f, shortcut: \"Ctrl+C\")", "already has a meaning"),
        ("Button(\"a\", f, shortcut: \"F13\")", "the key is a capital letter"),
        ("Button(\"a\", f, shortcut: \"\")", "has to be written out"),
        ("Button(\"a\", f, shortcut: s)", "has to be written out"),
        ("Button(\"a\", f, shortcut: \"Ctrl+{s}\")", "has to be written out"),
        ("TextField(bind: s, shortcut: \"F5\")", "`TextField` has no `shortcut`"),
        ("TextArea(bind: s, on_enter: 5)", "`TextArea` has no `on_enter`"),
        ("TextField(bind: s, on_enter: 5)", "a function is needed here"),
    ] {
        rejects(&[(&view(widget), expected)]);
    }
}

#[test]
fn use_needs_something_to_close() {
    rejects(&[
        ("use x = 5\nprint(\"{x}\")", "it has no function `close`"),
        ("use f = fs.open(\"a\")", "this can fail with `IoError`"),
        ("File? f() => none\nuse x = f()", "it may be `none`"),
        ("data E(Int n)\nentity D {\n void close() fails E { fail E(1) }\n}\nuse d = D()", "its `close` can fail with `E`"),
        ("entity D {\n void close(Int n) { print(\"{n}\") }\n}\nuse d = D()", "its `close` needs values"),
        ("pure void f() fails IoError { use _x = try fs.open(\"a\") }", "fs.open"),
        ("var! _f = File(\"a\")", "open one with `fs.open`"),
        ("use f = try fs.open(\"a\")\nscope s { s.spawn(() => f.close()) }", "belongs to the task that opened it"),
        ("store S {\n Int n\n action go() {\n use f = try fs.create(\"a\")\n try f.write(\"b\")\n }\n}", "cannot be undone"),
        ("use f = try fs.open(\"a\")\nprint(\"{f}\")", "cannot be written as text"),
    ]);
}

#[test]
fn no_sample_uses_what_is_not_supported() {
    for entry in std::fs::read_dir(format!("{}/../samples", env!("CARGO_MANIFEST_DIR"))).unwrap() {
        let path = entry.unwrap().path();
        // Programs of several files are in `modules.rs`.
        if path.is_dir() {
            continue;
        }
        let report = invar::check(&std::fs::read_to_string(&path).unwrap());
        assert_eq!(report.errors, [], "in {}", path.display());
        assert!(report.skipped.is_empty(), "{} in {}", report.skipped.join(", "), path.display());
    }
}

#[test]
fn variables_and_constants() {
    accepts(&[
        "Int count\ncount += 1\nprint(\"{count}\")",
        "Float x = 5\nprint(\"{x + 1}\")",
        "Int? a\na = 3\nprint(\"{a + 1}\")",
        "var! (a, b) = (1, \"x\")\nprint(\"{a}{b}\")",
        "_ = 5",
        "Map<String, Int> m\nm[\"a\"] = 1\nprint(\"{m}\")",
        "Int x = 1\nfunc f() { }\nf()\nprint(\"{x}\")",
    ]);
    rejects(&[
        ("Int x = \"a\"\nprint(\"{x}\")", "expected `Int`, found `String`"),
        ("Int! x = 1\nx = 2\nprint(\"{x}\")", "`x` is a constant"),
        ("func f(Int a) {\n a = 2\n print(\"{a}\")\n}", "is a parameter"),
        ("for a in [1] {\n a = 2\n print(\"{a}\")\n}", "for var a"),
        ("total = 5", "no variable named `total`"),
        ("Int x = 5", "`x` is never used"),
        ("Int x = 5\nx = 6", "`x` is never used"),
        ("Int x = 5\nif true { Int x = 6 }\nprint(\"{x}\")", "already exists"),
        ("var x = none\nprint(\"{x}\")", "does not say what type"),
        ("print(\"{nme}\")", "nothing named `nme`"),
        ("Int count = 1\nprint(\"{cuont}{count}\")", "did you mean `count`"),
        ("Strin x = \"a\"\nprint(\"{x}\")", "did you mean `String`"),
        ("enum E { A }\nE e\nprint(\"{e}\")", "has no default"),
        ("Int32 x = 3_000_000_000\nprint(\"{x}\")", "does not fit in `Int32`"),
        ("UInt8 x = -1\nprint(\"{x}\")", "does not fit in `UInt8`"),
        ("Int x = 1\nfunc f() { print(\"{x}\") }\nf()\nprint(\"{x}\")", "not visible in functions"),
    ]);
    accepts(&["Int x = -9_223_372_036_854_775_808\nprint(\"{x}\")"]);
}

#[test]
fn a_missing_value_must_be_handled() {
    accepts(&[
        "Int?! x = Int.parse(\"1\")\nif x != none { print(\"{x + 1}\") }",
        "void f(Int? x) {\n if x == none { return }\n print(\"{x + 1}\")\n}",
        "void f(Int? x) { if x != none and x > 1 { print(\"\") } }",
        "Bool f(Int? x) => x == none or x > 1",
        "Int f(Int? x) => x ?? 0",
        "Int f(Int? x) {\n Int! y = x ?? return 0\n return y\n}",
        "Int f(Int? x) => match x {\n none => 0\n n => n + 1\n}",
        "Int f(String[] a) => a.first?.length ?? 0",
        "void f(Int? x) {\n Int? y = x\n while y != none { y = none }\n}",
    ]);
    rejects(&[
        ("Int f(Int? x) => x", "it may be `none`"),
        ("Int f(Int? x) => x + 1", "may be `none`"),
        ("Bool f(Int? x) => x > 1", "may be `none`"),
        ("Int f(String? x) => x.length", "`?.length`"),
        ("Int? f(String? x) => x?.length + 1", "may be `none`"),
        ("Bool f(Int x) => x == none", "never `none`"),
        ("Int f(Int x) => x ?? 0", "does nothing"),
        ("Int f() => none", "can be `none`"),
        ("Int f(Int[] a) => a.first", "it may be `none`"),
        ("Int f(Map<String, Int> m) => m[\"a\"]", "it may be `none`"),
        ("void f(Map<String, Int> m) {\n Map<String, Int> n = m\n n[\"a\"] += 1\n}", "may be `none`"),
        ("Int?[] x = []\nprint(\"{x}\")", "cannot hold optional"),
        ("func f(String[][] a) => a.map(x => x.first)", "cannot be optional"),
    ]);
}

#[test]
fn a_condition_can_name_a_value() {
    accepts(&[
        "Int f(Int[] a) => if var! x = a.first { x + 1 } else { 0 }",
        "Int f(Int[] a, Int[] b) => if var! x = a.first { x } else if var! x = b.first { x } else { 0 }",
        "entity E(Int? n) {\n Int f() {\n if var! x = n { return x }\n return 0\n }\n}",
        "func f(String path) {\n use file = try fs.open(path)\n while var! line = try file.read_line() { print(line) }\n}",
        // The block may never run, so the code after it does.
        "Int f(Int[] a) {\n while var! x = a.first { return x }\n return 0\n}",
        "Int f(Int[] a) {\n if var! x = a.first { return x } else { return 0 }\n}",
    ]);
    rejects(&[
        ("if var! x = 5 { print(\"{x}\") }", "this `Int` is never `none`"),
        ("if var! x = none { print(\"{x}\") }", "always `none`"),
        ("void f(Int? a) { if var! x = a { } }", "`x` is never used"),
        ("void f(Int? a) {\n if var! x = a { print(\"{x}\") } else { print(\"{x}\") }\n}", "`x`"),
        ("void f(Int? a) {\n if var! x = a { print(\"{x}\") }\n print(\"{x}\")\n}", "3: "),
        ("void f(Int? a) { if var! a = a { print(\"{a}\") } }", "already exists"),
        ("void f(Int? a) {\n if var! x = a {\n x = x + 1\n }\n}", "constant"),
        ("Int f(Int[] a) {\n while var! x = a.first { return x }\n}", "not every path returns"),
        ("void f(File g) { while var! x = g.read_line() { print(x) } }", "can fail"),
    ]);
}

#[test]
fn closures_can_state_their_types() {
    accepts(&[
        "var! double = (Int x) => x * 2\nprint(\"{double(2)}\")",
        "(Int, Int) => Int f() => (Int a, Int b) => a + b",
        "Int[] f(String[] a) => a.map((String s) => s.length)",
        "Decimal f(Int[] a) => a.fold(0, (Decimal sum, Int x) => sum + x.to_decimal())",
        "T[] f<T>(T[] a) {\n var! same_one = (T x) => x\n return a.map(same_one)\n}",
        "var! f = (Int? x, Map<String, Int> m) => (x ?? 0) + m.length\nprint(\"{f(none, [:])}\")",
    ]);
    rejects(&[
        ("Int[] f(Int[] a) => a.map((String x) => x.length)", "this parameter is `Int` here, not `String`"),
        ("var! f = (Int x) => x\nprint(\"{f(\"a\")}\")", "expected `Int`"),
        ("var! f = (Oops _x) => 1\nprint(\"{f(1)}\")", "no type named `Oops`"),
        ("var! f = x => x\nprint(\"{f(1)}\")", "as in `(Int x) => ...`"),
        ("Int[] f(Int[] a) => a.map((Int x, Int y) => x + y)", "takes 2 values, but 1 is expected"),
    ]);
}

#[test]
fn list_methods_have_types() {
    accepts(&[
        "Int[] f(Int[][] a) => a.flat_map(x => x)",
        "(Int, String)[] f(Int[] a, String[] b) => a.zip(b)",
        "String? f(String[] a) => a.min_by(s => s.length) ?? a.max_by(s => s)",
        "Int f(Int[] a) => a.count(x => x > 1)",
        // A literal takes its type from the result.
        "Decimal f(Int[] a) => a.fold(0, (sum, x) => sum + x.to_decimal())",
        "Int[] f(Int[] a) => a.fold([], (all, x) => [x] + all)",
        "T f<T>(T a) => a\nFloat! x = f(1)\nprint(\"{x} {f(2) + 1}\")",
        "Int f(String[] a) => a.fold(0, (sum, s) => sum + s.length)",
        "Int[] f(Int[] a) => a.fold<Int[]>([], (all, x) => [x] + all)",
        "func f(String[] a) => try a.flat_map(p => [try fs.read_text(p)])",
    ]);
    rejects(&[
        ("Int[] f(Int[] a) => a.flat_map(x => x)", "expected `(Int) => Int[]`, found `(Int) => Int`"),
        ("data P(Int x)\nP? f(P[] a) => a.min_by(p => p)", "has no order"),
        ("Int f(Int[] a) => a.count(x => x)", "Bool"),
        ("T f<T>(T a) => a\nString! x = f(1)\nprint(x)", "expected `String`, found `Int`"),
        ("String f(Int[] a) => a.fold(\"\", (_s, x) => x)", "String"),
        ("Int? f(Int[] a) => a.max_by(x => x) + 1", "may be `none`"),
    ]);
}

#[test]
fn ranges_and_parts_of_lists() {
    accepts(&[
        "Int f(Int n) {\n Int total\n for i in 0..<n + 1 { total += i }\n for i in (1..=10).reverse().step(n) { total += i }\n return total\n}",
        "pure Int[] f(Int[] a) => a[1..] + a[..<2] + a[..=0] + a[1..<a.length - 1]",
        "Bool f(Int n) => match n {\n -5..=5 => true\n 6..<9 => false\n _ => true\n}",
        "Bool f(Decimal n) => match n {\n 0..=0.5 => true\n _ => false\n}",
        "Bool f(Int? n) => match n {\n 1..=5 => true\n none => false\n _ => true\n}",
        "var! r = 0..<3\nfor i in r { print(\"{i}\") }",
    ]);
    rejects(&[
        ("for i in 0..<\"a\" { print(\"{i}\") }", "expected `Int`"),
        ("for var i in 0..<3 { i = 1 }", "cannot be changed"),
        ("for i in 0..<3 {\n i = i + 1\n}", "constant in this loop"),
        ("print(\"{0..<3}\")", "cannot be written as text"),
        ("print(\"{(0..<3) == (0..<3)}\")", "cannot be compared"),
        ("void f(Range _r) {}", "no type named `Range`"),
        ("print(\"abc\"[0..<2])", "only a list can be cut"),
        ("Int[] a = [1]\na[0..] = [2]\nprint(\"{a}\")", "a part of a list cannot be assigned"),
        ("Int f(Int[] a) => a[1..]", "expected `Int`, found `Int[]`"),
        ("Int f(Int n) => match n {\n 1..=5 => 1\n}", "does not cover `_`"),
        ("Int f(Int n) => match n {\n 5..=1 => 1\n _ => 2\n}", "this range is empty"),
        ("Int f(Int n) => match n {\n 5..<5 => 1\n _ => 2\n}", "this range is empty"),
        ("Int f(Int n) => match n {\n 1..=5 => 1\n 1..=5 => 3\n _ => 2\n}", "already cover"),
    ]);
}

#[test]
fn patterns_open_data_and_lists() {
    let point = "data Point(Int x, Bool on)\n";
    for case in [
        "Int f(Point p) => match p {\n Point(x, true) => x\n Point(_, false) => 0\n}",
        "Int f(Point? p) => match p {\n none => 1\n Point(x, _) => x\n}",
        "Int f(Point[] a) {\n Int total\n for Point(x, _) in a { total += x }\n return total\n}",
        "void f() {\n Point[] a\n for var Point(x, _on) in a { x += 1 }\n}",
        "Int f(Point[] a) => match a {\n [] => 0\n [Point(x, _)] => x\n [Point(x, _), .., Point(y, _)] => x + y\n}",
    ] {
        accepts(&[&format!("{point}{case}")]);
    }
    accepts(&[
        "Int f(Int[] a) => match a {\n [] => 0\n [first, ..rest] => first + rest.length\n}",
        "Int f(Int[] a) => match a {\n [.., last] => last\n [] => 0\n}",
        "Int f(Bool[] a) => match a {\n [true, ..] => 1\n [.., false] => 2\n [false, .., true] => 3\n [] => 4\n}",
        "Int f(Int[]? a) => match a {\n none => 0\n [..] => 1\n}",
        "Int f(Int[][] a) => match a {\n [[x, ..], ..] => x\n [[], ..] => 1\n [] => 2\n}",
        "data A(Int n)\ndata B(Int n)\nvoid f(Int x) fails A | B {\n if x > 1 { fail A(x) }\n fail B(x)\n}\nf(1) catch e {\n match e {\n A(n) => print(\"{n}\")\n B b => print(\"{b.n}\")\n }\n}",
    ]);
    for (rest, expected) in [
        ("Int f(Point p) => match p {\n Point(x, true) => x\n}", "does not cover `Point(_, false)`"),
        ("Int f(Point p) => match p {\n Point(x) => x\n}", "`Point` has 2 fields, but this lists 1"),
        ("Int f(Int p) => match p {\n Point(x, _) => x\n _ => 1\n}", "this is `Int`, not `Point`"),
        ("Int f(Point p) => match p {\n Point(_, _) => 1\n _ => 1\n}", "already cover"),
        ("entity E(Int n)\nInt f(E e) => match e {\n E(n) => n\n _ => 1\n}", "not `data`"),
    ] {
        rejects(&[(&format!("{point}{rest}"), expected)]);
    }
    rejects(&[
        ("Int f(Int[] a) => match a {\n [] => 0\n [x] => x\n}", "does not cover `[_, _, ..]`"),
        ("Int f(Int[] a) => match a {\n [x, ..] => x\n}", "does not cover `[]`"),
        ("Int f(Int[] a) => match a {\n [] => 0\n [_, _, ..] => 1\n}", "does not cover `[_]`"),
        ("Int f(Bool[] a) => match a {\n [] => 0\n [true, ..] => 1\n}", "does not cover `[false, ..]`"),
        ("Int f(Int[] a) => match a {\n [..] => 0\n [_] => 1\n}", "already cover"),
        ("Int f(Int a) => match a {\n [] => 0\n _ => 1\n}", "this is `Int`, not a list"),
        ("void f(Int[][] a) {\n for [x, y] in a { print(\"{x}{y}\") }\n}", "does not cover `[]`"),
        ("void f() {\n Int[][] a\n for var [..all] in a { all = [] }\n}", "cannot be changed in place"),
    ]);
}

#[test]
fn type_parameters_stand_for_errors() {
    let each = "data A(Int n)\ndata B(Int n)\nInt a(Int n) fails A => if n > 1 { fail A(n) } else { n }\nInt b(Int n) fails B => if n > 1 { fail B(n) } else { n }\n\
                U[] each<T, U, E>(T[] items, (T) => U fails E work) fails E {\n U[] out = []\n for item in items { out += [try work(item)] }\n return out\n}\n\
                void both<E>(() => void fails E first, () => void fails E second) fails E {\n try first()\n try second()\n}\n";
    let with = |rest: &str| format!("{each}{rest}");
    for good in [
        "print(\"{each([1], x => x + 1)}\")",
        "Int[] f() fails A => try each([1], x => try a(x))",
        "Int[] f() fails A => try each([1], a)",
        "Int[] f() fails A | B => try each([1], x => try a(x) + try b(x))",
        "void f() fails A | B { try both(() => { _ = try a(1) }, () => { _ = try b(1) }) }",
        // Passed on from one function to another.
        "Int[] f<E>(Int[] items, (Int) => Int fails E work) fails E => try each(items, x => try work(x))",
        "Int[] f<E>(Int[] items, (Int) => Int fails E work) fails E => try each(items, work)",
        "T f<T, E>(() => T fails E work, T other) => work() catch other\nprint(\"{f(() => try a(5), 1)} {f(() => 2, 1)}\")",
        "Int f<E>(() => Int fails E | A work) fails E => work() catch e {\n match e {\n A(n) => n\n E other => fail other\n }\n}\nInt g() fails B => try f(() => try a(1) + try b(1))",
        "void raise<E>(E error) fails E { fail error }\nvoid f() fails A { try raise(A(1)) }",
        "print(\"{each<Int, String>([1], x => \"{x}\")}\")",
        "Int[] f() fails A => try each<Int, Int, A>([1], x => try a(x))",
        "func f() => try each([1], x => try a(x))\nInt[] g() fails A => try f()",
    ] {
        accepts(&[&with(good)]);
    }
    for (bad, expected) in [
        ("Int[] f() => each([1], x => try a(x))", "this can fail with `A`"),
        ("Int[] f() fails B => try each([1], x => try a(x))", "`A` cannot leave"),
        ("Int[] f() => try each([1], x => x)", "nothing here can fail"),
        ("Int[] f() fails A | B => try each<Int, Int, B>([1], x => try a(x))", "found `(Int) => Int fails A`"),
        ("void raise<E>(E error) fails E { fail error }\nvoid f() { try raise(5) }", "cannot be an error"),
        ("void f<T>(T x) fails A { fail x }", "`T` cannot be an error"),
        ("void f<E>(() => void fails E work) { try work() }", "`E` cannot leave"),
        ("void f<E>(sendable () => void fails E work) fails E {\n scope s { s.spawn(work) }\n}", "`E: Sendable`"),
    ] {
        rejects(&[(&with(bad), expected)]);
    }
}

const GENERIC: &str = "trait Describe {\n String describe()\n}\ndata Book(String title): Describe {\n String describe() => title\n}\n\
    data Page<T>(T[] items, Int total = 0) {\n T? first => items.first\n Bool has(Int n) => n < items.length\n Page<T> only(Int n) => self with { items: items.take(n) }\n\
    Page<U> change<U>((T) => U by) => Page(items.map(by), total: total)\n}\n\
    enum Tree<T: Ord> {\n Leaf\n Node(Tree<T> left, T value, Tree<T> right)\n Int size => match self {\n .Leaf => 0\n .Node(l, _, r) => l.size + 1 + r.size\n }\n}\n";

#[test]
fn types_with_type_parameters() {
    for good in [
        "Page<Book> page = Page([Book(\"a\")], total: 90)\nString? t = page.first?.title\nprint(\"{t}\")",
        "Int? f() => Page([1, 2]).first",
        "Page<Int> f() => Page([])",
        "Page<Describe> f() => Page([Book(\"a\")])",
        "String[] f() => Page([1]).change(n => \"{n}\").items",
        "Page<Int> f(Page<Int> p) => p with { total: 3 }",
        "var! p = Page<Int>([])\nprint(\"{p}\")",
        "T? f<T>(Page<T> p) => p.only(1).first\nInt? n = f(Page([1]))\nprint(\"{n}\")",
        "Bool f(Page<Int> a, Page<Int> b) => a == b",
        "Set<Page<Int>> f(Page<Int> a) => [a]",
        "Tree<Int> f() => .Node(.Leaf, 5, .Leaf)",
        "Tree<Int> f() => Tree.Leaf",
        "var! t = Tree.Node(.Leaf, 5, .Node(.Leaf, 6, .Leaf))\nprint(\"{t.size}\")",
        "Tree<T> put<T: Ord>(Tree<T> tree, T item) => match tree {\n .Leaf => .Node(.Leaf, item, .Leaf)\n .Node(l, v, r) if item < v => .Node(put(l, item), v, r)\n .Node(l, v, r) => .Node(l, v, put(r, item))\n}\n\
         print(\"{put(.Leaf, 5).size}\")",
        "Int f(Tree<Int> t) => match t {\n Tree.Leaf => 0\n Tree.Node(_, v, _) => v\n}",
        "Int f(Page<Int> p) => match p {\n Page([], _) => 0\n Page([x, ..], _) => x\n}",
        "data Bad<T>(T why)\nInt f(Int n) fails Bad<Int> => if n > 1 { fail Bad(n) } else { n }\nInt g() => f(1) catch e { e.why }",
        "data Job<E>(() => void fails E work) {\n void run() fails E { try work() }\n}\nvoid f(Job<IoError> j) fails IoError { try j.run() }",
        "scope s {\n var! p = Page([1])\n var! t = s.spawn(() => p.items.length)\n print(\"{t.join()}\")\n}",
        "test \"t\" for Page<Int> p, Tree<Int> t { assert p.items.length + t.size >= 0 }",
        "data Nest<T>(T item, Nest<T[]>? inner = none)\nBool f(Nest<Int> a) => a == a",
        "data Pair<A, B>(A a, B b)\nPair<B, A> swap<A, B>(Pair<A, B> p) => Pair(p.b, p.a)\nString f() => swap(swap(Pair(\"a\", 1))).a",
    ] {
        accepts(&[&format!("{GENERIC}{good}")]);
    }
    for (bad, expected) in [
        ("void f(Page _p) {}", "`Page` needs 1 type"),
        ("void f(Page<Int, Int> _p) {}", "`Page` needs 1 type"),
        ("void f(Page<Int?> _p) {}", "cannot hold optional"),
        ("void f(Book<Int> _p) {}", "does not take types"),
        ("var! b = Book<Int>(\"a\")\nprint(\"{b}\")", "does not take types"),
        ("void f(Tree<Book> _t) {}", "`Tree` needs `T: Ord`, but `Book` has no order"),
        ("var! t = Tree.Node(.Leaf, Book(\"a\"), .Leaf)\nprint(\"{t}\")", "`Book` has no order"),
        ("var! p = Page([])\nprint(\"{p}\")", "empty list is not clear"),
        ("var! t = Tree.Leaf\nprint(\"{t}\")", "type `T` of `Tree.Leaf` is not clear"),
        ("Page<Describe> f(Page<Book> p) => p", "expected `Page<Describe>`, found `Page<Book>`"),
        ("Page<Int> f() => Page([\"a\"])", "found `String`"),
        ("Int f(Page<Int> p) => p.frst ?? 1", "did you mean `first`"),
        ("Int f(Tree<Int> t) => match t {\n .Node(_, v, _) => v\n}", "does not cover `.Leaf`"),
        ("Int f(Page<Bool> p) => match p {\n Page([], _) => 0\n Page([true, ..], _) => 1\n}", "does not cover `Page([false, ..], _)`"),
        ("Bool f(Page<() => Int> a) => a == a", "cannot be compared"),
        ("void f(Page<Buffer<Int>> p) {\n scope s { s.spawn(() => p.items.length) }\n}", "`Buffer`"),
        ("store S {\n Page<() => Int>? p\n}\n_ = S.open(\"x\") catch return", "cannot be saved, because it holds a function"),
        ("store S {\n Page<Describe>? p\n}\n_ = S.open(\"x\") catch return", "`Describe` can be any type"),
        ("data Nest<T>(T item, Nest<T[]>? inner = none)\nstore S {\n Nest<Int>? p\n}\n_ = S.open(\"x\") catch return", "larger and larger types"),
        ("data Two<T, T>(T a)", "two type parameters named `T`"),
        ("data Twice<T>(T a) {\n T f<T>(T x) => x\n}", "already has a type parameter `T`"),
        ("data Bad<T>(T why)\nvoid f(Int n) fails Bad<Int> | Bad<String> {\n if n > 1 { fail Bad(n) }\n fail Bad(\"a\")\n}\n\
          f(1) catch e {\n match e {\n Bad<Int> b => print(\"{b.why}\")\n _ => print(\"\")\n }\n}", "cannot tell `Bad<Int>` and `Bad<String>` apart"),
    ] {
        rejects(&[(&format!("{GENERIC}{bad}"), expected)]);
    }
}

#[test]
fn extending_types_with_type_parameters() {
    for good in [
        "extend<T: Ord> T[] {\n T? largest => max_by(x => x)\n Bool tops(T x) => largest == x\n}\nprint(\"{[1, 2].largest} {[\"a\"].tops(\"b\")}\")",
        "extend<T> Page<T> {\n Int count_all() => items.length\n}\nprint(\"{Page([1]).count_all()}\")",
        "extend Page<Int> {\n Int sum() => items.sum()\n}\nextend Page<String> {\n String sum() => items.join(\"\")\n}\nprint(\"{Page([1]).sum()} {Page([\"a\"]).sum()}\")",
        "extend<T: Describe> T[]: Describe {\n String describe() => map(x => x.describe()).join(\", \")\n}\nDescribe d = [Book(\"a\")]\nprint(d.describe())\nprint([[Book(\"a\")]].describe())",
        "extend<T: Describe> Page<T>: Describe {\n String describe() => \"{items.map(x => x.describe())}\"\n}\nString f<T: Describe>(T x) => x.describe()\nprint(f(Page([Book(\"a\")])))",
        "extend<K: Hash, V> Map<K, V> {\n V[] pick(K[] all) => all.flat_map(k => values().take(if contains_key(k) { 1 } else { 0 }))\n}\nprint(\"{[\"a\": 1].pick([\"a\"])}\")",
        "extend<T> T[] {\n (T, U)[] with_each<U>(U other) => map(x => (x, other))\n}\nprint(\"{[1].with_each(\"a\")}\")",
    ] {
        accepts(&[&format!("{GENERIC}{good}")]);
    }
    for (bad, expected) in [
        ("extend<T: Ord> T[] {\n T? largest => max_by(x => x)\n}\nBook? f(Book[] b) => b.largest", "it needs `T: Ord`, and `T` is `Book` here"),
        ("extend<T> T {\n Int one() => 1\n}", "type parameter alone"),
        ("extend<T, U> T[] {\n Int one() => 1\n}", "`U` is not part of"),
        ("extend<T> T[] {\n Int one() => 1\n}\nextend Int[] {\n Int one() => 2\n}", "already has `one`"),
        ("extend<T> Page<T> {\n Int total() => 1\n}", "already"),
        ("extend Page<Int>: Describe {\n String describe() => \"\"\n}", "only some types of this kind"),
        ("extend<T: Describe> T[]: Describe {\n String describe() => \"\"\n}\nDescribe d = [1]\nprint(d.describe())", "expected `Describe`, found `Int[]`"),
    ] {
        rejects(&[(&format!("{GENERIC}{bad}"), expected)]);
    }
}

#[test]
fn traits_with_type_parameters() {
    let source = "trait Source<T> {\n T? at(Int n)\n T[] begin(Int n)\n}\n\
        data Ones(Int most): Source<Int> {\n Int? at(Int n) => if n < most { 1 } else { none }\n Int[] begin(Int _n) => []\n}\n\
        data Items<T>(T[] all): Source<T> {\n T? at(Int n) => all.get(n)\n T[] begin(Int n) => all.take(n)\n}\n";
    for good in [
        "Int? f(Source<Int> s) => s.at(0)\nprint(\"{f(Ones(1))} {f(Items([2]))}\")",
        "Source<Int>[] f() => [Ones(1), Items([1])]",
        "T? start<T>(Source<T> s) => s.at(0)\nInt? a = start(Ones(1))\nString? b = start(Items([\"a\"]))\nprint(\"{a} {b}\")",
        "T? start<T, S: Source<T>>(S s) => s.at(0)\nInt? a = start(Ones(1))\nprint(\"{a}\")",
        "T[] join<T>(Source<T> a, Source<T> b) => a.begin(1) + b.begin(1)\nInt[] a = join(Ones(1), Items([1]))\nprint(\"{a}\")",
        "data Twice<T, S: Source<T>>(S inner, T[] more): Source<T> {\n T? at(Int n) => inner.at(n / 2)\n T[] begin(Int n) => more.take(n)\n}\nInt? f() => Twice(Ones(3), [1]).at(1)",
        "extend<T> T[]: Source<T> {\n T? at(Int n) => get(n)\n T[] begin(Int n) => take(n)\n}\nSource<Int> s = [1, 2]\nprint(\"{s.at(1)}\")",
        "trait Work<E> {\n Int run() fails E\n}\ndata Read(String path): Work<IoError> {\n Int run() fails IoError => (try fs.read_text(path)).length\n}\nInt f<E>(Work<E> w) fails E => try w.run()\nInt g() fails IoError => try f(Read(\"a\"))",
        "trait Change<T> {\n U[] each<U>((T) => U by)\n}\ndata L(Int[] all): Change<Int> {\n U[] each<U>((Int) => U by) => all.map(by)\n}\nString[] f(Change<Int> c) => c.each(n => \"{n}\")",
    ] {
        accepts(&[&format!("{source}{good}")]);
    }
    for (bad, expected) in [
        ("void f(Source _s) {}", "`Source` needs 1 type"),
        ("String? f(Source<Int> s) => s.at(0)", "expected `String?`, found `Int?`"),
        ("Source<String> f() => Ones(1)", "expected `Source<String>`, found `Ones`"),
        ("T? start<T, S: Source<T>>(S s) => s.at(0)\nInt? a = start(5)\nprint(\"{a}\")", "`Int` is not `Source"),
        ("String f<S: Source<String>>(S s) => s.at(0) ?? \"\"\nprint(f(Ones(1)))", "needs `S: Source<String>`, but `Ones`"),
        ("data Bad(): Source<Int> {\n String? at(Int _n) => none\n Int[] begin(Int _n) => []\n}", "write `Int? at(Int n)`"),
        ("data Bad(): Source<Int> {\n Int? at(Int _n) => none\n}", "add `Int[] begin(Int n)`"),
        ("data Bad(): Source<Int>, Source<String> {\n Int? at(Int _n) => none\n Int[] begin(Int _n) => []\n}", "already has the trait as `Source<Int>`"),
    ] {
        let found = errors(&format!("{source}{bad}"));
        assert!(found.iter().any(|e| e.contains(expected)), "{bad}\nexpected: {expected}\nfound: {found:#?}");
    }
}

#[test]
fn entities_with_type_parameters() {
    let source = "entity Book(String title)\nentity Member(String name)\nentity Selection<T>(T[] items) {\n Int index\n T? kept\n T? current => items.get(index)\n\
        func next() {\n index += 1\n kept = current\n }\n void put(T item) { items = [item] }\n}\n\
        entity Loan<T>(T what, Shelf<T> shelf) {\n Int times\n action again() { times += 1 }\n}\n\
        entity Shelf<T>(String name) {\n many Loan<T> loans by shelf\n rule \"few\": loans.length < 3\n}\n\
        store S {\n table Book books\n table Shelf<Book> shelves\n table Loan<Book> loans\n table Loan<Int> numbers\n table Shelf<Int> others\n Selection<Int>? chosen\n\
        action fill() {\n Book! b = books.add(Book(\"a\"))\n var! s = shelves.add(Shelf<Book>(\"s\"))\n _ = loans.add(Loan(b, s))\n }\n}\n";
    for good in [
        "Selection<Int> s = Selection([1, 2])\ns.next()\ns.put(5)\nInt? n = s.current\nprint(\"{n} {s.index}\")",
        "var! s = Selection<String>([])\nprint(\"{s.items}\")",
        "T? pick<T>(Selection<T> s) {\n s.next()\n return s.current\n}\nString? t = pick(Selection([\"a\"]))\nprint(\"{t}\")",
        "Id<Selection<Int>> f(Selection<Int> s) => s.id",
        "Bool f(Selection<Int> a, Selection<Int> b) => a == b",
        "Int f(S s) => s.shelves.map(x => x.loans.length).sum()",
        "Book[] f(Shelf<Book> s) => s.loans.map(l => l.what)",
        "entity Turn<T>(T what) {\n T? last\n action turn(T item) { last = item }\n}\nTurn<Int> t = Turn(1)\ntry t.turn(2)\nprint(\"{t.last}\")",
        "trait Show {\n String show()\n}\nentity Box<T>(T item): Show {\n String show() => \"{items()}\"\n Int items() => 1\n}\nShow f() => Box(1)",
        "extend<T> Selection<T> {\n Int size => items.length\n}\nextend Selection<Int> {\n Int sum() => items.sum()\n}\nprint(\"{Selection([1]).size} {Selection([1]).sum()}\")",
        "entity Screen<T>(T[] all) {\n String text\n view {\n TextField(bind: text)\n row(all.length)\n }\n view row(Int n) { Text(\"{n}\") }\n}\ntry ui.run(\"T\", Screen([1]))",
        "entity Free<T>(T item)\nstore R {\n table Free<Int> all\n}\nvar! f = Free(\"a\")\nvar! r = R.in_memory()\nprint(\"{f.item} {r.all}\")".replace(" {r.all}", "{r.all.length}").as_str(),
    ] {
        accepts(&[&format!("{source}{good}")]);
    }
    for (bad, expected) in [
        ("void f(Selection _s) {}", "`Selection` needs 1 type"),
        ("String? f(Selection<Int> s) => s.current", "expected `String?`, found `Int?`"),
        ("void f(Selection<Int> s) { s.index = 1 }", "only `Selection` can change"),
        ("void f(Selection<Int> s) { s.put(\"a\") }", "expected `Int`"),
        ("Id<Selection<Int>> f(Selection<Book> s) => s.id", "found `Id<Selection<Book>>`"),
        ("Loan<Book> f(Book b, Shelf<Book> s) => Loan(b, s)", "can only be created in an action"),
        ("store R {\n table Loan<Book> more\n}", "`Loan<Book>` already has a table"),
        ("entity Bad(Int n) {\n many Loan<Book> loans by shelf\n}", "does not link to `Bad`"),
        ("store R {\n table Selection more\n}", "needs 1 type"),
        ("entity Free<T>(T item)\nstore R {\n table Free<Shelf<Int>> more\n}\n_ = R.open(\"a\") catch return", "`Shelf<Int>` is in no table of `R`"),
        ("entity Bad<T>() {\n T item\n}", "`T` has no default"),
        ("void f(Selection<Int> s) {\n scope c { c.spawn(() => s.index) }\n}", "belongs to the task that made it"),
    ] {
        rejects(&[(&format!("{source}{bad}"), expected)]);
    }
}

#[test]
fn list_functions_need_fitting_elements() {
    accepts(&[
        "T? f<T: Ord>(T[] a) => a.sort().first",
        "T? f<T: Ord>(T[] a) => max(a.min() ?? return none, a.max() ?? return none)",
        "Map<String, Int> f((String, Int)[] a) => a.to_map()",
        "Float f(Float x) => max(0, x) + clamp(x, 0, 1)",
        "pure Int f(Int[] a) => a.sum_by(x => x) + abs(a.length)",
    ]);
    rejects(&[
        ("data P(Int x)\nP[] f(P[] a) => a.sort()", "`sort` does not work on `P[]`"),
        ("Int[] f(Int[] a) => a.flatten()", "`flatten` does not work on `Int[]`"),
        ("func f(Int[] a) => a.unzip()", "`unzip` does not work on `Int[]`"),
        ("func f((Float, Int)[] a) => a.to_map()", "cannot be a key"),
        ("func f(Float[] a) => a.unique()", "`unique` does not work on `Float[]`"),
        ("func f(Int[] a) => a.sum_by(x => \"{x}\")", "works on numbers, and this is `String`"),
        ("func f(String a) => abs(a)", "works on numbers, and this is `String`"),
        ("data P(Int x)\nP f(P a) => max(a, a)", "has no order"),
        ("Int f(Int a) => max(a, \"b\")", "expected `Int`"),
        ("Int f(Int[] a) => a.max()", "may be `none`"),
    ]);
}

#[test]
fn types_get_an_order() {
    accepts(&[
        "data V(Int a, String b): Ord\nBool f(V x, V y) => x < y\nV? g(V[] all) => all.sort().first ?? all.max()",
        "enum S: Ord {\n Low\n High(Int n)\n}\nS f(S a) => max(a, .Low)",
        "data P(Int a, Bool b): Ord {\n Order compare(P other) => compare(a, other.a)\n}",
        "data Pair<A: Ord, B: Ord>(A a, B b): Ord\nBool f(Pair<Int, String> x, Pair<Int, String> y) => x <= y",
        "enum Tree<T: Ord>: Ord {\n Leaf\n Node(Tree<T> left, T value)\n}\nBool f(Tree<Tree<Int>> a) => a > .Leaf",
        "String[] f((String, Int)[] a) => a.sort_by(p => match p { (s, n) => (n, s) }).map(_p => \"\")",
        "Bool f((Int, String) a, (Int, String) b) => a < b",
        "type Level = distinct Int\nextend Level: Ord { }\nBool f(Level a, Level b) => a < b",
        "Int[] f(Int[] a) => a.sort_with((x, y) => compare(y % 2, x % 2).then(compare(x, y)).reverse())",
        "Order f() => .Less\nInt g(Order o) => match o {\n .Less => 1\n .Equal => 2\n .Greater => 3\n}",
        // A program can have its own `Order`, and the library still means the built-in one.
        "entity Order(Int n)\nInt[] f(Int[] a) => a.sort_with((x, y) => compare(x, y))\nOrder g() => Order(1)",
        "data M(Int n): Combine {\n M combine(M other) => M(n + other.n)\n}\nM? f(M[] a) => a.combine_all()\nT join<T: Combine>(T a, T b) => a.combine(b)\nM g() => join(M(1), M(2))",
        "data Box<T: Combine>(T item): Combine {\n Box<T> combine(Box<T> other) => Box(item.combine(other.item))\n}",
    ]);
    rejects(&[
        ("data V(Int a)\nBool f(V x, V y) => x < y", "give it one with `: Ord`"),
        ("data V(Int a, Bool b): Ord", "because `Bool` in it has none"),
        ("data V(Int a, () => Int b): Ord {\n Order compare(V other) => compare(a, other.a)\n}", "cannot be compared"),
        ("data V(Int a): Ord {\n Int compare(V other) => a - other.a\n}", "write `Order compare(V other)`"),
        ("data V(Int a): Ord {\n Order compare(V _other) {\n print(\"\")\n return .Less\n }\n}", "`compare` must be pure"),
        ("entity E(Int a): Ord", "cannot be given an order"),
        ("extend Int[]: Ord { }", "cannot be given an order"),
        ("data Pair<A>(A a): Ord", "because `A` in it has none"),
        ("data M(Int n): Combine", "add `M combine(M other)`"),
        ("data M(Int n)\nM? f(M[] a) => a.combine_all()", "`combine_all` does not work on `M[]`"),
        ("Int[] f(Int[] a) => a.sort_with((x, y) => x < y)", "Order"),
    ]);
}

#[test]
fn results_and_joined_functions() {
    let start = "data A(Int n)\ndata B(Int n)\nInt a(Int n) fails A => if n > 1 { fail A(n) } else { n }\nInt b(Int n) fails B => if n > 1 { fail B(n) } else { n }\n";
    for good in [
        "Result<Int, A> f() => attempt(() => try a(1))",
        "Result<Int, A | B> f() => attempt(() => try a(1) + try b(1))\nResult<Int, B | A> g() => f()",
        // Fewer errors than expected.
        "Result<Int, A | B> f() => attempt(() => try a(1))",
        "Result<Int, A | B> f() => attempt(() => 1)",
        "Int f(Result<Int, A | B> r) fails A | B => try r.get()",
        "Int f() => attempt(() => 1).get()",
        "Int f(Result<Int, A> r) => match r {\n .Ok(n) => n\n .Failed(e) => e.n\n}",
        "Int f(Result<Int, A | B> r) => match r {\n .Ok(n) => n\n .Failed(A(n)) => n\n .Failed(B(n)) => -n\n}",
        "Result<String, B> f(Result<Int, A> r) => r.map(n => \"{n}\").map_error(e => B(e.n))",
        "Result<Int, A> f() => .Ok(1)\nResult<Int, A> g() => .Failed(A(1))",
        "Result<Int[], A[]> f(Int[] all) => all.validate(a)",
        "T f<T, E>(() => T fails E work) fails E => try attempt(work).get()",
        "Result<Int, A>[] f(Int[] all) => all.map(n => attempt(() => try a(n)))",
        // The program's own type wins.
        "data Result(Int n)\nResult f() => Result(1)\nvar! r = attempt(() => 1)\nprint(\"{r}\")",
        "data Job<E>(() => void fails E work)\nvoid f(Job<A | B> _j) {}",
        "String text(Int n) => \"{n}\"\nString[] f(Int[] all) fails A => try all.map(a.then(text))",
        "var! f = a.then(b).then(x => \"{x}\")\nString g() fails A | B => try a.then(b).then(x => \"{x}\")(1)\nprint(f(1) catch \"\")",
        "Int add(Int x, Int y) => x + y\nInt[] f(Int[] all) => all.map(add.partial(5))",
        "void hello() { print(\"\") }\nvar! f = hello.then(() => 5)\nprint(\"{f()}\")",
    ] {
        accepts(&[&format!("{start}{good}")]);
    }
    for (bad, expected) in [
        ("Result<Int, A> f() => attempt(() => try a(1) + try b(1))", "expected `Result<Int, A>`, found `Result<Int, A | B>`"),
        ("Int f(Result<Int, A> r) => r.get()", "this can fail with `A`"),
        ("Int f(Result<Int, A> r) => match r {\n .Ok(n) => n\n}", "does not cover `.Failed(_)`"),
        ("Int[] f(Int[] all) => try all.validate(a).get()", "`get` would fail with `A[]`"),
        ("func f(Int[] all) => all.validate(n => try a(n) + try b(n))", "gather them in an enum"),
        ("data Page<T>(T x)\nvoid f(Page<A | B> _p) {}", "stands for one type"),
        ("void f(Map<Int, A | B> _p) {}", "only one type can be here"),
        ("void f(Result<Int, Int | A> _p) {}", "`Int` cannot be an error"),
        ("func f() => a.then(5)", "`then` needs a function"),
        ("String text(String s) => s\nfunc f() => a.then(text)", "takes `String`, but the one before gives `Int`"),
        ("func f() => a.partial(\"x\")", "expected `Int`"),
        ("func f() => a.partial(1).partial(2)", "takes no values"),
        ("Int f() => a.then(x => x)(1)", "this can fail with `A`"),
        ("store S {\n Result<Int, A | B>? r\n}\n_ = S.open(\"x\") catch return", "which of several errors"),
    ] {
        rejects(&[(&format!("{start}{bad}"), expected)]);
    }
}

#[test]
fn iterates_are_used_up() {
    let used = "goes over an `Iterate` that other code can use too";
    accepts(&[
        "pure Int[] f(Int[] a) => a.iterate().map(x => x + 1).filter(x => x > 2).to_list()",
        "pure Int f(Int[] a) {\n Int n\n for x in a.iterate().take(2) { n += x }\n return n\n}",
        "pure Int? f(Int[] a) {\n var! s = a.iterate()\n var! t = s.map(x => x)\n _ = t.next()\n return s.next()\n}",
        "pure Iterate<Int> f(Int[] a) => a.iterate().map(x => x + 1)",
        "Int f(Iterate<Int> a) fails IoError => try a.fold(0, (n, x) => n + (try fs.read_text(\"{x}\")).length)",
        "data Iterate(Int n)\nIterate f() => Iterate(1)",
    ]);
    rejects(&[
        ("pure Int[] f(Iterate<Int> a) => a.to_list()", used),
        ("pure Int[] f(Iterate<Int> a) => a.map(x => x).to_list()", used),
        ("pure Int f(Iterate<Int> a) {\n var! b = a.map(x => x)\n Int n\n for x in b { n += x }\n return n\n}", used),
        ("pure Int[] f(Iterate<Int> a) => [1].iterate().zip(a).map(x => match x { (b, _) => b }).to_list()", used),
        ("pure Iterate<Int> f(Int[] a) {\n var! s = a.iterate()\n _ = s.next()\n return s\n}", used),
        ("Int[] f(String[] a) => a.iterate().map(p => (try fs.read_text(p)).length).to_list()", "found `(String) => Int fails IoError`"),
        ("entity E(): Iterate<Int> {\n String? next() => none\n}", "write `Int? next()`"),
        ("entity E(): Iterate<Int> {\n Int? next() fails IoError => none\n}\nfunc f(E e) { for x in e { print(\"{x}\") } }", "write `try` before it"),
        ("entity E(): Iterate<Int> {\n Int? next() fails IoError => none\n}\nIterate<Int> f(E e) => e", "expected `Iterate<Int>`, found `E`"),
        ("entity E(): Iterate<Int> {\n Int? next() => none\n}\nfunc f(E e) { for x in try e { print(\"{x}\") } }", "nothing here can fail"),
        ("for var x in [1].iterate() { x = 2 }", "cannot be changed there"),
        ("scope s {\n var! i = [1].iterate()\n var! t = s.spawn(() => i.next())\n print(\"{t.join()}\")\n}", "parallel task"),
    ]);
}

#[test]
fn nested_with_and_memo() {
    let start = "data City(String name)\ndata Address(City city, City? old)\ndata Person(String name, Address address)\n";
    for (bad, expected) in [
        ("Person f(Person p) => p with { address.city.nam: \"a\" }", "`City` has no `nam`"),
        ("Person f(Person p) => p with { address.city.name: 1 }", "expected `String`"),
        ("Person f(Person p) => p with { address.old.name: \"a\" }", "it may be `none`"),
        ("Person f(Person p) => p with { name.length: 1 }", "cannot change a part of it"),
        ("Person f(Person p) => p with { address.city.name: \"a\", address.city.name: \"b\" }", "`address.city.name` is given twice"),
        ("Person f(Person p, Address a) => p with { address: a, address.city.name: \"b\" }", "`address` and `address.city.name` are both given"),
        ("memo Int f(Int x) {\n print(\"\")\n return x\n}", "`f` must be pure"),
        ("memo Int f(Float _x) => 1", "`_x` is `Float`, which cannot be a key"),
        ("entity E(Int n)\nmemo Int f(E e) => e.n", "`e` is or holds an entity"),
        ("entity E(Int n)\ndata D(E e)\nmemo Int f(D[] d) => d.length", "`d` is or holds an entity"),
        ("entity E(Int n) {\n memo Int f(Int x) => x + n\n}", "the value that this belongs to"),
    ] {
        rejects(&[(&format!("{start}{bad}"), expected)]);
    }
    let (_, errors) = invar::parse("memo(most: 0) Int f(Int x) => x");
    assert!(errors[0].message.contains("at least 1"), "{errors:?}");
}

#[test]
fn collections_of_the_library() {
    accepts(&[
        "SortedMap<String, Int> f() => [\"a\": 1]\nDeque<Int> g() => []\nInt? h(SortedMap<String, Int> m) => m[\"a\"]",
        "Bool f(SortedSet<Int> a, SortedSet<Int> b) => a == b",
        "Set<Deque<Int>> f(Deque<Int> a) => [a]",
        "pure Int[] f(SortedSet<Int> a) => a.iterate().map(x => x + 1).to_list()",
        "data Deque(Int n)\nDeque f() => Deque(1)",
        "extend<T> Deque<T> {\n Int twice => length * 2\n}\nInt f(Deque<Int> d) => d.twice",
        "entity E {\n Deque<Int> d\n SortedMap<Int, Int> m\n}\nE! e = E()\nprint(\"{e.d}\")",
    ]);
    rejects(&[
        ("data P(Int x)\nvoid f(SortedSet<P> _s) {}", "`SortedSet` needs `T: Ord`, but `P` has no order"),
        ("void f(HashMap<Float, Int> _s) {}", "`HashMap` needs `K: Hash`, but `Float` cannot be a key"),
        ("Deque<Int> f() => [\"a\"]", "expected `Int`"),
        ("Map<Int, Int> f(SortedMap<Int, Int> m) => m", "expected `Map<Int, Int>`, found `SortedMap<Int, Int>`"),
        ("void f(SortedMap<Int, Int> m) { for x in m { print(\"{x}\") } }", "use `.entries()`"),
        ("void f() {\n Deque<Int> d\n for var x in d { x = x + 1 }\n}", "cannot be changed in place"),
        ("Deque<Int> f(Deque<Int> a) => a + a", "`+` does not work with"),
        ("void f(Deque _d) {}", "`Deque` needs 1 type"),
        ("trait A {\n Int a()\n}\nextend<K: Hash, V> HashMap<K, V>: A {\n Int a() => 1\n}", "give the trait to `Map`"),
        ("var! d = Deque()\nprint(\"{d}\")", "type `T` of `Deque` is not clear"),
    ]);
}

#[test]
fn smaller_collections_are_checked() {
    accepts(&["BitSet f(BitSet a, BitSet b) => a + b - [1]", "Bag<Int> f() => [1, 1]", "entity E {\n MultiMap<Int, Int> m\n Bag<Int> b\n BiMap<Int, Int> i\n BitSet s\n}"]);
    rejects(&[
        ("BitSet f() => [\"a\"]", "expected `Int`"),
        ("void f(BitSet<Int> _s) {}", "does not take types"),
        ("void f(MultiMap<Int, Int> m) { for x in m { print(\"{x}\") } }", "use `.entries()`"),
        ("void f(Grid<Int> g) { for x in g { print(\"{x}\") } }", "`.to_list()`"),
        ("void f() {\n Grid<Int> g\n print(\"{g}\")\n}", "has no default"),
        ("void f(BiMap<Int, Float> _m) {}", "`BiMap` needs `V: Hash`"),
        ("Int? f(MultiMap<Int, Int> m) => m[1]", "has no elements"),
        ("Grid<Int> f() => Grid(1, 2)", "still needs"),
    ]);
}

#[test]
fn traits_with_bodies_and_operators() {
    rejects(&[
        ("trait A {\n Int x() => 1\n}\ntrait B {\n Int x() => 2\n}\ndata P(Int n): A, B", "`P` gets `x` from both `B` and `A`"),
        ("trait A {\n Int x() => \"a\"\n}", "expected `Int`"),
        ("trait A {\n Int x() => y()\n}", "nothing named `y`"),
        ("trait A {\n Int a()\n Int b() => a()\n}\ndata P(Int n): A", "`P` has no `a`"),
        ("trait A {\n pure Int x() {\n print(\"\")\n return 1\n }\n}", "must be pure"),
        ("trait A {\n Int x() => 1\n}\npure Int f(A a) => a.x()", "does not mark `pure`"),
        ("data V(Int x)\nV f(V a) => a + a", "give `V` a `+` with `: Add`"),
        ("data V(Int x): Add {\n V add(V other) => other\n}\nV f(V a) => a + 1", "does not work with `V` and `Int`"),
        ("data V(Int x): Multiply<Int> {\n V multiply(Int by) => V(x * by)\n}\nV f(V a) => 3 * a", "the `V` comes first"),
        ("data V(Int x): Add {\n V add(V other) {\n print(\"\")\n return other\n }\n}", "`add` must be pure"),
        ("data V(Int x): Add {\n Int add(V _other) => 1\n}", "write `V add(V other)`"),
        ("data V(Int x): Multiply<Float>", "`V` has no `multiply`, which `Multiply<Float>` needs"),
        ("data V(Int x): Add<Int>", "does not take these types"),
        ("T f<T>(T a) => a + a", "does not work with `T` and `T`"),
    ]);
}

#[test]
fn numbers_of_any_type() {
    accepts(&["T f<T: Number>(T a, T b) => max(a, b) - min(a, 0)", "Bool f<T: Number>(T[] a) => a.sort() == a"]);
    rejects(&[
        ("T f<T: Number>(T x) => x / 2", "allows what all number types have"),
        ("T f<T: Number>(T x) => -x", "cannot be negated"),
        ("T f<T: Number>(T x) => x + 0.5", "does not work with `T` and `Float`"),
        ("T f<T>(T x) => x + x", "write `T: Number`"),
        ("T f<T: Number>(T x) => x\nString s = f(\"a\")\nprint(s)", "`String` is not a number"),
        ("Map<T, Int> f<T: Number>(T x) => [x: 1]", "cannot be"),
        ("trait S<T> {\n T start()\n}\ndata B<T: Number>(T x): S<T> {\n T start() => 0\n}", "stands for is not known here"),
        ("T zero<T: Number>(T[] _a) => 0\ntrait S<T> {\n T start()\n}\ndata B<T: Number>(T x): S<T> {\n T start() => zero([x])\n}", "stands for is not known here"),
        ("entity E<T: Number>(T x) {\n T y = 0\n}", "stands for is not known here"),
    ]);
    // Beside a value, the value says it.
    accepts(&["trait S<T> {\n T next()\n}\ndata B<T: Number>(T x): S<T> {\n T next() => x * 2 + 1\n}"]);
}

#[test]
fn pure_function_types() {
    accepts(&[
        "pure Int[] f(Int[] a) => g(a, x => x + 1)\npure Int[] g(Int[] a, (Int) => Int h) => a.map(h)",
        "void f(pure sendable (Int) => Int _g) {}\nf(x => x + 1)",
        "data R(pure (Int) => Int f)\npure Int g(R r) => r.f(1)",
        "trait A {\n pure Int a()\n}\nInt g(pure () => Int f) => f()\nInt h(A a) => g(a.a)",
        "pure Int g(pure (Int) => Int f) => f(1)\nInt h((Int) => Int f) => f(1)\nInt k(pure (Int) => Int f) => h(f) + g(f)",
    ]);
    rejects(&[
        ("Int t(pure (Int) => Int f) => f(1)\nInt g((Int) => Int f) => t(f)", "one that is `pure` is expected"),
        ("Int t(pure (Int) => Int f) => f(1)\nInt g((Int) => Int f) => t(x => f(x))", "uses the function in `f`"),
        ("Int t(pure (Int) => Int f) => f(1)\nvoid g() {\n var n = 0\n _ = t(x => {\n n += 1\n return x\n })\n print(\"{n}\")\n}", "changes `n`, which is outside it"),
        ("Int t(pure (Int) => Int f) => f(1)\nInt l(Int x) {\n print(\"\")\n return x\n}\nprint(\"{t(l)}\")", "`l` must be pure"),
        ("Int t(pure () => Int f) => f()\nInt g(Buffer<Int> b) => t(() => b[0])", "outside it and can change"),
        ("pure Int[] f(Int[] a) => g(a, x => {\n print(\"\")\n return x\n})\npure Int[] g(Int[] a, (Int) => Int h) => a.map(h)", "`f` must be pure"),
        ("entity E {\n Int n\n action a((Int) => Int f) { n = f(1) }\n}", "an action cannot take a function"),
        ("entity E {\n Int n\n action a() { n = 1 }\n}\nInt t(pure (E) => Int f, E e) => f(e)\nE! e = E()\n_ = t(x => {\n x.a() catch _e { }\n return 1\n}, e)", "must be pure"),
        ("void f(pure (Int, Int) _a) {}", "only functions are marked `pure`"),
    ]);
}

#[test]
fn rules_on_data() {
    let percent = "data Percent(Int value) {\n    rule \"between 0 and 100\": value >= 0 and value <= 100\n}\n";
    for (code, message) in [
        ("void f(Int n) { print(\"{Percent(n)}\") }", "can fail with `RuleBroken`"),
        ("Percent f(Percent p) => p with { value: 3 }", "can fail with `RuleBroken`"),
        ("data A(Percent p)\nA f(A a) => a with { p.value: 3 }", "can fail with `RuleBroken`"),
        ("print(\"{Percent(190)}\")", "this breaks the rule \"between 0 and 100\""),
        ("data A(Percent p = Percent(-1))\nprint(\"{A()}\")", "this breaks the rule"),
        ("const Int LIMIT = 60 * 60\nPercent[] a = [Percent(LIMIT)]\nprint(\"{a}\")", "this breaks the rule"),
        ("var p = Percent(1)\np.value = 2\nprint(\"{p}\")", "has rules, so its fields cannot be assigned"),
        ("data A(Percent p)\nvar a = A(Percent(1))\na.p.value = 2\nprint(\"{a}\")", "has rules, so its fields cannot be assigned"),
        ("var a = [Percent(1)]\nfor var Percent(v) in a { v = 2 }\nprint(\"{a}\")", "`for var` cannot change its fields"),
        ("extend Percent {\n rule \"x\": value > 1\n}", "a rule cannot be here"),
        ("enum E {\n A\n rule \"x\": true\n}", "a rule cannot be here"),
        ("entity E(Int n)\ndata A(E e) {\n rule \"x\": e.n > 0\n}", "reads only the value's own fields"),
        ("entity E(Int n) {\n Int m() => n\n}\ndata A(E e) {\n rule \"x\": e.m() > 0\n}", "reads only the value's own fields"),
        ("data A(Int n) {\n rule \"x\": l(n)\n}\nBool l(Int n) {\n print(\"\")\n return n > 0\n}", "must be pure"),
        ("data A(Int n) {\n rule \"x\": n\n}", "expected `Bool`"),
        ("data A(Int n) {\n rule \"x\": 10 / n > 1\n}\nprint(\"{A(0)}\")", "divides by zero"),
    ] {
        rejects(&[(&format!("{percent}{code}"), message)]);
    }
    accepts(&[
        &format!("{percent}data A(Percent p, Int n)\nA f(A a) => a with {{ n: 3 }}"),
        &format!("{percent}Percent f(Int n) fails RuleBroken => try Percent(n)"),
        &format!("{percent}void f() {{\n var p = Percent(1)\n p = Percent(2)\n print(\"{{p}}\")\n}}"),
    ]);
}

#[test]
fn functions_of_optionals() {
    accepts(&["Int? f(String? t) => t.map(x => x.length)", "Int? f(String? t) => t.map(x => Int.parse(x))", "pure Int? f(Int? t) => t.filter(x => x > 0).map(x => x + 1)", "Int g(Int x) => x\nInt? f(Int? t) => t.map(g)"]);
    rejects(&[
        ("Int? f(String? t) => t.map(x => x)", "expected `Int?`"),
        ("void f(Int? t) {\n _ = t.map(x => print(\"{x}\"))\n}", "gives something"),
        ("Int? f(Int? t) => t.filter(x => x)", "expected `Bool`"),
        ("Int? f(Int? t) => t.map(3)", "needs a function"),
        ("Int g(String x) => x.length\nInt? f(Int? t) => t.map(g)", "takes `Int`"),
        ("Int? f(Int? t) => t.map(x => try g(x))\nInt g(Int x) fails E {\n if x > 1 { fail E(1) }\n return x\n}\ndata E(Int n)", "can fail with `E`"),
    ]);
}

#[test]
fn constants_that_cannot_be_computed() {
    rejects(&[
        ("const Int BB = f()\nInt f() {\n while true { }\n return 1\n}", "`BB` takes too many steps"),
        ("const Int DD = half(0)\nInt half(Int n) => 10 / n", "this happened while the compiler computed `DD`"),
        ("const Int GG = GG + 1", "needs its own value"),
        ("const Int GG = deep(1)\nInt deep(Int n) => 1 + deep(n + 1)", "too"),
        ("assert 1 + 1 == 3", "the left side is 2"),
        ("const Int AA = f()\npub Int f() => 1", "mark `f` as `pure`"),
        ("const Int A = 1", "two letters"),
        ("const String TEXT = embed_text(\"a.txt\")", "cannot embed `a.txt`"),
        ("String t = embed_text(\"a.txt\")\nprint(t)", "works only in a module constant"),
        ("const String TEXT = embed_text(\"{1}\")", "needs the path of a file"),
    ]);
    accepts(&["const Int AA = f()\npub pure Int f() => 1"]);
    // Each of a circle is reported.
    let found = invar::check("const Int AA = BB\nconst Int BB = AA");
    assert!(found.errors.len() == 2 && found.errors.iter().all(|d| d.message.contains("needs its own value")), "{:?}", found.errors);
}

#[test]
fn after_and_lazy_are_checked() {
    let entity = |body: &str| "entity E(Int n) {\n action go(Int a) { n = a }\n @\n}\nstore S {\n table E all\n}".replace('@', body);
    for (body, message) in [
        ("after go() { print(\"\") }", "`go` has 1 parameter, and this has 0"),
        ("after went(a) { print(\"{a}\") }", "has no action `went`"),
        ("after go(b) { n = b }", "can only change in an action"),
        ("after go(b) { self.go(b) }", "can fail with"),
        ("after go(_b) { print(\"\") }\n after go(_b) { print(\"\") }", "there are two `after`"),
        ("lazy Int x = 3", "only a computed property can be `lazy`"),
        ("lazy Int f() => 3", "only a computed property can be `lazy`"),
        ("lazy Int x => \"a\"", "expected `Int`"),
        ("lazy Int x => s()\n}\nInt s() {\n print(\"\")\n return 1", "must be pure"),
    ] {
        rejects(&[(&entity(body), message)]);
    }
    rejects(&[("data D(Int n) {\n lazy Int y => n\n}", "only entities and stores have `lazy`"), ("store S {\n Int n\n}\nS! s = S.in_memory(after: 1)\nprint(\"{s.n}\")", "expected `Bool`")]);
    accepts(&[&entity("after go(b) { try go(b + 1) }\n lazy (Int, Int) x => (n, n)\n Int after\n Int lazy")]);
}

/// Ways to make a checked value disappear again. Each must be caught.
#[test]
fn checks_against_none_do_not_outlive_changes() {
    rejects(&[
        ("void f(Int? a) {\n Int? x = a\n if x != none {\n  x = none\n  print(\"{x + 1}\")\n }\n}", "may be `none`"),
        ("void f(Int? a) {\n Int? x = a\n if x == none { x = a }\n print(\"{x + 1}\")\n}", "may be `none`"),
        ("void f(Int? a) {\n Int? x = a\n if x == none { return }\n for i in [1, 2] {\n  print(\"{x + i}\")\n  x = none\n }\n}", "may be `none`"),
        ("void f(Int? a) {\n Int? x = a\n var! clear = () => { x = none }\n if x != none {\n  clear()\n  print(\"{x + 1}\")\n }\n}", "may be `none`"),
        ("func f(Int? a) {\n Int? x = a\n if x == none { return () => 0 }\n var! later = () => x + 1\n x = none\n return later\n}", "may be `none`"),
        ("void f(Int? x, Bool b) {\n if x != none or b { print(\"{x + 1}\") }\n}", "may be `none`"),
        ("void f(Int? a, Bool b) {\n Int? x = a\n if x == none { return }\n if b { x = none }\n print(\"{x + 1}\")\n}", "may be `none`"),
        ("void f(Int? x) {\n while x == none { break }\n print(\"{x + 1}\")\n}", "may be `none`"),
        ("void f(Int? a) {\n Int? x = a\n if x == none { return }\n _ = [1].map(i => {\n  x = none\n  return i\n })\n print(\"{x + 1}\")\n}", "may be `none`"),
    ]);
}

#[test]
fn errors_must_be_handled() {
    let load = "data Bad(Int n)\nInt load(Int n) fails Bad {\n if n > 3 { fail Bad(n) }\n return n\n}\n";
    let with = |rest: &str| format!("{load}{rest}");
    for good in [
        "print(\"{try load(1)}\")",
        "print(\"{load(1) catch 0}\")",
        "Int! x = load(1) catch e {\n print(\"{e.n}\")\n 0\n}\nprint(\"{x}\")",
        "for i in [1] {\n Int! x = load(i) catch continue\n print(\"{x}\")\n}",
        "func f() => try load(1)\nInt g() fails Bad => try f()",
        "Int[] f() fails Bad => try [1].map(n => try load(n))",
        "test \"t\" { assert load(5) fails Bad }",
        "func f(String p) {\n _ = try fs.read_text(p)\n return try load(1)\n}\nInt x = f(\"a\") catch e {\n match e {\n  IoError io => io.message.length\n  Bad b => b.n\n }\n}\nprint(\"{x}\")",
    ] {
        accepts(&[&with(good)]);
    }
    for (bad, expected) in [
        ("print(\"{load(1)}\")", "this can fail with `Bad`"),
        ("load(1)", "this can fail with `Bad`"),
        ("Int f() => try load(1)", "`Bad` cannot leave"),
        ("Int f() fails IoError => try load(1)", "add `| Bad`"),
        ("func f() => try load(1)\nInt g() => f()", "this can fail with `Bad`"),
        ("Int[] f() => [1].map(n => try load(n))", "this can fail with `Bad`"),
        ("Int f(Int a) => a\nprint(\"{try f(1)}\")", "nothing here can fail"),
        ("Int f(Int a) => a\nprint(\"{f(1) catch 0}\")", "nothing here can fail"),
        ("print(\"{load(1) catch \"x\"}\")", "expected `Int`, found `String`"),
        ("void f() { fail 5 }", "cannot be an error"),
        ("test \"t\" { assert load(5) fails IoError }", "never fails with `IoError`"),
        ("Int f((Int) => Int g) => g(1)\nprint(\"{f(n => try load(n))}\")", "fails Bad"),
        ("func f(String p) {\n _ = try fs.read_text(p)\n return try load(1)\n}\nInt x = f(\"a\") catch e {\n match e { Bad b => b.n }\n}\nprint(\"{x}\")", "does not cover `IoError e`"),
    ] {
        rejects(&[(&with(bad), expected)]);
    }
}

#[test]
fn functions() {
    accepts(&[
        "Int f(Int a, Int b = 2) => a + b\nprint(\"{f(1)}{f(b: 1, a: 2)}\")",
        "func f(Bool b) {\n if b { return 1 }\n return none\n}\nInt?! x = f(true)\nprint(\"{x}\")",
        "Int f(Int n) {\n if n < 2 { return n }\n return f(n - 1)\n}",
        "Int f() {\n while true { }\n}",
        "Int f(Bool b) => if b { 1 } else { 2 }",
    ]);
    rejects(&[
        ("Int f(Int a) => a\nprint(\"{f()}\")", "still needs `Int a`"),
        ("Int f(Int a) => a\nprint(\"{f(1, 2)}\")", "takes 1 value"),
        ("Int f(Int a) => a\nprint(\"{f(b: 1, a: 1)}\")", "no parameter `b`"),
        ("Int f(Bool b) {\n if b { return 1 }\n}", "not every path returns"),
        ("Int f() {\n while true { break }\n}", "not every path returns"),
        ("func f(Bool b) {\n if b { return 1 }\n return \"a\"\n}", "earlier `return` gives `Int`"),
        ("func f(Int n) {\n return f(n)\n}", "calls itself"),
        ("pub func f() { }", "states its result"),
        ("Int f(Int a) => 1", "`a` is never used"),
        ("Int f() => 1\nf()", "is not used"),
        ("Int f() => 1\nInt x = f\nprint(\"{x}\")", "add `()`"),
        ("void f() { }\nInt x = f()\nprint(\"{x}\")", "returns nothing"),
        ("void f() { return 1 }", "nothing can be returned"),
        ("void f() { break }", "only inside a loop"),
        ("for i in [1] {\n _ = [i].map(j => {\n  if j > 0 { break }\n  return j\n })\n}", "only inside a loop"),
        ("Int f(Bool b) => if b { 1 } else { \"a\" }", "expected `Int`"),
        ("Int x = if true { 1 }\nprint(\"{x}\")", "needs an `else`"),
        ("void f() { }\nvoid f() { }", "declared twice"),
        ("Int f(Int f) => f", "hide the function"),
        ("if 1 { }", "expected `Bool`"),
    ]);
}

#[test]
fn numbers_text_and_comparison() {
    accepts(&[
        "Bool f(Float x) => x > 0 and x == 1",
        "Float f(Int n) => n.to_float() * 1.5",
        "Bool f(Int a) => Int32.from(a) == 3",
    ]);
    rejects(&[
        ("Float f(Int a, Float b) => a + b", "to_float"),
        ("String f(String a) => a + \"b\"", "in one string"),
        ("Bool f(Int a, String b) => a == b", "cannot be compared"),
        ("type A = distinct Int\ntype B = distinct Int\nBool f(A a, B b) => a == b", "`A` and `B` cannot be compared"),
        ("type A = distinct Int\nA f(Int a) => a", "expected `A`"),
        ("data P(Int x)\nBool f(P a, P b) => a < b", "has no order"),
        ("Bool f(() => Int a, () => Int b) => a == b", "cannot be compared"),
        ("Float f(Float a) => a % 2", "`%` does not work"),
        ("Map<Float, Int> m\nprint(\"{m}\")", "cannot be the key"),
        ("Set<Float> s\nprint(\"{s}\")", "`Float` cannot be in a set"),
        ("Set<Int?> s\nprint(\"{s}\")", "a set cannot hold optional values"),
        ("Set s\nprint(\"{s}\")", "`Set` needs the type of its elements"),
        ("print(\"{[1.5].to_set()}\")", "`to_set` does not work on `Float[]`"),
        ("Set<Int> s = [1, \"a\"]\nprint(\"{s}\")", "String"),
        ("Set<Int> s\ns += 1\nprint(\"{s}\")", "put it in brackets, as in `+ [item]`"),
        ("Set<Int> s\ns.add(1)\nprint(\"{s}\")", "write `items += [item]`"),
        ("Set<Int> f(Set<Int> s, Int[] more) => s + more", "`.to_set()`"),
        ("Set<Int> s = [1]\nfor var x in s { x = 2 }\nprint(\"{s}\")", "cannot be changed in place"),
        ("Int f(Set<Int> s) => s[0]", "has no elements"),
        ("Int f(Int a) => a + [1]", "`+` does not work"),
    ]);
}

#[test]
fn data_and_enums() {
    let point = "data Point(Int x, Int y = 0) {\n Int sum => x + y\n Point moved(Int by) => self with { x: x + by }\n}\n";
    accepts(&[
        &format!("{point}var p = Point(1)\np.x = 5\nprint(\"{{p.moved(2).sum}}\")"),
        &format!("{point}var all = [Point(1), Point(2)]\nfor var p in all {{ p.y = 3 }}\nprint(\"{{all}}\")"),
    ]);
    for (rest, expected) in [
        ("print(\"{Point()}\")", "still needs `Int x`"),
        ("print(\"{Point(\"a\")}\")", "expected `Int`"),
        ("print(\"{Point(1).z}\")", "`Point` has no `z`"),
        ("var! p = Point(1)\np.x = 5\nprint(\"{p}\")", "`p` is a constant"),
        ("var p = Point(1)\np.sum = 5\nprint(\"{p}\")", "is computed"),
        ("print(\"{Point(1) with { z: 1 }}\")", "`Point` has no `z`"),
        ("print(\"{Point(1) with { x: \"a\" }}\")", "expected `Int`"),
        ("var! all = [Point(1)]\nfor var p in all { p.y = 3 }", "`all` is a constant"),
        ("print(\"{Point}\")", "is a type, not a value"),
    ] {
        rejects(&[(&format!("{point}{rest}"), expected)]);
    }
    rejects(&[
        ("data P(Int x, Int x)", "two fields named `x`"),
        ("data P(Int x) {\n void f() { x = 1 }\n}", "never changes"),
        ("data P(Int x) {\n Int f(Int x) => x\n}", "hide a member"),
        ("data P(Int x) {\n Int y = 2\n}", "only entities"),
        ("data P(Int x)\ndata P(Int y)", "already a type"),
        ("data Int(Int x)", "already a built-in type"),
        ("enum E { A, A }", "listed twice"),
        ("enum E { A }\nE e = .B\nprint(\"{e}\")", "no variant `B`"),
        ("var e = .B\nprint(\"{e}\")", "not clear here"),
    ]);
}

#[test]
fn match_covers_every_case() {
    let shape = "enum Shape {\n Circle(Float r)\n Rect(Float w, Bool filled)\n Dot\n}\n";
    accepts(&[
        &format!("{shape}Int f(Shape s) => match s {{\n .Circle(_) => 1\n .Rect(_, true) => 2\n .Rect(_, false) => 3\n .Dot => 4\n}}"),
        &format!("{shape}Int f(Shape? s) => match s {{\n none => 0\n .Dot => 1\n _ => 2\n}}"),
        "Int f(Bool a, Bool b) => match (a, b) {\n (true, _) => 1\n (_, true) => 2\n (false, false) => 3\n}",
        "Int f(Int n) => match n {\n 0 => 1\n -1 => 2\n n2 if n2 > 5 => 3\n _ => 4\n}",
    ]);
    for (rest, expected) in [
        ("Int f(Shape s) => match s {\n .Circle(_) => 1\n .Dot => 2\n}", "does not cover `.Rect(_, _)`"),
        ("Int f(Shape s) => match s {\n .Circle(_) => 1\n .Dot => 2\n .Rect(_, true) => 3\n}", "does not cover `.Rect(_, false)`"),
        ("Int f(Shape? s) => match s {\n .Circle(_) => 1\n .Dot => 2\n .Rect(_, _) => 3\n}", "does not cover `none`"),
        ("Int f(Shape s) => match s {\n _ => 1\n .Dot => 2\n}", "already cover"),
        ("Int f(Shape s) => match s {\n .Circle => 1\n _ => 2\n}", "has 1 field"),
        ("Int f(Shape s) => match s {\n .Circle(r) if r > 1 => 1\n .Rect(_, _) => 1\n .Dot => 2\n}", "does not cover `.Circle(_)`"),
    ] {
        rejects(&[(&format!("{shape}{rest}"), expected)]);
    }
    rejects(&[
        ("Int f(Int n) => match n {\n 0 => 1\n}", "does not cover `_`"),
        ("Int f(Bool b) => match b {\n true => 1\n}", "does not cover `false`"),
        ("Int f(Bool a, Bool b) => match (a, b) {\n (true, _) => 1\n (_, true) => 2\n}", "does not cover `(false, false)`"),
        ("Int f(Int n) => match n {\n 0 => 1\n 0 => 2\n _ => 3\n}", "already cover"),
        ("Int f(Int n) => match n {\n \"a\" => 1\n _ => 3\n}", "expected `Int`"),
    ]);
}

#[test]
fn collections_and_type_parameters() {
    accepts(&[
        "Map<Int, String[]> f(String[] a) => a.group_by(s => s.length)",
        // The `U` of `map` is not the one of `f`.
        "U[] f<T, U>(T[] a, (T) => U g) {\n U[]! all = a.map(x => g(x))\n return all.map(u => u)\n}\nprint(\"{f([1], n => n + 1)}\")",
        "Int f(Int[] a) => a.filter(x => x > 1).map(x => x * 2).sum()",
        "func f(Int[] a) {\n var! (big, small) = a.partition(x => x > 1)\n return big.length - small.length\n}",
        "T f<T>(T x) => x\nprint(\"{f(1) + 1}\")",
        "U[] change<T, U>(T[] items, (T) => U each) => items.map(each)\nprint(\"{change([1], n => \"{n}\")}\")",
        "T? biggest<T: Ord>(T[] a) => a.sort_by(x => x).last",
    ]);
    rejects(&[
        ("print(\"{[1, \"a\"]}\")", "ones before are `Int`"),
        ("var x = []\nprint(\"{x}\")", "empty list is not clear"),
        ("Int f(String[] a) => a.sum()", "does not work on `String[]`"),
        ("Bool f<T>(T a, T b) => a < b", "has no order"),
        ("Bool f<T>(T a, T b) => a == b", "cannot be compared"),
        ("data P(Int x)\nT f<T: Ord>(T x) => x\nprint(\"{f(P(1))}\")", "`P` has no order"),
        ("T f<T>(T a, T b) => if true { a } else { b }\nprint(\"{f(1, \"a\")}\")", "expected `Int`"),
        ("var x = try json.decode(\"1\")\nprint(\"{x}\")", "is not clear"),
        ("var f = x => x\nprint(\"{f(1)}\")", "parameters are not clear"),
        ("for x in 5 { print(\"{x}\") }", "cannot be looped over"),
        ("Int f(Int[] a) => a[\"x\"]", "expected `Int`"),
        ("Int f(Int[] a) => a.lenth", "did you mean `length`"),
    ]);
}

#[test]
fn traits_and_purity() {
    let named = "trait Named {\n String name()\n}\n";
    accepts(&[
        &format!("{named}data P(Int x): Named {{\n String name() => \"{{x}}\"\n}}\nString f<T: Named>(T a) => a.name()\nprint(f(P(1)))"),
        &format!("{named}extend Int: Named {{\n String name() => \"int\"\n}}\nNamed n = 5\nprint(n.name())"),
        "pub pure Int f(Int a) {\n Int total\n for i in [a] { total += i }\n return total\n}",
    ]);
    for (rest, expected) in [
        ("data P(Int x): Named", "has no `name`"),
        ("data P(Int x): Named {\n Int name() => x\n}", "does not match `Named`"),
        ("data P(Int x)\nNamed n = P(1)\nprint(n.name())", "expected `Named`"),
        ("data P(Int x)\nString f<T: Named>(T a) => a.name()\nprint(f(P(1)))", "is not `Named`"),
    ] {
        rejects(&[(&format!("{named}{rest}"), expected)]);
    }
    rejects(&[
        ("pure Int f() {\n print(\"a\")\n return 1\n}", "must be pure"),
        ("void g() { print(\"a\") }\nvoid h() { g() }\npure Int f() {\n h()\n return 1\n}", "calls `h`"),
        ("data P(Int x) {\n Int y => side()\n}\nInt side() {\n print(\"a\")\n return 1\n}", "computed property `y`"),
        ("extern \"C\" {\n Int32 abs(Int32 x)\n}\nInt32 f() => abs(1)", "unsafe"),
    ]);
}

/// Mutual recursion must not hide an effect.
#[test]
fn purity_is_found_through_recursion() {
    rejects(&[(
        "pure Int a(Int n) => if n > 0 { b(n - 1) } else { 0 }\nInt b(Int n) {\n print(\"x\")\n return a(n)\n}",
        "must be pure",
    )]);
}

#[test]
fn a_tuple_with_too_few_names_is_an_error() {
    rejects(&[("for (a, b) in [(1, 2, 3)] { print(\"{a}{b}\") }", "this is `(Int, Int, Int)`, not 2 values")]);
}

#[test]
fn damaged_code_does_not_crash_the_checker() {
    for entry in std::fs::read_dir(format!("{}/../samples", env!("CARGO_MANIFEST_DIR"))).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            continue;
        }
        let source = std::fs::read_to_string(path).unwrap();
        let (tokens, _) = invar::lexer::lex(&source);
        for pair in tokens.windows(2).step_by(2) {
            // Leave a word out, or write it twice.
            invar::check(&format!("{}{}", &source[..pair[0].span.start], &source[pair[0].span.end..]));
            invar::check(&format!("{}{}", &source[..pair[0].span.end], &source[pair[0].span.start..]));
        }
    }
}

// ---------------------------------------------------------------- Entities and stores

/// The invoicing sample without its window must be checked completely.
#[test]
fn the_invoicing_model_is_fully_checked() {
    let source = std::fs::read_to_string(format!("{}/../samples/12_invoicing_app.invar", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let mark = |name: &str| source.find(name).map(|i| source[..i].rfind("// ---").unwrap()).unwrap();
    let (window, tests) = (mark(" Window\n"), mark(" Tests\n"));
    let model = format!("{}{}", &source[..window], &source[tests..]);
    assert!(model.contains("action pay") && model.contains("fails StillReferenced") && !model.contains("view"));
    accepts(&[&model]);
    // Breaking it in small ways must be noticed.
    for (from, to, expected) in [
        ("balance == 0", "balance == none", "never `none`"),
        ("payments += [Payment(amount, on: today)]", "payments += [amount]", "expected `Payment`"),
        ("unit_price * quantity", "unit_price / quantity", "how many decimals"),
        ("try customers.remove(customer)", "customers.remove(customer)", "can fail with `StillReferenced`"),
        ("many Invoice invoices by customer", "many Invoice invoices by client", "no field `client`"),
        ("table Invoice invoices\n", "Invoice[] invoices\n", "in no table"),
        ("issue = Issue(number, on: today, due: today.plus_days(30))", "issue = Issue(number, on: Date.today(), due: today)", "cannot be undone"),
        (".Overdue } else { .Open }", ".Late } else { .Open }", "no variant `Late`"),
    ] {
        assert_eq!(model.matches(from).count(), 1, "{from}");
        let found = errors(&model.replace(from, to));
        assert!(found.iter().any(|e| e.contains(expected)), "{from} -> {to}: {found:#?}");
    }
}

const SHOP: &str = "entity Customer(String name) {
 many Order orders by customer
 String? note
 rule \"named\": not name.is_blank()
 action rename(String new_name) { name = new_name }
}
entity Order(Customer! customer, Decimal total) {
 expose customer.name
 Bool paid
 action pay() when not paid { paid = true }
}
store Shop {
 table Customer customers
 table Order orders
 Int count
 action add_customer(String name) { return customers.add(Customer(name)) }
 action order(Customer customer, Decimal total) { return orders.add(Order(customer, total)) }
}
";

fn shop(rest: &str) -> String {
    format!("{SHOP}{rest}")
}

#[test]
fn entities_and_stores() {
    for good in [
        "test \"t\" {\n Shop! s = Shop.in_memory()\n var! c = try s.add_customer(\"Ana\")\n var! o = try s.order(c, 12.50)\n try o.pay()\n assert o.pay() fails NotAllowed\n assert o.name == \"Ana\" and c.orders.length == 1 and o.customer == c\n}",
        "Decimal due(Shop s) => s.orders.filter(o => not o.paid).map(o => o.total).sum()",
        "Id<Order>? first_id(Shop s) => s.orders.first?.id",
        "Shop! s = try Shop.open(\"a.db\")\nfor c in s.customers { print(c.name) }",
        "entity Counter {\n Int count\n func add() { count += 1 }\n}\nCounter! c = Counter()\nc.add()\nprint(\"{c.count}\")",
        "Bool f(Order a, Order? b) => a == b",
        "String f(Customer c) {\n String?! note = c.note\n return if note != none { note } else { \"\" }\n}",
    ] {
        accepts(&[&shop(good)]);
    }
}

/// Ways to change something behind an entity's back.
#[test]
fn entities_change_only_through_their_own_code() {
    for (bad, expected) in [
        ("void f(Order o) { o.paid = true }", "only `Order` can change"),
        ("void f(Shop s) { s.count = 1 }", "only `Shop` can change"),
        ("void f(Shop s) { s.orders.first?.paid = true }", "can be assigned"),
        ("void f(Order o) { o.customer.name = \"x\" }", "only `Customer` can change"),
        ("void f(Order o) { o.name = \"x\" }", "can only be read"),
        ("void f() { _ = Customer(\"x\") }", "only be created in an action"),
        ("void f(Shop s, Customer c) { s.customers.add(c) }", "changes only in an action"),
        ("void f() { _ = Shop() }", "not made this way"),
        ("void f(Order o) { o.pay() }", "can fail with `NotAllowed | RuleBroken`"),
        ("pure Int f(Order o) {\n o.pay() catch e { print(\"{e}\") }\n return 1\n}", "must be pure"),
        ("void f(Shop s) {\n for var o in s.orders { o = o }\n}", "is a table"),
        ("void f(Shop s) { s.orders = [] }", "is a table"),
        ("void f(Order o) { _ = o with { paid: true } }", "`with` copies `data`"),
        ("Bool f(Order o, Customer c) => o == c", "cannot be compared"),
        ("Bool f(Order o, Customer c) => o.id == c.id", "`Id<Order>` and `Id<Customer>`"),
        ("String f(Order o) => \"{o}\"", "cannot be written as text"),
        ("Int f(Customer c) {\n if c.note != none { return c.note.length }\n return 0\n}", "`?.length`"),
    ] {
        rejects(&[(&shop(bad), expected)]);
    }
    // The same, from inside the entity.
    for (member, expected) in [
        ("func f() { a = 1 }", "only change in an action"),
        ("action f() { b = 1 }", "`b` is a constant"),
        ("action f() { _ = [1].map(i => {\n  a = i\n  return i\n }) }", "only change in an action"),
        ("action f() { print(\"x\") }", "cannot be undone"),
        ("action f() { g() }\n func g() { _ = Date.today() }", "cannot be undone"),
        ("action f(() => Int g) { a = g() }", "cannot take a function"),
        ("(() => Int)[] hooks\n action f() { a = hooks.length }", "cannot be undone"),
        ("action f() when g() > 0 { a = 1 }\n Int g() {\n print(\"x\")\n return 1\n }", "must be pure"),
        ("rule \"r\": g() > 0\n Int g() {\n print(\"x\")\n return 1\n }", "must be pure"),
        ("rule \"r\": a", "expected `Bool`"),
        ("Int c => f() catch 0\n action f() {\n a = 1\n return 1\n }", "changes an entity"),
        ("action f() { try f() }", "calls itself"),
        ("Int id", "already has an `id`"),
        ("Int a", "declared twice"),
        ("Date d", "has no default"),
        ("Int! c", "needs a value"),
        ("table X xs", "only a store has tables"),
        ("func f(Int? n) {\n if m != none { return m + 1 }\n return n ?? 0\n}\n Int? m", "may be `none`"),
    ] {
        let source = format!("entity X {{\n Int a\n Int! b = 2\n rule \"ok\": a >= 0\n {member}\n}}");
        rejects(&[(&source, expected)]);
    }
}

#[test]
fn relationships_are_checked() {
    rejects(&[
        ("entity A(B? b) {\n expose b.name\n}\nentity B(String name)", "may be `none`"),
        ("entity A(B b) {\n expose b.nme\n}\nentity B(String name)", "`B` has no `nme`"),
        ("entity A(B b, String name) {\n expose b.name\n}\nentity B(String name)", "declared twice"),
        ("entity A(B b) {\n expose b.f\n}\nentity B(String name) {\n func f() => name\n}", "only values can be exposed"),
        ("entity A(B b) {\n expose b.x\n}\nentity B(A a) {\n expose a.x\n}", "has no `x`"),
        ("entity A(Int x) {\n many B bs by x\n}\nentity B(Int x)\nstore S {\n table B bs\n}", "does not link to `A`"),
        ("entity A(Int x)\nstore S {\n table A one\n table A two\n}", "already has a table"),
        ("data D(Int x)\nstore S {\n table D all\n}", "is not one"),
    ]);
    accepts(&["entity A(B b) {\n expose b.name\n}\nentity B(C c) {\n expose c.name\n}\nentity C(String name)\nString f(A a) => a.name"]);
}

#[test]
fn decimals_and_dates() {
    accepts(&[
        "Decimal f(Decimal a, Int n) => a * n + a.percent(19) - 0.99",
        "Decimal f(Decimal a) => 2 * a * 0.5",
        "Decimal f(Decimal a, Int n) => (a * a).divide(n.to_decimal(), decimals: 2)",
        "String f(Decimal a) => a.round(1).to_text(decimals: 2)",
        "Bool f(Decimal a) => a > 0 and a != 9.99",
        "Int f(Date a, Date b) => if a < b { a.days_until(b) } else { a.year }",
        "Date! d = Date(2028, 2, 29)\nprint(\"{d.plus_days(1)}\")",
        "Date?! d = Date.parse(\"2027-01-15\")\nprint(\"{d}\")",
    ]);
    rejects(&[
        ("Decimal f(Decimal a, Float b) => a + b", "is exact and"),
        ("Decimal f(Decimal a, Int b) => a + b", "to_decimal"),
        ("Decimal f() => 0.12345678901234567890123456789", "does not fit"),
        ("Decimal f(Decimal a) => a / 3", "how many decimals"),
        ("Decimal f(Int a) => a", "expected `Decimal`"),
        ("Date! d = Date(2027, 2, 29)\nprint(\"{d}\")", "no such date"),
        ("Date d\nprint(\"{d}\")", "has no default"),
        ("Bool f(Date a) => a > 0", "cannot be compared"),
    ]);
}

#[test]
fn defaults_in_traits_and_calls_that_always_fail() {
    accepts(&[
        "data E()\nfunc f() { fail E() }\nf() catch e { print(\"{e}\") }",
        "data E()\nfunc f() { fail E() }\nInt! x = f() catch e {\n    _ = e\n    5\n}\nprint(\"{x}\")",
    ]);
    rejects(&[("trait T { Int f(Int by = \"x\") }", "expected `Int`, found `String`")]);
}

#[test]
fn views() {
    // Each is the body of a view of this entity.
    let program = |body: &str| {
        format!(
            "data Item(String name, Bool done = false)\nentity Thing {{\n    Int size\n    rule \"r\": size >= 0\n    \
             action grow(Int by) when by > 0 {{ size += by }}\n    void poke() {{ }}\n}}\nview small(Item item) {{ Text(item.name) }}\n\
             entity S(Thing! thing) {{\n    Int n\n    String name\n    Decimal cost\n    Bool on\n    Item[] items\n    Item? chosen\n    \
             func go() {{ n += 1 }}\n    func add(Int by) {{ n += by }}\n    func risky() {{ try fs.write_text(\"a\", \"b\") }}\n    \
             Int twice => n * 2\n    view {{\n{body}\n    }}\n    view part(Int a, Int b = 2) {{ Text(\"{{a}}{{b}}\") }}\n}}\n"
        )
    };
    let good = [
        "Text(\"a\")\nHeading(\"b\", key: \"k\")\nSpacer()",
        "Row { }\nColumn(spacing: 4, width: 10, height: n, grow: 1) { Text(name) }\nScroll { Text(name) }",
        "Button(\"a\", go)\nButton(\"b\", () => add(2))\nButton(\"c\", on_click: () => { n = 5 })\nButton(\"d\", () => try risky())\nButton(\"e\", risky)",
        "Button(\"a\", action: thing.grow(n + 1))\nButton(\"b\", () => { thing.grow(1) catch e { name = \"{e}\" } })",
        "TextField(bind: name)\nTextArea(bind: name, hint: \"h\")\nNumberField(bind: n)\nNumberField(bind: cost)\nCheckbox(\"c\", bind: on)",
        "for var item in items { Checkbox(item.name, bind: item.done) }\nfor (i, item) in items.enumerate() { Text(\"{i}{item.name}\") }",
        "part(1)\npart(a: 1, b: n)\nfor item in items { small(item) }",
        "Item! item = chosen ?? return\nText(item.name)",
        "if var! item = chosen { Checkbox(item.name, bind: on) } else { Text(\"none\") }",
        "Item?! item = chosen\nif item != none { small(item) } else { Text(\"none\") }",
        "for item in items {\n    if item.done { continue }\n    small(item)\n}",
        "Text(\"{ui.today}\")\nText(\"{items.filter(i => i.done).length}\")",
    ];
    for body in good {
        assert_eq!(errors(&program(body)), Vec::<String>::new(), "in\n{body}");
    }
    let bad = [
        ("Txt(\"a\")", "there is no widget `Txt` | did you mean `Text`"),
        ("Text(\"a\", colour: 1)", "`Text` has no `colour`"),
        ("Text(n)", "expected `String`, found `Int`"),
        ("Text()", "`Text` needs `text`"),
        ("Text(\"a\", \"b\")", "`Text` does not take this value"),
        ("Text(\"a\", text: \"b\")", "`text` is given twice"),
        ("Text(\"a\") { Text(\"b\") }", "`Text` holds no other widgets"),
        ("part(1) { Text(\"b\") }", "`part` is a view, and those hold no other widgets"),
        ("part()", "`part` still needs `Int a`"),
        ("Row(width: \"a\") { }", "expected `Int`, found `String`"),
        ("Button(\"a\")", "this button does nothing"),
        ("Button(\"a\", go, action: thing.grow(1))", "both `on_click` and `action`"),
        ("Button(\"a\", go())", "a function is needed here, and this is `void` | to call"),
        ("Button(\"a\", add)", "this function needs values | wrap it"),
        ("Button(\"a\", action: go())", "this is not a call of an action"),
        ("Button(\"a\", action: thing)", "this is not a call of an action"),
        ("Button(\"a\", action: thing.grow(\"x\"))", "expected `Int`, found `String`"),
        ("Button(\"a\", action: thing.poke())", "this is not a call of an action"),
        ("Button(\"a\", () => risky())", "this can fail with `IoError`"),
        ("TextField(name)", "a binding needs its label"),
        ("TextField(bind: n)", "`TextField` changes a `String`, and this is `Int` | use `NumberField`"),
        ("DateField(bind: cost)", "`DateField` changes a `Date`, and this is `Decimal` | use `NumberField`"),
        ("NumberField(bind: twice)", "`twice` can only be read"),
        ("NumberField(bind: thing.size)", "only `Thing` can change its `size`"),
        ("for item in items { Checkbox(\"a\", bind: item.done) }", "`item` is constant in this loop | write `for var item`"),
        ("for var item in items { Button(\"a\", () => { item.done = true }) }", "only a `bind:` can change `item`"),
        ("Int x = 1\nText(\"{x}\")", "a view has no variables"),
        ("n = 1", "a view only describes what is shown"),
        ("go()", "a view only describes what is shown"),
        ("while on { Text(\"a\") }", "a view only describes what is shown"),
        ("\"hello\"", "text needs a widget to show it"),
        ("n + 1", "this is `Int`, not a widget"),
        ("Text(\"{Date.today()}\")", "a view must be pure, but it reads the clock"),
        ("Button(\"a\", action: thing.grow(Date.today().year))", "a view must be pure, but it reads the clock"),
        ("Text(\"a\", key: chosen)", "`Item?` cannot be a key"),
        ("Item! x = Text(\"a\")\nsmall(x)", "`Text` is a widget, not a value"),
        ("Button(\"a\", () => { Row { } })", "only views can contain widget blocks"),
        ("try risky()", "a view only describes what is shown"),
    ];
    let mut wrong = String::new();
    for (body, expected) in bad {
        let found = errors(&program(body));
        let (first, rest) = expected.split_once(" | ").unwrap_or((expected, ""));
        if found.len() != 1 || !found[0].contains(first) || !found[0].contains(rest) {
            wrong += &format!("\n---\n{body}\nexpected: {expected}\nfound: {found:#?}\n");
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
    accepts(&["entity A {\n    view { }\n}\nvoid show(A a) { ui.run(\"a\", a) catch e { print(e.message) } }"]);
    rejects(&[
        ("entity A { }\ntry ui.run(\"a\", A())", "`A` has no view to show"),
        ("try ui.run(\"a\", 5)", "a window shows an entity, and this is `Int`"),
        ("entity A {\n    view { }\n}\nui.run(\"a\", A())", "this can fail with `UiError`"),
        ("entity A {\n    view { }\n    view { }\n}", "already has a view without a name"),
        ("view { }", "expected"),
        ("view a() { }\nview a() { }", "`a` is declared twice"),
        ("entity A {\n    Int a\n    view a() { }\n}", "`a` is declared twice"),
        ("entity A {\n    Date day => ui.today\n}", "must be pure, but it reads `ui.today`"),
        ("entity A {\n    Int n\n    rule \"r\": n >= 0\n    view { NumberField(bind: n) }\n}", "so a widget cannot be bound to it"),
        ("var! x = Text(\"a\")\nprint(\"{x}\")", "`Text` is a widget, not a value"),
    ]);
}

#[test]
fn saved_stores() {
    let open = |types: &str, parts: &str| format!("{types}\nstore S {{\n{parts}\n}}\nS! s = try S.open(\"a\")\nprint(\"{{s.id}}\")");
    accepts(&[
        &open("entity A(A? other, Id<A>? id_of)", "    table A as\n    A? best"),
        "store S { }\nvoid f(S s) fails IoError { try s.saved() }",
        "entity A(() => Int f)\nstore S { table A as }\nS! s = S.in_memory()\nprint(\"{s.id}\")",
    ]);
    rejects(&[
        (&open("entity A(() => Int f)", "    table A as"), "`A.f` cannot be saved, because it holds a function"),
        (&open("entity A(Int n)\ndata D(A a)", "    D[] ds"), "`D.a` cannot be saved, because `A` is in no table of `S`"),
        (&open("trait T { pure Int f() }\nentity A(T t)", "    table A as"), "`A.t` cannot be saved, because `T` can be any type"),
        (&open("entity A(Int nr, Int nR)", "    table A as"), "`nr` and `nR` differ only in capitals"),
        ("store S { }\nfunc f(S s) { s.saved() }", "this can fail with `IoError`"),
        ("store S {\n    Int saved\n}", "every store already has `saved`"),
        ("store S {\n    action a() { try self.saved() }\n}", "cannot be undone"),
    ]);
}

#[test]
fn members_of_the_library_cannot_be_replaced() {
    rejects(&[
        ("extend<T> T[] {\n Int length => 1\n}", "`T[]` already has `length` in the library"),
        ("extend Int[] {\n Int sum() => 1\n}", "`Int[]` already has `sum` in the library"),
        ("extend String {\n String trim() => \"\"\n}", "`String` already has `trim` in the library"),
        ("extend Int {\n Float to_float() => 1.0\n}", "`Int` already has `to_float` in the library"),
        ("extend<K: Hash, V> Map<K, V> {\n K[] keys() => []\n}", "already has `keys` in the library"),
    ]);
    accepts(&["extend<T> T[] {\n Int size => length\n}\nprint(\"{[1].size}\")"]);
}
