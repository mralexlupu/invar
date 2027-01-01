//! Programs of machine code must do exactly what the interpreter does, down to the words of each message.
#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::process::{Command, Output};

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("invar_native_test_{}_{name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }
    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }
    fn start(&self, program: &str, args: &[&str]) -> (Option<i32>, String, String) {
        shown(Command::new(program).args(args).current_dir(&self.0).output().unwrap())
    }
    fn invar(&self, args: &[&str]) -> (Option<i32>, String, String) {
        self.start(env!("CARGO_BIN_EXE_invar"), args)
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

/// Runs each program both ways. Returns what they print, and the first line of their error.
fn same(name: &str, sources: &[&str]) -> Vec<(String, String)> {
    let folder = Folder::new(name);
    let results = sources.iter().enumerate().map(|(i, source)| {
        let file = format!("app{i}.invar");
        folder.write(&file, source);
        let expected = folder.invar(&["run", &file]);
        let built = folder.invar(&["build", "--native", &file]);
        assert_eq!(built, (Some(0), format!("app{i}\n"), String::new()), "{source}");
        let found = folder.start(folder.0.join(format!("app{i}")).to_str().unwrap(), &[]);
        assert_eq!(found, expected, "\n{source}");
        (found.1, found.2.lines().next().unwrap_or_default().to_string())
    });
    results.collect()
}

fn prints(name: &str, source: &str, expected: &str) {
    assert_eq!(same(name, &[source]), [(format!("{}\n", expected.trim()), String::new())], "{source}");
}

/// Programs that stop with a message.
fn stops(name: &str, cases: &[(&str, &str)]) {
    let sources: Vec<&str> = cases.iter().map(|(source, _)| *source).collect();
    for ((_, error), (source, expected)) in same(name, &sources).iter().zip(cases) {
        assert!(error.contains(expected), "{source}\nexpected: {expected}\nfound: {error}");
    }
}

#[test]
fn the_first_sample() {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../samples/01_hello.invar")).unwrap();
    prints("hello", &source, "Hello, world!");
}

#[test]
fn numbers() {
    prints(
        "numbers",
        r#"
print("{7 / 2} {-7 / 2} {-7 % 3} {2 + 3 * 4} {-9223372036854775808}")
Int lowest = Int.min
print("{lowest % -1} {Int.max +% 1} {Int.min -% 1} {Int.max *% 2}")
Int8 a = 127
UInt8 b = 0
print("{a +% 1} {b -% 1} {a - 1} {UInt8.max} {Int16.min} {UInt64.max}")
UInt64 big = 18446744073709551615
print("{big} {big / 2} {big % 10} {big > 1} {b < UInt8.max} {a > -1} {big.to_float()} {big *% big}")
Float x = 5
Float zero
print("{x / 2} {x} {-x} {Int.max.to_float()} {0.1 + 0.2} {1.0 / 3.0} {0.0000001} {x / zero} {-zero}")
Float odd = zero / zero
print("{odd} {odd == odd} {odd != odd} {odd < 1.0} {x >= 5.0}")
"#,
        "3 -3 -1 14 -9223372036854775808\n0 -9223372036854775808 9223372036854775807 -2\n-128 255 126 255 -32768 18446744073709551615\n\
        18446744073709551615 9223372036854775807 5 true true true 1.8446744073709552e19 1\n\
        2.5 5.0 -5.0 9.223372036854776e18 0.30000000000000004 0.3333333333333333 1e-7 inf -0.0\nNaN false true false true",
    );
}

#[test]
fn text() {
    prints(
        "text",
        r#"
String! name = "Ștefan \"x\" \\ \{"
print(name)
print("{name.length} {name.uppercase()} {name.lowercase()} [{"  a b ".trim()}] {"".is_empty()} {" ".is_blank()}")
print("{"banana".replace("an", "AN")} {"banana".contains("nan")} {"banana".starts_with("ba")} {"banana".ends_with("x")}")
print("{"a" < "b"} {"b" <= "a"} {"é" == "é"} {name != name} {'a' < 'b'} {'ș'} {true}")
String s = "a"
s = "{s}{s}"
s = s
s = "{s}{s.uppercase()}"
String empty
print("")
print("{s}{empty}")
"#,
        "Ștefan \"x\" \\ {\n14 ȘTEFAN \"X\" \\ { ștefan \"x\" \\ { [a b] true true\nbANANa true true false\ntrue false true false true ș true\n\naaAA",
    );
}

#[test]
fn control_flow() {
    prints(
        "flow",
        r#"
const Int LIMIT = double(4)
const String TITLE = "n{LIMIT}"

Int double(Int n) => n * 2
Int fib(Int n) => if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
Bool is_even(Int n) => if n == 0 { true } else { is_odd(n - 1) }
Bool is_odd(Int n) => if n == 0 { false } else { is_even(n - 1) }

func greet(String name, String greeting = "Hi {TITLE}", Int times = LIMIT - 7) {
    String out
    for _ in 1..=times { out = "{out}{greeting} {name};" }
    return out
}

String size(Int n) => match n {
    0 => "none"
    1..=9 => "few"
    -1 => "minus"
    m if m < 0 => "below {m}"
    m => "many {m}"
}

Int find(String text) {
    Int i
    while true {
        String! next = "{text}{i}"
        i += 1
        if i == 3 { continue }
        if next.ends_with("5") { return i }
        for j in 0..<10 {
            String! inner = "{next}{j}"
            if inner.length > 1 and j > 2 { break }
        }
    }
}

Bool noisy(String s, Bool result) {
    print(s)
    return result
}

void nothing() { }
void early(Int n) {
    if n > 1 { return }
    print("early {n}")
}

print("{fib(20)} {is_even(7)} {double(LIMIT)} {TITLE}")
print(greet("Ana"))
print(greet(times: 2, name: "Bo", greeting: "Yo"))
for n in -2..=1 { print(size(n)) }
print("{size(12)} {find("x")}")
if noisy("a", false) and noisy("b", true) { print("no") } else if noisy("c", true) or noisy("d", true) { print("yes") }
for i in Int.max - 1..=Int.max { print("{i}") }
for i in 3..<3 { print("{i}") }
nothing()
early(1)
early(2)
_ = greet("unused")
Int total
for i in 1..=100 {
    if i % 2 == 0 { continue }
    if i > 50 { break }
    total += i
}
print("{total} {if total > 5 { "big" } else { "small" }}")
match greet("a", "b", 1) {
    "b a;" => print("text")
    _ => print("other")
}
"#,
        "6765 false 16 n8\nHi n8 Ana;\nYo Bo;Yo Bo;\nbelow -2\nminus\nnone\nfew\nmany 12 6\na\nc\nyes\n9223372036854775806\n9223372036854775807\nearly 1\n625 big\ntext",
    );
}

#[test]
fn data_and_enums() {
    prints(
        "data",
        r#"
data Point(Int x, Int y = START) {
    Int sum => x + y
    Point moved(Int by = sum) => Point(x + by, y)
    Bool is_far() { return self.sum > 10 }
}
const Int START = 2
const Point ORIGIN = Point(0, 0)
data Line(Point from, Point to, String? name, Char end = 'e', Float width = 1)
data Empty
type UserId = distinct Int
type Title = distinct String
data User(UserId id, Title title)
enum Shape {
    Circle(Float radius)
    Rect(Float width, Float height)
    Named(String name, Shape inner)
    Nothing

    Float area => match self {
        .Circle(r) => 3.0 * r * r
        .Rect(w, h) => w * h
        .Named(_, inner) => inner.area
        .Nothing => 0.0
    }
}
extend Int { Int doubled() => self * 2 }

Int depth(Shape s) => match s {
    .Named("stop", _) => -1
    .Named(name, .Named(other, _)) if name == other => 100
    .Named(_, inner) => depth(inner) + 1
    _ => 0
}

var! p = Point(y: 5, x: 1)
print("{p} {Point(1)} {p.sum} {p.moved()} {p.moved(100).is_far()} {p with { x: p.y }} {ORIGIN}")
print("{p == Point(1, 5)} {p != ORIGIN} {Empty()} {Empty() == Empty()} {4.doubled()}")
Line line = Line(p, ORIGIN, "a\"b")
print("{line} {line with { name: none, from: line.to }}")
line = line with { name: "c" }
print("{line.from.x} {line.name ?? "?"} {line == line} {line == (line with { width: 2 })}")
User! user = User(UserId(7), Title("Dr"))
print("{user} {user.id.value + 1} {user.title.value.length} {user.id == UserId(7)}")
Shape s = .Named("a", .Named("b", Shape.Rect(2, 3.5)))
print("{s} {s.area} {depth(s)} {s == .Nothing} {Shape.Nothing}")
print("{depth(.Named("a", .Named("a", s)))} {depth(.Named("x", .Named("stop", s)))}")
s = .Circle(1)
print("{s.area}")
"#,
        "Point(x: 1, y: 5) Point(x: 1, y: 2) 6 Point(x: 7, y: 5) true Point(x: 5, y: 5) Point(x: 0, y: 0)\n\
        true true Empty true 8\n\
        Line(from: Point(x: 1, y: 5), to: Point(x: 0, y: 0), name: \"a\\\"b\", end: 'e', width: 1.0) \
        Line(from: Point(x: 0, y: 0), to: Point(x: 0, y: 0), name: none, end: 'e', width: 1.0)\n\
        1 c true false\nUser(id: 7, title: \"Dr\") 8 2 true\n\
        Named(\"a\", Named(\"b\", Rect(2.0, 3.5))) 7.0 2 false Nothing\n100 0\n3.0",
    );
}

#[test]
fn optionals() {
    prints(
        "optionals",
        r#"
data Node(Int n, Node? next, String? label, Bool? flag) {
    Int? after => next?.n
    Int known => if next != none { next.n } else { -1 }
}
Int classify(Int? n) => match n {
    none => 0
    1 => 10
    2..=4 => 15
    x if x > 10 => x + 1
    x => x
}
Int? half(Int n) => if n % 2 == 0 { n / 2 } else { none }
String first(String? a, String? b) => a ?? b ?? "neither"
func checked(String? s) {
    String! text = s ?? return "missing"
    return text.uppercase()
}

Node! last = Node(1, none, "end", false)
Node! list = Node(2, last, none, none)
print("{list} {list.after} {last.after} {list.known} {last.known}")
print("{list.next?.label?.length} {last.next?.label?.length} {last.next?.next?.n ?? 9} {list.next?.label?.replace("e", "E").uppercase()}")
print("{classify(none)} {classify(1)} {classify(3)} {classify(50)} {classify(7)}")
print("{half(4)} {half(3)} {half(8) == 4} {half(3) == none} {half(4) != half(3)} {half(3) == half(5)} {list.flag == last.flag}")
print("{first("a", none)} {first(none, "b")} {first(none, none)} {checked("x")} {checked(none)}")
Int? n
print("{n}")
n = half(10)
if n != none { n += 1 }
print("{n}")
if var! x = n { print("x {x}") } else { print("no") }
if var! x = half(1) { print("x {x}") } else { print("no") }
Node? at = list
while var! node = at {
    at = node.next
    if node.n == 2 { continue }
    print("node {node.n} {node.label ?? "-"}")
}
Int? count = 16
while var! c = count {
    if c == 2 { break }
    count = half(c)
}
print("{count} {at == none}")
String? text = "t"
if text == none or text.is_empty() { print("empty") } else { print(text) }
print("{Int.parse("12")} {Int.parse("1x")} {Int.parse("9223372036854775808")} {Float.parse("1.5")} {Float.parse("inf")} {Int8.from(200)} {UInt64.from(-1)} {UInt8.from(255)} {UInt64.parse("18446744073709551615")} {Int8.parse("-128")}")
Int? picked = if list.n == 2 { none } else { 3 }
Float? wide = match list.n { 2 => 4, _ => none }
print("{picked} {wide}")
"#,
        "Node(n: 2, next: Node(n: 1, next: none, label: \"end\", flag: false), label: none, flag: none) 1 none 1 -1\n\
        3 none 9 END\n0 10 15 51 7\n2 none true true true true false\na b neither X missing\nnone\n6\nx 6\nno\nnode 1 end\n2 true\nt\n\
        12 none none 1.5 none none none 255 18446744073709551615 -128\nnone 4.0",
    );
}

#[test]
fn errors() {
    let start = r#"
data TooBig(Int n)
data Odd(String why)
enum Trouble { Small, Other(String text) }
Int check(Int n) fails TooBig | Odd | Trouble {
    String! held = "held {n}"
    if n > 100 { fail TooBig(n) }
    if n % 2 == 1 { fail Odd("{n} in {held}") }
    if n == 0 { fail Trouble.Small }
    if n == 2 { fail Trouble.Other(held) }
    return n / 2
}
"#;
    let code = r#"
void quiet(Int n) fails TooBig | Odd | Trouble { _ = try check(n) }
func twice(Int n) => try check(try check(n))
Int always() fails Odd { fail Odd("always") }
data Box(Int size) {
    Int inside() fails TooBig | Odd | Trouble => try check(size)
}
String name(Int n) {
    Int! found = check(n) catch e {
        return match e {
            TooBig(1000) => "thousand"
            TooBig(size) => "big {size}"
            Odd o => o.why
            Trouble t => "trouble {t}"
        }
    }
    return "ok {found}"
}
print("{check(8) catch -1} {check(3) catch -1} {twice(8) catch -1} {twice(6) catch -2}")
print("{name(8)}, {name(1000)}, {name(101)}, {name(5)}, {name(0)}, {name(2)}")
quiet(5) catch e { print("{e}") }
quiet(4) catch e { print("{e}") }
for i in 0..=3 {
    Int! n = check(i) catch -i
    print("{n}")
}
print("{Box(3).inside() catch 7} {Box(4).inside() catch 7} {always() catch 1}")
print("a{check(4) catch 0}{"b{check(1) catch 5}"}c")
String! text = fs.read_text("missing.txt") catch e { e.message }
print(text)
try fs.write_text("made.txt", "héllo")
print(try fs.read_text("made.txt"))
for i in 1..=3 {
    Int! n = check(i * 2) catch continue
    print("round {n}")
}
"#;
    prints(
        "errors",
        &format!("{start}{code}"),
        "4 -1 2 -2\nok 4, thousand, big 101, 5 in held 5, trouble Small, trouble Other(\"held 2\")\nOdd(why: \"5 in held 5\")\n\
        0\n-1\n-2\n-3\n7 2 1\na2b5c\ncannot read missing.txt: No such file or directory (os error 2)\nhéllo\nround 2\nround 3",
    );
    stops("uncaught", &[
        (&format!("{start}print(\"start\")\n_ = try check(3)"), "the program failed with Odd(why: \"3 in held 3\")"),
        (&format!("{start}fail Trouble.Other(\"x\")"), "the program failed with Other(\"x\")"),
        ("data A(Int n) { Int f => f }\nprint(\"{A(1).f}\")", "functions call each other too deeply"),
    ]);
}

#[test]
fn long_chains_are_freed() {
    prints(
        "chain",
        "data Node(Int n, Node? next)\nNode? list\nfor i in 1..=3000000 { list = Node(i, list) }\nlist = none\nprint(\"done\")",
        "done",
    );
}

#[test]
fn bugs_stop_the_program_with_the_same_message() {
    stops("bugs", &[
        ("print(\"first\")\nInt a = Int.max\na += 1\nprint(\"{a}\")", "the result is too large for its type"),
        ("Int a = Int.min\nprint(\"{-a}\")", "too large"),
        ("Int a = Int.min\nprint(\"{a / -1}\")", "too large"),
        ("UInt8 a = 3\nprint(\"{a - 4}\")", "too large"),
        ("Int a\nprint(\"{1 % a}\")", "this divides by zero"),
        ("String s\nprint(\"ab\".replace(s, \"x\"))", "cannot look for empty text"),
        ("const Int AA = b()\nInt b() => AA + 1\nprint(\"{AA}\")", "the constant `AA` needs its own value"),
    ]);
}

#[test]
fn endless_recursion_is_stopped() {
    stops("deep", &[("Int f(Int n) => f(n)\nprint(\"{f(1)}\")", "functions call each other too deeply")]);
}

/// Text or objects that are left behind in a loop would fill the memory that this allows.
#[test]
fn text_is_freed() {
    let folder = Folder::new("memory");
    let source = r#"
String grow(String s, Int i) {
    String! long = "{s}{s}{s}{s}{s}{s}{s}{s}{i}"
    for _ in 1..=3 {
        String! other = "{long}{match long { m if m.is_empty() => m, m => m.uppercase() }}"
        if i % 2 == 0 { return "{other}{if i % 4 == 0 { return long } else { s }}" }
        if i % 3 == 0 { break }
    }
    return long
}
data Bad(String why)
data Pair(String a, Pair? next, Int? n)
enum Tree { Leaf(Pair pair), Node(Tree left, Tree right) }
func half(Pair p, Int i) {
    if i % 2 == 1 { fail Bad("odd {p.a}") }
    return p with { a: "{p.a}{i}", next: p }
}
Int size(Tree t) => match t {
    .Leaf(Pair(a, next, n)) if next != none => a.length + next.a.length + (n ?? 1)
    .Leaf(p) => p.a.length
    .Node(l, .Node(_, r)) if size(r) < 0 => size(l)
    .Node(l, r) => size(l) + size(r)
}
Int work(String text, Int i) {
    Pair! first = Pair(text, none, none)
    Pair! second = half(first, i) catch e { Pair(e.why, first, i) }
    Pair! third = half(half(second, i) catch first, i + 1) catch second
    Pair! found = half(third, i) catch return size(.Node(.Leaf(third), .Leaf(first)))
    while var! p = found.next {
        if p.a.length > 0 { break }
    }
    return size(.Node(.Leaf(found), .Node(.Leaf(second), .Leaf(third)))) + (found.next?.next?.a.length ?? 0)
}
String! text = "0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789"
Int total
for i in 1..=1000000 { total += grow(text, i).length + work(text, i) }
print("{total}")
"#;
    folder.write("app.invar", source);
    assert_eq!(folder.invar(&["build", "--native", "app.invar"]).0, Some(0));
    // In KB, with 256 MB for the stack.
    let (code, _, error) = folder.start("sh", &["-c", "ulimit -v 500000 && ./app"]);
    assert_eq!((code, error.as_str()), (Some(0), ""));
}

#[test]
fn messages_do_not_name_folders() {
    let folder = Folder::new("names");
    std::fs::create_dir(folder.0.join("secret")).unwrap();
    folder.write("secret/maths.invar", "pub Int half(Int a, Int b) => a / b");
    folder.write("secret/app.invar", "import maths\nprint(\"{half(1, 0)}\")");
    assert_eq!(folder.invar(&["build", "--native", "secret/app.invar", "-o", "made"]).0, Some(0));
    let (code, _, error) = folder.start("./made", &[]);
    assert_eq!(code, Some(1));
    assert!(error.contains("--> maths.invar:1:31") && !error.contains("secret"), "{error}");
}

#[test]
fn a_closed_output_is_reported() {
    let folder = Folder::new("output");
    folder.write("app.invar", "print(\"a\")");
    assert_eq!(folder.invar(&["build", "--native", "app.invar"]).0, Some(0));
    let (code, _, error) = folder.start("sh", &["-c", "./app > /dev/full"]);
    assert_eq!(code, Some(1));
    assert!(error.starts_with("error: cannot write the output: No space left") && error.contains("app.invar:1:1"), "{error}");
}

#[test]
fn what_cannot_be_compiled_is_refused() {
    let folder = Folder::new("refused");
    for (source, expected) in [
        ("Int[] a = [1]\nprint(\"{a}\")", "a list or set cannot be compiled"),
        ("Date? a\nprint(\"{a}\")", "a value of this type cannot be compiled"),
        ("trait T { Int f() }\ndata A(): T { Int f() => 1 }\nT! a = A()\nprint(\"{a.f()}\")", "a value of this type cannot be compiled"),
        ("Decimal a = 1.5\nprint(\"{a}\")", "a `Decimal` cannot be compiled"),
        ("defer print(\"a\")", "`defer` cannot be compiled"),
        ("entity A(Int n) { }\nA! a = A(1)\nprint(\"{a.n}\")", "a value of this type cannot be compiled"),
        ("T same<T>(T a) => a\nprint(\"{same(1)}\")", "a generic function cannot be compiled"),
        ("var! f = () => 1\nprint(\"{f()}\")", "a closure cannot be compiled"),
    ] {
        folder.write("app.invar", source);
        let (code, out, error) = folder.invar(&["build", "--native", "app.invar"]);
        assert_eq!((code, out.as_str()), (Some(1), ""), "{source}");
        assert!(error.contains(expected), "{source}\n{error}");
        assert!(!folder.0.join("app").exists());
    }
}

#[test]
fn only_its_own_programs_are_replaced() {
    let folder = Folder::new("replaced");
    folder.write("app.invar", "print(\"a\")");
    folder.write("app", "mine");
    let (code, _, error) = folder.invar(&["build", "--native", "app.invar"]);
    assert!(code == Some(1) && error.contains("was not made by `invar build`"), "{error}");
    std::fs::remove_file(folder.0.join("app")).unwrap();
    for args in [&["build", "--native", "app.invar"][..], &["build", "--native", "app.invar"], &["build", "app.invar"], &["build", "--native", "app.invar"]] {
        assert_eq!(folder.invar(args).0, Some(0));
        assert_eq!(folder.start("./app", &[]), (Some(0), "a\n".into(), String::new()));
    }
}
