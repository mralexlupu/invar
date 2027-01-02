//! Versions of a store: releasing them, and opening files that older ones saved.

use sorrel::Sources;
use sorrel::ui::NoWindows;

fn code(text: &str, versions: &str) -> Sources {
    Sources::load("app.sor", text.into(), versions.into(), &mut |_| Err("no files".into()))
}

/// A file that is deleted at the end of the test.
struct Temp(String);
impl Temp {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("sorrel_up_{}_{name}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Temp(path.to_str().unwrap().replace('\\', "/"))
    }
    fn bytes(&self) -> Vec<u8> {
        std::fs::read(&self.0).unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn describe(source: &str, d: sorrel::diag::Diag) -> String {
    format!("{}: {} | {}", d.position(source).0, d.message, d.help.unwrap_or_default())
}

fn errors(text: &str, versions: &str) -> Vec<String> {
    let report = sorrel::check(code(text, versions));
    assert!(report.skipped.is_empty(), "skipped {:?} in\n{text}", report.skipped);
    report.errors.into_iter().map(|d| describe(text, d)).collect()
}

fn release(text: &str, versions: &str) -> String {
    match sorrel::release(&code(text, versions)) {
        Ok((versions, _)) => versions,
        Err(report) => panic!("not released: {:?}\n{text}\n{versions}", report.errors),
    }
}

/// Runs a program with `FILE` standing for the path. Returns what it printed and why it stopped early.
fn run(text: &str, versions: &str, file: &Temp) -> (String, Option<String>) {
    let text = text.replace("FILE", &file.0);
    let mut out = Vec::new();
    match sorrel::run(code(&text, versions), vec!["test".into()], &mut out, &mut NoWindows) {
        Ok(problem) => {
            let problem = problem.map(|d| describe(&text, d).replace(&file.0, "FILE"));
            (String::from_utf8(out).unwrap(), problem)
        }
        Err(report) => panic!("did not run: {:?} {:?}\n{text}", report.errors, report.skipped),
    }
}

/// The first program makes data. The last one, after releases of all before it, prints the expected text,
/// for files of every earlier version that `make` can fill, and again once they are upgraded.
fn upgrades(name: &str, programs: &[&str], expected: &str) {
    let file = Temp::new(name);
    let (first, last) = (programs[0], programs[programs.len() - 1]);
    let versions = programs[..programs.len() - 1].iter().fold(String::new(), |versions, p| release(p, &versions));
    assert_eq!(run(first, &release(first, ""), &file).1, None, "in\n{first}");
    for _ in 0..2 {
        assert_eq!(run(last, &versions, &file), (format!("{expected}\n"), None), "in\n{last}\n{versions}");
    }
    // The version can be released once it is finished, and then the older program refuses the file.
    let all = release(last, &versions);
    assert_eq!(run(last, &all, &file).1, None);
    let before = file.bytes();
    let (_, problem) = run(first, &release(first, ""), &file);
    assert!(problem.as_ref().is_some_and(|p| p.contains("it was saved by version")), "{problem:?}");
    assert_eq!(file.bytes(), before);
}

const FIRST: &str = "
entity Customer(String name, String mail, String fax) { }
entity Invoice(Customer customer, Date issued_on) { }
store Books {
    table Customer customers
    table Invoice invoices
    action make() {
        var! ana = customers.add(Customer(\"Ana\", \"ana@example.com\", \"1\"))
        customers.add(Customer(\"Bob\", \"bob@example.com\", \"2\"))
        invoices.add(Invoice(ana, Date(2027, 1, 31)))
    }
}
Books! books = try Books.open(\"FILE\")
try books.make()
";

const SECOND: &str = "
entity Customer(String name, String email, String fax) { }
entity Invoice(Customer customer, Date issued_on) { }
store Books version 2 {
    upgrade 2 { rename Customer.mail to email }
    table Customer customers
    table Invoice invoices
}
Books! books = try Books.open(\"FILE\")
print(books.customers.map(c => c.email).join(\", \"))
";

const THIRD: &str = "
entity Customer(String name, String email) {
    many Invoice invoices by customer
}
entity Invoice(Customer customer, Date issued_on, Date due) {
    Decimal paid = 5
    rule \"due later\": due > issued_on
}
store Books version 3 {
    upgrade 2 { rename Customer.mail to email }
    upgrade 3 {
        drop Customer.fax
        Invoice.due = old => old.issued_on.plus_days(30)
    }
    table Customer customers
    table Invoice invoices
}
Books! books = try Books.open(\"FILE\")
for c in books.customers { print(\"{c.id} {c.name} {c.email} {c.invoices.length}\") }
for i in books.invoices { print(\"{i.id} {i.customer.name} {i.issued_on} {i.due} {i.paid}\") }
";

#[test]
fn the_example_in_the_specification_works() {
    upgrades("spec2", &[FIRST, SECOND], "ana@example.com, bob@example.com");
    let expected = "2 Ana ana@example.com 1\n3 Bob bob@example.com 0\n4 Ana 2027-01-31 2027-03-02 5";
    upgrades("spec3", &[FIRST, SECOND, THIRD], expected);
    // A file of the version in between.
    let file = Temp::new("spec_between");
    let one = release(FIRST, "");
    let two = release(SECOND, &one);
    run(FIRST, &one, &file);
    run(SECOND, &one, &file);
    assert_eq!(run(THIRD, &two, &file), (format!("{expected}\n"), None));
}

#[test]
fn releases_are_recorded() {
    let one = release(FIRST, "");
    assert!(one.starts_with("# ") && one.contains("\nstore Books version 1\n  entity Books\n"), "{one}");
    assert!(one.contains("\n  Customer.fax: String\n"), "{one}");
    // Nothing new is added twice.
    assert_eq!(release(FIRST, &one), one);
    let two = release(SECOND, &one);
    assert!(two.starts_with(&one));
    assert!(release(THIRD, &two).contains("\n  rule Invoice: due > issued_on\n"));
    assert_eq!(release(&FIRST.replace("try Books.open(\"FILE\")", "Books.in_memory()"), "").matches("store").count(), 1);
    // Windows line ends change nothing.
    assert_eq!(errors(THIRD, &two.replace('\n', "\r\n")), Vec::<String>::new());
}

#[test]
fn values_of_every_kind_are_upgraded() {
    let first = "
enum Status { Open, Paused, Done(Date on, Int by) }
enum Shape { Circle(Int size), Dot }
data Address(String street, String town, Status state)
type Code = distinct Int
data Kept(Int n)
data Seat(Person who, Int row)
entity Person(String name) { }
entity Job(Person owner, Status status, Address[] places, Map<Status, Int> counts, Code code, (Shape, Int) pair, Kept kept, Seat seat, Id<Person> who, Seat? other) { }
store Work {
    table Person people
    table Job jobs
    Job? current
    action make() {
        var! p = people.add(Person(\"Ana\"))
        var! t = jobs.add(Job(p, .Paused, [Address(\"Main\", \"Cluj\", .Done(Date(2027, 1, 2), 7)), Address(\"Side\", \"Iasi\", .Open)],
            [.Open: 1, .Done(Date(2027, 1, 1), 2): 2], Code(12), (.Circle(4), 1), Kept(3), Seat(p, 9), p.id, none))
        current = t
    }
}
Work! work = try Work.open(\"FILE\")
try work.make()
";
    let last = "
enum Status { Finished(Date day, String by), Open, New }
enum Shape { Square(Float side, Int rows), Dot }
data Place(String road, String town, Status state, Int floor = 2)
type Code = distinct String
data Kept(Int n) { Int twice() { return n * 2 } }
data Seat(Client who, String row)
entity Client(String name, Int size) { }
entity Job(Client owner, Status status, Place[] places, Map<Status, Int> counts, Code code, (Shape, Int) pair, Kept kept, Seat seat, Id<Client> who, Seat? other,
    Bool paused, Seat second, Int kept_twice, Status last) { }
store Work version 2 {
    upgrade 2 {
        rename Person to Client
        rename Address to Place
        rename Address.street to road
        rename Status.Done to Finished
        rename Status.Done.on to day
        Status.Finished.by = old => match old { .Done(_, by) => \"nr {by}\", _ => \"\" }
        Status.Paused = old => .Open
        rename Shape.Circle to Square
        drop Shape.Circle.size
        Shape.Square.side = old => match old { .Circle(r) => r.to_float() * 0.5, .Dot => 0 }
        Shape.Square.rows = 8
        Code = old => Code(\"c{old.value}\")
        Seat.row = old => \"{old.who.name}{old.row}\"
        Client.size = old => old.name.length
        Job.paused = old => old.status == .Paused
        Job.second = old => {
            Seat! made = Seat(row: \"x\", who: old.owner)
            return made
        }
        Job.kept_twice = old => old.kept.twice()
        Job.last = Status.New
    }
    table Client people
    table Job jobs
    Job? current
}
Work! work = try Work.open(\"FILE\")
for t in work.jobs {
    print(\"{t.owner.size} {t.status} {t.places}\")
    print(\"{t.counts} {t.code} {t.pair} {t.kept}\")
    print(\"{t.seat.who.name} {t.seat.row} {t.who == t.owner.id} {t.other == none} {t.paused} {t.second.who == t.owner} {t.second.row} {t.kept_twice} {t.last}\")
}
print(\"{work.current?.owner.name}\")
";
    let last = last.replace(".Paused = old", ".Paused = _old");
    upgrades("values", &[first, &last], "\
3 Open [Place(road: \"Main\", town: \"Cluj\", state: Finished(2027-01-02, \"nr 7\"), floor: 2), Place(road: \"Side\", town: \"Iasi\", state: Open, floor: 2)]
[Open: 1, Finished(2027-01-01, \"nr 2\"): 2] c12 (Square(2.0, 8), 1) Kept(n: 3)
Ana Ana9 true true true true x 6 New
Ana");
}

/// A step written long ago must keep working when its types have changed again, or are gone.
#[test]
fn old_steps_do_not_need_old_types() {
    let program = |types: &str, field: &str, number: u32, steps: &str, end: &str| {
        format!("{types}\nentity A({field}) {{ }}\nstore S version {number} {{\n{steps}\n    table A as\n    action make() {{ {end} }}\n}}\nS! s = try S.open(\"FILE\")\n")
    };
    let one = program("enum Kind { Big, Small }", "Kind kind", 1, "", "as.add(A(.Big))\n as.add(A(.Small))") + "try s.make()";
    let two = program("enum Kind { Large(String name, Int size), Small }\ndata Part(String name, Kind kind)", "Part part, Kind kind", 2,
        "upgrade 2 {\n A.part = old => Part(\"p\", match old.kind { .Big => Kind.Large(size: 3, name: \"l\"), .Small => Kind.Small })\n Kind.Big = _old => .Large(\"k\", 1)\n}", "") + "try s.make()";
    let steps = "upgrade 2 {\n A.part = old => Part(kind: match old.kind { .Big => Kind.Large(size: 3, name: \"l\"), .Small => Kind.Small }, name: \"p\")\n Kind.Big = _old => .Large(\"k\", 1)\n}\n\
                 upgrade 3 {\n A.text = old => match old.part.kind { .Large(name, size) => \"{old.part.name}{name}{size}\", .Small => \"small\" }\n drop A.part\n drop A.kind\n}";
    let three = program("", "String text", 3, steps, "") + "print(s.as.map(a => a.text).join(\", \"))";
    upgrades("gone", &[&one, &two, &three], "pl3, small");
}

#[test]
fn defaults_from_versions_in_between_are_kept_or_asked_for() {
    let program = |fields: &str, version: u32, steps: &str| {
        format!("entity A({fields}) {{ }}\nstore S version {version} {{\n    {steps}\n    table A as\n    action make() {{ as.add(A(1)) }}\n}}\nS! s = try S.open(\"FILE\")\n")
    };
    let one = program("Int n", 1, "") + "try s.make()";
    let two = (program("Int n, Int m = 7, String? note", 2, "") + "try s.make()").replace("A(1)", "A(1, note: none)");
    // `m` still has a default, so older files get it.
    let three = program("Int n, Int number = 8, Int sum = 0", 3, "upgrade 3 {\n rename A.m to number\n drop A.note\n A.sum = old => old.n + old.m\n }");
    upgrades("kept", &[&one, &two, &(three + "print(s.as.map(a => \"{a.n} {a.number} {a.sum}\").join(\", \"))")], "1 8 9");
    // Here it is gone, and nobody knows what it was.
    let versions = release(&two, &release(&one, ""));
    let gone = |steps: &str| program("Int n", 3, steps) + "try s.make()";
    let found = errors(&gone("upgrade 3 {\n drop A.m\n drop A.note\n }"), &versions);
    assert!(found.len() == 1 && found[0].contains("its default from then is no longer known | add `A.m = old => ...` to `upgrade 2`"), "{found:?}");
    assert_eq!(errors(&gone("upgrade 2 { A.m = 7 }\n upgrade 3 {\n drop A.m\n drop A.note\n }"), &versions), Vec::<String>::new());
}

#[test]
fn entities_can_be_dropped() {
    let one = "entity A(String name) { }\nentity B(A a) { }\nstore S {\n    table A as\n    table B bs\n    action make() { bs.add(B(as.add(A(\"x\")))) }\n}\nS! s = try S.open(\"FILE\")\ntry s.make()";
    let two = "entity B(String name) { }\nstore S version 2 {\n    upgrade 2 {\n        drop A\n        drop B.a\n        B.name = old => old.a.name\n    }\n    table B bs\n}\nS! s = try S.open(\"FILE\")\nprint(s.bs.map(b => b.name).join(\", \"))";
    upgrades("dropped", &[one, two], "x");
}

#[test]
fn a_failed_upgrade_changes_nothing() {
    let versions = release(SECOND, &release(FIRST, ""));
    for (from, to, expected) in [
        ("plus_days(30)", "plus_days(-1)", "`Invoice` 4 breaks the rule"),
        ("old.issued_on.plus_days(30)", "Date(1 / (old.customer.name.length - 3), 1, 1)", "zero"),
    ] {
        let file = Temp::new("failed");
        assert_eq!(run(FIRST, "", &file).1, None);
        let before = file.bytes();
        let (out, problem) = run(&THIRD.replace(from, to), &versions, &file);
        assert_eq!(out, "");
        assert!(problem.as_ref().is_some_and(|p| p.contains(expected)), "{problem:?}");
        assert_eq!(file.bytes(), before);
        assert_eq!(run(FIRST, "", &file).1, None);
    }
    // Two keys that become one would lose a value.
    let one = "enum E { A, B }\nstore S {\n    Map<E, Int> m\n    action make() { m = [.A: 1, .B: 2] }\n}\nS! s = try S.open(\"FILE\")\ntry s.make()";
    let two = "enum E { A }\nstore S version 2 {\n    upgrade 2 { E.B = _old => .A }\n    Map<E, Int> m\n}\nS! s = try S.open(\"FILE\")\nprint(\"{s.m}\")";
    let file = Temp::new("keys");
    run(one, "", &file);
    let problem = run(two, &release(one, ""), &file).1.unwrap();
    assert!(problem.contains("`S` 1, `m`: two keys of a map become the same"), "{problem}");
    // In a set nothing is lost.
    let sets = |source: &str| source.replace("Map<E, Int>", "Set<E>").replace("[.A: 1, .B: 2]", "[.A, .B]");
    let file = Temp::new("sets");
    assert_eq!(run(&sets(one), "", &file).1, None);
    assert_eq!(run(&sets(two), &release(&sets(one), ""), &file), ("[A]\n".into(), None));
}

#[test]
fn files_of_unreleased_shapes_are_refused() {
    let file = Temp::new("unreleased");
    let draft = "entity Customer(Int n) { }\nstore Books {\n    table Customer customers\n    action make() { customers.add(Customer(1)) }\n}\nBooks! books = try Books.open(\"FILE\")\ntry books.make()";
    assert_eq!(run(draft, "", &file).1, None);
    let before = file.bytes();
    let problem = run(SECOND, &release(FIRST, ""), &file).1.unwrap();
    assert!(problem.contains("its types are not those of the released version 1 of `Books`"), "{problem}");
    assert_eq!(file.bytes(), before);
}

#[test]
fn mistakes_in_versions_are_explained() {
    let base = |entity: &str, version: &str, steps: &str| {
        format!("enum E {{ X, Y }}\nentity A({entity}) {{ }}\nstore S{version} {{\n    {steps}\n    table A as\n}}\nS! s = try S.open(\"FILE\")\nprint(\"{{s.as.length}}\")")
    };
    let old = base("String name, Int n, E e", "", "");
    let one = release(&old, "");
    let step = |entity: &str, steps: &str| base(entity, " version 2", steps);
    let same = "String name, Int n, E e";
    let mut wrong = String::new();
    for (source, versions, expected) in [
        (base("String name, Int n", "", ""), &one, "version 1 of `S` was released with `A.e: E` | write `store S version 2`"),
        (base("String name, Int n, E e, Int m = 1", "", ""), &one, "`A.m: Int` is new since version 1 of `S` was released | write `store S version 2`"),
        (step(same, ""), &String::new(), "version 1 of `S` was never released | run `sorrel release`"),
        (base(same, " version 3", ""), &one, "version 2 of `S` was never released"),
        (old.clone(), &release(&step(same, ""), &one), "version 2 of `S` is already released"),
        (step("String name, Int n", ""), &one, "the field `A.e` of version 1 is gone | add `drop A.e` or `rename A.e to ...` to `upgrade 2`"),
        (step("String name, String n, E e", ""), &one, "`A.n` is `String`, but was `Int` in version 1 | add `A.n = old => ...` to `upgrade 2`"),
        (step("String name, Int n, E e, Int m", ""), &one, "`A.m` is new in version 2 and has no default | add `A.m = old => ...` to `upgrade 2`"),
        (step(same, "").replace("X, Y", "X"), &one, "the variant `E.Y` of version 1 is gone | add `rename E.Y to ...` or `E.Y = old => ...`"),
        (step(same, "").replace("E e) {", "E e) {\n    rule \"r\": n >= 0\n"), &one, "`A` has a new rule, and saved data may break it: `n >= 0` | add `upgrade 2 { }`"),
        (step(same, "upgrade 2 { drop A.zip }"), &one, "version 1 has no `A.zip`"),
        (step(same, "upgrade 2 { rename A.n to m }"), &one, "`A` has no field `m`"),
        (step("String n, E e", "upgrade 2 { rename A.name to n }"), &one.replace("A.n: Int", "A.n: String"), "two fields become `A.n`"),
        (step(same, "upgrade 2 { drop A.n }"), &one, "version 2 still has `A.n`"),
        (step(same, "upgrade 2 { drop A }"), &one, "version 2 still has `A`"),
        (step(same, "upgrade 2 { A = old => old }"), &one, "`A` is an entity, so set its fields one by one"),
        (step(same, "upgrade 2 {\n A.n = 1\n A.n = 2\n }"), &one, "`A.n` is changed twice"),
        (step(same, "upgrade 2 { A.n = old => old.name }"), &one, "expected `Int`, found `String`"),
        (step(same, "upgrade 2 { A.n = old => old.zip }"), &one, "`A (version 1)` has no `zip`"),
        (step(same, "upgrade 2 { A.n = old => { print(\"x\")\n return old.n } }"), &one, "an upgrade step must be pure"),
        (step(same, "upgrade 3 { }"), &one, "the upgrade steps of `S` are 2 to 2"),
        (step(same, "upgrade 2 { }\n upgrade 2 { }"), &one, "upgrade steps are in order"),
        (base(same, "", "upgrade 2 { }"), &one, "`S` has only version 1"),
        (old.replace("E e) {", "E e) {\n    upgrade 2 { }\n"), &one, "only a store has upgrade steps"),
        (base(same, " version 0", ""), &one, "versions count from 1"),
        (step(same, "upgrade 2 { move A.n }"), &one, "expected `rename`, `drop` or something like"),
        (old.clone(), &one.replace("A.n: Int", "A.n: Inn"), "`A.n: Int` is new since version 1 of `S` was released"),
        (step(same, ""), &one.replace("A.n: Int", "A.n: Inn"), "the file with released versions is damaged in version 1 of `S`"),
        (old.clone(), &format!("<<<<<<< HEAD\n{one}"), "line 1 of the file with released versions makes no sense"),
        (old.clone(), &one.replace("version 1", "version 2"), "line 4 of the file"),
    ] {
        let found = errors(&source, versions);
        if found.len() != 1 || !found[0].contains(expected) {
            wrong += &format!("\n---\n{source}\nexpected: {expected}\nfound: {found:#?}\n");
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

#[test]
fn the_release_command_writes_the_file() {
    let source = Temp::new("command");
    let path = source.0.replace(".db", ".sor");
    let versions = path.replace(".sor", ".versions");
    std::fs::write(&path, FIRST).unwrap();
    let release = || {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_sorrel")).args(["release", &path]).output().unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap())
    };
    let (code, out) = release();
    assert!(code == Some(0) && out.contains("recorded version 1 of `Books`"), "{out}");
    let first = std::fs::read_to_string(&versions).unwrap();
    assert!(release().1.contains("nothing to release"));
    std::fs::write(&path, FIRST.replace("String fax", "Int fax")).unwrap();
    assert_eq!(release().0, Some(1));
    assert_eq!(std::fs::read_to_string(&versions).unwrap(), first);
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_file(&versions).unwrap();
}

#[test]
fn versions_released_before_decimal_still_count() {
    let own = |amount: &str| format!("{amount}entity A(Money n)\nstore S {{ table A as }}\nS! s = try S.open(\"FILE\")\nprint(\"{{s.as.length}}\")");
    let source = own("").replace("Money", "Decimal");
    let old = release(&source, "").replace("Decimal", "Money");
    assert!(old.contains("A.n: Money"), "{old}");
    assert_eq!(errors(&source, &old), Vec::<String>::new());
    // A program may have its own `Money`, which stays what it is.
    let source = own("type Money = distinct Decimal\n");
    let versions = release(&source, "");
    assert!(versions.contains("A.n: Money"), "{versions}");
    assert_eq!(errors(&source, &versions), Vec::<String>::new());
}

const GENERIC_1: &str = "
data Page<T>(T[] items, Int total)
data Tag(String name)
entity Book(String title)
entity Pick<T>(T what, Page<Int> seen, Page<Tag> tags) {
    rule \"any\": seen.total >= 0
}
store S {
    table Book books
    table Pick<Book> picks
    table Pick<Int> numbers
    action make() {
        var! b = books.add(Book(\"b\"))
        _ = picks.add(Pick(b, Page([1, 2], total: 0), Page([Tag(\"x\")], total: 7)))
        _ = numbers.add(Pick(5, Page([3], total: 0), Page([], total: 8)))
    }
}
S! s = try S.open(\"FILE\")
try s.make()
";

// `Page<Int>` and `Page<Tag>` change in different ways, though the type itself stays the same.
const GENERIC_2: &str = "
data Page<T>(T[] items, Int total)
data Tag(String name, Int size)
entity Book(String title)
entity Pick<T>(T item, Page<Int> seen, Page<Tag> tags) {
    rule \"any\": seen.total >= 0
}
store S version 2 {
    upgrade 2 {
        rename Pick<Book>.what to item
        rename Pick<Int>.what to item
        Page<Int>.total = old => old.items.length
        Tag.size = old => old.name.length + 1
    }
    table Book books
    table Pick<Book> picks
    table Pick<Int> numbers
}
S! s = try S.open(\"FILE\")
print(\"{s.picks.map(p => (p.item.title, p.seen, p.tags))} {s.numbers.map(p => (p.item, p.seen, p.tags))}\")
";

const GENERIC_3: &str = "
data Sheet<T>(T[] items, Int total, String note = \"n\")
data Tag(String name, Int size)
entity Tome(String title)
entity Pick<T>(T item, Sheet<Int> seen, Sheet<Tag> tags) {
    rule \"any\": seen.total >= 0
}
store S version 3 {
    upgrade 2 {
        rename Pick<Book>.what to item
        rename Pick<Int>.what to item
        Page<Int>.total = old => old.items.length
        Tag.size = old => old.name.length + 1
    }
    upgrade 3 {
        rename Book to Tome
        rename Page<Int> to Sheet<Int>
        rename Page<Tag> to Sheet<Tag>
        Sheet<Tag> = old => Sheet(old.items, total: old.total + 1, note: \"t\")
    }
    table Tome books
    table Pick<Tome> picks
    table Pick<Int> numbers
}
S! s = try S.open(\"FILE\")
print(\"{s.picks.map(p => (p.item.title, p.seen, p.tags))} {s.numbers.map(p => (p.item, p.seen, p.tags))}\")
";

#[test]
fn types_with_type_parameters_are_upgraded() {
    upgrades("generic2", &[GENERIC_1, GENERIC_2], "[(\"b\", Page(items: [1, 2], total: 2), Page(items: [Tag(name: \"x\", size: 2)], total: 7))] [(5, Page(items: [3], total: 1), Page(items: [], total: 8))]");
    upgrades(
        "generic3",
        &[GENERIC_1, GENERIC_2, GENERIC_3],
        "[(\"b\", Sheet(items: [1, 2], total: 2, note: \"n\"), Sheet(items: [Tag(name: \"x\", size: 2)], total: 8, note: \"t\"))] [(5, Sheet(items: [3], total: 1, note: \"n\"), Sheet(items: [], total: 9, note: \"t\"))]",
    );
    let one = release(GENERIC_1, "");
    assert!(one.contains("entity Pick<Book>") && one.contains("  Pick<Int>.what: Int") && one.contains("  rule Pick<Int>: seen.total >= 0"), "{one}");
    for (from, to, expected) in [
        ("        rename Pick<Int>.what to item\n", "", "the field `Pick<Int>.what` of version 1 is gone"),
        ("Pick<Int>.what", "Pick<Float>.what", "version 1 has no `Pick<Float>.what`"),
        ("Pick<Int>.what", "Pick.what", "version 1 has no `Pick.what`"),
        ("        Tag.size = old => old.name.length + 1\n", "", "`Tag.size` is new in version 2"),
        ("    table Pick<Int> numbers\n", "", "the entity `Pick<Int>` of version 1 is gone"),
    ] {
        let source = GENERIC_2.replace(from, to).replace(" {s.numbers.map(p => (p.item, p.seen, p.tags))}", "");
        assert!(errors(&source, &one).iter().any(|e| e.contains(expected)), "{expected}\n{:#?}", errors(&source, &one));
    }
}

#[test]
fn collections_are_upgraded() {
    let first = "
data Tag(String name): Ord
entity A(Int n) {
    SortedMap<Tag, Int> m = [Tag(\"b\"): 1, Tag(\"a\"): 2]
    Deque<Tag> d = [Tag(\"x\"), Tag(\"y\")]
}
store S {
    table A all
    action make() { _ = all.add(A(1)) }
}
S! s = try S.open(\"FILE\")
try s.make()
";
    // The new order depends on the new field first.
    let second = "
data Tag(Int size, String name): Ord
entity A(Int n) {
    SortedMap<Tag, Int> m = [:]
    Deque<Tag> d = []
}
store S version 2 {
    upgrade 2 { Tag.size = old => if old.name == \"a\" { 9 } else { 0 } }
    table A all
}
S! s = try S.open(\"FILE\")
for a in s.all { print(\"{a.m.entries().map(e => (e.key.size, e.key.name, e.value))} {a.d.to_list().map(t => t.name)}\") }
";
    upgrades("collections", &[first, second], "[(0, \"b\", 1), (9, \"a\", 2)] [\"x\", \"y\"]");
}

#[test]
fn rules_on_data_need_a_step() {
    let first = "
data Percent(Int value)
entity A(Percent p)
store S {
    table A all
    action make() { _ = all.add(A(Percent(500))) }
}
S! s = try S.open(\"FILE\")
try s.make()
";
    let second = "
data Percent(Int value) {
    rule \"at most 100\": value <= 100
}
entity A(Percent p)
store S version 2 {
    upgrade 2 { A.p = old => if old.p.value > 100 { Percent(100) } else { old.p } }
    table A all
}
S! s = try S.open(\"FILE\")
for a in s.all { print(\"{a.p.value}\") }
";
    upgrades("data_rules", &[first, second], "100");
}
