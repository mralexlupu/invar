//! Programs of several files.

use invar::Sources;
use invar::ui::NoWindows;

/// The first file is the entry file. The others are found by their path.
fn load(files: &[(&str, &str)], versions: &str) -> Sources {
    let mut read = |path: &str| match files[1..].iter().find(|(name, _)| *name == path) {
        Some((_, text)) => Ok(text.to_string()),
        None => Err("it does not exist".to_string()),
    };
    Sources::load(files[0].0, files[0].1.into(), versions.into(), &mut read)
}

fn describe(sources: &Sources, diag: &invar::diag::Diag) -> String {
    let (module, diag) = sources.locate(diag);
    format!("{}:{}: {} | {}", module.path, diag.position(&module.text).0, diag.message, diag.help.unwrap_or_default())
}

fn errors(files: &[(&str, &str)]) -> Vec<String> {
    let sources = load(files, "");
    let report = invar::check_all(&sources);
    assert!(report.skipped.is_empty(), "skipped {:?}", report.skipped);
    report.errors.iter().map(|d| describe(&sources, d)).collect()
}

fn run(files: &[(&str, &str)], versions: &str) -> (String, Option<String>) {
    let sources = load(files, versions);
    let mut out = Vec::new();
    match invar::run_all(&sources, vec!["test".into()], &mut out, &mut NoWindows) {
        Ok(problem) => (String::from_utf8(out).unwrap(), problem.map(|d| describe(&sources, &d))),
        Err(report) => panic!("did not run: {:#?} {:?}", report.errors.iter().map(|d| describe(&sources, d)).collect::<Vec<_>>(), report.skipped),
    }
}

fn prints(files: &[(&str, &str)], expected: &str) {
    assert_eq!(run(files, ""), (format!("{expected}\n"), None), "in\n{files:#?}");
}

/// Each case has exactly one mistake.
fn rejects(cases: &[(&[(&str, &str)], &str)]) {
    let mut wrong = String::new();
    for (files, expected) in cases {
        let found = errors(files);
        if found.len() != 1 || !found[0].contains(expected) {
            wrong += &format!("\n---\n{files:#?}\nexpected: {expected}\nfound: {found:#?}\n");
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

const SHAPES: &str = "
pub const Int LIMIT = helper(4)
pub enum Shape {
    Circle(Int size), Dot
    Int area => match self { .Circle(r) => scale(r), .Dot => 0 }
}
pub data Box(Shape shape, Int count = LIMIT) { Bool full() => count >= LIMIT }
pub type Code = distinct String
pub Int area(Shape shape, Int more = helper(1)) => shape.area + more
pub Int sides(Shape shape) => match shape { .Circle(_) => 1, .Dot => 0 }
pub T first<T>(T[] all, T other) { for a in all { return a }
    return other
}
Int helper(Int n) => n + 1
Int scale(Int n) => n * helper(9)
";

#[test]
fn names_work_with_and_without_the_module() {
    prints(
        &[
            (
                "app.invar",
                "import lib.shapes\nInt helper(Int n) => n * 100\n\
                 Shape! c = .Circle(2)\nshapes.Shape d = Shape.Dot\nshapes.Box b = shapes.Box(c)\n\
                 print(\"{area(c)} {shapes.area(shapes.Shape.Circle(3), more: helper(1))} {area(d)}\")\n\
                 print(\"{b.full()} {b.count == shapes.LIMIT} {LIMIT} {shapes.Code(\"x\")} {shapes.first<Int>([7], 8)}\")\n\
                 print(match c { shapes.Shape.Circle(r) => \"{r}\", Shape.Dot => \"dot\" })\n\
                 (Shape) => Int f = shapes.sides\nprint(\"{f(.Dot)}\")\nd = b.shape\nprint(\"{d}\")",
            ),
            ("lib/shapes.invar", SHAPES),
        ],
        "22 130 2\ntrue true 5 x 7\n2\n0\nCircle(2)",
    );
}

#[test]
fn each_file_has_its_own_names() {
    // The same private names mean different things, also where a function is worked out from another file.
    let part = |n: &str| format!("const Int SIZE = {n}\ndata Item(Int n)\nfunc inner() {{ return Item(SIZE).n }}\npub Int get{n}() => inner() * SIZE\n");
    let (two, three) = (part("2"), part("3"));
    prints(
        &[
            ("app.invar", "import a.two\nimport a.three\nconst Int SIZE = 5\ndata Item(String s)\nfunc inner() { return Item(\"own{SIZE}\").s }\nprint(\"{inner()} {get2()} {get3()}\")"),
            ("a/two.invar", &two),
            ("a/three.invar", &three),
        ],
        "own5 4 9",
    );
    // A file's own names win, and locals do not clash with imported ones.
    prints(
        &[
            ("app.invar", "import m\nInt size() => 1\nInt total = 5\nprint(\"{size()} {m.size()} {total} {m.total()}\")"),
            ("m.invar", "pub Int size() => 2\npub Int total() => 3"),
        ],
        "1 2 5 3",
    );
}

#[test]
fn a_name_of_your_own_hides_the_module() {
    prints(
        &[
            ("app.invar", "import orders\nprint(\"{Desk([Order(1)]).count()} {orders.Order.max}\")\ndata Desk(Order[] orders) { Int count() => orders.length }".replace("{orders.Order.max}", "{orders.Order(7).n} {limit()}").as_str()),
            ("orders.invar", "pub data Order(Int n)\npub Int limit() => 9"),
        ],
        "1 7 9",
    );
}

const PEOPLE: &str = "
import data.orders
pub entity Person(String name) {
    many Order orders by person
    rule \"has a name\": is_good(name)
    Int total => orders.map(o => o.amount).sum()
    view { Text(name) }
}
Bool is_good(String name) => name != \"\"
pub store Shop {
    table Person people
    table Order orders
    action add(String name) { return people.add(Person(name)) }
    action buy(Person person, Int amount) { return orders.add(Order(person, amount)) }
}
";
const ORDERS: &str = "
import data.people
pub entity Order(Person person, Int amount) {
    rule \"positive\": amount > 0
}
";

#[test]
fn entities_can_link_across_files_in_both_directions() {
    let app = "import data.people\nimport data.orders\nShop! shop = Shop.in_memory()\nvar! ana = try shop.add(\"Ana\")\ntry shop.buy(ana, 5)\ntry shop.buy(ana, 7)\n\
               print(\"{ana.total} {shop.orders[1].person.name}\")\nOrder? order = shop.buy(ana, 0) catch none\nPerson? person = shop.add(\"\") catch none\nprint(\"{order == none} {person == none}\")";
    prints(&[("app.invar", app), ("data/people.invar", PEOPLE), ("data/orders.invar", ORDERS)], "12 Ana\ntrue true");
}

#[test]
fn stores_in_modules_are_saved_and_upgraded() {
    let path = std::env::temp_dir().join(format!("invar_modules_{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let file = path.to_str().unwrap().replace('\\', "/");
    let first = format!("import data.people\nShop! shop = try Shop.open(\"{file}\")\ntry shop.buy(try shop.add(\"Ana\"), 5)");
    let old = [("app.invar", first.as_str()), ("data/people.invar", PEOPLE), ("data/orders.invar", ORDERS)];
    assert_eq!(run(&old, "").1, None);
    let (versions, added) = invar::release(&load(&old, "")).ok().unwrap();
    assert_eq!(added, [("Shop".to_string(), 1)]);
    assert!(versions.contains("\n  rule Order: amount > 0\n") && versions.contains("\n  rule Person: is_good(name)\n"), "{versions}");
    let people = PEOPLE.replace("pub store Shop {", "Size grade(Int n) => if n > 3 { .Big } else { .Small }\npub store Shop version 2 {\n    upgrade 2 { Order.size = old => grade(old.amount) }").replace("Order(person, amount)", "Order(person, amount, .Small)");
    let people = people.replace("import data.orders", "import data.orders\nimport data.sizes");
    let orders = ORDERS.replace("Int amount)", "Int amount, Size size)").replace("import data.people", "import data.people\nimport data.sizes");
    let second = format!("import data.people\nShop! shop = try Shop.open(\"{file}\")\nprint(\"{{shop.orders[0].size}} {{shop.orders[0].person.name}}\")");
    let new = [("app.invar", second.as_str()), ("data/people.invar", &people), ("data/orders.invar", &orders), ("data/sizes.invar", "pub enum Size { Small, Big }")];
    for _ in 0..2 {
        assert_eq!(run(&new, &versions), ("Big Ana\n".into(), None));
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn traits_extensions_and_tests_work_across_files() {
    let named = "pub trait Named { String name() }\npub String greet<T: Named>(T a) => \"hi {a.name()}\"\nextend Int { Int twice() => self * 2 }\ntest \"twice\" { assert 2.twice() == 4 }\ntest \"wrong\" { assert 2.twice() == 5 }";
    let app = "import named\ndata Dog(String s): Named { String name() => s }\nprint(\"{greet(Dog(\"Rex\"))} {4.twice()}\")\ntest \"own\" { assert greet(Dog(\"a\")) == \"hi a\" }";
    let files = [("app.invar", app), ("named.invar", named)];
    prints(&files, "hi Rex 8");
    let sources = load(&files, "");
    let results = invar::test_all(&sources, &mut Vec::new()).ok().unwrap();
    let shown: Vec<_> = results.iter().map(|r| (r.name.as_str(), r.failure.as_ref().map(|d| describe(&sources, d)))).collect();
    assert_eq!((shown.len(), shown[0].clone(), shown[1].clone()), (3, ("own", None), ("twice", None)));
    assert!(shown[2].1.as_ref().unwrap().starts_with("named.invar:5: "), "{shown:?}");
}

#[test]
fn problems_name_the_right_file() {
    let (_, problem) = run(&[("src/app.invar", "import m\nprint(\"é\")\nprint(\"{m.half(0)}\")"), ("m.invar", "\n// ș\npub Int half(Int n) => 10 / n")], "");
    assert!(problem.as_ref().is_some_and(|p| p.starts_with("src/m.invar:3: ") && p.contains("zero")), "{problem:?}");
    let sources = load(&[("app.invar", "import m\nprint(\"{f()}\")"), ("m.invar", "// a\npub Int f() => \"x\"")], "");
    let shown = sources.render(&invar::check_all(&sources).errors[0]);
    assert!(shown.contains("--> m.invar:2:16\n") && shown.contains("2 | pub Int f() => \"x\"\n"), "{shown}");
}

#[test]
fn mistakes_with_imports_are_explained() {
    let m = ("m.invar", "Int secret() => 1\ndata Hidden(Int n)\npub Int open() => secret() + Hidden(1).n\npub enum Kind { A }\npub view card(Int n) { Text(\"{n}\") }");
    let n = ("n.invar", "pub Int open() => 2\npub enum Kind { B }");
    rejects(&[
        (&[("app.invar", "import notes.storage")], "app.invar:1: cannot read notes/storage.invar: it does not exist | imports start from the folder"),
        (&[("app.invar", "import m\nprint(\"{secret()}\")"), m], "app.invar:2: `secret` is private to `m` | write `pub`"),
        (&[("app.invar", "import m\nprint(\"{m.secret()}\")"), m], "`secret` is private to `m`"),
        (&[("app.invar", "import m\nHidden _h = m.f()"), ("m.invar", "data Hidden(Int n)\npub Int f() => Hidden(1).n")], "`Hidden` is private to `m`"),
        (&[("app.invar", "import m\nprint(\"{m.zip()}\")"), m], "there is nothing named `m.zip` here"),
        (&[("app.invar", "import m\nm.Zip? z\nprint(\"{z}\")"), m], "there is no type named `m.Zip`"),
        (&[("app.invar", "import m\nprint(\"{m}\")"), m], "`m` is a module, not a value"),
        (&[("app.invar", "import m\nimport n\nprint(\"{open()} {m.open()}\")"), m, n], "app.invar:3: more than one imported module has `open` | say which one"),
        (&[("app.invar", "import m\nimport n\nKind k = m.Kind.A\nprint(\"{k}\")"), m, n], "more than one imported module has `Kind`"),
        (&[("app.invar", "import m\nimport n\nm.Kind k = n.Kind.B\nprint(\"{k}\")"), m, n], "expected `m.Kind`, found `n.Kind`"),
        (&[("app.invar", "print(\"{open()}\")"), m], "there is nothing named `open` here"),
        (&[("app.invar", "import m"), ("m.invar", "print(\"x\")")], "m.invar:1: only the program's first file has statements"),
        (&[("app.invar", "import m\nInt x = 1\nprint(\"{x}\")"), ("m.invar", "pub Int f() => x")], "m.invar:1: there is nothing named `x` here"),
        (&[("app.invar", "import m"), ("m.invar", "import app")], "m.invar:1: `app` is the program's first file"),
        (&[("app.invar", "import m"), ("m.invar", "import m")], "a module cannot import itself"),
        (&[("app.invar", "import m\nimport m"), m], "app.invar:2: `m` is already imported"),
        (&[("app.invar", "import m\nimport a.m"), m, ("a/m.invar", "")], "`m` and `a.m` would both be called `m` here"),
        (&[("app.invar", "import fs")], "`fs` needs no import"),
        (&[("app.invar", "import tools.json")], "already the name of a standard module"),
        (&[("app.invar", "print(\"x\")\nimport m"), m], "imports come first"),
        (&[("app.invar", "import m"), ("m.invar", "data Hidden(Int n)\npub Int f(Hidden h) => h.n")], "`f` is `pub`, but `Hidden` in it is not"),
        (&[("app.invar", "import m"), ("m.invar", "data Hidden(Int n)\npub entity E(Hidden? h) { }")], "`E` is `pub`, but `Hidden` in it is not"),
        (&[("app.invar", "data D(Int n) {\n    pub Int m() => n\n}\nprint(\"{D(1).m()}\")")], "members can be used wherever their type can"),
        (&[("app.invar", "import m\nextend Int { Int one() => 1 }\nprint(\"{1.one()}\")"), ("m.invar", "extend Int { Int one() => 2 }")], "`Int` already has `one`"),
        (&[("app.invar", "import m"), ("m.invar", "pub Int f( => 1")], "m.invar:1: "),
        (&[("app.invar", "import m\nstore S {\n    table A as\n    table m.B bs\n}\nentity A(Kind k)\nenum Kind { X }\nS! s = try S.open(\"x\")\nprint(\"{s.as.length}\")"), ("m.invar", "pub enum Kind { Y }\npub entity B(Kind k)")], "two types named `Kind` cannot be saved together"),
        (&[("app.invar", "import m\nstore S { Int n }\nprint(\"{S.in_memory().n}\")"), ("m.invar", "pub store S { Int n }")], "another module already has a store named `S`"),
    ]);
}

#[test]
fn a_pub_block_makes_everything_in_it_pub() {
    let m = "pub { }\npub {\n    const Int LIMIT = helper(4)\n    enum Shape { Dot, Line(Int n) }\n\n    data Box(Shape shape) {\n        Int size() => LIMIT\n    }\n    Int twice(Int n) {\n        return helper(n)\n    }\n    extern \"C\" {\n        data Pair(Int32 a, Int32 b)\n        Int32 abs(Int32 n)\n    }\n}\nInt helper(Int n) => n * 2\npub Int old(Box b) => b.size() + twice(1)";
    let app = "import m\nBox b = Box(.Dot)\nPair p = Pair(1, 2)\nprint(\"{b.size()} {twice(3)} {m.old(b)} {LIMIT} {p.b} {unsafe { abs(-5) }}\")";
    prints(&[("app.invar", app), ("m.invar", m)], "8 6 10 8 2 5");
    let import = "import m\nprint(\"{f()}\")";
    rejects(&[
        (&[("app.invar", "import m\nprint(\"{g()}\")"), ("m.invar", "pub {\n    Int f() => 1\n}\nInt g() => 2")], "`g` is private to `m`"),
        (&[("app.invar", import), ("m.invar", "pub {\n    pub Int f() => 1\n}")], "m.invar:2: everything in this block is already `pub` | remove"),
        (&[("app.invar", "import m"), ("m.invar", "pub {\n    pub {\n        Int f() => 1\n    }\n}")], "m.invar:2: everything in this block is already `pub`"),
        (&[("app.invar", "import m"), ("m.invar", "pub {\n    import n\n}"), ("n.invar", "")], "m.invar:2: an import cannot be `pub`"),
        (&[("app.invar", "pub {\n    print(\"x\")\n}")], "app.invar:2: expected a declaration after `pub`"),
        (&[("app.invar", "import m"), ("m.invar", "pub {\n    Int f() => 1")], "m.invar:1: this `{` is never closed"),
        (&[("app.invar", import), ("m.invar", "pub {\n    Int f() => 1\n} Int g() => 2")], "m.invar:3: expected a new line"),
        (&[("app.invar", import), ("m.invar", "pub {\n    Int g( => 1\n    Int f() => 1\n}")], "m.invar:2: "),
        (&[("app.invar", import), ("m.invar", "data Hidden(Int n)\npub {\n    Int f(Int n = 1) => n\n    Int g(Hidden h) => h.n\n}")], "m.invar:4: `g` is `pub`, but `Hidden` in it is not"),
    ]);
}

#[test]
fn views_work_across_files() {
    let app = "import m\nentity Screen(Int n) {\n    view { Column {\n        m.card(n)\n        card(2)\n    } }\n}\nvar! s = Screen(1)\nui.run(\"t\", s) catch _e { print(\"no window\") }";
    let files = [("app.invar", app), ("m.invar", "pub view card(Int n) {\n    Text(double(n))\n    inner()\n}\nview inner() { Text(\"in\") }\nString double(Int n) => \"{n * 2}\"")];
    let sources = load(&files, "");
    struct Look(Vec<String>);
    fn texts(node: &invar::ui::Node, out: &mut Vec<String>) {
        out.extend(Some(node.text.clone()).filter(|t| !t.is_empty()));
        node.children.iter().for_each(|c| texts(c, out));
    }
    impl invar::ui::Frontend for Look {
        fn window(&mut self, _: &str, session: &mut invar::ui::Session) -> Result<(), String> {
            texts(&session.screen.root, &mut self.0);
            Ok(())
        }
        fn ask(&mut self, _: invar::ui::Ask) -> Result<Option<String>, String> {
            Ok(None)
        }
    }
    let mut look = Look(Vec::new());
    let result = invar::run_all(&sources, vec!["test".into()], &mut Vec::new(), &mut look);
    assert!(matches!(result, Ok(None)), "{:?}", result.map_err(|r| (r.errors, r.skipped)));
    assert_eq!(look.0, ["2", "in", "4", "in"]);
}

#[test]
fn the_sample_of_several_files_works() {
    let path = format!("{}/../samples/14_library/app.invar", env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_invar")).args(["run", &path]).output().unwrap();
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "Ben has to wait\nAna has 1 book from shelf Novels\n");
}

#[test]
fn damage_in_any_file_does_not_crash_the_checker() {
    let names = ["app.invar", "parts/books.invar", "parts/members.invar"];
    let text = |name: &str| std::fs::read_to_string(format!("{}/../samples/14_library/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let texts = names.map(text);
    for (i, source) in texts.iter().enumerate() {
        let (tokens, _) = invar::lexer::lex(source);
        for token in &tokens {
            // Leave a word out, or write it twice.
            for (end, start) in [(token.span.start, token.span.end), (token.span.end, token.span.start)] {
                let damaged = format!("{}{}", &source[..end], &source[start..]);
                let mut files: Vec<(&str, &str)> = names.iter().copied().zip(texts.iter().map(String::as_str)).collect();
                files[i].1 = &damaged;
                let sources = load(&files, "");
                for error in &invar::check_all(&sources).errors {
                    sources.render(error);
                }
            }
        }
    }
}

#[test]
fn the_command_reads_modules_from_disk() {
    let folder = std::env::temp_dir().join(format!("invar_modules_{}", std::process::id()));
    std::fs::create_dir_all(folder.join("tools")).unwrap();
    std::fs::write(folder.join("app.invar"), "import tools.text\nprint(shout(\"a\"))").unwrap();
    std::fs::write(folder.join("tools/text.invar"), "pub String shout(String s) => \"{s}!\"").unwrap();
    std::fs::write(folder.join("missing.invar"), "import tools.texts").unwrap();
    let invar = |command: &str, file: &str, within: &std::path::Path| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_invar")).args([command, file]).current_dir(within).output().unwrap();
        (String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
    };
    assert_eq!(invar("run", "app.invar", &folder), ("a!\n".into(), String::new()));
    let path = folder.join("app.invar");
    assert_eq!(invar("run", path.to_str().unwrap(), &std::env::temp_dir()).0, "a!\n");
    assert!(invar("check", "missing.invar", &folder).1.contains("cannot read tools/texts.invar: it does not exist"));
    std::fs::rename(folder.join("tools/text.invar"), folder.join("tools/Text.invar")).unwrap();
    assert!(invar("check", "app.invar", &folder).1.contains("its name is written `Text.invar`"));
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn pub_ext_is_pub_for_other_packages_too() {
    let m = "pub ext data Box(Int n)\npub ext {\n    const Int SIZE = 4\n    enum Kind { A, B }\n}\npub Int near(Box b) => b.n\npub ext Int far() => near(Box(SIZE))";
    prints(&[("app.invar", "import m\nKind k = .B\nprint(\"{far()} {m.near(Box(2))} {k} {SIZE}\")"), ("m.invar", m)], "4 2 B 4");
    let import = "import m";
    rejects(&[
        (&[("app.invar", import), ("m.invar", "data Hidden(Int n)\npub ext Int f(Hidden h) => h.n")], "`f` is `pub ext`, but `Hidden` in it is not | write `pub ext` before"),
        (&[("app.invar", import), ("m.invar", "pub data Near(Int n)\npub ext Int f(Near h) => h.n")], "`f` is `pub ext`, but `Near` in it is not | write `pub ext` before"),
        (&[("app.invar", import), ("m.invar", "pub ext func f() { return 1 }")], "a `pub ext` function states its result"),
        (&[("app.invar", import), ("m.invar", "pub ext {\n    pub Int f() => 1\n}")], "m.invar:2: everything in this block is already `pub ext` | remove this `pub`"),
        (&[("app.invar", import), ("m.invar", "pub {\n    pub ext Int f() => 1\n}")], "m.invar:2: everything in this block is already `pub` | move this out"),
        (&[("app.invar", import), ("m.invar", "pub {\n    pub ext {\n        Int f() => 1\n    }\n}")], "m.invar:2: everything in this block is already `pub`"),
        (&[("app.invar", "pub ext print(\"x\")")], "expected a declaration after `pub ext`"),
        (&[("app.invar", "data D(Int n) {\n    pub ext Int m() => n\n}\nprint(\"{D(1).m()}\")")], "members can be used wherever their type can | remove `pub ext`"),
    ]);
}

#[test]
fn modules_check_what_they_know_while_compiling() {
    let entry = "import nums\nprint(\"{PRIMES}\")";
    let nums = "pub const Int[] PRIMES = [2, 3, 5]\nassert PRIMES.contains(5)\n";
    prints(&[("app.invar", entry), ("nums.invar", nums)], "[2, 3, 5]");
    let wrong = |more: &str| errors(&[("app.invar", entry), ("nums.invar", &format!("{nums}{more}"))]);
    assert_eq!(wrong("assert PRIMES.contains(4)"), ["nums.invar:3: this is not true | "]);
    assert!(wrong("assert f()\nBool f() {\n print(\"\")\n return true\n}")[0].contains("must be pure"));
    assert!(wrong("print(\"\")")[0].contains("only the program's first file has statements"));
}

#[test]
fn constants_embed_files() {
    let with = |text: &str| {
        let mut sources = load(&[("app.invar", text)], "");
        sources.embed(&mut |path| match path {
            "a/help.txt" => Ok("one\ntwo".into()),
            "icon.bin" => Ok(vec![255, 0, 1]),
            _ => Err("it does not exist".into()),
        });
        sources
    };
    let sources = with("const String HELP = embed_text(\"a/help.txt\")\nconst Int SIZE = embed(\"icon.bin\").length\nprint(\"{HELP.lines()} {SIZE}\")");
    let mut out = Vec::new();
    assert!(matches!(invar::run_all(&sources, vec![], &mut out, &mut NoWindows), Ok(None)));
    assert_eq!(String::from_utf8(out).unwrap(), "[\"one\", \"two\"] 3\n");
    for (path, problem) in [("../x", "cannot leave it"), ("/etc/x", "cannot leave it"), ("a//x", "cannot leave it"), ("C:x", "cannot leave it"), ("no", "does not exist"), ("icon.bin", "not text in UTF-8")] {
        let sources = with(&format!("const String TEXT = embed_text(\"{path}\")\nprint(TEXT)"));
        let found = invar::check_all(&sources).errors;
        assert!(found.len() == 1 && found[0].message.contains(problem), "{path}: {found:?}");
    }
}
