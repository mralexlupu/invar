//! Stores that are kept in files.

use sorrel::ui::{Ask, Event, Frontend, NoWindows, Node, Session};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A file that is deleted at the end of the test.
struct Temp(String);
impl Temp {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("sorrel_{}_{name}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Temp(path.to_str().unwrap().replace('\\', "/"))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        // A killed program leaves this one.
        let _ = std::fs::remove_file(format!("{}-journal", self.0));
    }
}

/// Runs a program in which `FILE` stands for the path. Returns what it printed and why it stopped early.
fn run(source: &str, file: &Temp) -> (String, Option<String>) {
    run_with(source, file, &mut NoWindows)
}

fn run_with(source: &str, file: &Temp, frontend: &mut dyn Frontend) -> (String, Option<String>) {
    let source = source.replace("FILE", &file.0);
    let mut out = Vec::new();
    match sorrel::run(&source, vec!["test".into()], &mut out, frontend) {
        Ok(problem) => {
            let text = |d: sorrel::diag::Diag| format!("{} | {}", d.message, d.help.unwrap_or_default()).replace(&file.0, "FILE");
            (String::from_utf8(out).unwrap(), problem.map(text))
        }
        Err(report) => panic!("did not run: {:?} {:?}\n{source}", report.errors, report.skipped),
    }
}

fn prints(source: &str, file: &Temp, expected: &str) {
    assert_eq!(run(source, file), (format!("{expected}\n"), None), "in\n{source}");
}

fn fails(source: &str, file: &Temp, expected: &str) {
    let (_, problem) = run(source, file);
    assert!(problem.as_ref().is_some_and(|p| p.contains(expected)), "expected: {expected}\nfound: {problem:?}\nin\n{source}");
}

fn sample(name: &str) -> String {
    std::fs::read_to_string(format!("{}/../samples/{name}.sor", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

// ---------------------------------------------------------------- What comes back

#[test]
fn every_kind_of_value_comes_back() {
    let source = r#"
type Code = distinct String
type Level = distinct Int
enum Mark { Plain, Star(Int size, String? note), Many(Mark[] marks) }
data Part(String name, Mark mark = .Plain, (Int, Bool) pair = (1, true))
entity Other(String name)
entity Thing(
    String text, Char letter, Bool yes, Int low, Int high, UInt64 big, Int8 small, Float real, Float none_real, Decimal cost, Date day,
    Code code, Level level, Mark mark, Mark plain, Part part, Int? missing, Int? given, String[] words, Part[] parts,
    Map<String, Int> ages, Map<Int, Part> by_number, Map<Other, Bool> flags, Other other, Other? maybe, Other? nobody, Other[] others,
    Id<Other> other_id, (Other, Decimal) pair, Map<Code, Date> days, Float[] reals, Set<Code> codes, Set<Other> friends
) {
    Int counter = 7
}
store Things {
    table Other others
    table Thing things
    Other? favourite
    Int visits
    action fill() {
        var! a = others.add(Other("a"))
        var! b = others.add(Other("b"))
        favourite = b
        things.add(Thing(
            "line\n\"quoted\" 'one' ș 王 \{", '\n', true, Int.min, Int.max, 18446744073709551615, -128, 0.1, 1.0 / 0.0, -12.05, Date(2028, 2, 29),
            Code("\{"), Level(3), Mark.Star(2, note: "[x]"), Mark.Plain, Part("p", Mark.Many([Mark.Plain, Mark.Star(1, note: none)])), none, 0,
            ["", "null"], [Part("q")], ["x": 1, "": 2], [5: Part("r")], [b: true], a, b, none, [b, a, b],
            a.id, (b, 1), [Code("k"): Date(1, 1, 1)], [1.5, -0.25, 123456789.125], [Code("z"), Code("y"), Code("z")], [b, a, b]
        ))
    }
    action visit() { visits += 1 }
}
void show(Things s) {
    for t in s.things {
        print("{t.text}|{t.letter}|{t.yes}|{t.low}|{t.high}|{t.big}|{t.small}|{t.real}|{t.none_real}|{t.cost}|{t.day}")
        print("{t.code}|{t.level}|{t.mark}|{t.plain}|{t.part}|{t.missing}|{t.given}|{t.words}|{t.parts}|{t.ages}|{t.by_number}")
        print("{t.flags.entries().map(e => "{e.key.name}{e.value}")}|{t.other.name}|{t.maybe?.name}|{t.nobody == none}|{t.others.map(o => o.name)}")
        print("{t.other_id == t.other.id}|{t.other == s.others[0]}|{t.pair == (s.others[1], 1)}|{t.days}|{t.reals}|{t.counter}|{t.codes}|{t.friends.to_list().map(o => o.name)}|{t.friends.contains(t.other)}")
    }
    print("{s.favourite?.name}")
}
Things! s = try Things.open("FILE")
if s.things.is_empty() { try s.fill() }
try s.visit()
show(s)
print("visit {s.visits}")
"#;
    let file = Temp::new("values");
    let (first, problem) = run(source, &file);
    assert_eq!(problem, None);
    assert!(first.contains("18446744073709551615") && first.contains("true|true|true"), "{first}");
    let (second, problem) = run(source, &file);
    assert_eq!(problem, None);
    assert_eq!(second, first.replace("visit 1", "visit 2"));
}

const NOTES: &str = r#"
entity Folder(String name) {
    many Note notes by folder
}
entity Note(Folder folder, String text) {
    rule "a note has text": text != ""
    action write(String new) { text = new }
}
store Notes {
    table Folder folders
    table Note notes
    action add_folder(String name) { return folders.add(Folder(name)) }
    action add_note(Folder folder, String text) { return notes.add(Note(folder, text)) }
    action drop(Note note) { try notes.remove(note) }
    action both(Folder folder, String a, String b) {
        try add_note(folder, a)
        try add_note(folder, b)
    }
}
void show(Notes s) {
    print(s.folders.map(f => "{f.name}: {f.notes.map(n => "{n.id} {n.text}").join(", ")}").join("; "))
}
Notes! s = try Notes.open("FILE")
"#;

fn notes(rest: &str) -> String {
    format!("{NOTES}{rest}")
}

#[test]
fn changes_removals_and_ids_survive() {
    let file = Temp::new("notes");
    prints(&notes("var! f = try s.add_folder(\"A\")\ntry s.both(f, \"one\", \"two\")\ntry s.add_note(f, \"three\")\ntry s.notes[0].write(\"uno\")\nshow(s)"), &file, "A: 3 uno, 4 two, 5 three");
    // The last one is removed, and its `id` is not used again.
    prints(&notes("show(s)\ntry s.drop(s.notes[2])\ntry s.add_note(s.folders[0], \"four\")\nshow(s)"), &file, "A: 3 uno, 4 two, 5 three\nA: 3 uno, 4 two, 6 four");
    prints(&notes("show(s)\ntry s.drop(s.notes[2])"), &file, "A: 3 uno, 4 two, 6 four");
    prints(&notes("try s.add_note(s.folders[0], \"five\")\nshow(s)"), &file, "A: 3 uno, 4 two, 7 five");
}

#[test]
fn failed_actions_leave_nothing_behind() {
    let file = Temp::new("failed");
    let rest = "var! f = try s.add_folder(\"A\")\ns.both(f, \"one\", \"\") catch _e { print(\"no\") }\ntry s.add_note(f, \"x\")\n\
                s.notes[0].write(\"\") catch _e { }\nshow(s)";
    let (first, problem) = run(&notes(rest), &file);
    assert_eq!(problem, None);
    let (second, _) = run(&notes("print(\"no\")\nshow(s)"), &file);
    assert_eq!(first, second);
    assert!(first.ends_with(" x\n") && !first.contains("one"), "{first}");
}

#[test]
fn a_crash_and_an_error_still_save_what_came_before() {
    for (end, message) in [("Int zero = 0\nprint(\"{1 / zero}\")", "divides by zero"), ("fail 3", "failed")] {
        let end = end.replace("fail 3", "try s.drop(s.notes[0])\ntry s.add_note(f, \"\")");
        let file = Temp::new("crash");
        fails(&notes(&format!("var! f = try s.add_folder(\"A\")\ntry s.add_note(f, \"kept\")\ntry s.add_note(f, \"also\")\n{end}")), &file, message);
        let (out, problem) = run(&notes("show(s)"), &file);
        assert!(problem.is_none() && out.contains("also"), "{out}");
    }
}

#[test]
fn saved_waits_for_the_disk() {
    let file = Temp::new("saved");
    let source = notes("var! f = try s.add_folder(\"A\")\nfor i in [1, 2, 3] { try s.add_note(f, \"{i}\") }\ntry s.saved()\nprint(\"ok\")\nNotes! m = Notes.in_memory()\ntry m.saved()");
    prints(&source, &file, "ok");
}

// ---------------------------------------------------------------- What is refused

#[test]
fn a_file_is_open_once_and_belongs_to_its_store() {
    let file = Temp::new("twice");
    fails(&notes("Notes! again = try Notes.open(\"FILE\")\nshow(again)\nshow(s)"), &file, "it is already open, here or in another program");
    fails("store Other { }\nOther! o = try Other.open(\"FILE\")\nprint(\"{o.id}\")", &file, "cannot open FILE: it holds a `Notes`, not a `Other`");
    let text = Temp::new("text");
    std::fs::write(&text.0, "a text file that must stay as it is").unwrap();
    fails(&notes("show(s)"), &text, "it is not a store");
    assert_eq!(std::fs::read_to_string(&text.0).unwrap(), "a text file that must stay as it is");
    fails(&notes("show(s)").replace("FILE", "FILE/none.db"), &text, "cannot be opened or created");
}

#[test]
fn stores_do_not_link_to_each_other() {
    let file = Temp::new("foreign");
    let source = "Notes! m = Notes.in_memory()\nvar! f = try m.add_folder(\"other\")\ns.both(f, \"x\", \"y\") catch _e { print(\"no\") }\nprint(\"{s.notes.length}\")";
    prints(&notes(source), &file, "no\n0");
}

/// Two versions of a program. The first saves one of everything.
fn versions(old: &str, new: &str) -> Option<String> {
    let file = Temp::new(&format!("version{:?}", std::thread::current().id()).replace(['(', ')'], "_"));
    let first = format!("{old}\nS! s = try S.open(\"FILE\")\ntry s.make()\n");
    assert_eq!(run(&first, &file).1, None, "in\n{first}");
    let before = std::fs::read(&file.0).unwrap();
    let (out, problem) = run(&format!("{new}\nS! s = try S.open(\"FILE\")\nprint(\"{{s.as.length}}\")\n"), &file);
    match problem {
        None => assert_eq!(out, "1\n"),
        Some(_) => {
            assert_eq!(std::fs::read(&file.0).unwrap(), before, "a refused file must stay as it is");
            assert_eq!(run(&first, &file).1, None, "the old program must still work");
        }
    }
    problem
}

/// `Decimal` was called `Money` at first, and always had two decimals.
#[test]
fn files_from_before_decimal_still_open() {
    let source = "type Price = distinct Decimal\nentity Item(Decimal cost, Decimal? extra, Decimal[] parts, Price price)\n\
                  store Shop {\n    table Item items\n    action fill() { items.add(Item(12.5, 3, [0.05], Price(7.1))) }\n}\n\
                  Shop! s = try Shop.open(\"FILE\")\nif s.items.is_empty() { try s.fill() }\n\
                  for i in s.items { print(\"{i.cost} {i.extra} {i.parts} {i.price}\") }";
    let file = Temp::new("money");
    prints(source, &file, "12.5 3 [0.05] 7.1");
    let db = rusqlite::Connection::open(&file.0).unwrap();
    assert_eq!(db.execute("UPDATE \"sorrel store\" SET value = replace(value, 'Decimal', 'Money') WHERE key = 'shape'", []), Ok(1));
    assert_eq!(db.execute("UPDATE Item SET cost = '12.50', extra = '3.00'", []), Ok(1));
    drop(db);
    prints(source, &file, "12.5 3 [0.05] 7.1");
}

#[test]
fn files_from_before_the_language_was_renamed_still_open() {
    let source = "entity Item(Int n)\nstore Shop {\n    table Item items\n    action fill() { items.add(Item(7)) }\n}\n\
                  Shop! s = try Shop.open(\"FILE\")\nif s.items.is_empty() { try s.fill() }\n\
                  for i in s.items { print(\"{i.n}\") }\nprint(\"{s.items.length}\")";
    let file = Temp::new("renamed");
    prints(source, &file, "7\n1");
    let db = rusqlite::Connection::open(&file.0).unwrap();
    db.execute_batch("ALTER TABLE \"sorrel store\" RENAME TO \"invar store\"; UPDATE Item SET n = 8").unwrap();
    drop(db);
    prints(source, &file, "8\n1");
    prints(source, &file, "8\n1");
}

#[test]
fn programs_can_grow() {
    let old = "enum E { X }\ndata D(Int n)\nentity A(String name, E e, D d) { }\nstore S {\n    table A as\n    action make() { as.add(A(\"a\", E.X, D(1))) }\n}";
    let new = "enum E { X, Y(Int n) }\ndata D(Int n, String more = \"m\")\nentity B(Int n)\n\
               entity A(String name, E e, D d, B? link, Int size = 4) {\n    Decimal cost = 5\n    rule \"r\": size == 4 and cost == 5 and d.more == \"m\"\n}\n\
               store S {\n    table B bs\n    table A as\n    Int count\n    action make() { as.add(A(\"a\", E.Y(2), D(1), none)) }\n}";
    assert_eq!(versions(old, new), None);
    // An upgraded file is an ordinary file of the new program.
    let file = Temp::new("grown");
    let end = "\nS! s = try S.open(\"FILE\")\ntry s.make()\n";
    assert_eq!(run(&format!("{old}{end}"), &file).1, None);
    let show = "print(s.as.map(a => \"{a.name} {a.e} {a.size} {a.cost} {a.d.more}\").join(\", \"))\n";
    prints(&format!("{new}{end}{show}"), &file, "a X 4 5 m, a Y(n: 2) 4 5 m".replace("Y(n: 2)", "Y(2)").as_str());
    prints(&format!("{new}{end}{show}"), &file, "a X 4 5 m, a Y(2) 4 5 m, a Y(2) 4 5 m");
}

#[test]
fn changes_that_would_lose_data_are_refused() {
    let program = |entity: &str, make: &str| {
        format!("enum E {{ X, Y }}\ndata D(Int n)\nentity A({entity})\nstore S {{\n    table A as\n    action make() {{ as.add(A({make})) }}\n}}")
    };
    let old = program("String name, E e, D d", "\"a\", E.X, D(1)");
    for (new, expected) in [
        (program("E e, D d", "E.X, D(1)"), "it has `A.name`, which this program does not have"),
        (program("Int name, E e, D d", "1, E.X, D(1)"), "`A.name` was `String` when it was saved, and is `Int` now"),
        (program("String name, E e, D d, Int more", "\"a\", E.X, D(1), 1"), "it was saved without `A.more`, which has no default"),
        (old.replace("{ X, Y }", "{ X }"), "it has `E.Y`"),
        (old.replace("D(Int n)", "D(Int n, Int m)").replace("D(1)", "D(1, 2)"), "it was saved without `D.m`"),
        (old.replace("entity A(", "entity B(").replace("table A", "table B").replace("add(A", "add(B"), "it has `A`"),
        (old.replace("D d)", "D d) {\n    rule \"named\": name != \"a\"\n}"), "`A` 2 breaks the rule"),
    ] {
        let found = versions(&old, &new).unwrap_or_default();
        assert!(found.contains(expected), "expected: {expected}\nfound: {found}\nin\n{new}");
    }
}

#[test]
fn types_without_data_can_change_freely() {
    let file = Temp::new("free");
    let program = |fields: &str| format!("entity A({fields})\nstore S {{ table A as }}\nS! s = try S.open(\"FILE\")\nprint(\"{{s.as.length}}\")");
    prints(&program("Int n"), &file, "0");
    prints(&program("String n, Date other"), &file, "0");
}

#[test]
fn very_deep_values_are_saved_or_refused() {
    let file = Temp::new("deep");
    let source = |n: u32| {
        format!("data Link(Int n, Link? next)\nstore S {{\n    Link? chain\n    action keep(Link link) {{ chain = link }}\n}}\n\
                 S! s = try S.open(\"FILE\")\nLink link = Link(0, none)\nInt i = 0\nwhile i < {n} {{\n    i += 1\n    link = Link(i, link)\n}}\n\
                 s.keep(link) catch _e {{ print(\"refused\") }}\nprint(\"{{s.chain?.n}}\")")
    };
    prints(&source(4000), &file, "4000");
    prints(&source(6000), &file, "refused\n4000");
}

// ---------------------------------------------------------------- Sudden ends

/// Kills a program while it saves, and checks that the file holds the first so many actions, each complete.
#[test]
fn a_killed_program_loses_only_the_end() {
    let file = Temp::new("killed");
    let program = "entity Pair(Int n, Int twin) { }\nstore S {\n    table Pair pairs\n    Int count\n    action more() {\n        count += 1\n        \
                   pairs.add(Pair(count, 1))\n        pairs.add(Pair(count, 2))\n    }\n}\nS! s = try S.open(\"FILE\")\n";
    let source = Temp::new("killed_source");
    std::fs::write(&source.0, format!("{program}print(\"{{s.count}}\")\nwhile true {{ try s.more() }}").replace("FILE", &file.0)).unwrap();
    let mut before = 0;
    for round in 1..=4 {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sorrel")).args(["run", &source.0]).stdout(Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(150 + 90 * round));
        child.kill().unwrap();
        child.wait().unwrap();
        let check = "print(\"{s.count}\")\nprint(\"{s.pairs.length == 2 * s.count and s.pairs.enumerate().all(p => pair_fits(p))}\")\n";
        let fits = "Bool pair_fits((Int, Pair) p) {\n    var! (i, pair) = p\n    return pair.n == i / 2 + 1 and pair.twin == i % 2 + 1\n}\n";
        let (out, problem) = run(&format!("{fits}{program}{check}"), &file);
        assert_eq!(problem, None);
        let (count, whole) = out.trim().split_once('\n').unwrap();
        assert_eq!(whole, "true");
        let count: i64 = count.parse().unwrap();
        assert!(count >= before, "round {round}: {count} after {before}");
        before = count;
    }
    assert!(before > 0, "nothing was saved at all");
}

#[test]
fn many_actions_save_quickly() {
    let file = Temp::new("many");
    let start = Instant::now();
    let source = "entity A(Int n)\nstore S {\n    table A as\n    action add(Int n) { as.add(A(n)) }\n}\nS! s = try S.open(\"FILE\")\nInt i = 0\nwhile i < 5000 {\n    try s.add(i)\n    i += 1\n}\n";
    assert_eq!(run(source, &file).1, None);
    assert!(start.elapsed() < Duration::from_secs(20), "took {:?}", start.elapsed());
    prints(&source.replace("5000", "0").replace("Int i = 0\n", "Int i = 0\nprint(\"{s.as.length} {s.as[4999].n}\")\n"), &file, "5000 4999");
}

// ---------------------------------------------------------------- Samples

struct Clerk<F>(F);
impl<F: FnMut(&mut Session)> Frontend for Clerk<F> {
    fn window(&mut self, _: &str, session: &mut Session) -> Result<(), String> {
        (self.0)(session);
        Ok(())
    }
    fn ask(&mut self, _: Ask) -> Result<Option<String>, String> {
        Ok(None)
    }
}

fn find(node: &Node, name: &str) -> Option<u64> {
    let own = (node.text == name || node.hint == name).then_some(node.id);
    own.or_else(|| node.children.iter().find_map(|c| find(c, name)))
}

#[test]
fn the_invoicing_app_remembers() {
    let file = Temp::new("books");
    let source = sample("12_invoicing_app").replace("books.db", "FILE");
    let id = |s: &Session, name: &str| find(&s.screen.root, name).unwrap_or_else(|| panic!("no `{name}`"));
    let mut first = Clerk(|s: &mut Session| {
        for (name, text) in [("Customer name", Some("Acme")), ("Add customer", None), ("New invoice", None), ("Description", Some("Design")), ("Price", Some("50")), ("Add line", None), ("Issue", None)] {
            let id = id(s, name);
            s.send(text.map_or(Event::Click(id), |t| Event::Write(id, t.into())), &mut |_| Ok(None));
            assert_eq!(s.screen.error, None);
        }
    });
    assert_eq!(run_with(&source, &file, &mut first).1, None);
    let mut second = Clerk(|s: &mut Session| {
        id(s, "Acme, owes 60.00");
        s.send(Event::Click(id(s, "Invoice 1, Open")), &mut |_| Ok(None));
        id(s, "1 x Design");
    });
    assert_eq!(run_with(&source, &file, &mut second).1, None);
}

#[test]
fn the_staff_sample_runs() {
    let file = Temp::new("staff");
    let source = sample("13_staff").replace("company.db", "FILE");
    assert_eq!(run(&source, &file), (String::new(), None));
    let hire = source.replace("payroll(company)\n", "try company.hire(\"Ana\", \"a\", \"Design\", 3000)\npayroll(company)\n");
    prints(&hire, &file, "Design: 3000.00");
    prints(&source, &file, "Design: 3000.00");
}

#[test]
fn types_with_type_parameters_are_saved() {
    let file = Temp::new("generic");
    let source = r#"
data Page<T>(T[] items, Int total = 3)
enum Tree<T: Ord> {
    Leaf
    Node(Tree<T> left, T value, Tree<T> right)
}
data Pair<A, B>(A a, B b)
entity Book(String title)
entity Pick<T>(T what, Id<Pick<T>>? twin = none) {
    Page<T> page = Page([])
    T? spare
    Int count = 1
    rule "counts": count > 0
    action again() { count += 1 }
    action turn(T item) { page = Page([item], total: count) }
}
store S {
    table Book books
    table Pick<Book> picks
    table Pick<Int> numbers
    table Pick<Pair<Int, String>> pairs
    Tree<Int> tree = .Leaf
    Map<String, Page<Book>> pages
    action fill() {
        var! a = books.add(Book("a"))
        var! b = books.add(Book("b"))
        var! first = picks.add(Pick(a))
        var! second = picks.add(Pick(b, twin: first.id))
        try second.turn(a)
        for n in 1..=3 { _ = numbers.add(Pick(n)) }
        _ = pairs.add(Pick(Pair(1, "x")))
        tree = .Node(.Leaf, 5, .Leaf)
        pages["p"] = Page([a, b])
    }
    action change() {
        try numbers.remove(numbers.first ?? return)
        for p in picks { try p.again() }
        for n in numbers { try n.turn(n.what * 10) }
    }
}
S! s = try S.open("FILE")
if s.books.is_empty() { try s.fill() } else { try s.change() }
print("{s.picks.map(p => "{p.what.title}{p.count}{p.page.items.map(b => b.title)}{p.page.total}")} {s.picks[1].twin == s.picks[0].id}")
print("{s.numbers.map(n => (n.what, n.page))} {s.pairs.map(p => p.what.b)} {s.tree} {s.pages["p"]?.items.map(b => b.title)}")
"#;
    prints(source, &file, "[\"a1[]3\", \"b1[\\\"a\\\"]1\"] true\n[(1, Page(items: [], total: 3)), (2, Page(items: [], total: 3)), (3, Page(items: [], total: 3))] [\"x\"] Node(Leaf, 5, Leaf) [\"a\", \"b\"]");
    prints(source, &file, "[\"a2[]3\", \"b2[\\\"a\\\"]1\"] true\n[(2, Page(items: [20], total: 1)), (3, Page(items: [30], total: 1))] [\"x\"] Node(Leaf, 5, Leaf) [\"a\", \"b\"]");
    let (out, problem) = run(source, &file);
    assert_eq!(problem, None);
    assert!(out.contains("[(3, Page(items: [30], total: 1))]"), "{out}");
    // Without a version, a change that would lose data is refused and names the type in full.
    fails(&source.replace("Int count = 1", "Int amount = 1").replace("count", "amount"), &file, "`Pick<Book>.count`");
}

#[test]
fn collections_are_saved() {
    let file = Temp::new("collections");
    let source = r#"
data K(Int n): Ord {
    Order compare(K other) => compare(other.n, n)
}
entity Book(String title)
entity Box(Int n) {
    SortedMap<Int, String> names = [2: "b", 1: "a"]
    SortedSet<K> keys = [K(1), K(2)]
    Deque<Int> waiting = [7, 8]
    PriorityQueue<(Int, String)> tasks = [(2, "x"), (1, "y")]
    HashMap<String, Int> ages = ["q": 1]
    HashSet<Int> seen = [4]
    Deque<Book> books = []
    MultiMap<String, Int> many = ["a": 1, "a": 2]
    Bag<Int> bag = [3, 3]
    BiMap<Int, String> two = [1: "x"]
    BitSet bits = [6]
    Grid<K> grid = Grid(1, 2, K(0))
    action go(Book b) {
        names[0] = "z"
        keys += [K(5)]
        waiting = waiting.without_first().add_last(9)
        tasks = tasks.without_first()
        books = books.add_last(b)
        grid = grid.set(0, 1, K(4))
    }
}
store S {
    table Box boxes
    table Book all
    action fill() {
        var! b = boxes.add(Box(1))
        try b.go(all.add(Book("one")))
    }
    action drop_book() { try all.remove(all.first ?? return) }
}
S! s = try S.open("FILE")
if s.boxes.is_empty() { try s.fill() } else { try s.drop_book() }
for b in s.boxes {
    print("{b.names} {b.keys.to_list().map(k => k.n)} {b.waiting} {b.tasks} {b.ages["q"]} {b.seen} {b.books.to_list().map(x => x.title)}")
    print("{b.many} {b.bag} {b.two.key_of("x")} {b.bits} {b.grid.map(k => k.n)}")
}
"#;
    let rest = "\n[\"a\": 1, \"a\": 2] [3, 3] 1 [6] [[0, 4]]";
    let start = "[0: \"z\", 1: \"a\", 2: \"b\"] [5, 2, 1] [8, 9] [(2, \"x\")] 1 [4]";
    prints(source, &file, &format!("{start} [\"one\"]{rest}"));
    // The link to the removed book goes from the queue, as from a list.
    prints(source, &file, &format!("{start} []{rest}"));
    prints(&source.replace("else { try s.drop_book() }", ""), &file, &format!("{start} []{rest}"));
}

#[test]
fn rules_on_data_hold_in_files() {
    let file = Temp::new("data_rules");
    let source = |rule: &str| format!(r#"
data Percent(Int value) {{{{{rule}}}}}
entity Item(Percent[] all)
store S {{{{
    table Item items
    action fill() {{{{ _ = items.add(Item([Percent(5), Percent(50)])) }}}}
}}}}
S! s = try S.open("FILE")
if s.items.is_empty() {{{{ try s.fill() }}}}
for i in s.items {{{{ print("{{{{i.all.length}}}}") }}}}
"#).replace("{{", "{").replace("}}", "}");
    prints(&source(""), &file, "2");
    prints(&source("\n rule \"small\": value <= 100\n"), &file, "2");
    fails(&source("\n rule \"tiny\": value <= 10\n").replace("Percent(50)", "Percent(5)"), &file, "`Item` 2: `Percent` breaks the rule");
}
