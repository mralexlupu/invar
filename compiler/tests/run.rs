//! What programs do when they run.

use invar::diag::Diag;
use invar::ui::NoWindows;

fn describe(source: &str, d: &Diag) -> String {
    format!("{}: {} | {}", d.position(source).0, d.message, d.help.clone().unwrap_or_default())
}

fn run_with(source: &str, args: &[&str]) -> (String, Option<String>) {
    let mut out = Vec::new();
    let args = args.iter().map(|a| a.to_string()).collect();
    match invar::run(source, args, &mut out, &mut NoWindows) {
        Ok(problem) => (String::from_utf8(out).unwrap(), problem.map(|d| describe(source, &d))),
        Err(report) => panic!("did not run: {:?} {:?}\n{source}", report.errors, report.skipped),
    }
}

/// Runs programs that must finish, and compares what they print.
fn prints(cases: &[(&str, &str)]) {
    let mut wrong = String::new();
    for (source, expected) in cases {
        let (out, problem) = run_with(source, &["test"]);
        if problem.is_some() || out.trim_end() != *expected {
            wrong += &format!("\n---\n{source}\nexpected:\n{expected}\nfound:\n{out}{problem:?}\n");
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

/// Runs programs that must stop early, with a message that contains the given text.
fn stops(cases: &[(&str, &str)]) {
    let mut wrong = String::new();
    for (source, expected) in cases {
        let (_, problem) = run_with(source, &["test"]);
        if !problem.as_ref().is_some_and(|p| p.contains(expected)) {
            wrong += &format!("\n---\n{source}\nexpected: {expected}\nfound: {problem:?}\n");
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

/// Runs a file's tests. Each result is `ok`, or what went wrong.
fn tests(source: &str) -> Vec<String> {
    match invar::test(source, &mut Vec::new()) {
        Ok(results) => {
            results.into_iter().map(|r| r.failure.map_or("ok".into(), |d| describe(source, &d))).collect()
        }
        Err(report) => panic!("did not run: {:?} {:?}\n{source}", report.errors, report.skipped),
    }
}

fn sample(name: &str) -> String {
    std::fs::read_to_string(format!("{}/../samples/{name}.invar", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// A file that is deleted at the end of the test.
struct TempFile(String);
impl TempFile {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("invar_{}_{name}", std::process::id()));
        TempFile(path.to_str().unwrap().replace('\\', "/"))
    }
}
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

// ---------------------------------------------------------------- Samples

#[test]
fn simple_samples_print_what_they_should() {
    assert_eq!(run_with(&sample("01_hello"), &["x"]), ("Hello, world!\n".into(), None));
    assert_eq!(run_with(&sample("03_shapes"), &["x"]), ("12.56636\n12.0\n".into(), None));
    assert_eq!(run_with(&sample("05_traits"), &["x"]), ("Dune, 612 pages\n9\n".into(), None));
    let (out, problem) = run_with(&sample("04_config"), &["x"]);
    assert_eq!(problem, None);
    assert!(out.starts_with("Using defaults: IoError(message: \"cannot read config.json"), "{out}");
    assert!(out.ends_with("light, 16\n"), "{out}");
}

#[test]
fn word_count_reads_a_file() {
    let file = TempFile::new("words.txt");
    std::fs::write(&file.0, "the cat and The dog\nand the end").unwrap();
    let (out, problem) = run_with(&sample("02_word_count"), &["count", &file.0]);
    assert_eq!((out.as_str(), problem), ("3  the\n2  and\n1  cat\n1  dog\n1  end\n", None));
    let (_, problem) = run_with(&sample("02_word_count"), &["count"]);
    assert!(problem.unwrap().contains("the program failed with MissingArgument"));
}

#[test]
fn tests_in_the_samples_pass() {
    assert_eq!(tests(&sample("12_invoicing_app")), ["ok"; 4]);
    assert_eq!(tests(&sample("13_staff")), ["ok"; 2]);
}

#[test]
fn unsupported_programs_are_refused_before_they_start() {
    let report = invar::run("void go(fs.Thing x) { _ = x }", vec![], &mut Vec::new(), &mut NoWindows).err().unwrap();
    assert!(report.errors.is_empty() && !report.skipped.is_empty());
    let mut out = Vec::new();
    assert!(invar::run("print(\"a\")\nInt x = \"b\"\nprint(\"{x}\")", vec![], &mut out, &mut NoWindows).is_err());
    assert!(out.is_empty());
}

// ---------------------------------------------------------------- Values

#[test]
fn numbers() {
    prints(&[
        ("print(\"{7 / 2} {-7 / 2} {-7 % 3} {2 + 3 * 4}\")", "3 -3 -1 14"),
        ("Float x = 5\nprint(\"{x / 2} {x} {Int.max.to_float()}\")", "2.5 5.0 9.223372036854776e18"),
        ("print(\"{Int.max +% 1} {Int.min -% 1} {Int.max *% 2}\")", "-9223372036854775808 9223372036854775807 -2"),
        ("Int8 a = 127\nUInt8 b = 0\nprint(\"{a +% 1} {b -% 1} {a - 1}\")", "-128 255 126"),
        ("print(\"{Int8.from(200)} {Int8.from(-128)} {UInt8.max} {Int16.min}\")", "none -128 255 -32768"),
        ("print(\"{Int.parse(\"12\")} {Int.parse(\"1x\")} {Float.parse(\"1.5\")} {Float.parse(\"inf\")}\")", "12 none 1.5 none"),
        ("print(\"{-9223372036854775808}\")", "-9223372036854775808"),
    ]);
    stops(&[
        ("Int a = Int.max\na += 1\nprint(\"{a}\")", "2: the result is too large for its type"),
        ("Int a = Int.min\nprint(\"{-a}\")", "too large"),
        ("Int a = Int.min\nprint(\"{a / -1}\")", "too large"),
        ("Int a\nprint(\"{1 / a}\")", "2: this divides by zero"),
        ("Int a\nprint(\"{1 % a}\")", "divides by zero"),
        ("UInt8 a = 3\nprint(\"{a - 4}\")", "too large"),
    ]);
}

#[test]
fn decimals_and_dates() {
    prints(&[
        ("Decimal a = 10\nDecimal b = 0.05\nInt n = 3\nUInt8 u = 2\nprint(\"{a + b} {b - a} {a * n} {u * b} {b * b} {a * 0.5}\")", "10.05 -9.95 30 0.1 0.0025 5"),
        ("Decimal a = 0.1\na += 0.2\na *= 1.5\nprint(\"{a} {a == 0.450} {-a < 0} {[a: 1][0.45]}\")", "0.45 true true 1"),
        ("Decimal a = 0.10\nprint(\"{a.percent(5)} {a.percent(5).round(2)} {(-a).percent(5).round(2)} {a.percent(4).round(2)}\")", "0.005 0.01 -0.01 0"),
        ("Decimal a = 10\nInt n = 4\nprint(\"{a.divide(3, decimals: 2)} {a.divide(n.to_decimal(), decimals: 5)} {a.to_text(decimals: 2)}\")", "3.33 2.5 10.00"),
        ("print(\"{Decimal.parse(\"12.50\")} {Decimal.parse(\"-0.01\")} {Decimal.parse(\"1.234\")} {Decimal.parse(\"\")} {Decimal.parse(\"1e5\")}\")", "12.5 -0.01 1.234 none none"),
        ("Date! d = Date(2028, 2, 28)\nprint(\"{d.plus_days(1)} {d.plus_days(2)} {d.plus_days(-59)}\")", "2028-02-29 2028-03-01 2027-12-31"),
        ("Date! d = Date(2027, month: 12, day: 31)\nprint(\"{d.year} {d.month} {d.day} {d.days_until(Date(2028, 12, 31))}\")", "2027 12 31 366"),
        ("print(\"{Date.parse(\"2027-02-29\")} {Date.parse(\"2028-02-29\")} {Date.parse(\"2027-1-1\")}\")", "none 2028-02-29 none"),
        ("print(\"{Date(1, 1, 1)} {Date(9999, 12, 31)} {Date(1970, 1, 1).days_until(Date(1970, 1, 2))}\")", "0001-01-01 9999-12-31 1"),
        ("print(\"{Date.today() >= Date(2026, 1, 1)}\")", "true"),
    ]);
    stops(&[
        ("Decimal a = 1\nprint(\"{a.divide(0, decimals: 2)}\")", "divides by zero"),
        ("Decimal a = 1\nprint(\"{a.round(29)}\")", "0 to 28 decimals, not 29"),
        ("Decimal a = 1.1\nfor _i in [1, 2, 3, 4, 5] { a *= a }\nprint(\"{a}\")", "too many digits"),
        ("Int m = 13\nprint(\"{Date(2027, m, 1)}\")", "there is no date 2027-13-1"),
        ("print(\"{Date(9999, 12, 31).plus_days(1)}\")", "outside the years"),
    ]);
}

#[test]
fn text() {
    prints(&[
        ("print(\"{\"héllo\".length} {\"Ab\".uppercase()} {\" x \".trim()}|\")", "5 AB x|"),
        ("print(\"{\"a,b,,c\".split(\",\")} {\"a\\nb\".lines()}\")", "[\"a\", \"b\", \"\", \"c\"] [\"a\", \"b\"]"),
        ("print(\"{\"aXa\".replace(\"a\", \"b\")} {\"  \".is_blank()} {\"abc\".contains(\"bc\")}\")", "bXb true true"),
        ("print(\"\\{x} {'a'} {['a']}\")", "{x} a ['a']"),
    ]);
    stops(&[("print(\"{\"ab\".split(\"\")}\")", "cannot look for empty text")]);
}

#[test]
fn collections() {
    prints(&[
        ("var! a = [3, 1, 2]\nprint(\"{a.sort_by(x => x)} {a.reverse()} {a.sum()} {a.first} {a.last} {a}\")", "[1, 2, 3] [2, 1, 3] 6 3 2 [3, 1, 2]"),
        ("Decimal[] a\nFloat[] b\nprint(\"{a.sum()} {b.sum()} {a.first}\")", "0 0.0 none"),
        ("var! a = [1, 2, 3, 4]\nprint(\"{a.take(2)} {a.drop(3)} {a.take(9)} {a.remove_at(1)} {a.get(9)}\")", "[1, 2] [4] [1, 2, 3, 4] [1, 3, 4] none"),
        ("var! a = [1, 2, 3]\nprint(\"{a.any(x => x > 2)} {a.all(x => x > 2)} {a.find(x => x > 1)} {a.partition(x => x > 1)}\")", "true false 2 ([2, 3], [1])"),
        ("var! g = [\"a\", \"bb\", \"c\"].group_by(s => s.length)\nprint(\"{g} {g[1]?.length} {g[5]?.length}\")", "[1: [\"a\", \"c\"], 2: [\"bb\"]] 2 none"),
        ("var m = [\"a\": 1, \"b\": 2, \"c\": 3]\nm = m.remove(\"a\")\nm[\"c\"] = 9\nm[\"d\"] = 4\nprint(\"{m} {m.keys()} {m[\"c\"]} {m.contains_key(\"a\")}\")", "[\"b\": 2, \"c\": 9, \"d\": 4] [\"b\", \"c\", \"d\"] 9 false"),
        // Copies are independent.
        ("Int[] a = [1]\nInt[]! b = a\na += [2]\na[0] = 5\nprint(\"{a} {b}\")", "[5, 2] [1]"),
        ("Int[] a = [1, 2, 3]\nfor var x in a { x *= 2 }\nprint(\"{a}\")", "[2, 4, 6]"),
        ("Int[] a = [1, 2, 3]\nfor var x in a {\n    x *= 2\n    if x == 4 { break }\n}\nprint(\"{a}\")", "[2, 4, 3]"),
        ("(Int, String)[] a = [(1, \"a\"), (2, \"b\")]\nfor var (n, s) in a {\n    n += 1\n    _ = s\n}\nprint(\"{a}\")", "[(2, \"a\"), (3, \"b\")]"),
        ("data P(Int x, Int[] ys)\nP p = P(1, [1, 2])\np.ys[1] = 7\np.x += 1\nprint(\"{p}\")", "P(x: 2, ys: [1, 7])"),
        ("print(\"{[1: \"a\", 2: \"b\"] == [2: \"b\", 1: \"a\"]}\")", "true"),
    ]);
    stops(&[
        ("Int[] a = [1]\nprint(\"{a[1]}\")", "2: there is no element 1; the list has 1"),
        ("Int[] a = [1]\na[-1] = 2\nprint(\"{a}\")", "there is no element -1"),
        ("Int[] a = [1]\nprint(\"{a.remove_at(4)}\")", "there is no element 4"),
        ("Int[] a = [1]\nprint(\"{a.take(-1)}\")", "0 or more"),
    ]);
}

#[test]
fn data_enums_and_traits() {
    prints(&[
        ("data C(Int a, Int b = 2)\nC! c = C(b: 5, a: 1)\nprint(\"{c} {C(1)} {c with { a: 9 }} {c == C(1, 5)}\")", "C(a: 1, b: 5) C(a: 1, b: 2) C(a: 9, b: 5) true"),
        ("enum E { A, B(Int n, String s) }\nE e = .B(1, s: \"x\")\nprint(\"{e} {e == .A}\")\ne = .A\nprint(\"{e}\")", "B(1, \"x\") false\nA"),
        ("type Id2 = distinct Int\nId2! a = Id2(4)\nprint(\"{a.value + 1} {a == Id2(4)}\")", "5 true"),
        ("trait T { Int f(Int by = 1) }\ndata A(): T { Int f(Int n = 7) => n }\nextend String: T { Int f(Int n = 9) => n + 100 }\nT[]! all = [A(), \"x\"]\nfor t in all { print(\"{t.f()} {t.f(by: 5)}\") }", "1 5\n101 105"),
        ("trait T { Int f() }\nextend Int[]: T { Int f() => 1 }\nInt g<X: T>(X x) => x.f()\nprint(\"{g([1])}\")", "1"),
        // The list's type decides, even when the list is empty.
        ("extend Int[] { Int f() => 1 }\nextend String[] { Int f() => 2 }\nString[] a\nInt[] b\nprint(\"{a.f()} {b.f()}\")", "2 1"),
        ("Int classify(Int? n) => match n {\n    none => 0\n    1 => 10\n    x if x > 10 => x + 1\n    _ => 20\n}\nprint(\"{classify(none)} {classify(1)} {classify(5)} {classify(50)}\")", "0 10 20 51"),
        ("const Int AA = BB * 2\nconst Int BB = 4\nprint(\"{AA}\")", "8"),
    ]);
}

// ---------------------------------------------------------------- Control flow

#[test]
fn functions_closures_and_loops() {
    prints(&[
        ("Int fact(Int n) => if n <= 1 { 1 } else { n * fact(n - 1) }\nprint(\"{fact(20)}\")", "2432902008176640000"),
        ("Int n\nvar! add = () => { n += 1 }\nadd()\nadd()\nprint(\"{n}\")", "2"),
        ("(() => Int)[] all\nfor i in [1, 2, 3] { all += [() => i * 10] }\nprint(\"{all.map(f => f())}\")", "[10, 20, 30]"),
        ("Int twice(Int x) => x * 2\nprint(\"{[1, 2].map(twice)}\")", "[2, 4]"),
        ("Int i\nwhile true {\n    i += 1\n    if i == 2 { continue }\n    if i > 3 { break }\n    print(\"{i}\")\n}", "1\n3"),
        // The value is worked out before the variable is read.
        ("Int total = 1\nfunc f() => 5\nvar! g = () => {\n    total = 10\n    return f()\n}\ntotal += g()\nprint(\"{total}\")", "15"),
        ("func f() {\n    defer print(\"last\")\n    defer print(\"first\")\n    print(\"body\")\n    return 1\n}\nprint(\"{f()}\")", "body\nfirst\nlast\n1"),
        ("data P(Int? x)\nP?! a = P(none)\nP?! b = none\nprint(\"{a?.x} {b?.x} {b?.x ?? 3}\")", "none none 3"),
        ("Bool boom() {\n    print(\"called\")\n    return true\n}\nprint(\"{false and boom()} {true or boom()}\")", "false true"),
    ]);
    stops(&[("Int f(Int n) => f(n + 1) + 1\nprint(\"{f(0)}\")", "call each other too deeply")]);
}

#[test]
fn conditions_that_name_a_value() {
    prints(&[
        ("Int[] a = [1, 2, 3]\nwhile var! x = a.first {\n    a = a.drop(1)\n    if x == 2 { continue }\n    print(\"{x}\")\n}\nprint(\"{a}\")", "1\n3\n[]"),
        ("Int[] a = [1, 2, 3]\nwhile var! x = a.first {\n    if x == 2 { break }\n    a = a.drop(1)\n}\nvar! x = 9\nprint(\"{a} {x}\")", "[2, 3] 9"),
        ("Bool?! b = false\nif var! x = b { print(\"{x}\") } else { print(\"none\") }", "false"),
        ("Int f(Int? a, Int? b) => if var! x = a { x } else if var! y = b { y * 10 } else { 0 }\nprint(\"{f(1, 2)} {f(none, 2)} {f(none, none)}\")", "1 20 0"),
        // Each round has a constant of its own.
        ("(() => Int)[] all\nInt[] a = [1, 2]\nwhile var! x = a.first {\n    a = a.drop(1)\n    all += [() => x]\n}\nprint(\"{all.map(f => f())}\")", "[1, 2]"),
        ("entity E {\n    Int? n = 4\n    Int f() {\n        if var! x = n {\n            n = none\n            return x\n        }\n        return 0\n    }\n}\nvar! e = E()\nprint(\"{e.f()} {e.f()}\")", "4 0"),
    ]);
}

#[test]
fn closures_with_types() {
    prints(&[
        ("var! double = (Int x) => x * 2\nprint(\"{[1, 2].map(double)} {double(4)}\")", "[2, 4] 8"),
        ("var! f = (\n    Int a,\n    String b,\n) => {\n    return \"{a}{b}\"\n}\nprint(f(1, \"x\"))", "1x"),
        ("var! f = (Int x) => x + 1\nscope s {\n    var! t = s.spawn(() => f(1))\n    print(\"{t.join()}\")\n}", "2"),
    ]);
}

#[test]
fn more_list_methods() {
    prints(&[
        ("print(\"{[1, 2, 3].flat_map(x => [x, x * 10].take(x - 1))}\")", "[2, 3, 30]"),
        ("print(\"{[1, 2, 3].zip([\"a\", \"b\"])}\")", "[(1, \"a\"), (2, \"b\")]"),
        ("var! w = [\"bb\", \"a\", \"cc\", \"d\"]\nprint(\"{w.min_by(s => s.length)} {w.max_by(s => s.length)} {w.count(s => s.length > 1)}\")", "a bb 2"),
        ("Int[] a\nprint(\"{a.min_by(x => x)} {a.max_by(x => x)} {a.count(x => x > 0)} {a.fold(7, (s, x) => s + x)}\")", "none none 0 7"),
        ("print(\"{[1, 2, 3].fold(\"\", (s, x) => \"{s}{x}\")} {[1, 2].fold<Int[]>([], (all, x) => [x] + all)}\")", "123 [2, 1]"),
        ("Decimal! total = [1, 2].fold<Decimal>(0.5, (sum, x) => sum + x.to_decimal())\nprint(\"{total}\")", "3.5"),
        ("data Bad(Int n)\nInt f(Int n) fails Bad => if n > 1 { fail Bad(n) } else { n }\nprint(\"{[1, 2, 3].fold(0, (s, x) => s + try f(x)) catch 9}\")", "9"),
    ]);
}

#[test]
fn ranges() {
    let all = |range: &str| format!("Int[] all\nfor i in {range} {{ all += [i] }}\nprint(\"{{all}}\")");
    for (range, expected) in [
        ("0..<3", "[0, 1, 2]"),
        ("1..=3", "[1, 2, 3]"),
        ("3..<3", "[]"),
        ("5..=1", "[]"),
        ("(0..<10).step(4)", "[0, 4, 8]"),
        ("(0..=8).step(4)", "[0, 4, 8]"),
        ("(1..=4).reverse()", "[4, 3, 2, 1]"),
        ("(1..=10).reverse().step(3)", "[10, 7, 4, 1]"),
        ("(0..<10).step(4).reverse()", "[8, 4, 0]"),
        ("(5..=1).reverse()", "[]"),
        ("9223372036854775806..=9223372036854775807", "[9223372036854775806, 9223372036854775807]"),
        ("(0..<3).step(9223372036854775807).step(9223372036854775807)", "[0]"),
    ] {
        prints(&[(&all(range), expected)]);
    }
    prints(&[
        // The numbers are made one by one.
        ("for i in 0..<9000000000000000000 {\n    if i == 1 { continue }\n    if i > 2 { break }\n    print(\"{i}\")\n}", "0\n2"),
        ("String grade(Int n) => match n {\n    50..=100 => \"pass\"\n    -5..<50 => \"fail\"\n    _ => \"?\"\n}\nprint(\"{[100, 50, 49, -5, -6, 101].map(grade)}\")", "[\"pass\", \"pass\", \"fail\", \"fail\", \"?\", \"?\"]"),
        ("Bool f(Decimal n) => match n {\n    0..=0.5 => true\n    _ => false\n}\nprint(\"{f(0.5)} {f(0.51)}\")", "true false"),
        ("var! r = 1..=3\nscope s {\n    var! t = s.spawn(() => {\n        Int sum\n        for i in r { sum += i }\n        return sum\n    })\n    print(\"{t.join()}\")\n}", "6"),
        ("var! a = [1, 2, 3, 4]\nprint(\"{a[1..<3]} {a[2..]} {a[..<1]} {a[..=1]} {a[4..]} {a[0..=3]} {a[3..<1]}\")", "[2, 3] [3, 4] [1] [1, 2] [] [1, 2, 3, 4] []"),
        ("Int[] a\nprint(\"{a[0..]} {a[..<0]}\")", "[] []"),
    ]);
    stops(&[
        ("for i in (0..<3).step(0) { print(\"{i}\") }", "`step` needs a number of 1 or more"),
        ("var! a = [1, 2]\nprint(\"{a[1..<3]}\")", "3 lies outside the list, which has 2"),
        ("var! a = [1, 2]\nprint(\"{a[0..=2]}\")", "2 lies outside the list"),
        ("var! a = [1, 2]\nprint(\"{a[-1..]}\")", "-1 lies outside the list"),
        ("Int[] a\nprint(\"{a[..=0]}\")", "0 lies outside the list"),
    ]);
}

#[test]
fn data_and_list_patterns() {
    prints(&[
        ("data P(Int x, Int y)\nInt f(P p) => match p {\n    P(0, y) => y\n    P(x, _) => x * 10\n}\nprint(\"{f(P(0, 5))} {f(P(2, 5))}\")", "5 20"),
        ("data P(Int x, Int y)\nP[] all = [P(1, 2), P(3, 4)]\nfor var P(x, y) in all { x += y }\nprint(\"{all.map(p => p.x)}\")", "[3, 7]"),
        ("String f(Int[] a) => match a {\n    [] => \"none\"\n    [x] => \"one {x}\"\n    [0, .., 0] => \"zeros\"\n    [first, ..rest, last] => \"{first} {rest} {last}\"\n}\nprint(\"{f([])}, {f([1])}, {f([0, 5, 0])}, {f([1, 2])}, {f([1, 2, 3, 4])}\")", "none, one 1, zeros, 1 [] 2, 1 [2, 3] 4"),
        ("Int sum(Int[] a) => match a {\n    [] => 0\n    [first, ..rest] => first + sum(rest)\n}\nprint(\"{sum([1, 2, 3])}\")", "6"),
        ("data A(Int n)\ndata B(Int n)\nvoid f(Int x) fails A | B {\n    if x > 1 { fail A(x) }\n    fail B(x)\n}\nfor x in [1, 2] {\n    f(x) catch e {\n        match e {\n            A(n) => print(\"a{n}\")\n            B(n) => print(\"b{n}\")\n        }\n    }\n}", "b1\na2"),
    ]);
}

#[test]
fn long_and_raw_text() {
    prints(&[
        ("var! n = 5\nprint(\"\"\"\n    a {n}\n      b\\t\\{\n\n    \"c\" \"\"\n    \"\"\")", "a 5\n  b\t{\n\n\"c\" \"\""),
        ("String s = \"\"\"\n    \"\"\"\nprint(\"{s.length}\")", "0"),
        // A last empty line is part of the text.
        ("String s = \"\"\"\n    a\n\n    \"\"\"\nprint(\"{s.length}\")", "2"),
        // Line breaks are the same on every computer.
        ("print(\"\"\"\r\n  a\r\n\r\n  b\r\n  \"\"\".replace(\"\\n\", \"|\"))\r\n", "a||b"),
        ("print(r\"C:\\new\\{temp}\")", "C:\\new\\{temp}"),
        ("print(r\"\"\"\n  a\\d{2}\n    \"b\"\n  \"\"\")", "a\\d{2}\n  \"b\""),
        ("var! r = 1\nprint(\"{r}\")", "1"),
    ]);
}

#[test]
fn errors_pass_through_generic_functions() {
    prints(&[
        ("data Bad(Int n)\nInt half(Int n) fails Bad => if n % 2 == 0 { n / 2 } else { fail Bad(n) }\n\
          U[] each<T, U, E>(T[] items, (T) => U fails E work) fails E {\n    U[] out = []\n    for item in items { out += [try work(item)] }\n    return out\n}\n\
          print(\"{each([2, 4], x => x + 1)}\")\nprint(\"{each([2, 4], half) catch [0]}\")\n\
          _ = each([2, 3], half) catch e {\n    print(\"bad {e.n}\")\n    []\n}", "[3, 5]\n[1, 2]\nbad 3"),
    ]);
}

#[test]
fn generic_types_and_extend() {
    prints(&[
        ("enum Tree<T: Ord> {\n    Leaf\n    Node(Tree<T> left, T value, Tree<T> right)\n    Tree<T> put(T item) => match self {\n        .Leaf => .Node(.Leaf, item, .Leaf)\n        \
          .Node(l, v, r) if item < v => .Node(l.put(item), v, r)\n        .Node(l, v, r) => .Node(l, v, r.put(item))\n    }\n    T[] all => match self {\n        .Leaf => []\n        \
          .Node(l, v, r) => l.all + [v] + r.all\n    }\n}\nTree<Int> tree = .Leaf\nfor n in [3, 1, 2] { tree = tree.put(n) }\nprint(\"{tree.all}\")\nprint(\"{Tree.Leaf.put(\"b\").put(\"a\").all}\")".replace("Tree.Leaf.put(\"b\")", "Tree.Node(.Leaf, \"b\", .Leaf)").as_str(), "[1, 2, 3]\n[\"a\", \"b\"]"),
        ("data Page<T>(T[] items, Int total = 7)\nPage<Int> p = try json.decode(\"{{\\\"items\\\": [1, 2]}\".replace(\"{{\", \"{\"))\nprint(\"{p}\")\nprint(json.encode(p))".replace("\"{{", "\"\\{").replace("2]}\".replace(\"\\{\", \"{\")", "2]\\}\"").as_str(), "Page(items: [1, 2], total: 7)\n{\"items\":[1,2],\"total\":7}"),
        ("data Page<T>(T[] items)\nextend Page<Int> {\n    Int sum() => items.sum()\n}\nextend Page<String> {\n    String sum() => items.join(\"+\")\n}\nextend<T> Page<T> {\n    T? last => items.last\n}\n\
          print(\"{Page([1, 2]).sum()} {Page([\"a\", \"b\"]).sum()} {Page([1, 2]).last}\")", "3 a+b 2"),
        ("trait Describe {\n    String describe()\n}\ndata Book(String title): Describe {\n    String describe() => title\n}\nextend<T: Describe> T[]: Describe {\n    \
          String describe() => \"[{map(x => x.describe()).join(\", \")}]\"\n}\nDescribe[] all = [Book(\"a\"), [Book(\"b\"), Book(\"c\")]]\nprint(all.describe())", "[a, [b, c]]"),
        ("data Bad<T>(T why)\nInt f(Int n) fails Bad<Int> | IoError => if n > 1 { fail Bad(n) } else { n }\n_ = f(5) catch e {\n    match e {\n        Bad(why) => print(\"{why}\")\n        IoError _e => print(\"io\")\n    }\n    0\n}", "5"),
    ]);
    assert_eq!(tests("data Page<T>(T[] items)\nenum Tree<T> {\n    Leaf\n    Node(Tree<T> left, T value)\n}\ntest \"t\" for Page<Int> p, Tree<String> t { assert p == p and t == t }"), ["ok"]);
}

#[test]
fn traits_with_type_parameters() {
    prints(&[
        ("trait Source<T> {\n    T? at(Int n)\n}\ndata Ones(Int most): Source<Int> {\n    Int? at(Int n) => if n < most { 1 } else { none }\n}\nextend<T> T[]: Source<T> {\n    T? at(Int n) => get(n)\n}\n\
          T[] all<T>(Source<T> source) {\n    T[] out = []\n    while var! item = source.at(out.length) { out += [item] }\n    return out\n}\n\
          Source<Int>[] sources = [Ones(3), [4, 5]]\nprint(\"{sources.map(s => all(s))} {all([\"a\"])}\")", "[[1, 1, 1], [4, 5]] [\"a\"]"),
    ]);
}

#[test]
fn entities_with_type_parameters() {
    prints(&[
        ("entity Selection<T>(T[] items) {\n    Int index\n    T? last\n    T? current => items.get(index)\n    void next() {\n        last = current\n        index += 1\n    }\n}\n\
          var! s = Selection([\"a\", \"b\"])\ns.next()\nvar! n = Selection([1])\nprint(\"{s.last} {s.current} {n.current} {n.last}\")", "a b 1 none"),
        // Each choice of types has its own table, and links are followed in both.
        ("entity Book(String title)\nentity Loan<T>(T what, Shelf<T> shelf) {\n    T? spare\n}\nentity Shelf<T>(String name) {\n    many Loan<T> loans by shelf\n    rule \"few\": loans.length < 3\n}\n\
          store S {\n    table Book books\n    table Shelf<Book> shelves\n    table Loan<Book> loans\n    table Shelf<Int> others\n    table Loan<Int> numbers\n    \
          action fill() {\n        Book! b = books.add(Book(\"a\"))\n        var! s = shelves.add(Shelf(\"s\"))\n        _ = loans.add(Loan(b, s))\n        var! o = others.add(Shelf(\"o\"))\n        \
          for n in 1..=2 { _ = numbers.add(Loan(n, o)) }\n    }\n    action more() {\n        for n in 3..=4 { _ = numbers.add(Loan(n, others.first ?? return)) }\n    }\n    \
          action drop_book() { try books.remove(books.first ?? return) }\n    action drop_loan() { try loans.remove(loans.first ?? return) }\n}\n\
          S! s = S.in_memory()\ntry s.fill()\nprint(\"{s.shelves.map(x => x.loans.length)} {s.others.map(x => x.loans.map(l => l.what))}\")\n\
          s.more() catch e { print(\"{e}\") }\ns.drop_book() catch e { print(\"{e}\") }\ntry s.drop_loan()\ntry s.drop_book()\nprint(\"{s.books.length} {s.numbers.length}\")",
         "[1] [[1, 2]]\nRuleBroken(message: \"few\")\nStillReferenced(message: \"a `Loan` still needs this `Book`\")\n0 2"),
        ("entity Named<T>(String name, T[] parts) {\n    Int size => parts.length\n}\nentity Role<T>(Named<T>! who) {\n    expose who.name, who.parts, who.size\n}\n\
          var! r = Role(Named(\"a\", [1, 2]))\nInt total = r.parts.sum() + r.size\nprint(\"{r.name} {total}\")", "a 5"),
        // Only some of them have a table, so others can be made freely, also in an action.
        ("entity Free<T>(T item)\nstore R {\n    table Free<Int> all\n    String? seen\n    action go() {\n        seen = Free(\"x\").item\n        _ = all.add(Free(1))\n    }\n}\n\
          R! r = R.in_memory()\ntry r.go()\nprint(\"{r.seen} {r.all.length} {Free(\"y\").item}\")", "x 1 y"),
    ]);
    stops(&[("entity Free<T>(T item)\nstore R {\n    table Free<Int> all\n    action go() { _ = Free(1) }\n}\nR! r = R.in_memory()\ntry r.go()", "was not added to its table")]);
}

#[test]
fn all_list_functions() {
    for (code, expected) in [
        ("[3, 1, 2].sort()", "[1, 2, 3]"),
        ("[\"bb\", \"a\", \"cc\"].sort_by(s => s.length, descending: true)", "[\"bb\", \"cc\", \"a\"]"),
        ("([1, 1, 2].is_sorted(), [2, 1].is_sorted())", "(true, false)"),
        ("([3, 1].min(), [3, 1].max(), [1].drop(1).max())", "(1, 3, none)"),
        ("[2, 3, 4].reduce((a, b) => a * b)", "24"),
        ("[1].drop(1).reduce((a, b) => a * b)", "none"),
        ("[1, 2, 3].running_fold(10, (sum, x) => sum + x)", "[11, 13, 16]"),
        ("[\"a\", \"bcd\"].sum_by(s => s.length)", "4"),
        ("[\"1\", \"x\", \"3\"].filter_map(s => Int.parse(s))", "[1, 3]"),
        ("[[1], [1].drop(1), [2, 3]].flatten()", "[1, 2, 3]"),
        ("[(1, \"a\"), (2, \"b\")].unzip()", "([1, 2], [\"a\", \"b\"])"),
        ("[(\"a\", 1), (\"b\", 2), (\"a\", 3)].to_map()", "[\"a\": 3, \"b\": 2]"),
        ("([1, 2].insert_at(1, 9), [1].insert_at(1, 9))", "([1, 9, 2], [1, 9])"),
        ("([1, 5, 2].take_while(x => x < 3), [1, 5, 2].drop_while(x => x < 3))", "([1], [5, 2])"),
        ("[3, 1, 3, 1, 2].unique()", "[3, 1, 2]"),
        ("[\"aa\", \"b\", \"cc\"].unique_by(s => s.length)", "[\"aa\", \"b\"]"),
        ("([1, 2, 3].find_last(x => x < 3), [1, 2].find_index(x => x > 1), [1, 2].index_of(2), [1].index_of(5))", "(2, 1, 1, none)"),
        ("[\"aa\", \"b\", \"cc\"].count_by(s => s.length)", "[2: 2, 1: 1]"),
        ("[\"aa\", \"b\", \"cc\"].index_by(s => s.length)", "[2: \"cc\", 1: \"b\"]"),
        ("[1, 2, 3, 4, 5].chunks(2)", "[[1, 2], [3, 4], [5]]"),
        ("([1, 2, 3].windows(2), [1].windows(2))", "([[1, 2], [2, 3]], [])"),
        ("[1, 1, 2, 1].chunk_by(x => x)", "[[1, 1], [2], [1]]"),
        ("[\"a\": 1, \"b\": 2].map_values(n => n * 2)", "[\"a\": 2, \"b\": 4]"),
        ("[\"a\": 1, \"b\": 2].filter((k, v) => k == \"a\" or v > 5)", "[\"a\": 1]"),
        ("[\"a\": 1, \"b\": 2].merge([\"b\": 3, \"c\": 4], (x, y) => x - y)", "[\"a\": 1, \"b\": -1, \"c\": 4]"),
        ("[\"a\": 1].update(\"a\", n => (n ?? 0) + 1).update(\"b\", n => (n ?? 0) + 1)", "[\"a\": 2, \"b\": 1]"),
        ("([1, 2, 3].to_set().map(x => x / 2), [1, 2].to_set().filter(x => x > 1), [1].to_set().any(x => x > 1), [1].to_set().all(x => x == 1))", "([0, 1], [2], false, true)"),
        ("(min(2, 1), max(\"a\", \"b\"), clamp(7, 0, 5), clamp(-1, low: 0, high: 5))", "(1, \"b\", 5, 0)"),
        ("(abs(-3), abs(-2.5), sign(-3), sign(0), sign(-2.5))", "(3, 2.5, -1, 0, -1.0)"),
        ("(repeat(\"a\", 2), generate(4, i => i * i))", "([\"a\", \"a\"], [0, 1, 4, 9])"),
    ] {
        prints(&[(&format!("print(\"{{{code}}}\")"), expected)]);
    }
    prints(&[
        ("Decimal! price = 2.5\nprint(\"{max(0, price)} {min(price, 1)} {abs(-price)} {sign(-price)} {[price, 1].sum_by(p => p * 2)}\")", "2.5 1 2.5 -1 7"),
        ("var! b = Buffer([3, 1, 2])\nb.sort_by(x => x + b.length)\nvar! sorted = [b[0], b[1], b[2]]\nb.sort_by(x => x, descending: true)\nvar! down = [b[0], b[1], b[2]]\nb.reverse()\nvar! up = b[0]\nb.fill(7)\nprint(\"{sorted} {down} {up} {b.freeze()}\")", "[1, 2, 3] [3, 2, 1] 1 [7, 7, 7]"),
        // Inside `extend`, the list's own `max` comes before the function with that name.
        ("data F((Int, Int) => Int max) {\n    Int f() => max(1, 2)\n}\nprint(\"{F((a, b) => a * 10 + b).f()}\")", "12"),
        ("extend<T: Ord> T[] {\n    T? top() => max()\n    Int two() => max(1, 2)\n}\nInt max2(Int a, Int b) => max(a, b)\nprint(\"{[1, 5].top()} {[0].two()} {max2(1, 2)}\")", "5 2 2"),
        ("Int max(Int a, Int b) => 42\nprint(\"{max(1, 2)}\")".replace("Int a, Int b", "Int _a, Int _b").as_str(), "42"),
        ("data Bad(Int n)\nInt f(Int n) fails Bad => if n > 1 { fail Bad(n) } else { n }\nprint(\"{[1, 2].sum_by(x => try f(x)) catch -1} {generate(3, i => try f(i)) catch []}\")", "-1 []"),
    ]);
    stops(&[
        ("print(\"{[1].chunks(0)}\")", "`chunks` needs a size of 1 or more"),
        ("print(\"{[1].insert_at(2, 1)}\")", "there is no place 2"),
        ("print(\"{clamp(1, 5, 2)}\")", "`low` to be at most `high`"),
        ("print(\"{repeat(1, -1)}\")", "count of 0 or more"),
        ("print(\"{abs(Int.min)}\")", "too large"),
    ]);
}

#[test]
fn types_with_an_order() {
    prints(&[
        ("data V(Int a, String b): Ord\nvar! all = [V(2, \"a\"), V(1, \"b\"), V(1, \"a\")]\nprint(\"{all.sort().map(v => \"{v.a}{v.b}\")} {all.max()?.a} {all.is_sorted()} {V(1, \"a\") < V(1, \"b\")} {V(1, \"a\") >= V(1, \"a\")}\")", "[\"1a\", \"1b\", \"2a\"] 2 false true true"),
        ("enum S: Ord {\n    Low\n    High(Int n)\n}\nprint(\"{[S.High(2), S.Low, S.High(1)].sort()} {S.Low < S.High(0)}\")", "[Low, High(1), High(2)] true"),
        // Its own order, in which two different values can be equal. They stay as they were.
        ("data T(Int rank, String name): Ord {\n    Order compare(T other) => compare(other.rank, rank)\n}\nvar! all = [T(1, \"a\"), T(2, \"b\"), T(1, \"c\")]\n\
          print(\"{all.sort().map(t => t.name)} {all.sort_by(t => t, descending: true).map(t => t.name)} {all.min()?.name} {T(1, \"x\") <= T(1, \"y\")} {T(1, \"x\") == T(1, \"y\")}\")", "[\"b\", \"a\", \"c\"] [\"a\", \"c\", \"b\"] b true false"),
        ("var! p = [(\"b\", 1), (\"a\", 2), (\"a\", 1)]\nprint(\"{p.sort()} {p.sort_by(x => match x { (name, n) => (-n, name) })}\")", "[(\"a\", 1), (\"a\", 2), (\"b\", 1)] [(\"a\", 2), (\"a\", 1), (\"b\", 1)]"),
        ("type Level = distinct Int\nextend Level: Ord { }\nprint(\"{[Level(2), Level(1)].sort().map(l => l.value)}\")", "[1, 2]"),
        ("print(\"{compare(1, 2)} {compare(2, 2).then(.Greater)} {compare(1, 2).then(.Greater)} {compare(1, 2).reverse()} {[3, 4, 1, 2].sort_with((a, b) => compare(a % 2, b % 2).then(compare(a, b)))}\")", "Less Greater Less Greater [2, 4, 1, 3]"),
        ("print(\"{max((1, \"a\"), (1, \"b\"))} {clamp((5, 5), (0, 0), (5, 4))}\")", "(1, \"b\") (5, 4)"),
        ("data M(Int n): Combine {\n    M combine(M other) => M(n * 10 + other.n)\n}\nT join<T: Combine>(T a, T b) => a.combine(b)\nprint(\"{[M(1), M(2), M(3)].combine_all()} {[M(1)].drop(1).combine_all()} {join(M(4), M(5))}\")", "M(n: 123) none M(n: 45)"),
        // An order that contradicts itself gives some list, and no crash.
        ("data B(Int n): Ord {\n    Order compare(B _other) => .Less\n}\nprint(\"{generate(100, i => B(i)).sort().length}\")", "100"),
    ]);
}

#[test]
fn results_and_joined_functions() {
    let start = "data A(Int n)\nInt a(Int n) fails A => if n > 1 { fail A(n) } else { n }\nInt add(Int x, Int y) => x * 10 + y\n";
    for (code, expected) in [
        ("print(\"{attempt(() => try a(1))} {attempt(() => try a(5))}\")", "Ok(1) Failed(A(n: 5))"),
        ("print(\"{attempt(() => try a(5)).get() catch e { e.n + 1 }} {attempt(() => try a(1)).get() catch 9}\")", "6 1"),
        ("print(\"{attempt(() => try a(1)).map(n => n + 1)} {attempt(() => try a(5)).map(n => n + 1)} {attempt(() => try a(5)).map_error(e => e.n)} {attempt(() => try a(1)).map_error(e => e.n)}\")", "Ok(2) Failed(A(n: 5)) Failed(5) Ok(1)"),
        ("print(\"{[1, 0].validate(a)} {[1, 2, 3].validate(a)}\")", "Ok([1, 0]) Failed([A(n: 2), A(n: 3)])"),
        ("var! f = a.then(x => x + 1).then(x => \"<{x}>\")\nprint(\"{f(1)  catch \"no\"} {f(2) catch \"no\"}\")", "<2> no"),
        ("print(\"{[1, 2].map(add.partial(5))} {add.partial(1).partial(2)()}\")", "[51, 52] 12"),
        ("Int n = 1\nvoid hello() { print(\"hello\") }\nhello.then(() => { n = 2 })()\nprint(\"{n}\")", "hello\n2"),
        ("sendable (Int) => Int g = x => x + 1\nvar! both = g.then(g).partial(1)\nscope s {\n    var! t = s.spawn(both)\n    print(\"{t.join()}\")\n}", "3"),
        // A failed action inside is undone.
        ("store S {\n    Int count\n    action go() {\n        count = 5\n        fail A(1)\n    }\n}\nS! s = S.in_memory()\nvar! r = attempt(() => try s.go())\nString! text = match r {\n    .Ok(_) => \"ok\"\n    .Failed(_) => \"failed\"\n}\nprint(\"{text} {s.count}\")", "failed 0"),
        ("var! r = attempt(() => try a(5))\nmatch r {\n    .Ok(n) => print(\"{n}\")\n    .Failed(A(n)) => print(\"bad {n}\")\n}", "bad 5"),
    ] {
        prints(&[(&format!("{start}{code}"), expected)]);
    }
    stops(&[("var! f = (Int x) => 1 / x\nprint(\"{attempt(() => f(0))}\")", "divides by zero")]);
}

#[test]
fn lazy_sequences() {
    for (code, expected) in [
        ("[1, 2, 3, 4].iterate().map(x => x * 10).filter(x => x > 10).to_list()", "[20, 30, 40]"),
        ("iterate(1, x => x * 2).take(5).to_list()", "[1, 2, 4, 8, 16]"),
        ("iterate(1, x => x + 1).drop(2).take_while(x => x < 6).to_list()", "[3, 4, 5]"),
        ("unfold(3, n => if n == 0 { none } else { (n * n, n - 1) }).to_list()", "[9, 4, 1]"),
        ("[\"a\", \"b\"].iterate().enumerate().to_list()", "[(0, \"a\"), (1, \"b\")]"),
        ("[\"a\", \"b\"].iterate().zip(iterate(1, x => x + 1)).to_list()", "[(\"a\", 1), (\"b\", 2)]"),
        ("[1, 2, 0].iterate().flat_map(n => repeat(n, n)).to_list()", "[1, 2, 2]"),
        ("(1..=5).iterate().chunks(2).to_list()", "[[1, 2], [3, 4], [5]]"),
        ("[1, 2].iterate().cycle().take(5).to_list()", "[1, 2, 1, 2, 1]"),
        ("[1].drop(1).iterate().cycle().to_list()", "[]"),
        ("[1, 2].to_set().iterate().map(x => x + 1).to_list()", "[2, 3]"),
        ("[\"a\": 1].iterate().map(e => e.value).to_list()", "[1]"),
        ("iterate(1, x => x + 1).find(x => x * x > 50)", "8"),
        ("(iterate(1, x => x + 1).any(x => x > 9), [1, 2].iterate().all(x => x > 1), [1, 2].iterate().count(x => x > 1), [1, 2, 3].iterate().fold(\"\", (s, x) => \"{s}{x}\"))", "(true, false, 1, \"123\")"),
        ("[1, 2].iterate().drop(5).to_list()", "[]"),
    ] {
        prints(&[(&format!("print(\"{{{code}}}\")"), expected)]);
    }
    prints(&[
        // Nothing happens before an element is asked for, and nothing more than is needed.
        ("var! s = [1, 2, 3].iterate().map(x => {\n    print(\"make {x}\")\n    return x\n}).take(2)\nprint(\"start\")\nfor x in s { print(\"got {x}\") }\nprint(\"{s.next()}\")", "start\nmake 1\ngot 1\nmake 2\ngot 2\nnone"),
        ("enum Tree<T> {\n    Leaf\n    Node(T value, Tree<T> next)\n}\nvar! s = iterate<Tree<Int>>(.Node(1, .Leaf), t => match t {\n    .Leaf => .Leaf\n    .Node(_, next) => next\n})\nprint(\"{s.take(3).to_list()}\")", "[Node(1, Leaf), Leaf, Leaf]"),
        // A loop that stops early leaves the rest.
        ("var! s = [1, 2, 3, 4].iterate()\nfor x in s {\n    if x == 2 { break }\n}\nprint(\"{s.next()} {s.to_list()} {s.to_list()}\")", "3 [4] []"),
        ("entity Down(Int n): Iterate<Int> {\n    Int? next() {\n        if n == 0 { return none }\n        n -= 1\n        return n + 1\n    }\n}\nfor x in Down(2) { print(\"{x}\") }\nprint(\"{Down(3).map(x => x * 2).to_list()} {Down(4).find(x => x < 3)}\")\n\
          Int total(Iterate<Int> all) => all.fold(0, (a, b) => a + b)\nprint(\"{total(Down(3))} {total([5].iterate())}\")\nT? start<T, I: Iterate<T>>(I items) => items.next()\nprint(\"{start(Down(7))} {start([8].iterate())}\")", "2\n1\n[6, 4, 2] 2\n6 5\n7 8"),
        ("data Bad(Int n)\nentity Lines(Int n): Iterate<Int> {\n    Int? next() fails Bad {\n        n += 1\n        if n > 2 { fail Bad(n) }\n        return n\n    }\n}\nvoid go() fails Bad {\n    for x in try Lines(0) { print(\"{x}\") }\n}\ngo() catch e { print(\"bad {e.n}\") }", "1\n2\nbad 3"),
        ("Int sum = 0\nfor x in iterate(0, n => n + 1).take(200000) { sum += x }\nprint(\"{sum}\")", "19999900000"),
        ("pure Int f(Int[] a) {\n    var! s = a.iterate().map(x => x + 1)\n    return s.fold(0, (x, y) => x + y)\n}\nprint(\"{f([1, 2])}\")", "5"),
    ]);
    stops(&[("print(\"{[1].iterate().take(-1).to_list()}\")", "0 or more"), ("print(\"{[1].iterate().chunks(0).to_list()}\")", "1 or more")]);
}

#[test]
fn calls_at_the_end_need_no_stack() {
    let many = "50000";
    for (code, expected) in [
        ("Int sum(Int n, Int total) => if n == 0 { total } else { sum(n - 1, total + n) }\nprint(\"{sum(MANY, 0)}\")", "1250025000"),
        ("Int down(Int n) {\n    if n == 0 { return 7 }\n    while true { return down(n - 1) }\n}\nprint(\"{down(MANY)}\")", "7"),
        ("Int down(Int n) => match n {\n    0 => 8\n    _ => down(n: n - 1)\n}\nprint(\"{down(MANY)}\")", "8"),
        ("data Bad(Int n)\nInt down(Int n) fails Bad {\n    if n == 0 { fail Bad(9) }\n    return try down(n - 1)\n}\nprint(\"{down(MANY) catch e { e.n }}\")", "9"),
        ("void down(Int n) {\n    if n == 0 {\n        print(\"done\")\n    } else {\n        down(n - 1)\n    }\n}\ndown(MANY)", "done"),
        ("data C(Int by) {\n    Int down(Int n) => if n <= 0 { by } else { down(n - by) }\n}\nprint(\"{C(1).down(MANY)}\")", "1"),
        ("Int down(Int n, Int step = 1) => if n <= 0 { n } else { down(n - step) }\nprint(\"{down(MANY)}\")", "0"),
    ] {
        prints(&[(&code.replace("MANY", many), expected)]);
    }
    stops(&[(&"Int sum(Int n) => if n == 0 { 0 } else { n + sum(n - 1) }\nprint(\"{sum(MANY)}\")".replace("MANY", many), "call each other too deeply")]);
    prints(&[
        // Each round has values of its own.
        ("(() => Int)[] all(Int n, (() => Int)[] out) => if n == 0 { out } else { all(n - 1, out + [() => n]) }\nprint(\"{all(3, []).map(f => f())}\")", "[3, 2, 1]"),
        // Something is left to do after these calls, so they are ordinary ones.
        ("void down(Int n) {\n    defer print(\"{n}\")\n    if n == 0 { return }\n    down(n - 1)\n}\ndown(2)", "0\n1\n2"),
        ("data Bad()\nInt f(Int n) fails Bad {\n    if n == 0 { fail Bad() }\n    return f(n - 1) catch n * 10\n}\nprint(\"{f(2) catch 0}\")", "10"),
        ("Int fact(Int n) => if n < 2 { 1 } else { n * fact(n - 1) }\nprint(\"{fact(5)}\")", "120"),
    ]);
}

#[test]
fn memo_functions_remember() {
    prints(&[
        // Without remembering, this would take longer than anyone can wait.
        ("memo Int paths(Int x, Int y) => if x == 0 or y == 0 { 1 } else { paths(x - 1, y) + paths(x, y - 1) }\nprint(\"{paths(16, 16)} {paths(30, 30)}\")", "601080390 118264581564861424"),
        ("memo(most: 2) Int twice(Int x) => x * 2\nprint(\"{[1, 2, 3, 1, 1].map(twice)}\")", "[2, 4, 6, 2, 2]"),
        ("data Bad(Int n)\nmemo Int f(Int n) fails Bad => if n > 1 { fail Bad(n) } else { n }\nprint(\"{f(5) catch 0} {f(5) catch 1} {f(1) catch 2}\")", "0 1 1"),
        ("data Grid(Int size) {\n    memo Int ways(Int n) => if n < 2 { size } else { ways(n - 1) + ways(n - 2) }\n}\nprint(\"{Grid(1).ways(80)} {Grid(2).ways(3)}\")", "37889062373143906 6"),
        ("Int memo = 5\nmemo += 1\nprint(\"{memo}\")", "6"),
        ("void memo(Int most) { print(\"{most}\") }\nmemo(most: 3)\nmemo(4)", "3\n4"),
    ]);
}

#[test]
fn with_reaches_inside() {
    prints(&[
        ("data City(String name, Int code)\ndata Address(City city, String street)\ndata Person(String name, Address address)\n\
          Person! a = Person(\"Ann\", Address(City(\"Oslo\", 1), \"Main\"))\nPerson! b = a with { address.city.name: \"Cluj\", address.street: \"Long\", name: \"Bo\" }\nprint(\"{b}\")\nprint(\"{a.address.city.name}\")",
         "Person(name: \"Bo\", address: Address(city: City(name: \"Cluj\", code: 1), street: \"Long\"))\nOslo"),
    ]);
}

#[test]
fn collections_with_an_order() {
    prints(&[
        ("SortedSet<Int> s = [5, 2, 3, 2]\nprint(\"{s} {s.first} {s.last} {s.contains(3)} {s.floor(4)} {s.ceiling(4)} {s.floor(1)} {s.range(2, 3)} {s.length}\")\ns += [4, 2]\ns -= [5]\nprint(\"{s} {s.remove(2)} {s.filter(x => x > 2)}\")\nfor x in s { print(\"{x}\") }", "[2, 3, 5] 2 5 true 3 5 none [2, 3] 3\n[2, 3, 4] [3, 4] [3, 4]\n2\n3\n4"),
        ("SortedMap<Int, String> m = [3: \"c\", 1: \"a\"]\nm[2] = \"b\"\nm[1] = \"z\"\nprint(\"{m.entries().map(e => \"{e.key}{e.value}\")} {m[2]} {m[9]} {m.first?.value} {m.floor(0) == none} {m.ceiling(3)?.key} {m.range(2, 9).keys()} {m.remove(2).values()}\")\n\
          print(\"{m.map_values(x => x.length).values()}\")", "[\"1z\", \"2b\", \"3c\"] b none z true 3 [2, 3] [\"z\", \"c\"]\n[1, 1, 1]"),
        ("SortedMap<Int, Int> m = [:]\nm[5] = 1\nvar! n = m.update(5, x => (x ?? 0) + 1).update(4, x => (x ?? 0) + 1)\nprint(\"{n.entries().map(e => (e.key, e.value))} {n.merge([5: 10], (a, b) => a + b)[5]} {m.length} {n.filter((k, v) => k + v > 6).keys()}\")", "[(4, 1), (5, 2)] 12 1 [5]"),
        ("Deque<Int> d = [1, 2]\nd = d.add_first(0).add_last(3)\nprint(\"{d} {d.first} {d.last} {d.get(1)} {d.get(9)} {d.without_first().without_last()} {d.contains(3)} {d.length}\")\nprint(\"{d == d.add_first(7).without_first()} {d.without_first().add_first(0) == d}\")", "[0, 1, 2, 3] 0 3 1 none [1, 2] true 4\ntrue true"),
        // A queue that is used for a long time.
        ("Deque<Int> d = []\nInt sum\nfor i in 0..<3000 {\n    d = d.add_last(i).add_last(i).add_first(-i)\n    sum += d.first ?? 0\n    d = d.without_first()\n    sum += d.first ?? 0\n    d = d.without_first()\n}\nprint(\"{sum} {d.length} {d.first} {d.last}\")", "-2250000 3000 1500 2999"),
        ("PriorityQueue<(Int, String)> q = [(2, \"b\"), (1, \"z\")]\nq = q.add((1, \"a\")).add((3, \"c\"))\nwhile var! next = q.first {\n    print(\"{next}\")\n    q = q.without_first()\n}\nprint(\"{q.is_empty()} {q.without_first().length}\")", "(1, \"a\")\n(1, \"z\")\n(2, \"b\")\n(3, \"c\")\ntrue 0"),
        // Of equal ones, the first that was added comes out first.
        ("data J(Int urgency, String name): Ord {\n    Order compare(J other) => compare(urgency, other.urgency)\n}\nPriorityQueue<J> q = [J(1, \"a\"), J(0, \"b\"), J(1, \"c\")]\nprint(\"{q.add(J(1, \"d\")).add(J(0, \"e\")).to_list().map(j => j.name)}\")\nSortedSet<J> s = [J(1, \"a\"), J(1, \"b\")]\nprint(\"{s.length} {s.contains(J(1, \"x\"))}\")", "[\"b\", \"e\", \"a\", \"c\", \"d\"]\n1 true"),
        ("HashMap<String, Int> h = [\"a\": 1]\nh[\"b\"] = 2\nHashSet<Int> s = [1, 2]\ns += [3]\nprint(\"{h[\"b\"]} {h.length} {s.contains(3)} {s.intersect([3, 4]).length} {HashMap([1: 2])[1]}\")", "2 2 true 1 2"),
        ("Map<Int, Int> m = [2: 1, 1: 5]\nprint(\"{SortedMap(m).keys()} {SortedSet([3, 1])} {SortedSet([2, 1].to_set())} {Deque([1]).add_first(0)} {PriorityQueue([2, 1]).first} {SortedSet<Int>().length}\")", "[1, 2] [1, 3] [1, 2] [0, 1] 1 0"),
        ("SortedMap<Int, Deque<Int>> m\nm[1] = [1]\nm[1] = (m[1] ?? []).add_last(2)\nprint(\"{m[1]} {json.encode(m)} {json.encode(m[1] ?? [])}\")", "[1, 2] [[1,[1,2]]] [1,2]"),
        ("data K(Int n): Ord {\n    Order compare(K other) => compare(other.n, n)\n}\nSortedSet<K> s = try json.decode(\"[\\{\\\"n\\\": 1}, \\{\\\"n\\\": 2}]\")\nDeque<Int> d = try json.decode(\"[3, 4]\")\nprint(\"{s.to_list().map(k => k.n)} {d.without_first()}\")", "[2, 1] [4]"),
        ("Map<Deque<Int>, Int> m = [[1, 2]: 5]\nDeque<Int> d = [0, 1, 2]\nprint(\"{m[d.without_first()]}\")", "5"),
        ("SortedSet<Int> s = [2, 1]\nscope c {\n    var! t = c.spawn(() => s.first)\n    print(\"{t.join()} {s.iterate().map(x => x + 1).to_list()}\")\n}\nparallel for x in s { _ = x }", "1 [2, 3]"),
    ]);
    assert_eq!(tests("test \"t\" for SortedSet<Int> s, Deque<Int> d, PriorityQueue<Int> q, SortedMap<Int, String> m {\n    assert s.to_list().is_sorted() and q.to_list().is_sorted() and m.keys().is_sorted()\n    assert d.add_first(1).without_first() == d\n    assert d.add_last(1).without_last() == d\n    if var! x = q.first { assert q.without_first().length == q.length - 1 and q.to_list().min() == x }\n}"), ["ok"]);
}

#[test]
fn smaller_collections() {
    prints(&[
        ("MultiMap<String, Int> m = [\"a\": 1, \"b\": 2, \"a\": 3]\nm = m.add(\"b\", 4)\nprint(\"{m.get(\"a\")} {m.get(\"x\")} {m.length} {m.keys()} {m.values()} {m.remove(\"a\").length} {m.to_map()} {m.contains_key(\"b\")}\")\nprint(\"{MultiMap([1: [2, 3]])} {m.entries().length} {m == m.add(\"a\", 1)} {json.encode(m)}\")", "[1, 3] [] 4 [\"a\", \"b\"] [1, 3, 2, 4] 2 [\"a\": [1, 3], \"b\": [2, 4]] true\n[1: 2, 1: 3] 4 false {\"a\":[1,3],\"b\":[2,4]}"),
        ("Bag<String> b = [\"x\", \"y\", \"x\"]\nb = b.add(\"z\", times: 3).add(\"y\")\nprint(\"{b.length} {b.count_of(\"x\")} {b.count_of(\"q\")} {b.most_common(2)} {b.remove(\"x\").count_of(\"x\")} {b.remove(\"z\", times: 9).length} {b.to_set().length}\")\nprint(\"{Bag([1, 2, 1]).to_list()} {Bag([1, 2, 1]) == Bag([2, 1, 1])} {Bag([1]).remove(1).contains(1)}\")\nfor x in Bag([5, 5]) { print(\"{x}\") }", "7 2 0 [(\"z\", 3), (\"x\", 2)] 1 4 3\n[1, 1, 2] true false\n5\n5"),
        ("BiMap<String, Int> m = [\"a\": 1, \"b\": 2]\nm[\"c\"] = 1\nm[\"b\"] = 5\nprint(\"{m} {m[\"a\"]} {m[\"c\"]} {m.key_of(5)} {m.key_of(2)} {m.contains_value(1)} {m.remove(\"b\").length} {m.length}\")\nm[\"b\"] = 5\nprint(\"{m} {m.key_of(5)}\")", "[\"b\": 5, \"c\": 1] none 1 b none true 1 2\n[\"b\": 5, \"c\": 1] b"),
        ("BitSet s = [5, 1, 300]\ns += [2]\ns -= [5]\nprint(\"{s} {s.length} {s.first} {s.last} {s.contains(300)} {s.contains(-1)} {s.add(7).remove(300)} {s.intersect([2, 3])} {BitSet([1]).is_subset_of(s)} {s.remove(300).add(300) == s}\")\nfor x in BitSet([9, 8]) { print(\"{x}\") }\nBitSet none_yet\nprint(\"{none_yet.first} {none_yet.is_empty()}\")", "[1, 2, 300] 3 1 300 true false [1, 2, 7] [2] true true\n8\n9\nnone true"),
        ("Grid<Int> g = Grid(2, 3, item: 0)\ng = g.set(0, 1, 5).set(row: 1, column: 2, item: 7)\nprint(\"{g} {g.rows} {g.columns} {g.get(0, 1)} {g.get(2, 0)} {g.row(1)} {g.column(2)} {g.map(x => x + 1).to_list()} {json.encode(g)}\")\nGrid<Int> h = try json.decode(\"[[1, 2], [3, 4]]\")\nprint(\"{h.column(0)} {h == h.set(0, 0, 1)}\")", "[[0, 5, 0], [0, 0, 7]] 2 3 5 none [0, 0, 7] [0, 7] [1, 6, 1, 1, 1, 8] [[0,5,0],[0,0,7]]\n[1, 3] true"),
        ("MultiMap<String, Int> m = try json.decode(\"\\{\\\"a\\\": [1, 2]}\")\nBiMap<String, Int> b = try json.decode(\"\\{\\\"a\\\": 1}\")\nBag<Int> c = try json.decode(\"[1, 1]\")\nBitSet d = try json.decode(\"[3]\")\nprint(\"{m.length} {b.key_of(1)} {c.count_of(1)} {d.first} {json.encode(b)} {json.encode(c)} {json.encode(d)}\")", "2 a 2 3 {\"a\":1} [1,1] [3]"),
        ("Grid<Int> f() => json.decode(\"[[1], [2, 3]]\") catch Grid(0, 0, 0)\nInt g() => json.decode<BitSet>(\"[-1]\").length catch 9\nprint(\"{f()} {g()}\")", "[] 9"),
        ("BitSet s = [1]\nscope c {\n    var! t = c.spawn(() => s.add(2))\n    print(\"{t.join()} {s.iterate().map(x => x + 1).to_list()}\")\n}\nSet<Grid<Int>> all = [Grid(1, 1, 5)]\nprint(\"{all.contains(Grid(1, 1, 5))}\")", "[1, 2] [2]\ntrue"),
    ]);
    stops(&[
        ("BitSet s = [-1]\nprint(\"{s}\")", "numbers from 0 to"),
        ("print(\"{BitSet([1]).add(5000000000)}\")", "numbers from 0 to"),
        ("print(\"{Grid(1, 2, 0).set(1, 0, 5)}\")", "there is no row 1"),
        ("print(\"{Grid(1, 2, 0).set(0, 2, 5)}\")", "there is no column 2"),
        ("print(\"{Grid(-1, 2, 0)}\")", "0 or more rows"),
        ("print(\"{Grid(4000000000, 4000000000, 0)}\")", "not enough memory"),
        ("print(\"{Bag([1]).add(1, times: -1)}\")", "0 or more"),
    ]);
    assert_eq!(tests("test \"t\" for MultiMap<Int, Int> m, Bag<Int> b, BiMap<Int, Int> i, BitSet s, Grid<Int> g {\n    assert m.length == m.values().length and b.length == b.to_list().length\n    for e in i.entries() { assert i.key_of(e.value) == e.key and i[e.key] == e.value }\n    assert s.to_list().length == s.length and s.to_list().is_sorted()\n    assert g.to_list().length == g.rows * g.columns\n}"), ["ok"]);
}

#[test]
fn traits_write_functions() {
    prints(&[
        ("trait Named {\n    String name()\n    String greeting() => \"Hello {name()}\"\n    String twice() => \"{greeting()}, {greeting()}\"\n}\ndata P(String n): Named {\n    String name() => n\n}\n\
          data Q(Int n): Named {\n    String name() => \"q{n}\"\n    String greeting() => \"Hi\"\n}\nentity E(String n): Named {\n    String name() => n\n}\nextend Int: Named {\n    String name() => \"int\"\n}\n\
          String f<T: Named>(T x) => x.twice()\nNamed[] all = [P(\"a\"), Q(1), E(\"e\"), 5]\nprint(\"{all.map(x => x.twice())}\")\nprint(\"{P(\"b\").greeting()} {f(Q(2))} {5.greeting()} {E(\"z\").twice()}\")",
         "[\"Hello a, Hello a\", \"Hi, Hi\", \"Hello e, Hello e\", \"Hello int, Hello int\"]\nHello b Hi, Hi Hello int Hello z, Hello z"),
        ("trait Source<T> {\n    T? at(Int n)\n    T[] all() {\n        T[] out = []\n        while var! x = at(out.length) { out += [x] }\n        return out\n    }\n    T first_or(T other) => at(0) ?? other\n}\ndata L<T>(T[] items): Source<T> {\n    T? at(Int n) => items.get(n)\n}\n\
          data Ones(Int most): Source<Int> {\n    Int? at(Int n) => if n < most { 1 } else { none }\n}\nprint(\"{L([\"a\", \"b\"]).all()} {Ones(3).all()} {Ones(0).first_or(9)} {L([7]).first_or(1)}\")", "[\"a\", \"b\"] [1, 1, 1] 9 7"),
        ("trait A {\n    Int a() => 1\n}\ndata P(Int x): A\nextend String: A { }\nprint(\"{P(0).a()} {\"s\".a()}\")", "1 1"),
        // The type's own function counts, wherever it is written.
        ("trait A {\n    Int a() => 1\n    Int b() => a() + 1\n}\ndata P(Int x) {\n    Int a() => 10\n}\nextend P: A { }\nprint(\"{P(0).b()} {P(0).a()}\")", "11 10"),
    ]);
}

#[test]
fn operators_for_own_types() {
    let vec = "data Vec(Float x, Float y): Add, Subtract, Multiply<Float> {\n    Vec add(Vec other) => Vec(x + other.x, y + other.y)\n    Vec subtract(Vec other) => Vec(x - other.x, y - other.y)\n    Vec multiply(Float by) => Vec(x * by, y * by)\n}\n";
    prints(&[
        (&format!("{vec}var a = Vec(1, 2) + Vec(3, 4) * 2 - Vec(1, 1)\nprint(\"{{a}}\")\na += Vec(1, 0)\na -= Vec(0, 1)\na *= 0.5\nprint(\"{{a}}\")\nVec[] all = [Vec(1, 1)]\nall[0] += Vec(1, 1)\nprint(\"{{all}}\")"), "Vec(x: 6.0, y: 9.0)\nVec(x: 3.5, y: 4.0)\n[Vec(x: 2.0, y: 2.0)]"),
        ("type Euro = distinct Decimal\nextend Euro: Add {\n    Euro add(Euro other) => Euro(value + other.value)\n}\nprint(\"{(Euro(1.5) + Euro(2)).value}\")", "3.5"),
        ("data N(Int n): Multiply {\n    N multiply(N by) => N(n * by.n)\n}\nT square<T: Multiply>(T x) => x * x\nprint(\"{square(N(4)).n}\")", "16"),
        ("enum B: Add {\n    Off\n    On\n    B add(B other) => if self == .On { .On } else { other }\n}\nprint(\"{B.Off + B.On} {B.Off + .Off}\")", "On Off"),
        ("trait Add {\n    Int add()\n}\ndata P(Int x): Add {\n    Int add() => x\n}\nprint(\"{P(4).add()}\")", "4"),
        ("data Box<T: Add>(T item): Add {\n    Box<T> add(Box<T> other) => Box(item + other.item)\n}\ndata N(Int n): Add {\n    N add(N other) => N(n + other.n)\n}\nprint(\"{(Box(N(1)) + Box(N(2))).item.n}\")", "3"),
    ]);
}

#[test]
fn adding_to_a_list_stays_fast() {
    // If each `+=` copied the list, this would take minutes.
    prints(&[("Int[] all = []\nfor i in 0..<60000 { all += [i] }\nprint(\"{all.length}\")", "60000")]);
}

#[test]
fn functions_for_all_numbers() {
    prints(&[
        ("T twice<T: Number>(T x) => x + x\nT total<T: Number>(T[] items) {\n    T sum = 0\n    for x in items { sum += x }\n    return sum\n}\nT plus<T: Number>(T x, T y = 1) => x + y\nBool big<T: Number>(T x) => x > 10 and 5 < x\nT product<T: Number>(T[] items) => items.fold(1, (a, b) => a * b)\nT both<T: Number>(T[] items) => total(items) + product(items) + items.sum()\nmemo T kept<T: Number>(Int _n) => 0\nT count<T: Number>(Int n, T so_far) => if n == 0 { so_far } else { count(n - 1, so_far + 1) }\nString name<T: Number>(T x) => match x { 0 => \"zero\", 1..=9 => \"small\", _ => \"big\" }\nextend<T: Number> T[] {\n    T added => fold(0, (a, b) => a + b)\n    T scaled(T by) => added * by + total(self)\n}\ndata Vec<T: Number>(T x, T y): Ord, Add {\n    Vec<T> add(Vec<T> other) => Vec(x + other.x + 0, y + other.y)\n    T length => x * x + y * y\n}\nFloat[] none_f = []\nDecimal[] none_d = []\nUInt8[] none_u = []\nprint(\"{twice(3)} {twice(1.5)} {total(none_f)} {total(none_d)} {total(none_u)} {total([1, 2])} {total([0.5, 1])}\")\nprint(\"{plus(2)} {plus(2.5)} {big(11)} {big(2.5)} {product(none_f)} {both(none_f)} {both([2.0, 3.0])}\")\nprint(\"{kept<Int>(1)} {kept<Float>(1)} {kept<Int>(1)} {count(5, 0.5)} {name(0.0)} {name(5)} {name(50.5)}\")\nprint(\"{none_f.added} {[1, 2].added} {[1.5].scaled(2)} {none_f.scaled(2)}\")\nprint(\"{Vec(1.5, 2) + Vec(1, 1)} {Vec(3, 4).length} {Vec(1, 2) < Vec(1, 3)}\")", "6 3.0 0.0 0 0 3 1.5\n3 3.5 true false 1.0 1.0 16.0\n0 0.0 0 5.5 zero small big\n0.0 3 4.5 0.0\nVec(x: 2.5, y: 3.0) 25 true"),
        // The task knows the type too.
        ("T total<T: Number>(T[] items) {\n    T sum = 0\n    for x in items { sum += x }\n    return sum\n}\nFloat in_task<T: Number>(T[] items) {\n    scope s {\n        var! t = s.spawn(() => \"{total(items)}\")\n        print(\"{t.join()}\")\n    }\n    return 0\n}\n_ = in_task<Float>([])", "0.0"),
        ("trait Number {\n    Int n()\n}\ndata P(Int x): Number {\n    Int n() => x\n}\nInt f<T: Number>(T t) => t.n()\nprint(\"{f(P(3))}\")", "3"),
    ]);
    stops(&[("T f<T: Number>(T x) => x + 300\nInt8 a = 1\nprint(\"{f(a)}\")", "does not fit")]);
}

#[test]
fn functions_that_must_be_pure() {
    prints(&[("pure U[] each<T, U>(T[] items, (T) => U work) {\n    U[] out = []\n    for x in items { out += [work(x)] }\n    return out\n}\npure Int sum(Int[] a) => each(a, x => x * 2).sum()\nInt add1(Int x) => x + 1\nInt twice(pure (Int) => Int f, Int x) => f(f(x))\npure (Int) => Int triple = x => x * 3\nentity E(pure (Int) => Int rule) {\n    Int n = 1\n    Int shown => rule(n)\n    action go(pure (Int) => Int f) { n = f(n) }\n}\npure (Int, Int) pair() => (1, 2)\nE! e = E(add1)\ntry e.go(x => x + 10)\nvar! k = 4\nprint(\"{sum([1, 2])} {twice(add1, 1)} {twice(triple, 1)} {twice(x => x + k, 1)} {e.shown} {twice(triple.then(triple), 1)} {pair()}\")", "6 3 9 9 12 81 (1, 2)")]);
}

#[test]
fn rules_on_data_and_functions_of_optionals() {
    prints(&[
        ("data Percent(Int value) {\n    rule \"between 0 and 100\": value >= 0 and value <= 100\n    Int doubled => value * 2\n}\ndata Span<T: Ord>(T from, T to) {\n    rule \"in order\": from <= to\n}\ndata Line(String text, Percent vat = Percent(19)) {\n    rule \"has text\": not text.is_empty()\n}\nPercent! half = Percent(50)\nLine! fixed = Line(\"a\", Percent(50))\nPercent? read(Int n) => Percent(n) catch none\nPercent made(Int n) fails RuleBroken => try Percent(n)\nprint(\"{half} {fixed} {read(5)} {read(500)} {Span(1, 2)}\")\n_ = made(101) catch e {\n    print(\"{e}\")\n    half\n}\nLine! other = Line(\"b\") with { vat.value: 7 } catch fixed\nprint(\"{other}\")\n_ = other with { vat.value: 700 } catch e {\n    print(\"{e.message}\")\n    fixed\n}\n_ = other with { text: \"\" } catch e {\n    print(\"{e.message}\")\n    fixed\n}\nPercent[] all = json.decode(\"[\\{\\\"value\\\": 5}, \\{\\\"value\\\": 101}]\") catch e {\n    print(\"{e.message}\")\n    []\n}\nprint(\"{all}\")\nString? name = \"ann\"\nString? no = none\nprint(\"{name.map(n => n.length)} {no.map(n => n.length)} {name.filter(n => n == \"x\")} {name.map(n => if n == \"ann\" { none } else { 1 })}\")\nInt[]? list = [1, 2]\nprint(\"{list.map(l => l.length)} {name.map(n => \"{n}!\") ?? \"none\"}\")", "Percent(value: 50) Line(text: \"a\", vat: Percent(value: 50)) Percent(value: 5) none Span(from: 1, to: 2)\nRuleBroken(message: \"between 0 and 100\")\nLine(text: \"b\", vat: Percent(value: 7))\nbetween 0 and 100\nhas text\n`Percent` breaks the rule \"between 0 and 100\"\n[]\n3 none none none\n2 ann!"),
        ("String? a = \"12\"\nInt? length(String? t) fails E {\n    return try t.map(x => if x == \"\" { fail E(1) } else { x.length })\n}\ndata E(Int n)\nprint(\"{length(a) catch 9} {length(\"\") catch 9} {length(none) catch 9}\")", "2 9 none"),
        ("const Int MOST = 100\ndata Percent(Int value) {\n    rule \"between 0 and 100\": value >= 0 and value <= 100\n}\nconst Percent FULL = Percent(MOST)\nprint(\"{FULL.value}\")", "100"),
        // A computed rule, and one that uses a pure function.
        ("Bool is_even(Int n) => n % 2 == 0\ndata Even(Int n) {\n    rule \"even\": is_even(half * 2) and is_even(n)\n    Int half => n / 2\n}\nfor i in 1..=3 {\n    print(\"{(Even(i) catch Even(0)).n}\")\n}", "0\n2\n0"),
    ]);
}

#[test]
fn made_up_inputs_keep_their_rules() {
    let narrow = "data Percent(Int value) {\n    rule \"narrow\": value >= 1000 and value <= 1100\n}\ndata Price(Decimal d, String unit) {\n    rule \"some\": d > 5000 and unit.length <= 3\n}\n";
    assert_eq!(tests(&format!("{narrow}test \"t\" for Percent[] all, Price p {{\n    assert all.all(x => x.value >= 1000 and x.value <= 1100)\n    assert p.d > 5000 and p.unit.length <= 3\n}}")), ["ok"]);
    // The simplest input that fails keeps the rule too.
    let failed = tests(&format!("{narrow}test \"t\" for Percent p {{\n    assert p.value < 1050\n}}"));
    assert!(failed[0].contains("p = Percent(value: 1050)"), "{failed:?}");
    let never = tests("data Never(Int n) {\n    rule \"no\": n != n\n}\ntest \"t\" for Never _n { assert true }");
    assert!(never[0].contains("no `Never` was found that keeps its rules"), "{never:?}");
}

#[test]
fn constants_are_computed_while_compiling() {
    prints(&[
        ("const Int[] SQUARES = squares(5)\nInt[] squares(Int n) {\n    Int[] out = []\n    for i in 1..=n { out += [i * i] }\n    return out\n}\nconst Int LAST = SQUARES[4] + 1\nassert LAST == 26\nprint(\"{SQUARES} {LAST}\")", "[1, 4, 9, 16, 25] 26"),
        // What can change is made while the program runs, once.
        ("entity E(Int n) {\n    void up() { n += 1 }\n}\nconst E HOLDER = E(4)\nconst (Int) => Int ADD = x => x + 1\nHOLDER.up()\nprint(\"{HOLDER.n} {ADD(1)}\")", "5 2"),
        // This uses a variable, so it waits for its turn.
        ("var x = 1\nprint(\"a\")\nx += 1\nassert x == 2\nassert [1, 2].all(y => y > 0)\nprint(\"b\")", "a\nb"),
        ("Int embed(Int x) => x + 1\nprint(\"{embed(1)}\")", "2"),
    ]);
    stops(&[("var x = 1\nassert x == 2", "this is not true"), ("const Int ONE = 1\nvoid f() { assert ONE == 2 }\nf()", "this is not true")]);
}

#[test]
fn after_an_action() {
    prints(&[("data Oops(String message)\nentity Book(String title) {\n    Bool lent\n    action mark() when not lent { lent = true }\n    after mark() { print(\"marked {title}\") }\n}\nstore Books {\n    table Book all\n    Int sent\n    action add(String t) { return all.add(Book(t)) }\n    action note() { sent += 1 }\n    action lend(Book book, Int n) {\n        try book.mark()\n        if n == 0 { fail Oops(\"zero\") }\n        return n * 2\n    }\n    after lend(book, n) {\n        wait(Duration.millis(5))\n        try note()\n        print(\"lent {book.title} {n} {sent}\")\n        if n == 3 { fail Oops(\"three\") }\n    }\n}\nBooks! b = Books.in_memory()\nBook! x = try b.add(\"x\")\nBook! y = try b.add(\"y\")\nprint(\"{b.lend(x, 0) catch -1}\")\nprint(\"{try b.lend(x, 3)}\")\nprint(\"{b.lend(x, 4) catch -1}\")\nprint(\"{try b.lend(y, 5)}\")\nprint(\"end\")", "-1\n6\n-1\n10\nend\nmarked x\nmarked y\nlent x 3 1\n`after lend` failed with Oops(message: \"three\")\nlent y 5 2"), ("entity Log(String _n)\nstore S {\n    table Log logs\n    Int done\n    action go(Int _n) { done += 0 }\n    after go(n) { try mark(n) }\n    action mark(Int n) { done += n }\n}\nS! s = S.in_memory()\nfor i in 0..<5000 { try s.go(1 + i - i) }\nprint(\"first {s.done}\")\nwait(Duration.millis(1))\nprint(\"then {s.done}\")", "first 0\nthen 5000")]);
    stops(&[("store S {\n    Int n\n    action go() { n += 1 }\n    after go() { print(\"{10 / (n - n)}\") }\n}\nS! s = S.in_memory()\ntry s.go()\nprint(\"here\")\nwait(Duration.millis(1))\ntry s.go()\nprint(\"not here\")", "divides by zero")]);
    assert_eq!(tests("data Oops(String message)\nentity Book(String title) {\n    Bool lent\n    action mark() when not lent { lent = true }\n    after mark() { print(\"marked {title}\") }\n}\nstore Books {\n    table Book all\n    Int sent\n    action add(String t) { return all.add(Book(t)) }\n    action note() { sent += 1 }\n    action lend(Book book, Int n) {\n        try book.mark()\n        if n == 0 { fail Oops(\"zero\") }\n        return n * 2\n    }\n    after lend(book, n) {\n        wait(Duration.millis(5))\n        try note()\n        print(\"lent {book.title} {n} {sent}\")\n        if n == 3 { fail Oops(\"three\") }\n    }\n}\ntest \"waits\" {\n    Books! t = Books.in_memory(after: true)\n    Book! a = try t.add(\"a\")\n    _ = try t.lend(a, 1)\n    assert t.sent == 1\n}\ntest \"does not run\" {\n    Books! t = Books.in_memory()\n    Book! a = try t.add(\"a\")\n    _ = try t.lend(a, 1)\n    assert t.sent == 0\n}"), ["ok"; 2]);
}

#[test]
fn lazy_properties_give_what_plain_ones_give() {
    prints(&[
        ("entity Cat(String name, Cat? friend) {\n    Int age\n    many Cat fans by friend\n    action grow(Int n) { age += n }\n    action like(Cat? c) { friend = c }\n    lazy Int near => age + (friend?.age ?? 0)\n    Int near2 => age + (friend?.age ?? 0)\n    lazy Int fame => fans.length * 100 + fans.iterate().fold(0, (a, c) => a + c.near)\n    Int fame2 => fans.length * 100 + fans.iterate().fold(0, (a, c) => a + c.near2)\n}\nstore Zoo {\n    table Cat cats\n    Int bonus\n    action add(String n) { return cats.add(Cat(n, none)) }\n    action drop(Cat c) { try cats.remove(c) }\n    action pay(Int n) { bonus += n }\n    action fails_later(Cat c) {\n        try c.grow(1000)\n        bonus += slow_total\n        fail Bad(total)\n    }\n    lazy Int slow_total => cats.iterate().fold(bonus, (a, c) => a + c.age)\n    Int total => cats.iterate().fold(bonus, (a, c) => a + c.age)\n    lazy Cat[] old => cats.filter(c => c.age > 50)\n    Cat[] old2 => cats.filter(c => c.age > 50)\n    lazy (Int, Int[]) all => (slow_total, old.map(c => c.fame))\n    (Int, Int[]) all2 => (total, old2.map(c => c.fame2))\n}\ndata Bad(Int n)\nZoo! z = Zoo.in_memory()\nvar seed = 7\nInt next(Int s) => (s * 1103 + 12345) % 1000003\nvar checks = 0\nfor i in 0..<150 {\n    seed = next(seed)\n    var! kind = seed % 7\n    seed = next(seed)\n    var! found = z.cats.get(seed % max(z.cats.length, 1))\n    seed = next(seed)\n    var! d = z.cats.get(seed % max(z.cats.length, 1))\n    if kind == 0 or z.cats.length < 3 { _ = try z.add(\"c{i}\") }\n    if var! c = found {\n        if kind == 1 { try c.grow(seed % 90) }\n        if kind == 2 { try c.like(d) }\n        if kind == 3 { try c.like(none) }\n        if kind == 4 and z.cats.length > 5 { try z.drop(c) }\n        if kind == 5 { try z.pay(1) }\n        if kind == 6 { z.fails_later(c) catch _e { } }\n        assert c.near == c.near2 and c.fame == c.fame2\n    }\n    assert z.slow_total == z.total\n    assert z.old == z.old2\n    assert z.all == z.all2\n    for e in z.cats { assert e.near == e.near2 and e.fame == e.fame2 }\n    checks += 1\n}\nprint(\"{checks}\")", "150"),
        // It runs once for each change. If it ran each time, this would take minutes.
        ("entity N(Int v) {\n    void set(Int x) { v = x }\n    lazy Int slow => work(v)\n}\nInt work(Int n) {\n    var t = 0\n    for i in 0..<20000 { t += i * n }\n    return t\n}\nN! n = N(1)\nvar t = 0\nfor _i in 0..<20000 { t += n.slow }\nn.set(2)\nprint(\"{t == n.slow * 10000}\")", "true"),
        // A rule that reads another entity only through a lazy property still notices its changes.
        ("entity A(B b) {\n    lazy Int twice => b.n * 2\n    rule \"small\": twice < 10\n}\nentity B(Int n) {\n    action up(Int by) { n += by }\n}\nstore S {\n    table A all\n    table B bs\n    action make() {\n        var! b = bs.add(B(1))\n        _ = all.add(A(b))\n        return b\n    }\n}\nS! s = S.in_memory()\nB! b = try s.make()\ntry b.up(3)\nb.up(1) catch e { print(\"{e}\") }\nprint(\"{b.n}\")", "RuleBroken(message: \"small\")\n4"),
    ]);
}

#[test]
fn long_chains_do_not_crash() {
    prints(&[
        ("data Node(Int n, Node? next)\nNode? list\nInt i\nwhile i < 300000 {\n    list = Node(i, list)\n    i += 1\n}\nlist = none\nprint(\"done\")", "done"),
        ("entity Node(Node? next) { }\nNode? list\nInt i\nwhile i < 300000 {\n    list = Node(list)\n    i += 1\n}\nlist = none\nprint(\"done\")", "done"),
    ]);
}

#[test]
fn errors_travel_as_written() {
    let start = "data A(Int n)\ndata B()\nInt f(Int n) fails A | B {\n    if n == 1 { fail A(n) }\n    if n == 2 { fail B() }\n    return n * 10\n}\n";
    let case = |code: &str| format!("{start}{code}");
    prints(&[
        (&case("print(\"{f(1) catch -1} {f(3) catch -1}\")"), "-1 30"),
        (&case("Int g(Int n) => f(n) catch e {\n    match e {\n        A a => a.n + 100\n        B _b => 200\n    }\n}\nprint(\"{g(1)} {g(2)} {g(3)}\")"), "101 200 30"),
        (&case("func g(Int n) {\n    defer print(\"done\")\n    return try f(n)\n}\nprint(\"{g(2) catch 0}\")"), "done\n0"),
        // Errors in a closure pass through the library function that calls it.
        (&case("print(\"{[3, 1, 9].map(n => try f(n)) catch []}\")"), "[]"),
        // `try` inside a `catch` leaves the function; the `catch` does not see it.
        (&case("Int id(Int n) fails B => if n < 0 { fail B() } else { n }\nInt g() fails A | B => id(try f(1)) catch 5\nInt! x = g() catch e {\n    match e {\n        A _a => 1\n        B _b => 2\n    }\n}\nprint(\"{x}\")"), "1"),
    ].map(|(a, b): (&String, &str)| (a.as_str(), b)));
    stops(&[(&case("print(\"start\")\n_ = try f(1)"), "9: the program failed with A(n: 1)")]);
}

#[test]
fn json_and_files() {
    let file = TempFile::new("data.json");
    let source = format!(
        "data T(String text, Bool done = false, Decimal cost, Date? due)\nenum S {{ Off, On(Int level) }}\n\
         T[]! all = [T(\"a\\\"b\", true, 1.50, Date(2027, 1, 2)), T(\"é\", cost: 2, due: none)]\n\
         try fs.write_text(\"{0}\", json.encode(all))\nprint(try fs.read_text(\"{0}\"))\n\
         T[]! back = try json.decode(try fs.read_text(\"{0}\"))\nprint(\"{{back == all}}\")\n\
         S[]! s = [.Off, .On(3)]\nprint(json.encode(s))\nS[]! s2 = try json.decode(json.encode(s))\nprint(\"{{s2 == s}}\")\n\
         T! short = try json.decode(\"\\{{\\\"text\\\": \\\"x\\\", \\\"cost\\\": 3.1, \\\"more\\\": [1]}}\")\nprint(\"{{short}}\")",
        file.0
    );
    prints(&[(
        &source,
        "[{\"text\":\"a\\\"b\",\"done\":true,\"cost\":\"1.5\",\"due\":\"2027-01-02\"},{\"text\":\"é\",\"done\":false,\"cost\":\"2\",\"due\":null}]\ntrue\n[\"Off\",{\"On\":{\"level\":3}}]\ntrue\nT(text: \"x\", done: false, cost: 3.1, due: none)",
    )]);
    let decode = |ty: &str, text: &str| format!("data P(Int x)\n{ty}! v = try json.decode(\"{text}\")\nprint(\"{{v}}\")");
    stops(&[
        (&decode("Int[]", "[1, 2.5]"), "`2.5` is not an `Int`"),
        (&decode("Int[]", "[1, 2"), "expected `,` or `]`"),
        (&decode("P", "\\{}"), "`x` is missing"),
        (&decode("P", "\\{\\\"x\\\": \\\"1\\\"}"), "in `x`: expected a number, found text"),
        (&decode("Int", "01"), "not valid"),
        (&decode("Int8", "200"), "does not fit in `Int8`"),
    ].map(|(a, b): (&String, &str)| (a.as_str(), b)));
}

// ---------------------------------------------------------------- Entities

const SHOP: &str = "
entity Owner(String name) {
    many Shop shops by owner
    rule \"an owner has a name\": not name.is_blank()
    action rename(String new_name) { name = new_name }
}
entity Shop(Owner! owner, Int size) {
    Shop? rival
    Shop[] friends
    rule \"shops fit their owner\": size <= owner.name.length * 10
    action grow(Int by) when by > 0 { size += by }
    action set_rival(Shop other) { rival = other }
    action befriend(Shop other) { friends += [other] }
    action grow_twice(Int by) {
        try grow(by)
        grow(-by) catch e { _ = e }
        try grow(by)
    }
}
store Town {
    table Owner owners
    table Shop shops
    Int changes
    rule \"at most 3 shops\": shops.length <= 3

    action settle(String name, Int size) {
        var! owner = owners.add(Owner(name))
        changes += 1
        return shops.add(Shop(owner, size))
    }
    action open_shop(Owner owner, Int size) { return shops.add(Shop(owner, size)) }
    action close(Shop shop) { try shops.remove(shop) }
    action leave(Owner owner) { try owners.remove(owner) }
    action leave_all(Owner owner) {
        for shop in owner.shops { try shops.remove(shop) }
        try owners.remove(owner)
    }
    action try_settle(String name, Int size) {
        _ = settle(name, size) catch return false
        return true
    }
    action forget() { _ = Owner(\"x\") }
}
Town! town = Town.in_memory()
Shop! ana = try town.settle(\"Ana\", 10)
";

#[test]
fn broken_rules_undo_everything() {
    let case = |code: &str| format!("{SHOP}_ = ana\n{code}");
    prints(&[
        (&case("_ = town.settle(\"\", 1) catch e {\n    print(\"{e}\")\n    ana\n}\nprint(\"{town.owners.length} {town.shops.length} {town.changes}\")"), "RuleBroken(message: \"an owner has a name\")\n1 1 1"),
        (&case("try ana.owner.rename(\"Al\")\nana.owner.rename(\"\") catch e { print(\"{e}\") }\nprint(ana.owner.name)"), "RuleBroken(message: \"an owner has a name\")\nAl"),
        // Changing one entity can break the rule of another.
        (&case("ana.grow(21) catch e { print(\"{e}\") }\nprint(\"{ana.size}\")\ntry ana.grow(20)\nana.owner.rename(\"Al\") catch e { print(\"{e}\") }\nprint(\"{ana.size} {ana.owner.name}\")"), "RuleBroken(message: \"shops fit their owner\")\n10\nRuleBroken(message: \"shops fit their owner\")\n30 Ana"),
        (&case("ana.grow(0) catch e { print(\"{e}\") }"), "NotAllowed(message: \"`grow` is not allowed now\")"),
        // A failed inner action is undone alone, and the outer one goes on.
        (&case("try ana.grow_twice(2)\nprint(\"{ana.size}\")"), "14"),
        (&case("ana.grow_twice(11) catch e { print(\"{e}\") }\nprint(\"{ana.size}\")"), "RuleBroken(message: \"shops fit their owner\")\n10"),
        // Rules are checked once, after the outermost action.
        (&case("print(\"{town.try_settle(\"Bo\", 5) catch false} {town.try_settle(\"\", 5) catch false}\")\nprint(\"{town.owners.length}\")"), "true false\n2"),
        (&case("_ = try town.open_shop(ana.owner, 1)\n_ = try town.open_shop(ana.owner, 2)\n_ = town.open_shop(ana.owner, 3) catch e {\n    print(\"{e}\")\n    ana\n}\nprint(\"{ana.owner.shops.map(s => s.size)}\")"), "RuleBroken(message: \"at most 3 shops\")\n[10, 1, 2]"),
    ].map(|(a, b): (&String, &str)| (a.as_str(), b)));
    stops(&[(&case("try town.forget()"), "this new `Owner` was not added to its table")]);
}

#[test]
fn removing_follows_links() {
    let case = |code: &str| format!("{SHOP}_ = ana\n{code}");
    prints(&[
        (&case("town.leave(ana.owner) catch e { print(\"{e}\") }\nprint(\"{town.owners.length}\")"), "StillReferenced(message: \"a `Shop` still needs this `Owner`\")\n1"),
        (&case("Shop! bo = try town.settle(\"Bo\", 1)\ntry ana.set_rival(bo)\ntry ana.befriend(bo)\ntry ana.befriend(ana)\ntry town.close(bo)\nprint(\"{ana.rival == none} {ana.friends.length} {town.shops.length} {bo.size}\")\nbo.grow(1) catch e { print(\"{e}\") }"), "true 1 1 1\nNotAllowed(message: \"this `Shop` was removed\")"),
        (&case("Owner! owner = ana.owner\ntry town.leave_all(owner)\nprint(\"{town.owners.length} {town.shops.length}\")\n_ = town.open_shop(owner, 1) catch e { print(\"{e}\")\n ana }\nprint(\"{town.shops.length}\")"), "0 0\nNotAllowed(message: \"a `Shop` cannot hold a removed `Owner`\")\n0"),
        (&case("Shop! bo = try town.open_shop(ana.owner, 3)\nprint(\"{town.shops.map(s => s.id == bo.id)} {ana == bo}\")\ntry town.close(ana)\nprint(\"{bo.owner.shops.length}\")"), "[false, true] false\n1"),
    ].map(|(a, b): (&String, &str)| (a.as_str(), b)));
}

#[test]
fn failed_removals_put_everything_back() {
    let source = "
entity Item(Int n) { Item? next
 action link(Item other) { next = other } }
data Full()
store Box {
    table Item items
    action add(Int n) { return items.add(Item(n)) }
    action drop_first_two() {
        try items.remove(items[0])
        try items.remove(items[0])
        fail Full()
    }
}
Box! box = Box.in_memory()
Item! a = try box.add(1)
Item! b = try box.add(2)
Item! c = try box.add(3)
try c.link(a)
try a.link(b)
box.drop_first_two() catch e { print(\"{e}\") }
print(\"{box.items.map(i => i.n)} {c.next == a} {a.next == b}\")
try a.link(c)
print(\"{a.next == c}\")";
    prints(&[(source, "Full\n[1, 2, 3] true true\ntrue")]);
}

#[test]
fn plain_entities_and_exposed_parts() {
    prints(&[
        ("entity Counter(Int start) {\n    Int n = 1\n    Int total => start + n\n    func add(Int by = 1) { n += by }\n}\nCounter! c = Counter(10)\nvar! same = c\nc.add()\nsame.add(by: 5)\nprint(\"{c.n} {c.total} {c == same} {c == Counter(10)}\")", "7 17 true false"),
        ("entity P(String name) { String loud => name.uppercase() }\nentity E(P! person) { expose person.name, person.loud }\nentity F(E! e) { expose e.loud }\nprint(\"{E(P(\"ana\")).name} {F(E(P(\"bo\"))).loud}\")", "ana BO"),
        ("entity B(Int[] xs) {\n    func change() {\n        xs[0] = 9\n        for var x in xs { x += 1 }\n    }\n}\nB! b = B([1, 2])\nb.change()\nprint(\"{b.xs}\")", "[10, 3]"),
    ]);
}

#[test]
fn many_small_actions_stay_fast() {
    let source = "
entity Item(Int n) { rule \"positive\": n >= 0 }
store Box {
    table Item items
    action add(Int n) { return items.add(Item(n)) }
}
Box! box = Box.in_memory()
Int i
while i < 5000 {
    try box.add(i)
    i += 1
}
print(\"{box.items.map(x => x.n).sum()}\")";
    let start = std::time::Instant::now();
    prints(&[(source, "12497500")]);
    assert!(start.elapsed().as_secs() < 10, "took {:?}", start.elapsed());
}

// ---------------------------------------------------------------- Tests

#[test]
fn test_blocks_report_what_failed() {
    let results = tests(
        "data A()\ndata B()\nInt f(Int n) fails A | B {\n    if n == 0 { fail A() }\n    return n\n}\n\
         test \"a\" { assert try f(1) == 1 }\ntest \"b\" { assert try f(1) + 1 == 1 }\n\
         test \"c\" { assert f(0) fails A }\ntest \"d\" { assert f(0) fails B }\ntest \"e\" { assert f(1) fails A }\n\
         test \"f\" { _ = try f(0) }\ntest \"g\" { assert [1].is_empty() }",
    );
    let expected = [
        "ok",
        "8: this is not true | the left side is 2, and the right side is 1",
        "ok",
        "10: this was expected to fail with `B` | it failed with A",
        "11: this was expected to fail with `A`, but it did not fail | ",
        "12: the test failed with A | ",
        "13: this is not true | ",
    ];
    assert_eq!(results, expected);
}

#[test]
fn sets() {
    prints(&[
        ("Set<Int> s = [3, 1, 3]\ns += [2, 1]\nprint(\"{s} {s.length} {s.contains(2)} {s.contains(9)} {s.is_empty()}\")", "[3, 1, 2] 3 true false false"),
        ("Set<String> s\nprint(\"{s} {s.is_empty()}\")\ns = [\"a\"]\nprint(\"{s}\")", "[] true\n[\"a\"]"),
        ("Set<Int> a = [1, 2, 3]\nSet<Int> b = [3, 2, 5]\nprint(\"{a + b} {a - b} {a.intersect(b)} {a.remove(1)} {a}\")", "[1, 2, 3, 5] [1] [2, 3] [2, 3] [1, 2, 3]"),
        ("Set<Int> a = [1, 2]\nprint(\"{a == [2, 1]} {[1] == a} {a.is_subset_of([1, 2, 3])} {a.is_subset_of([1])}\")", "true false true false"),
        // Finding elements still works after some were left out.
        ("Set<Int> a = [1, 2, 3, 4]\na -= [1, 3]\na += [4, 1]\nprint(\"{a} {a.contains(2)} {a.contains(3)}\")", "[2, 4, 1] true false"),
        ("var s = [\"b\", \"a\", \"b\"].to_set()\nfor x in s { s += [\"{x}{x}\"] }\nprint(\"{s.to_list().sort_by(x => x)}\")", "[\"a\", \"aa\", \"b\", \"bb\"]"),
        ("Int f(Set<Int> s = [1, 1]) => s.length\nprint(\"{f()} {f([1, 2, 2])}\")", "1 2"),
        ("Set<Set<Int>> s = [[1, 2], [2, 1], []]\nMap<Set<Int>, Int> m = [[1, 2]: 5]\nprint(\"{s} {m[[2, 1]]}\")", "[[1, 2], []] 5"),
        ("Set<T> unique<T: Hash>(T[] items) => items.to_set()\nprint(\"{unique([1, 1])}\")", "[1]"),
        ("Set<Date> a = [Date(2027, 1, 2)]\nSet<Date> b = try json.decode(json.encode(a))\nSet<Int> c = try json.decode(\"[1, 1]\")\nprint(\"{a == b} {c}\")", "true [1]"),
    ]);
}

#[test]
fn buffers() {
    prints(&[
        ("var! b = Buffer<Int>()\nb.add(1)\nb.add_all([2, 3])\nb[0] = 9\nb[1] += 5\nprint(\"{b.length} {b[0]} {b[1]} {b.get(7)} {b.is_empty()}\")\nb.swap(0, 2)\nprint(\"{b.remove_last()} {b.freeze()} {b.length} {b.remove_last()}\")", "3 9 7 none false\n9 [3, 7] 0 none"),
        ("var! b = Buffer([1, 2, 3])\nb.resize(5, 0)\nb.resize(4, 0)\nprint(\"{b.freeze()}\")\nb.add(1)\nb.clear()\nprint(\"{b.length}\")", "[1, 2, 3, 0]\n0"),
        // Lists never change, whichever way they share elements with a buffer.
        ("Int[]! a = [1, 2]\nvar! b = Buffer(a)\nb[0] = 5\nvar! c = b.freeze()\nvar! d = Buffer(c)\nd[1] = 6\nprint(\"{a} {c} {d.freeze()}\")", "[1, 2] [5, 2] [5, 6]"),
        // All names and functions reach the same buffer.
        ("void fill(Buffer<Int> b) { b.add(7)\n b[0] += 1 }\nBuffer<Int>! b = Buffer()\nvar! same = b\nfill(b)\nprint(\"{same.freeze()} {b.length}\")", "[8] 0"),
        ("entity Grid { Buffer<Int> cells = Buffer([1, 2])\n void set() { cells[0] = 4 } }\nvar! g = Grid()\ng.set()\ng.cells[1] *= 5\nprint(\"{g.cells[0]} {g.cells[1]}\")", "4 10"),
        ("data P(Int x, Int y)\nvar! b = Buffer([P(1, 2)])\nb[0].y = 5\nvar! rows = [Buffer([1]), Buffer([2])]\nrows[1][0] = 3\nvar! l = Buffer([[1, 2]])\nl[0][1] = 8\nprint(\"{b[0]} {rows[1][0]} {l[0]}\")", "P(x: 1, y: 5) 3 [1, 8]"),
        // A loop goes over what was there when it began.
        ("var! b = Buffer([1, 2])\nfor x in b { b.add(x * 10) }\nprint(\"{b.freeze()}\")", "[1, 2, 10, 20]"),
        ("Buffer<T> doubled<T>(T[] all) {\n var! b = Buffer(all)\n b.add_all(all)\n return b\n}\nprint(\"{doubled([1]).freeze()}\")", "[1, 1]"),
        // In an action, a buffer of its own is fine.
        ("store S {\n Int[] all\n action go() {\n var! b = Buffer(all)\n b.add(3)\n b[0] += 1\n all = b.freeze()\n }\n}\nS! s = S.in_memory()\ntry s.go()\nprint(\"{s.all}\")", "[4]"),
    ]);
    stops(&[
        ("var! b = Buffer([1])\nprint(\"{b[1]}\")", "there is no element 1; the buffer has 1, counted from 0"),
        ("var! b = Buffer([1])\nb[-1] = 2", "there is no element -1"),
        ("var! b = Buffer([1])\nb.swap(0, 3)", "there is no element 3"),
        ("var! b = Buffer([1])\nb.resize(-1, 0)", "0 or more"),
        ("var! b = Buffer([1])\nb.resize(Int.max, 0)", "not enough memory"),
    ]);
}

#[test]
fn entities_are_equal_if_they_are_the_same_one() {
    prints(&[(
        "entity Dog(String name) {}\nDog! a = Dog(\"x\")\nDog! b = Dog(\"x\")\nDog! c = a\nDog? d = a\nprint(\"{a == b} {a == c} {d == a} {[a].contains(b)}\")",
        "false true true false",
    )]);
}

#[test]
fn files_are_read_and_written() {
    let file = TempFile::new("lines.txt");
    let path = &file.0;
    prints(&[(
        &format!("void go() fails IoError {{\n use f = try fs.create(\"{path}\")\n try f.write(\"one\\ntwo\\r\\n\")\n try f.write(\"é\\n\\nlast\")\n}}\ntry go()\n\
                  void more() fails IoError {{\n use f = try fs.append(\"{path}\")\n try f.write(\"!\")\n}}\ntry more()\n\
                  void lines() fails IoError {{\n use f = try fs.open(\"{path}\")\n while true {{\n String! line = try f.read_line() ?? break\n print(\"[{{line}}]\")\n }}\n print(\"{{try f.read_line()}}\")\n}}\ntry lines()\n\
                  void parts() fails IoError {{\n use f = try fs.open(\"{path}\")\n var! start = try f.read_bytes(3)\n print(\"{{start.hex()}} {{(try f.read_text()).length}} {{(try f.read_bytes(5)).length}}\")\n}}\ntry parts()"),
        "[one]\n[two]\n[é]\n[]\n[last!]\nnone\n6f6e65 14 0",
    )]);
    // While one task reads, others take their turns.
    prints(&[(
        &format!("Int count() fails IoError {{\n use f = try fs.open(\"{path}\")\n var n = 0\n while true {{\n _ = try f.read_line() ?? break\n n += 1\n }}\n return n\n}}\n\
                  scope s {{\n var! a = s.start(() => try count())\n var! b = s.start(() => try count())\n print(\"{{a.join() catch 0}} {{b.join() catch 0}}\")\n}}"),
        "5 5",
    )]);
    let missing = format!("{path}.missing");
    stops(&[
        (&format!("use f = try fs.open(\"{missing}\")\n_ = try f.read_line()"), "cannot open"),
        (&format!("var! f = try fs.open(\"{path}\")\nf.close()\nf.close()\n_ = try f.read_line()"), "is closed"),
        (&format!("use f = try fs.open(\"{path}\")\ntry f.write(\"a\")"), "opened for reading"),
        (&format!("use f = try fs.append(\"{path}\")\n_ = try f.read_text()"), "opened for writing"),
        (&format!("use f = try fs.open(\"{path}\")\n_ = try f.read_bytes(-1)"), "0 or more"),
    ]);
    std::fs::write(path, [0xff, 0xfe]).unwrap();
    stops(&[(&format!("use f = try fs.open(\"{path}\")\n_ = try f.read_line()"), "not text in UTF-8")]);
}

#[test]
fn use_closes_at_the_end_of_the_block() {
    let door = "entity Door(String name) {\n void close() { print(\"close {name}\") }\n}\ndata Bad(Int n)\n";
    prints(&[
        // The last one first, together with `defer`.
        (&format!("{door}void go() {{\n use _a = Door(\"a\")\n defer print(\"between\")\n use b = Door(\"b\")\n print(\"in {{b.name}}\")\n}}\ngo()\nprint(\"after\")"), "in b\nclose b\nbetween\nclose a\nafter"),
        // Leaving early closes too.
        (&format!("{door}void go(Int n) fails Bad {{\n use _a = Door(\"{{n}}\")\n if n == 1 {{ return }}\n fail Bad(n)\n}}\ntry go(1)\ngo(2) catch e {{ print(\"{{e}}\") }}\nfor i in [3, 4] {{\n use _d = Door(\"{{i}}\")\n if i == 3 {{ continue }}\n break\n}}"), "close 1\nclose 2\nBad(n: 2)\nclose 3\nclose 4"),
        // If opening fails, there is nothing to close.
        (&format!("{door}Door open() fails Bad {{ fail Bad(1) }}\nvoid go() fails Bad {{ use _a = try open() }}\ngo() catch _e {{ print(\"no\") }}"), "no"),
        ("var! (to, from) = channel<Int>(capacity: 2)\nvoid fill(Sender<Int> to) {\n use out = to\n out.send(1)\n}\nfill(to)\nprint(\"{from.receive()} {from.receive()}\")", "1 none"),
    ]);
}

#[test]
fn generated_sets_shrink() {
    let results = tests(
        "test \"a\" for Set<Int> s { assert s.length < 2 }\n\
         test \"b\" for Set<Int8> a, Set<Int8> b { assert (a - b) + a.intersect(b) == a\n assert a.is_subset_of(a + b) }\n\
         test \"c\" for Set<Int> s { assert not s.to_list().any(x => x > 9) }",
    );
    assert!(results[0].contains("it fails when s = [0, ") || results[0].contains(", 0]"), "{}", results[0]);
    assert_eq!(results[1], "ok");
    assert!(results[2].contains("it fails when s = [10]"), "{}", results[2]);
}

#[test]
fn removing_an_entity_drops_it_from_sets() {
    prints(&[(
        "entity A(String name) { }\nentity B(Set<A> all) { }\nstore S {\n table A items\n table B holders\n\
         action fill() {\n var! a = items.add(A(\"a\"))\n var! b = items.add(A(\"b\"))\n holders.add(B([a, b, a]))\n }\n\
         action drop() { try items.remove(items[0]) }\n}\nS! s = S.in_memory()\ntry s.fill()\ntry s.drop()\n\
         print(\"{s.holders[0].all.to_list().map(a => a.name)} {s.holders[0].all.contains(s.items[0])}\")",
        "[\"b\"] true",
    )]);
}

#[test]
fn generated_inputs_find_the_simplest_failure() {
    let results = tests(
        "test \"a\" for Int x { assert x < 10 }\n\
         test \"b\" for Int x { assert x +% 1 != Int.min or x == Int.max }\n\
         test \"c\" for Int[] xs { assert xs.length < 3 }\n\
         test \"d\" for String s, Bool b { assert s.is_empty() or not b }\n\
         test \"e\" for Int x { assert x + 1 > x }\n\
         enum T { Leaf, Node(T[] parts) }\ndata D(Decimal m, Date d, Float f, Map<Char, Int8> cs, (Int, Bool)? o, T t)\n\
         test \"f\" for D x { D! y = try json.decode(json.encode(x))\n assert y == x }",
    );
    assert!(results[0].ends_with("it fails when x = 10; the left side is 10, and the right side is 10"), "{}", results[0]);
    assert_eq!(results[1], "ok");
    assert!(results[2].contains("it fails when xs = [0, 0, 0]"), "{}", results[2]);
    assert!(results[3].contains("it fails when s = \"a\" and b = true"), "{}", results[3]);
    assert!(results[4].contains("too large") && results[4].contains("x = 9223372036854775807"), "{}", results[4]);
    assert_eq!(results[5], "ok");
}

#[test]
fn a_list_can_hold_functions_with_different_errors() {
    let shared = "data Bad(Int n)\ndata Worse(String why)\n\
        Int load(Int n) fails Bad { if n > 2 { fail Bad(n) }\n return n }\n\
        Int parse(Int n) fails Worse { if n == 2 { fail Worse(\"two\") }\n return n }\n\
        T pick<T, E>((() => T fails E)[] works, Int i) fails E => try works[i]()\n\
        for i in [0, 1, 2] {\n var! n = pick([() => try load(3), () => try parse(2), () => 7], i) catch e {\n\
        match e {\n Bad b => b.n * 10\n Worse w => w.why.length\n }\n }\n print(\"{n}\")\n}";
    prints(&[(shared, "30\n3\n7")]);
}
