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
fn samples() {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../samples/01_hello.invar")).unwrap();
    prints("hello", &source, "Hello, world!");
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../samples/03_shapes.invar")).unwrap();
    prints("shapes", &source, "12.56636\n12.0");
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../samples/04_config.invar")).unwrap();
    prints("config", &source, "Using defaults: IoError(message: \"cannot read config.json: No such file or directory (os error 2)\")\nlight, 16");
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../samples/05_traits.invar")).unwrap();
    prints("sample_traits", &source, "Dune, 612 pages\n9");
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
fn lists() {
    prints(
        "lists",
        r#"
data P(Int x, String name = "p")
data Box(P[] items, Map<String, Int[]> more)
Int[] a = [3, 1, 2]
Int[]! b = a
a += [4]
a[0] += 10
a[1] = a.length
print("{a} {b} {a.length} {a.first} {a.last} {a.get(1)} {a.get(-1)} {a.get(9)} {a[2]}")
String[] words = ["b", "a"]
words += words
words[3] = "z{words[0]}"
print("{words} {words.join("-")} {words.contains("a")} {words.contains("q")} {words == ["b", "a", "b", "zb"]} {words.to_set()}")
Box box = Box([P(1), P(2, "q")], ["k": [1, 2]])
Box! copy = box
box.items[1].name = "changed"
box.items[0].x += 5
box.more["k"][1] = 7
box.more["new"] = a
print("{box} {copy}")
Int[][] grid = [[1, 2], [3]]
Int[]! row = grid[0]
grid[0][1] = 9
grid[1] += [4]
print("{grid} {row} {grid.map(r => r.sum())}")
Int[] none_yet
Float[]! floats = [0.5, 1, 2]
UInt8[]! small = [1, 2]
Bool[]! flags = [true, false]
Char[]! signs = ['a', '\n']
print("{none_yet} {none_yet.first} {none_yet.sum()} {floats} {floats.sum()} {small.sum()} {flags} {signs} {none_yet.is_empty()}")
print("{a.take(2)} {a.drop(3)} {a.take(99)} {a.reverse()} {a.remove_at(1)} {a[1..<3]} {a[2..]} {a[..=0]} {a[4..]} {a}")
print("{a.enumerate()} {a.zip(words)} {"a,b,,c".split(",")} {" x  y ".split_whitespace()} {"1\n2\n".lines()}")
(Int, String) pair = (1, "one")
var! (n, text) = pair
var (count, rest) = ([1, 2, 3].length, ["r"])
count += n
rest += [text]
print("{pair} {n} {text} {count} {rest} {pair == (1, "one")}")
String shape(Int[] l) => match l {
    [] => "empty"
    [x] => "one {x}"
    [0, .., 0] => "zeros"
    [first, ..middle, last] => "{first} {middle} {last}"
}
print("{shape([])} {shape([5])} {shape([0, 1, 0])} {shape([1, 2])} {shape([1, 2, 3, 4])}")
String both(Int x, String? y) => match (x, y) {
    (1, none) => "one"
    (_, name) => "{x}{name}"
}
print("{both(1, none)} {both(1, "a")}")
"#,
        "[13, 4, 2, 4] [3, 1, 2] 4 13 4 4 none none 2\n\
        [\"b\", \"a\", \"b\", \"zb\"] b-a-b-zb true false true [\"b\", \"a\", \"zb\"]\n\
        Box(items: [P(x: 6, name: \"p\"), P(x: 2, name: \"changed\")], more: [\"k\": [1, 7], \"new\": [13, 4, 2, 4]]) \
        Box(items: [P(x: 1, name: \"p\"), P(x: 2, name: \"q\")], more: [\"k\": [1, 2]])\n\
        [[1, 9], [3, 4]] [1, 2] [10, 7]\n\
        [] none 0 [0.5, 1.0, 2.0] 3.5 3 [true, false] ['a', '\\n'] true\n\
        [13, 4] [4] [13, 4, 2, 4] [4, 2, 4, 13] [13, 2, 4] [4, 2] [2, 4] [13] [] [13, 4, 2, 4]\n\
        [(0, 13), (1, 4), (2, 2), (3, 4)] [(13, \"b\"), (4, \"a\"), (2, \"b\"), (4, \"zb\")] [\"a\", \"b\", \"\", \"c\"] [\"x\", \"y\"] [\"1\", \"2\"]\n\
        (1, \"one\") 1 one 4 [\"r\", \"one\"] true\nempty one 5 zeros 1 [] 2 1 [2, 3] 4\none 1a",
    );
}

#[test]
fn maps_and_sets() {
    prints(
        "maps",
        r#"
enum Color { Red, Mix(Int a, Int b) }
data Key(String name, Int[] parts)
Map<String, Int> counts
for word in "the cat and the dog and the end".split(" ") { counts[word] = (counts[word] ?? 0) + 1 }
Map<String, Int>! before = counts
counts["cat"] = (counts["cat"] ?? 0) + 10
print("{counts} {before["cat"]} {counts["nobody"]} {counts.length} {counts.contains_key("dog")}")
for entry in counts.entries().sort_by(e => -e.value).take(2) { print("{entry.key}={entry.value} {entry}") }
counts = counts.remove("the").remove("missing")
print("{counts.keys()} {counts.values()} {before.length} {counts.is_empty()}")
counts["the"] = 0
print("{counts}")
Map<Key, Color>! odd = [Key("a", [1]): .Red, Key("a", [1, 2]): .Mix(1, 2)]
print("{odd[Key("a", [1, 2])]} {odd[Key("b", [])]} {odd == [Key("a", [1, 2]): Color.Mix(1, 2), Key("a", [1]): Color.Red]}")
Map<Int, Map<Color, String[]>> deep = [1: [Color.Red: ["x"]]]
deep[2] = [:]
deep[1][Color.Red] = ["x", "y"]
print("{deep}")
Set<Int> primes = [2, 3, 5, 3]
Set<Int>! even = [2, 4]
primes += [7]
print("{primes} {primes + even} {primes - even} {primes.intersect(even)} {primes.contains(5)} {primes.remove(2)} {primes.length}")
print("{primes == [7, 5, 3, 2]} {even.is_subset_of(primes)} {primes.intersect(even).is_subset_of(primes)} {primes.to_list().reverse()}")
for p in primes { print("{p}") }
Map<Int, Int> many
for i in 0..<5000 { many[i * 7919 % 5003] = i }
Int found
for i in 0..<5003 { if many.contains_key(i) { found += 1 } }
for i in 0..<4000 { many = many.remove(i) }
print("{found} {many.length} {many[4500] != none}")
"#,
        "[\"the\": 3, \"cat\": 11, \"and\": 2, \"dog\": 1, \"end\": 1] 1 none 5 true\n\
        cat=11 \"cat\": 11\nthe=3 \"the\": 3\n[\"cat\", \"and\", \"dog\", \"end\"] [11, 2, 1, 1] 5 false\n\
        [\"cat\": 11, \"and\": 2, \"dog\": 1, \"end\": 1, \"the\": 0]\nMix(1, 2) none true\n\
        [1: [Red: [\"x\", \"y\"]], 2: [:]]\n[2, 3, 5, 7] [2, 3, 5, 7, 4] [3, 5, 7] [2] true [3, 5, 7] 4\n\
        true false true [7, 5, 3, 2]\n2\n3\n5\n7\n5000 1002 true",
    );
}

#[test]
fn closures() {
    prints(
        "closures",
        r#"
data Bad(Int n)
data Counter(Int start) {
    (() => Int) reader() => () => start * 2
}
extend Int { Int plus(Int b) => self + b }
Int twice(Int x) => x * 2
Int? maybe(Int x) => if x > 1 { x } else { none }
Int half(Int x) fails Bad => if x % 2 == 0 { x / 2 } else { fail Bad(x) }
Int apply((Int) => Int f, Int x) => f(f(x))
Int? weak((Int) => Int? f) => f(1)
Int risky((Int) => Int fails Bad f, Int x) fails Bad => try f(x)
void each((Int) => void f) { for i in 1..=3 { f(i) } }
(Int) => Int adder(Int by) => x => x + by
Int count
var! add = () => { count += 1 }
add()
add()
count *= 10
add()
print("{count} {adder(3)(4)} {apply(twice, 3)} {apply(x => x - count, 50)} {weak(twice)} {weak(x => x)}")
String[] log
each(i => { log += ["{i}"] })
var! nested = (Int a) => (Int b) => {
    count += a * b
    return "{a}{b}{count}{log}"
}
print(nested(2)(3))
print("{log} {count}")
(() => Int)[] all
for i in [1, 2, 3] {
    Int mine = i
    all += [() => {
        mine += 1
        return mine * i
    }]
}
print("{all.map(f => f())} {all.map(f => f())}")
print("{risky(half, 8) catch 0} {risky(half, 7) catch 0} {risky(twice, 7) catch 0} {risky(x => try half(x + 1), 7) catch 0}")
print("{[2, 4].map(half) catch []} {[2, 3].map(half) catch e { [e.n] }} {[1, 2, 3].map(n => try half(n) ) catch [0]}")
print("{Counter(4).reader()()} {5.plus(6)}")
(Int) => Int f = twice
f = x => x + count
print("{f(1)} {[1, 2].map(f)} {maybe(1)}")
(() => Int) simple = () => count
simple = () => if count > 0 { 1 } else { simple() }
var! deep = () => () => () => "deep"
print("{simple()} {deep()()()}")
"#,
        "21 7 12 8 2 1\n2327[\"1\", \"2\", \"3\"]\n[\"1\", \"2\", \"3\"] 27\n[2, 6, 12] [3, 8, 15]\n\
        4 0 14 4\n[1, 2] [3] [0]\n8 11\n28 [28, 29] none\n1 deep",
    );
}

#[test]
fn list_functions() {
    prints(
        "functions",
        r#"
data Person(String name, Int age, String? pet)
data Bad(Int n)
Person[]! all = [Person("Ana", 30, none), Person("Bo", 25, "cat"), Person("Cy", 30, none), Person("Di", 7, "dog")]
print("{all.map(p => p.name)} {all.filter(p => p.pet != none).length} {all.find(p => p.age < 20)?.name} {all.find(p => p.age > 99)}")
print("{all.any(p => p.age == 7)} {all.all(p => p.age > 7)} {all.count(p => p.age == 30)}")
print("{all.sort_by(p => p.age).map(p => p.name)} {all.sort_by(p => p.name).last?.name} {all.group_by(p => p.age).entries().map(e => "{e.key}{e.value.map(p => p.name)}")}")
var! (old, young) = all.partition(p => p.age > 25)
print("{old.length} {young.map(p => p.age)} {all.min_by(p => p.age)?.name} {all.max_by(p => p.age)?.name} {all.max_by(p => p.name)?.name}")
print("{all.flat_map(p => [p.name, p.pet ?? "-"])} {all.fold("", (s, p) => "{s}{p.name}")} {all.fold<String[]>([], (l, p) => [p.name] + l)}")
Float zero
print("{[2.5, zero / zero, 1].sort_by(x => x)} {[1.5, 0.5].min_by(x => x)} {["b", "a", "c"].sort_by(x => x)}")
Int seen
Int check(Int n) fails Bad {
    if n == 3 { fail Bad(n) }
    return n
}
for round in 0..=5 {
    String! result = match round {
        0 => "{[1, 2, 3, 4].fold(0, (s, n) => s + try check(n)) catch -1}"
        1 => "{[1, 2, 3, 4].fold("x", (s, n) => "{s}{try check(n)}") catch "failed"}"
        2 => "{[1, 2, 3, 4].sort_by(n => "k{try check(n)}") catch []}"
        3 => "{[1, 2, 3, 4].group_by(n => try check(n) % 2) catch [:]}"
        4 => "{[1, 2, 4].max_by(n => "{try check(n)}") catch none}"
        _ => "{[1, 2, 3, 4].any(n => try check(n) == 2) catch false}"
    }
    print(result)
}
for i in (1..=10).step(3) { seen += i }
for i in (1..=10).reverse().step(4) { print("{i}") }
var! range = 0..<3
for i in range { seen += i }
print("{seen}")
"#,
        "[\"Ana\", \"Bo\", \"Cy\", \"Di\"] 2 Di none\ntrue false 2\n\
        [\"Di\", \"Bo\", \"Ana\", \"Cy\"] Di [\"30[\\\"Ana\\\", \\\"Cy\\\"]\", \"25[\\\"Bo\\\"]\", \"7[\\\"Di\\\"]\"]\n\
        2 [25, 7] Di Ana Di\n[\"Ana\", \"-\", \"Bo\", \"cat\", \"Cy\", \"-\", \"Di\", \"dog\"] AnaBoCyDi [\"Di\", \"Cy\", \"Bo\", \"Ana\"]\n\
        [1.0, 2.5, NaN] 0.5 [\"a\", \"b\", \"c\"]\n-1\nfailed\n[]\n[:]\n4\ntrue\n10\n6\n2\n25",
    );
}

#[test]
fn for_var_changes_the_list() {
    prints(
        "for_var",
        r#"
data P(Int x, String s)
data Box(Int[] items)
P[] all = [P(1, "a"), P(2, "b"), P(3, "c"), P(4, "d")]
P[]! before = all
for var p in all {
    if p.x == 2 { continue }
    p.x *= 10
    p.s = "{p.s}!"
    if p.x == 30 { break }
}
print("{all} {before}")
for var P(x, s) in all { x += s.length }
print("{all.map(p => p.x)}")
Int[][] grid = [[1, 2], [3]]
for var row in grid { for var cell in row { cell += 1 } }
print("{grid}")
Box held = Box([1, 2])
for var n in held.items { n = 0 }
print("{held}")
(Int, String)[] pairs = [(1, "a")]
for var (n, s) in pairs { s = "{s}{n}" }
print("{pairs}")
Int[] numbers = [1, 2, 3]
var! early = () => {
    for var n in numbers {
        n += 100
        if n == 102 { return n }
    }
    return 0
}
print("{early()} {numbers}")
"#,
        "[P(x: 10, s: \"a!\"), P(x: 2, s: \"b\"), P(x: 30, s: \"c!\"), P(x: 4, s: \"d\")] [P(x: 1, s: \"a\"), P(x: 2, s: \"b\"), P(x: 3, s: \"c\"), P(x: 4, s: \"d\")]\n\
        [12, 3, 32, 5]\n[[2, 3], [4]]\nBox(items: [0, 0])\n[(1, \"a1\")]\n102 [101, 102, 3]",
    );
}

#[test]
fn collections_stop_with_the_same_message() {
    stops("collections", &[
        ("Int[] a = [1, 2]\nprint(\"{a[2]}\")", "there is no element 2; the list has 2, counted from 0"),
        ("Int[] a = [1, 2]\nInt i = -1\na[i] = 3\nprint(\"{a}\")", "there is no element -1"),
        ("Int[] a\nprint(\"{a.remove_at(0)}\")", "there is no element 0; the list has 0"),
        ("Int[] a = [1, 2]\nprint(\"{a[1..<3]}\")", "3 lies outside the list, which has 2"),
        ("Int[] a\nprint(\"{a[..=0]}\")", "0 lies outside the list"),
        ("Int[] a\nInt n = -4\nprint(\"{a.take(n)}\")", "`take` needs a count of 0 or more, and this is -4"),
        ("for i in (0..<3).step(0) { print(\"{i}\") }", "`step` needs a number of 1 or more, and this is 0"),
        ("data P(Int x)\nMap<Int, P> m\nm[1].x = 2\nprint(\"{m}\")", "the map has no such key"),
        ("print(\"{[Int.max, 1].sum()}\")", "the result is too large"),
        ("print(\"{\"a\".split(\"\")}\")", "`split` cannot look for empty text"),
        ("data P(Int x)\nP[] a = [P(1)]\nInt late() {\n    print(\"late\")\n    return 1\n}\na[3].x = late()\nprint(\"{a}\")", "there is no element 3"),
    ]);
}

#[test]
fn a_program_gets_its_arguments() {
    let folder = Folder::new("args");
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../samples/02_word_count.invar"), folder.0.join("count.invar")).unwrap();
    folder.write("words.txt", "the cat and The dog\nand the end");
    assert_eq!(folder.invar(&["build", "--native", "count.invar"]).0, Some(0));
    assert_eq!(folder.start("./count", &["words.txt"]), (Some(0), "3  the\n2  and\n1  cat\n1  dog\n1  end\n".into(), String::new()));
    let (code, _, error) = folder.start("./count", &[]);
    assert!(code == Some(1) && error.contains("the program failed with MissingArgument"), "{error}");
}

#[test]
fn decimals_and_dates() {
    prints(
        "decimals",
        r#"
data Line(String name, Int quantity, Decimal price, Int vat = 19) {
    Decimal net => (price * quantity).round(2)
    Decimal total => net + net.percent(vat).round(2)
}
const Decimal RATE = 1.10
Line[]! lines = [Line("a", 3, 19.99), Line("b", 1, 0.005), Line("c", 2, -5, 0)]
for line in lines { print("{line.net} {line.total.to_text(decimals: 2)}") }
print("{lines.map(l => l.total).sum()} {lines.sort_by(l => l.price).map(l => l.name)} {lines.max_by(l => l.total)?.name}")
Decimal a = 10
Int n = 3
UInt8 u = 2
Int64 low = Int64.min
Decimal zero
print("{a + 0.05} {0.05 - a} {a * n} {u * a} {low.to_decimal()} {UInt64.max.to_decimal() * 10} {-a} {zero} {RATE}")
a += 0.2
a *= 1.5
print("{a} {a == 15.30} {a < 15.31} {a >= 15.3} {-a < 0} {[a: 1][15.3]} {[a, 15.30, 2].to_set()}")
print("{a.divide(7, decimals: 4)} {a.divide(0.3, decimals: 0)} {a.round(0)} {Decimal.parse("12.50")} {Decimal.parse("1e5")} {n.to_decimal().percent(50)}")
Decimal? maybe = none
print("{maybe} {maybe ?? 2.5} {match a { 15.3 => "exact", _ => "other" }} {match a { 0..=10 => "low", _ => "high" }}")
Date! day = Date(2028, month: 2, day: 28)
Date! later = day.plus_days(2)
print("{day} {later} {day.days_until(later)} {later.year} {later.month} {later.day} {day < later} {[later, day].sort_by(d => d)}")
print("{Date.parse("2027-02-29")} {Date.parse("2027-02-28")} {Date.today() > day.plus_days(-5000)} {[day: "x"][Date(2028, 2, 28)]}")
"#,
        "59.97 71.36\n0.01 0.01\n-10 -10.00\n61.37 [\"c\", \"b\", \"a\"] a\n\
        10.05 -9.95 30 20 -9223372036854775808 184467440737095516150 -10 0 1.1\n\
        15.3 true true true true 1 [15.3, 2]\n2.1857 51 15 12.5 none 1.5\nnone 2.5 exact high\n\
        2028-02-28 2028-03-01 2 2028 3 1 true [2028-02-28, 2028-03-01]\nnone 2027-02-28 true x",
    );
    stops("decimal_bugs", &[
        ("Decimal a = 1\nprint(\"{a.divide(0, decimals: 2)}\")", "this divides by zero"),
        ("Decimal a = 1\nprint(\"{a.round(29)}\")", "a `Decimal` has 0 to 28 decimals, not 29"),
        ("Decimal a = 1\nInt n = -1\nprint(a.to_text(n))", "a `Decimal` has 0 to 28 decimals, not -1"),
        ("Decimal a = 100000000000000000000\nprint(\"{a * a}\")", "too many digits"),
        ("Int y = 2027\nprint(\"{Date(y, 2, 29)}\")", "there is no date 2027-2-29"),
        ("print(\"{Date(2027, 1, 1).plus_days(99999999)}\")", "outside the years 1 to 9999"),
    ]);
}

#[test]
fn traits() {
    prints(
        "traits",
        r#"
data Bad(Int n)
trait Shape {
    Float area(Float scale = 1)
    String? label()
    Int check(Int n) fails Bad
}
data Square(Float side): Shape {
    Float area(Float scale = 99) => side * side * scale
    String? label() => "square"
    Int check(Int n) => n
}
enum Odd: Shape {
    Dot
    Named(String name)
    Float area(Float scale) => scale
    String label() => match self { .Dot => "dot", .Named(n) => n }
    Int check(Int n) fails Bad { fail Bad(n) }
}
extend String: Shape {
    Float area(Float scale) => self.length.to_float() * scale
    String? label() => none
    Int check(Int n) fails Bad => if n > 1 { n } else { fail Bad(-n) }
}
extend Int[]: Shape {
    Float area(Float scale) => self.sum().to_float()
    String? label() => "list"
    Int check(Int n) fails Bad => n * self.length
}
data Holder(Shape inner, Shape? other = none)
Float total(Shape[] all) => all.map(s => s.area()).fold<Float>(0, (a, b) => a + b)
Float twice<S: Shape>(S shape) => shape.area() + shape.area(scale: 2)
Shape[]! all = [Square(2), Odd.Dot, Odd.Named("n"), "text", [1, 2, 3]]
for s in all { print("{s} {s.area()} {s.area(scale: 0.5)} {s.label() ?? "-"} {s.check(2) catch e { e.n * 100 }}") }
print("{total(all)} {twice(Square(1))} {twice("ab")} {twice(all[0])} {all}")
Shape? some = if all.length > 1 { Odd.Dot } else { none }
Holder! held = Holder("quoted", some)
print("{held} {held.other?.area()} {held.inner.label()} {Holder(Square(1)).other?.label()}")
type Label = distinct String
extend Label: Shape {
    Float area(Float scale) => scale
    String? label() => value
    Int check(Int n) => n
}
Shape! tag = Label("tag")
print("{tag} {[tag]} {tag.label()}")
Shape current = Square(3)
current = "now text"
print("{current}")
"#,
        "Square(side: 2.0) 4.0 2.0 square 2\nDot 1.0 0.5 dot 200\nNamed(\"n\") 1.0 0.5 n 200\ntext 4.0 2.0 - 2\n[1, 2, 3] 6.0 6.0 list 6\n\
        16.0 3.0 6.0 12.0 [Square(side: 2.0), Dot, Named(\"n\"), \"text\", [1, 2, 3]]\n\
        Holder(inner: \"quoted\", other: Dot) 1.0 none none\ntag [\"tag\"] tag\nnow text",
    );
}

#[test]
fn generic_functions() {
    prints(
        "generics",
        r#"
data Bad(Int n)
data Worse(String why)
data Pair(Int a, String b)
trait Named { String title() }
extend Pair: Named { String title() => "{b}{a}" }
extend Int: Named { String title() => "no. {self}" }
T? largest<T: Ord>(T[] items) {
    T best = items.first ?? return none
    for item in items { if item > best { best = item } }
    return best
}
T[] sorted<T, K: Ord>(T[] items, (T) => K by) => items.sort_by(by)
(A, B)[] pairs<A, B>(A[] a, B[] b) {
    (A, B)[] out
    for (i, x) in a.enumerate() { if var! y = b.get(i) { out += [(x, y)] } }
    return out
}
Map<K, Int> tally<K: Hash>(K[] keys) {
    Map<K, Int> counts
    for key in keys { counts[key] = (counts[key] ?? 0) + 1 }
    return counts
}
U[] each<T, U, E>(T[] items, (T) => U fails E work) fails E {
    U[] out
    for item in items { out += [try work(item)] }
    return out
}
String titles<T: Named>(T[] items, String between = ", ") => items.map(i => i.title()).join(between)
T repeat<T>(T value, Int times, (T) => T step) => if times == 0 { value } else { repeat(step(value), times - 1, step) }
() => T later<T>(T value) {
    Int calls
    return () => {
        calls += 1
        if calls > 1 { print("again") }
        return value
    }
}
Int half(Int n) fails Bad => if n % 2 == 0 { n / 2 } else { fail Bad(n) }
Int strict(Int n) fails Bad | Worse {
    if n > 9 { fail Worse("{n}") }
    return try half(n)
}
print("{largest([3, 9, 4])} {largest(["b", "c", "a"])} {largest([1.5, 0.5])} {largest([Date(2027, 1, 2), Date(2027, 1, 3)])} {largest<Int>([])}")
print("{sorted(["ccc", "a", "bb"], s => s.length)} {sorted([1, 2, 3], n => -n)} {pairs([1, 2, 3], ["x", "y"])} {pairs(["k"], [Pair(1, "z")])}")
print("{tally(["a", "b", "a"])} {tally([1, 1])} {tally([Pair(1, "x"), Pair(1, "x")])}")
print("{each([1, 2], x => x * 2)} {each([2, 4], half) catch []} {each([2, 3], half) catch e { [e.n] }}")
print("{each([2, 30], strict) catch e { match e { Bad b => [b.n], Worse w => [w.why.length] } }}")
print("{titles([1, 2])} {titles([Pair(1, "x"), Pair(2, "y")], between: "+")} {repeat("a", 3, s => "{s}{s}")} {repeat(1, 10, n => n * 2)} {later("v")()} {later([1])()}")
"#,
        "9 c 1.5 2027-01-03 none\n[\"a\", \"bb\", \"ccc\"] [3, 2, 1] [(1, \"x\"), (2, \"y\")] [(\"k\", Pair(a: 1, b: \"z\"))]\n\
        [\"a\": 2, \"b\": 1] [1: 2] [Pair(a: 1, b: \"x\"): 2]\n[2, 4] [1, 2] [3]\n[2]\nno. 1, no. 2 x1+y2 aaaaaaaa 1024 v [1]",
    );
}

#[test]
fn json() {
    prints(
        "json",
        r#"
type Id2 = distinct Int
enum Kind { Off, On(Int level, String? note = "n") }
data Inner(Int[] numbers, Map<String, Bool> flags, Map<Int, String> names)
data All(String text, Id2 id, Decimal cost, Date? due, Float f, Char c, UInt8 small, (Int, String) pair, Set<Int> set, Kind[] kinds, Inner inner, Int extra = 7)
All! all = All("q\"\n😀é", Id2(4), 1.50, Date(2027, 1, 2), 2, 'x', 9, (1, "b"), [3, 4], [.Off, .On(3, note: none)], Inner([1], ["a": true], [5: "five"]))
String! text = json.encode(all)
print(text)
All! back = try json.decode(text)
print("{back == all} {json.encode([1.5, 2])}")
Map<Int, Int> nothing
print("{json.encode(nothing)} {(try json.decode<Map<Int, Int>>("\{}")) == nothing} {(try json.decode<Map<Int, Int>>("[[1, 2]]"))}")
Kind! kind = try json.decode("\{\"On\": \{\"level\": 2}}")
print("{kind} {try json.decode<Kind>("\"Off\"")}")
void bad(String text) {
    All! all = json.decode(text) catch e {
        print(e.message)
        return
    }
    print("{all}")
}
bad("")
bad("[1]")
bad("\{}")
bad("\{\"text\": 1}")
bad("\{\"text\": \"a\", \"id\": 1.5}")
bad(text.replace("\"small\":9", "\"small\":900"))
bad(text.replace("2027-01-02", "2027-13-02"))
bad(text.replace("\"Off\"", "\"On\""))
bad(text.replace("\"level\":3", "\"level\":\"3\""))
bad(text.replace("[1,\"b\"]", "[1]"))
bad(text.replace("\"a\":true", "\"a\":null"))
bad(text.replace("[5,\"five\"]", "[5]"))
bad("[".replace("[", "[[[[[[[[[[").replace("[", "[[[[[[[[[[[[[[[[[[[[[[[[["))
"#,
        r#"{"text":"q\"\n😀é","id":4,"cost":"1.5","due":"2027-01-02","f":2.0,"c":"x","small":9,"pair":[1,"b"],"set":[3,4],"kinds":["Off",{"On":{"level":3,"note":null}}],"inner":{"numbers":[1],"flags":{"a":true},"names":[[5,"five"]]},"extra":7}
true [1.5,2.0]
{} true [1: 2]
On(2, "n") Off
expected a value (line 1)
expected a `All`, found a list
`text` is missing
in `text`: expected text, found a number
in `id`: `1.5` is not an `Int`
in `small`: `900` does not fit in `UInt8`
in `due`: `2027-13-02` is not a date such as 2027-01-15
in `kinds`: `Kind` has no variant `On`
in `kinds`: in `level`: expected a number, found text
in `pair`: expected a list, found a list
in `inner`: in `flags`: expected true or false, found null
in `inner`: in `names`: expected a key and a value
this is nested too deeply (line 1)"#,
    );
    // The interpreter cannot do this yet.
    let folder = Folder::new("generic_json");
    folder.write("app.invar", "T? load<T>(String text) => json.decode<T>(text) catch none\nprint(\"{load<Int>(\"5\")} {load<Int[]>(\"[1, 2]\")} {load<Int>(\"x\")}\")");
    assert_eq!(folder.invar(&["build", "--native", "app.invar"]).0, Some(0));
    assert_eq!(folder.start("./app", &[]), (Some(0), "5 [1, 2] none\n".into(), String::new()));
    stops("json_bugs", &[
        ("Float zero\nprint(json.encode([1 / zero]))", "a number that is not finite cannot be written as JSON"),
        ("Int[]! a = try json.decode(\"[1, x]\")\nprint(\"{a}\")", "the program failed with JsonError(message: \"expected a value (line 1)\")"),
    ]);
}

/// Groups of items that link to each other in every way there is, with rules that read other entities.
const HALL: &str = r#"data Bad(Int n)
data Tag(String text, Item? about)
enum Mood { Calm, Upset(Int level) }
entity Group(String name) {
    many Item items by group
    many Item guests by host
    Int limit = 30
    Int total => items.map(i => i.size).sum()
    rule "a group has a name": not name.is_blank()
    rule "a group is not too full": total <= limit
    action rename(String new_name) { name = new_name }
    action set_limit(Int n) when n != limit { limit = n }
}
entity Item(Group! group, Int size) {
    expose group.name, group.total
    Group? host
    Item? next
    Item[] friends
    Set<Item> fans
    Tag[] tags
    Map<String, Int> notes
    Mood mood = .Calm
    Decimal price = 1.5
    rule "sizes are positive": size > 0
    rule "friends are small": friends.all(f => f.size < 9)
    rule "the host differs": host == none or host != group
    action resize(Int n) when n != size { size = n }
    action visit(Group? g) { host = g }
    action link(Item? other) { next = other }
    action befriend(Item other) { friends += [other] }
    action admire(Item other) { fans += [other] }
    action tag(String text, Item? about) { tags += [Tag(text, about)] }
    action note(String key, Int n) {
        notes[key] = n
        mood = .Upset(n)
        price *= 2
    }
    action retag(Int i, String text) { tags[i].text = text }
    action grow_all(Int by) {
        for friend in friends { try friend.resize(friend.size + by) }
        size += by
        if by == 3 { fail Bad(by) }
    }
    action mixed(Int by) {
        try resize(size + by)
        grow_all(by) catch e { _ = e }
        try note("m", by)
    }
}
store Hall {
    table Group groups
    table Item all
    Int changes
    String[] log
    rule "at most 7 items": all.length <= 7
    rule "few changes": changes < 40
    action start(String name) {
        changes += 1
        return groups.add(Group(name))
    }
    action put(Group group, Int size) {
        changes += 1
        log += ["put {size}"]
        return all.add(Item(group, size))
    }
    action drop(Item item) {
        try all.remove(item)
        log += ["drop {item.size}"]
    }
    action close(Group group) { try groups.remove(group) }
    action clear(Group group) {
        for item in group.items { try all.remove(item) }
        try groups.remove(group)
    }
    action swap(Item a, Item b) {
        var! size = a.size
        try a.resize(b.size)
        try b.resize(size)
        try a.befriend(b)
    }
    action try_all(Item a, Item b, Int n) {
        _ = put(a.group, n) catch a
        drop(b) catch e { _ = e }
        a.resize(n) catch return n
        return -n
    }
    action again(Item item) { _ = all.add(item) }
}
String show(Item? item) => if item != none { "{item.size}" } else { "-" }
void dump(Hall hall) {
    print("  {hall.changes} {hall.log} {hall.groups.map(g => "{g.name}/{g.limit}/{g.total}/{g.items.map(i => i.size)}/{g.guests.length}")}")
    for i in hall.all {
        print("  {i.id} {i.size} {i.name} {i.total} {i.host?.name} {show(i.next)} {i.friends.map(f => f.size)} {i.fans.to_list().map(f => f.size)} {i.tags.map(t => "{t.text}{show(t.about)}")} {i.notes} {i.mood} {i.price}")
    }
}
Hall! hall = Hall.in_memory()
Hall! other = Hall.in_memory()
Group[] gs
Item[] is
Group! far = try other.start("far")
Item! far_item = try other.put(far, 2)
Group! near = try hall.start("near")
Item! near_item = try hall.put(near, 2)
gs += [near]
is += [near_item]
_ = gs
_ = is
_ = far_item
"#;

#[test]
fn entities_and_actions() {
    let code = r#"
Item! a = try hall.put(near, 3)
Item! b = try hall.put(near, 4)
dump(hall)
void tell(String? problem) { print(problem ?? "done") }
String? tried(() => void fails NotAllowed | RuleBroken | StillReferenced | Bad work) {
    work() catch e { return match e { NotAllowed n => n.message, RuleBroken r => r.message, StillReferenced s => s.message, Bad b => "bad {b.n}" } }
    return none
}
tell(tried(() => try a.resize(40)))
tell(tried(() => try a.resize(3)))
tell(tried(() => try a.befriend(b)))
tell(tried(() => try b.resize(9)))
tell(tried(() => try a.grow_all(3)))
tell(tried(() => try a.mixed(2)))
tell(tried(() => try a.link(b)))
tell(tried(() => try a.admire(b)))
tell(tried(() => try near.rename(" ")))
tell(tried(() => try hall.close(near)))
dump(hall)
tell(tried(() => try hall.drop(b)))
dump(hall)
tell(tried(() => try b.resize(1)))
tell(tried(() => try a.befriend(b)))
tell(tried(() => try a.visit(far)))
tell(tried(() => try a.tag("x", near_item)))
tell(tried(() => try hall.drop(near_item)))
print("{try hall.try_all(a, a, 2)} {try hall.try_all(a, near_item, 3)}")
dump(hall)
tell(tried(() => try hall.clear(near)))
dump(hall)
print("{far_item.name} {far.items.length} {gs.length} {is.length} {a == b} {[a, b].contains(b)} {a.id == a.id}")
"#;
    let (out, error) = same("entities", &[&format!("{HALL}{code}")]).remove(0);
    assert_eq!(error, "");
    for expected in ["a group is not too full", "`resize` is not allowed now", "friends are small", "bad 3", "a group has a name", "a `Item` still needs this `Group`", "this `Item` was removed", "a `Item` cannot hold a removed `Item`", "a `Item` cannot hold a `Group` of another store", "a `Item` still needs this `Item`"] {
        assert!(out.contains(expected), "{expected}\n{out}");
    }
    stops("entity_bugs", &[
        (&format!("{HALL}Hall! third = Hall.in_memory()\ntry third.again(far_item)"), "this `Item` is already in another store"),
        (&format!("{HALL}try hall.drop(near_item)\ntry hall.again(near_item)"), "this `Item` was removed, so it cannot be added again"),
        ("entity A(Int n) { }\nstore S {\n    table A as\n    action go() { _ = A(1) }\n}\nS! s = S.in_memory()\ntry s.go()", "this new `A` was not added to its table before the action ended"),
        ("store S {\n    Int n\n    rule \"positive\": n > 0\n}\nS! s = S.in_memory()\nprint(\"{s.n}\")", "a new `S` breaks its own rule \"positive\""),
    ]);
}

/// The model of the invoicing app, without its window and file.
#[test]
fn the_invoicing_model() {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../samples/12_invoicing_app.invar")).unwrap();
    let (model, _) = source.split_once("// ---------------------------------------------------------------- Window").unwrap();
    let code = r#"
Date! day = Date(2027, 1, 15)
Books! books = Books.in_memory()
Customer! acme = try books.add_customer("Acme", "billing@acme.example")
Invoice! invoice = try books.start_invoice(acme)
books.issue(invoice, day) catch e { print("{e}") }
try invoice.add_line(Line("Design", 2, 50, 20))
try invoice.add_line(Line("Hosting", 1, 12.5, 9))
try books.issue(invoice, day)
invoice.pay(200, day) catch e { print("{e}") }
invoice.pay(0.005, day) catch e { print("{e}") }
try invoice.pay(33.63, day)
print(document(invoice))
print("{acme.owed} {invoice.status(day.plus_days(30))} {invoice.status(day.plus_days(31))} {books.next_number}")
books.remove_customer(acme) catch e { print("{e}") }
try invoice.pay(100, day)
print("{invoice.status(day)} {acme.invoices.length}")
"#;
    prints(
        "invoicing",
        &format!("{model}{code}"),
        "NotAllowed(message: \"`issue` is not allowed now\")\nRuleBroken(message: \"payments do not exceed the total\")\nNotAllowed(message: \"`pay` is not allowed now\")\n\
        Invoice 1\nTo: Acme\n\n2 x Design: 120.00\n1 x Hosting: 13.63\n\nNet: 112.50\nVAT: 21.13\nTotal: 133.63\n\
        100 Open Overdue 2\nStillReferenced(message: \"a `Invoice` still needs this `Customer`\")\nPaid 1",
    );
}

/// Objects that refer to each other, a million times. They would take far more than the memory that this allows.
#[test]
fn circles_are_freed() {
    let folder = Folder::new("circles");
    let source = r#"
data Box(Node[] held, Map<String, Node> named)
entity Node(Int n, String text) {
    Node? next
    Box? box
    () => Int work = () => 1
    void tie(Node other) {
        next = other
        box = Box([self, other], ["me": self])
        work = () => n + other.n
    }
}
entity Item(String name) {
    Item? friend
    action meet(Item other) { friend = other }
}
store Shop {
    table Item all
    action add(String name) { return all.add(Item(name)) }
}
Int recursive(Int n) {
    (Int) => Int f = x => x
    f = x => if x > 0 { f(x - 1) + 1 } else { 0 }
    return f(n)
}
Node! kept = Node(1, "kept")
kept.tie(kept)
String! long = "0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789"
Int total
for i in 1..=300000 {
    var! (a, b) = (Node(i, "{long}{i}"), Node(2, "{long}{long}"))
    a.tie(b)
    b.tie(a)
    total += a.work() + recursive(3)
    if i % 10 == 0 {
        Shop! shop = Shop.in_memory()
        Item! x = try shop.add("{long}{i}")
        Item! y = try shop.add(long)
        try x.meet(y)
        try y.meet(x)
        total += shop.all.length
    }
}
print("{total} {kept.work()} {kept.next?.box?.held.length} {kept.box?.named["me"]?.text}")
"#;
    folder.write("app.invar", source);
    assert_eq!(folder.invar(&["build", "--native", "app.invar"]).0, Some(0));
    let (code, out, error) = folder.start("sh", &["-c", "ulimit -v 500000 && ./app"]);
    assert_eq!((code, out.as_str(), error.as_str()), (Some(0), "45001710000 2 2 kept\n", ""));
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
Int lists(String text, Int i) {
    Int calls
    String[] all = [text, "{i}"]
    var! note = (String s) => {
        calls += 1
        if s.length == i % 7 { fail Bad(s) }
        return "{s}{calls}"
    }
    for var s in all {
        s = note(s) catch "bad"
        if i % 5 == 0 { break }
        if i % 11 == 0 { return s.length }
    }
    Map<String, String[]> groups = all.group_by(s => try note(s)) catch [:]
    groups["new"] = all
    groups["new"] = (groups["new"] ?? []) + (all.sort_by(s => try note(s)) catch [])
    groups["new"][0] = all.fold("", (a, s) => "{a}{try note(s)}") catch "none"
    Set<String>! set = groups["new"]?.to_set() ?? []
    return calls + (set - ["bad"]).length + groups.entries().map(e => e.value.length).sum() + (all.max_by(s => try note(s)) catch none ?? "").length
}
trait Sized2 { Int size() }
extend String: Sized2 { Int size() => self.length }
extend Pair: Sized2 { Int size() => a.length }
T pick<T: Sized2>(T[] items, Int i) fails Bad => if i % 3 == 0 { fail Bad("none") } else { items.max_by(x => x.size()) ?? fail Bad("empty") }
Int shared(String text, Int i) {
    Sized2[]! all = [text, Pair(text, none, i), "{i}"]
    String! written = json.encode([Pair(text, Pair("{i}", none, 2), none)])
    Pair[]! back = json.decode(written.replace("2}", if i % 2 == 0 { "x}" } else { "3}" })) catch []
    String! chosen = pick(["a", text], i) catch e { e.why }
    Pair! best = pick(back, i) catch Pair("p", none, none)
    return all.map(s => s.size()).sum() + back.length + chosen.length + best.size()
}
for i in 1..=200000 { total += grow(text, i).length + work(text, i) + lists(text, i) + shared(text, i) }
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
        ("Bytes? a\nprint(\"{a == none}\")", "a value of this type cannot be compiled"),
        ("var! a = Mutex(0)\nprint(\"{a.get()}\")", "`Mutex` cannot be compiled"),
        ("defer print(\"a\")", "`defer` cannot be compiled"),
        ("data A(() => Int f)\nprint(json.encode(A(() => 1)))", "JSON for a value of this type cannot be compiled"),
        ("var! a = Buffer<Int>()\nprint(\"{a.length}\")", "`Buffer` cannot be compiled"),
    ] {
        folder.write("app.invar", source);
        let (code, out, error) = folder.invar(&["build", "--native", "app.invar"]);
        assert_eq!((code, out.as_str()), (Some(1), ""), "{source}");
        assert!(error.contains(expected), "{source}\n{error}");
        assert!(!folder.0.join("app").exists());
    }
}

/// An older file needs its upgrade steps, so nothing is built that would refuse it.
#[test]
fn stores_with_upgrade_steps_are_refused() {
    let folder = Folder::new("upgrades");
    let source = |version: &str, field: &str| format!("entity A({field}) {{ }}\nstore S{version}\nS! s = try S.open(\"s.db\")\nprint(\"{{s.as.length}}\")");
    folder.write("app.invar", &source(" {\n    table A as\n}", "Int n"));
    assert_eq!(folder.invar(&["release", "app.invar"]).0, Some(0));
    assert_eq!(folder.invar(&["build", "--native", "app.invar"]).0, Some(0));
    assert_eq!(folder.start("./app", &[]), (Some(0), "0\n".into(), String::new()));
    folder.write("app.invar", &source(" version 2 {\n    table A as\n    upgrade 2 { rename A.n to m }\n}", "Int m"));
    let (code, _, error) = folder.invar(&["build", "--native", "app.invar"]);
    assert!(code == Some(1) && error.contains("a store with upgrade steps cannot be compiled"), "{error}");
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
