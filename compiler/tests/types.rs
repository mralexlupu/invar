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
    for name in ["01_hello", "02_word_count", "03_shapes", "04_config", "05_traits", "10_c_interop_and_tests"] {
        let path = format!("{}/../samples/{name}.invar", env!("CARGO_MANIFEST_DIR"));
        accepts(&[&std::fs::read_to_string(path).unwrap()]);
    }
}

#[test]
fn other_samples_give_no_false_errors_and_say_they_are_partial() {
    let mut partial = 0;
    for entry in std::fs::read_dir(format!("{}/../samples", env!("CARGO_MANIFEST_DIR"))).unwrap() {
        let path = entry.unwrap().path();
        let report = invar::check(&std::fs::read_to_string(&path).unwrap());
        assert_eq!(report.errors, [], "in {}", path.display());
        partial += usize::from(!report.skipped.is_empty());
    }
    assert_eq!(partial, 7);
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
fn damaged_code_does_not_crash_the_checker() {
    for entry in std::fs::read_dir(format!("{}/../samples", env!("CARGO_MANIFEST_DIR"))).unwrap() {
        let source = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        let (tokens, _) = invar::lexer::lex(&source);
        for pair in tokens.windows(2).step_by(2) {
            // Leave a word out, or write it twice.
            invar::check(&format!("{}{}", &source[..pair[0].span.start], &source[pair[0].span.end..]));
            invar::check(&format!("{}{}", &source[..pair[0].span.end], &source[pair[0].span.start..]));
        }
    }
}
