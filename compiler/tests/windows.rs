//! What windows show, and what happens when someone uses them. On Linux, each script also runs with a compiled program, which
//! sends its windows through a socket.

use invar::diag::Diag;
use invar::ui::{Ask, Event, Frontend, News, NoWindows, Node, Session};

/// Someone who uses the window by following a script.
struct User<'s> {
    session: &'s mut Session,
    /// What to answer to each question that a dialog asks.
    answers: Vec<Result<Option<String>, String>>,
}

/// Writes widgets briefly: `Button "Add"-` is disabled, `+` is selected or ticked, and `!` is not valid.
fn write(node: &Node) -> String {
    let mut out = format!("{:?}", node.kind);
    if !node.text.is_empty() || node.kind.is_field() {
        out += &format!(" {:?}", node.text);
    }
    for (sign, shown) in [("-", !node.enabled), ("+", node.on), ("!", node.invalid)] {
        if shown {
            out += sign;
        }
    }
    if !node.children.is_empty() {
        out += &format!(" ({})", node.children.iter().map(write).collect::<Vec<_>>().join(", "));
    }
    out
}

fn all(node: &Node) -> Vec<&Node> {
    std::iter::once(node).chain(node.children.iter().flat_map(all)).collect()
}

impl User<'_> {
    fn sees(&self, expected: &str) {
        assert_eq!(write(&self.session.screen.root), expected);
    }
    fn send(&mut self, event: Event) -> bool {
        let answers = &mut self.answers;
        self.session.send(event, &mut |_: Ask| answers.remove(0))
    }
    /// The widget with this text or hint.
    fn find(&self, name: &str) -> &Node {
        let nodes = all(&self.session.screen.root);
        let found = nodes.iter().find(|n| n.text == name || n.hint == name);
        found.unwrap_or_else(|| panic!("no `{name}` in {}", write(&self.session.screen.root)))
    }
    fn click(&mut self, name: &str) -> bool {
        self.send(Event::Click(self.find(name).id))
    }
    fn tick(&mut self, name: &str) {
        let node = self.find(name);
        self.send(Event::Tick(node.id, !node.on));
    }
    fn type_in(&mut self, name: &str, text: &str) {
        self.send(Event::Write(self.find(name).id, text.into()));
    }
    /// Waits until the program shows this on its own.
    fn waits_for(&mut self, done: impl Fn(&Self) -> bool) {
        while !done(self) {
            let answers = &mut self.answers;
            let news = self.session.wait(&mut |_: Ask| answers.remove(0));
            assert_eq!(news, News::Screen, "it ended with {}", write(&self.session.screen.root));
        }
    }
    fn shows(&self, text: &str) -> bool {
        write(&self.session.screen.root).contains(text)
    }
    fn error(&self) -> &str {
        self.session.screen.error.as_deref().unwrap_or("")
    }
}

struct Script<F>(F, Vec<String>);

impl<F: FnMut(&mut User)> Frontend for Script<F> {
    fn window(&mut self, title: &str, session: &mut Session) -> Result<(), String> {
        self.1.push(title.into());
        (self.0)(&mut User { session, answers: Vec::new() });
        Ok(())
    }
    fn ask(&mut self, _: Ask) -> Result<Option<String>, String> {
        Ok(Some("outside.txt".into()))
    }
}

/// Runs a program with a user. Returns what it printed and why it stopped early.
fn run(source: &str, frontend: &mut dyn Frontend) -> (String, Option<String>) {
    let result = interpret(source, frontend);
    #[cfg(target_os = "linux")]
    if let Some((out, error)) = compiled::run(source, frontend) {
        assert_eq!(out, result.0, "compiled, in\n{source}");
        let message = result.1.as_ref().and_then(|p| p.split_once(": ")).map_or("", |(_, message)| message);
        assert!(error.is_empty() == result.1.is_none() && error.contains(message), "compiled, in\n{source}\n{error}\nand not {message}");
    }
    result
}

#[cfg(target_os = "linux")]
mod compiled {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn done(command: &mut Command) {
        let out = command.output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    /// The runtime, with windows that are shown by somebody else.
    fn runtime() -> &'static PathBuf {
        static RUNTIME: OnceLock<PathBuf> = OnceLock::new();
        RUNTIME.get_or_init(|| {
            let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("remote_{}.a", std::process::id()));
            let source = concat!(env!("CARGO_MANIFEST_DIR"), "/runtime/runtime.rs");
            done(Command::new("rustc").args(["--edition", "2024", "--crate-type", "staticlib", "-C", "panic=abort", "-O", "--cfg", "feature=\"remote\"", source, "-o"]).arg(&path));
            path
        })
    }

    /// Gives `None` for a program that cannot be compiled yet.
    pub fn run(source: &str, frontend: &mut dyn Frontend) -> Option<(String, String)> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let code = match invar::native(&source.into()) {
            Ok(code) => code,
            Err(report) => {
                let why = &report.errors[0].message;
                assert!(why.contains("cannot be compiled to machine code yet"), "{why}");
                println!("not compiled: {why}");
                return None;
            }
        };
        let folder = std::env::temp_dir().join(format!("invar_windows_{}_{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&folder).unwrap();
        let [text, program, socket] = ["program.ll", "program", "socket"].map(|name| folder.join(name));
        std::fs::write(&text, code).unwrap();
        done(Command::new("clang").args(["-O1", "-Wno-override-module", "-Wl,--gc-sections"]).args([&text, runtime()]).args(["-lm", "-o"]).arg(&program));
        let listener = UnixListener::bind(&socket).unwrap();
        let child = Command::new(&program).env("INVAR_WINDOWS", &socket).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let (stream, _) = listener.accept().unwrap();
        invar::remote::view(std::io::BufReader::new(stream.try_clone().unwrap()), stream, frontend);
        let out = child.wait_with_output().unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(out.status.code().is_some_and(|c| c < 2), "{out:?}\nin\n{source}");
        Some((String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap()))
    }
}

fn interpret(source: &str, frontend: &mut dyn Frontend) -> (String, Option<String>) {
    let mut out = Vec::new();
    let describe = |d: Diag| format!("{}: {}", d.position(source).0, d.message);
    match invar::run(source, vec!["test".into()], &mut out, frontend) {
        Ok(problem) => (String::from_utf8(out).unwrap(), problem.map(describe)),
        Err(report) => panic!("did not run: {:?} {:?}\n{source}", report.errors, report.skipped),
    }
}

/// Runs a program that must open one window and end well.
fn with(source: &str, script: impl FnMut(&mut User)) -> String {
    let mut script = Script(script, Vec::new());
    let (out, problem) = run(source, &mut script);
    assert_eq!(problem, None);
    assert!(script.1.iter().all(|title| *title == script.1[0]) && matches!(script.1.len(), 1 | 2), "{:?}", script.1);
    out
}

fn sample(name: &str) -> String {
    std::fs::read_to_string(format!("{}/../samples/{name}.invar", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

// ---------------------------------------------------------------- Samples

#[test]
fn counter() {
    with(&sample("07_counter_app"), |user| {
        user.sees(r#"Column (Text "Count: 0", Button "Add one")"#);
        for _ in 0..10 {
            user.click("Add one");
        }
        user.sees(r#"Column (Text "Count: 10", Button "Add one", Text "That's plenty.")"#);
    });
}

#[test]
fn todo_list() {
    let path = std::env::temp_dir().join(format!("invar_{}_todos.json", std::process::id()));
    let path = path.to_str().unwrap().replace('\\', "/");
    with(&sample("08_todo_app").replace("todos.json", &path), |user| {
        let draft = user.session.screen.root.children[0].id;
        for name in ["Milk", " ", "Bread"] {
            user.send(Event::Write(draft, name.into()));
            user.click("Add");
        }
        user.tick("Bread");
        user.sees(r#"Column (TextField "", Button "Add", Checkbox "Milk", Checkbox "Bread"+, Button "Save")"#);
        user.click("Save");
        assert_eq!(user.error(), "");
    });
    let saved = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(saved.contains("Milk") && saved.contains("true"), "{saved}");
}

#[test]
fn notes() {
    with(&sample("11_notes_app"), |user| {
        user.sees(
            r#"Row (Column (Button "New note"), Column (Text "Select or create a note", Button "Save"))"#,
        );
        user.click("New note");
        let first = user.session.screen.root.children[1].children[0].id;
        user.send(Event::Write(first, "Shopping".into()));
        user.click("New note");
        user.sees(
            r#"Row (Column (Button "New note", ListItem "Shopping", ListItem "Untitled"+), Column (TextField "Untitled", TextArea "", Button "Save *"))"#,
        );
        // Another note is another field, so the cursor does not stay behind in it.
        assert_ne!(user.session.screen.root.children[1].children[0].id, first);
        user.click("Shopping");
        assert_eq!(user.session.screen.root.children[1].children[0].id, first);
    });
}

/// The invoicing app, without the disk.
fn invoicing() -> String {
    let source = sample("12_invoicing_app");
    let changed = source.replace("try Books.open(\"books.db\")", "Books.in_memory()");
    assert_ne!(source, changed);
    changed
}

#[test]
fn invoicing_app() {
    with(&invoicing(), |user| {
        user.click("Add customer");
        assert_eq!(user.error(), "a customer has a name");
        user.type_in("Customer name", "Acme");
        assert_eq!(user.error(), "");
        user.type_in("Email", "a@acme.example");
        user.click("Add customer");
        user.click("New invoice");
        user.find("Draft for Acme");
        assert!(!user.find("Issue").enabled && user.find("Discard").enabled);

        user.type_in("Description", "Design");
        user.type_in("Price", "50.5");
        user.click("Add line");
        user.find("1 x Design");
        user.find("Net 50.50   VAT 10.10   Total 60.60   Due 60.60");
        // The fields are empty again, so they show their hints.
        assert!(user.find("Description").text.is_empty() && user.find("Price").text.is_empty());

        user.click("Issue");
        user.find("Invoice 1 for Acme");
        assert!(!user.find("Issue").enabled && !user.find("Discard").enabled && !user.find("Remove").enabled);
        user.find("Invoice 1, Open");
        user.type_in("Amount received", "100");
        user.click("Record payment");
        assert_eq!(user.error(), "payments do not exceed the total");
        user.type_in("Amount received", "60.60");
        user.click("Record payment");
        user.find("Invoice 1, Paid");
        user.find("Acme, owes 0.00");
    });
}

#[test]
fn exporting_an_invoice_asks_where() {
    let path = std::env::temp_dir().join(format!("invar_{}_invoice.txt", std::process::id()));
    let path = path.to_str().unwrap().to_string();
    with(&invoicing(), |user| {
        user.type_in("Customer name", "Acme");
        user.click("Add customer");
        user.click("New invoice");
        user.answers = vec![Ok(None), Err("no dialogs today".into()), Ok(Some(path.clone()))];
        user.click("Export");
        assert_eq!(user.error(), "");
        user.click("Export");
        assert_eq!(user.error(), "no dialogs today");
        user.click("Export");
        assert_eq!((user.error(), user.answers.len()), ("", 0));
    });
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(text.starts_with("Draft\nTo: Acme"), "{text}");
}

#[test]
fn discarding_an_invoice_clears_the_selection() {
    with(&invoicing(), |user| {
        user.type_in("Customer name", "Acme");
        user.click("Add customer");
        user.click("New invoice");
        user.click("Discard");
        user.find("Select or start an invoice");
    });
}

// ---------------------------------------------------------------- Fields

#[test]
fn number_fields_keep_what_is_typed_and_write_only_valid_values() {
    let source = r#"
entity Form {
    Int count = 5
    UInt8 small
    Float size = 1.5
    Decimal price
    Date day = Date(2027, 1, 15)
    func reset() { count = 0 }
    view {
        NumberField(bind: count)
        NumberField(bind: small, hint: "Small")
        NumberField(bind: size)
        NumberField(bind: price)
        DateField(bind: day)
        Text("{count} {small} {size} {price} {day}")
        Button("Reset", reset)
    }
}
try ui.run("Form", Form())
"#;
    with(source, |user| {
        let ids: Vec<u64> = user.session.screen.root.children.iter().map(|n| n.id).collect();
        let check = |user: &mut User, field: usize, text: &str, valid: bool, values: &str| {
            user.send(Event::Write(ids[field], text.into()));
            let nodes = &user.session.screen.root.children;
            assert_eq!((nodes[field].text.as_str(), !nodes[field].invalid, nodes[5].text.as_str()), (text, valid, values));
        };
        user.sees(
            r#"Column (NumberField "5", NumberField "", NumberField "1.5", NumberField "0", DateField "2027-01-15", Text "5 0 1.5 0 2027-01-15", Button "Reset")"#,
        );
        check(user, 0, "7x", false, "5 0 1.5 0 2027-01-15");
        check(user, 0, " 007", true, "7 0 1.5 0 2027-01-15");
        check(user, 0, "99999999999999999999", false, "7 0 1.5 0 2027-01-15");
        check(user, 0, "", true, "0 0 1.5 0 2027-01-15");
        check(user, 1, "256", false, "0 0 1.5 0 2027-01-15");
        check(user, 1, "255", true, "0 255 1.5 0 2027-01-15");
        check(user, 2, "inf", false, "0 255 1.5 0 2027-01-15");
        check(user, 2, "2.", true, "0 255 2.0 0 2027-01-15");
        check(user, 3, "12.", true, "0 255 2.0 12 2027-01-15");
        check(user, 3, "12,5", false, "0 255 2.0 12 2027-01-15");
        check(user, 4, "2027-02-30", false, "0 255 2.0 12 2027-01-15");
        check(user, 4, "2028-02-29", true, "0 255 2.0 12 2028-02-29");
        // When the program changes the value, that is what the field shows.
        check(user, 0, "12", true, "12 255 2.0 12 2028-02-29");
        user.click("Reset");
        assert_eq!(user.session.screen.root.children[0].text, "0");
    });
}

#[test]
fn bindings_reach_into_lists_tuples_and_maps() {
    let source = r#"
data Item(String name, Bool done = false)
data Group(String title, Item[] items)
entity Lists {
    Group[] groups = [Group("A", [Item("a1"), Item("a2")]), Group("B", [Item("b1")])]
    (String, Bool)[] pairs = [("p", false)]
    Map<String, Bool> flags = ["x": false]
    view {
        for var group in groups {
            TextField(bind: group.title)
            for var item in group.items { Checkbox(item.name, bind: item.done) }
        }
        for var (name, on) in pairs { Checkbox(name, bind: on) }
        Checkbox("x", bind: flags["x"])
        Checkbox("direct", bind: groups[0].items[1].done)
        Text("{groups} {pairs} {flags}")
    }
}
try ui.run("Lists", Lists())
"#;
    with(source, |user| {
        for name in ["b1", "p", "x", "direct"] {
            user.tick(name);
        }
        user.type_in("B", "Bee");
        let expected = r#"[Group(title: "A", items: [Item(name: "a1", done: false), Item(name: "a2", done: true)]), Group(title: "Bee", items: [Item(name: "b1", done: true)])] [("p", true)] ["x": true]"#;
        user.find(expected);
        assert!(user.find("a2").on && user.find("direct").on);
    });
}

// ---------------------------------------------------------------- Views

#[test]
fn widgets_keep_their_identity() {
    let source = r#"
data Item(Int id, String name)
entity Lists {
    Item[] items = [Item(1, "a"), Item(2, "b")]
    Bool extra
    func turn() { items = items.reverse() }
    view {
        if extra { Text("extra") }
        for item in items { Button(item.name, turn, key: item.id) }
        for item in items { row(item) }
        Checkbox("more", bind: extra)
    }
    view row(Item item) { ListItem("row {item.name}", on_click: turn) }
}
try ui.run("Lists", Lists())
"#;
    with(source, |user| {
        let id = |user: &User, name: &str| user.find(name).id;
        let (a, b, row_a, row_b) = (id(user, "a"), id(user, "b"), id(user, "row a"), id(user, "row b"));
        let mut ids: Vec<u64> = all(&user.session.screen.root).iter().map(|n| n.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 6);
        user.tick("more");
        assert_eq!((id(user, "a"), id(user, "row b")), (a, row_b));
        user.click("a");
        // Keys follow their element, and other widgets keep their position.
        assert_eq!((id(user, "a"), id(user, "b"), id(user, "row a"), id(user, "row b")), (a, b, row_b, row_a));
    });
}

#[test]
fn views_use_conditions_matches_and_other_views() {
    let source = r#"
enum Mode { Off, Level(Int n) }
data Tree(String name, Tree[] parts = [])
entity Screen(Mode mode) {
    Tree! tree = Tree("root", [Tree("left", [Tree("leaf")]), Tree("right")])
    view {
        match mode {
            .Off => Text("off")
            .Level(n) if n > 9 => { Text("high") }
            .Level(n) => level(n, unit: "%")
        }
        branch(tree)
        Row(spacing: 0) {
            Heading("h")
            Spacer()
        }
    }
    view level(Int n, String unit = "") {
        if n == 0 {
            Text("none")
            return
        }
        Text("{n}{unit}")
    }
}
view branch(Tree tree) {
    Column {
        Text(tree.name)
        for part in tree.parts { branch(part) }
    }
}
try ui.run("MODE", Screen(Mode.Off))
"#;
    let tree = r#"Column (Text "root", Column (Text "left", Column (Text "leaf")), Column (Text "right")), Row (Heading "h", Spacer)"#;
    for (mode, shown) in [("Off", "off"), ("Level(10)", "high"), ("Level(5)", "5%"), ("Level(0)", "none")] {
        let source = source.replace("Mode.Off)", &format!("Mode.{mode})"));
        with(&source, |user| user.sees(&format!(r#"Column (Text "{shown}", {tree})"#)));
    }
}

#[test]
fn a_view_names_a_value_that_may_be_missing() {
    let source = "entity Screen {\n    String? chosen\n    String last\n    view {\n        if var! name = chosen {\n            \
                  Button(\"drop {name}\", () => {\n                last = name\n                chosen = none\n            })\n        } else {\n            \
                  Button(\"pick\", () => { chosen = \"a\" })\n        }\n        Text(\"last {last}\")\n    }\n}\ntry ui.run(\"T\", Screen())";
    with(source, |user| {
        user.click("pick");
        user.click("drop a");
        user.sees(r#"Column (Button "pick", Text "last a")"#);
    });
}

#[test]
fn views_loop_over_ranges_and_open_data() {
    let source = "data Item(String name, Bool done)\nentity Screen {\n    Item[] items = [Item(\"a\", false), Item(\"b\", false)]\n    view {\n        \
                  for i in 1..=2 { Text(\"{i}\") }\n        for var Item(name, done) in items { Checkbox(name, bind: done) }\n        \
                  Text(\"{items.count(i => i.done)}\")\n    }\n}\ntry ui.run(\"T\", Screen())";
    with(source, |user| {
        user.sees(r#"Column (Text "1", Text "2", Checkbox "a", Checkbox "b", Text "0")"#);
        user.tick("b");
        user.sees(r#"Column (Text "1", Text "2", Checkbox "a", Checkbox "b"+, Text "1")"#);
    });
}

#[test]
fn actions_are_offered_only_when_allowed() {
    let source = r#"
entity Door(String name) {
    Bool is_open
    action open(Int times = 1) when not is_open and times > 0 { is_open = true }
}
store House {
    table Door doors
    action build(String name) { return doors.add(Door(name)) }
    action remove(Door door) { try doors.remove(door) }
}
entity Screen(House! house, Door! kept) {
    Door? chosen
    view {
        for door in house.doors { Button("open {door.name}", action: door.open(times: 1)) }
        Button("never", action: kept.open(0))
        Button("chosen", action: chosen?.open())
        Button("kept", action: kept.open())
        Button("remove", action: house.remove(kept))
    }
}
House! house = House.in_memory()
Door! door = try house.build("front")
try ui.run("Doors", Screen(house, door))
"#;
    with(source, |user| {
        user.sees(r#"Column (Button "open front", Button "never"-, Button "chosen"-, Button "kept", Button "remove")"#);
        user.click("open front");
        user.sees(r#"Column (Button "open front"-, Button "never"-, Button "chosen"-, Button "kept"-, Button "remove")"#);
        user.click("open front");
        assert_eq!(user.error(), "");
        user.click("remove");
        user.sees(r#"Column (Button "never"-, Button "chosen"-, Button "kept"-, Button "remove")"#);
    });
}

// ---------------------------------------------------------------- Windows

#[test]
fn errors_and_crashes_in_handlers() {
    let source = r#"
data Odd(Int n)
entity Screen {
    Int n
    func odd() {
        n += 1
        fail Odd(n)
    }
    func broken() { n = n / 0 }
    view {
        Button("odd", odd)
        Button("inline", () => try odd())
        Button("broken", broken)
    }
}
try ui.run("Errors", Screen())
print("not reached")
"#;
    let mut script = Script(
        |user: &mut User| {
            user.click("odd");
            assert_eq!(user.error(), "Odd(n: 1)");
            user.click("inline");
            assert_eq!(user.error(), "Odd(n: 2)");
            user.send(Event::Refresh);
            assert_eq!(user.error(), "");
            // A widget that no longer exists does nothing.
            assert!(user.send(Event::Click(12345)));
            assert!(!user.click("broken"));
            assert!(!user.click("odd"));
        },
        Vec::new(),
    );
    let (out, problem) = run(source, &mut script);
    assert_eq!((out.as_str(), problem.as_deref()), ("", Some("9: this divides by zero")));
}

#[test]
fn windows_open_one_after_another_and_never_inside_each_other() {
    let source = r#"
entity Screen(String name) {
    String result
    func again() {
        ui.run("Inner", Screen("inner")) catch e { result = e.message }
    }
    view {
        Text("{name}{result}")
        Button("again", again)
    }
}
Screen! screen = Screen("one")
try ui.run("First", screen)
print("between {screen.result}")
try ui.run("Second", Screen("two"))
print("{(try ui.ask_open_path()) ?? "cancelled"}")
"#;
    let mut script = Script(
        |user: &mut User| {
            user.click("again");
        },
        Vec::new(),
    );
    let (out, problem) = run(source, &mut script);
    assert_eq!((out.as_str(), problem), ("between a window is already open\noutside.txt\n", None));
    // A compiled program opens them too.
    assert!(script.1.chunks(2).all(|titles| titles == ["First", "Second"]), "{:?}", script.1);
    let (_, problem) = run(source, &mut NoWindows);
    assert_eq!(problem.as_deref(), Some("13: the program failed with UiError(message: \"windows cannot open here\")"));
}

#[test]
fn today_is_part_of_the_window() {
    let source = "entity S {\n    view { Text(\"{ui.today}\") }\n}\ntry ui.run(\"{Date.today()}\", S())";
    let mut script = Script(|user: &mut User| assert!(user.send(Event::Refresh)), Vec::new());
    let mut shown = String::new();
    let mut copy = Script(|user: &mut User| shown = user.session.screen.root.children[0].text.clone(), Vec::new());
    assert_eq!(run(source, &mut script).1, None);
    assert_eq!(run(source, &mut copy).1, None);
    let title = copy.1.remove(0);
    assert_eq!(shown, title);
}

#[test]
fn views_without_end_are_a_crash() {
    for body in ["Column { deep() }", "deep()"] {
        let source = format!("entity S {{\n    view {{ deep() }}\n    view deep() {{ {body} }}\n}}\ntry ui.run(\"x\", S())");
        let (_, problem) = run(&source, &mut Script(|_: &mut User| panic!("no window should open"), Vec::new()));
        assert!(problem.as_ref().is_some_and(|p| p.contains("too deeply")), "{problem:?}");
    }
}

// ---------------------------------------------------------------- Tasks

#[test]
fn file_search() {
    let folder = std::env::temp_dir().join(format!("invar_{}_search", std::process::id()));
    std::fs::create_dir_all(folder.join("inside")).unwrap();
    std::fs::write(folder.join("a.txt"), "one\ntwo\none more").unwrap();
    std::fs::write(folder.join("inside/b.txt"), "none\n").unwrap();
    let path = folder.to_str().unwrap().replace('\\', "/");
    with(&sample("09_file_search_app").replace("search(\".\"", &format!("search(\"{path}\"")), |user| {
        let query = user.session.screen.root.children[0].id;
        user.send(Event::Write(query, "one".into()));
        user.click("Search");
        user.waits_for(|u| u.shows("3 matches"));
        assert!(user.shows("a.txt:1") && user.shows("a.txt:3") && user.shows("b.txt:1"));
        // Starting again cancels the search before.
        user.click("Search");
        user.click("Search");
        user.waits_for(|u| u.shows("3 matches"));
    });
    std::fs::remove_dir_all(&folder).unwrap();
}

const WAITING: &str = "entity S(Sender<Int> out, Receiver<Int> inbox) {
    Int n
    String word
    func wait() { n += inbox.receive() ?? 0 }
    func give() { out.send(5) }
    func add() { n += 1 }
    func count() { while true { n += inbox.receive() ?? 0 } }
    func begin() { ui.start(count) }
    func bad() { try fs.write_text(\"/no/such/folder/x\", \"\") }
    func later() { ui.start(() => try bad()) }
    func broken() { ui.start(() => { _ = [1][n] }) }
    view {
        Text(\"n {n}\")
        TextField(bind: word, hint: \"Word\")
        Button(\"Wait\", wait)
        Button(\"Give\", give)
        Button(\"Add\", add)
        Button(\"Begin\", begin)
        Button(\"Later\", later)
        Button(\"Break\", broken)
    }
}
var! (out, inbox) = channel<Int>(capacity: 9)
try ui.run(\"S\", S(out, inbox))
print(\"closed\")";

#[test]
fn a_window_responds_while_a_handler_waits() {
    let out = with(WAITING, |user| {
        user.click("Wait");
        user.click("Add");
        user.type_in("Word", "x");
        assert!(user.shows("\"n 1\"") && user.shows("TextField \"x\""));
        user.click("Give");
        user.waits_for(|u| u.shows("\"n 6\""));
        // A task that never ends is cancelled when the window closes.
        user.click("Begin");
        user.click("Give");
        user.waits_for(|u| u.shows("\"n 11\""));
    });
    assert_eq!(out, "closed\n");
}

/// `usleep` is not in the standard library of Windows.
#[cfg(unix)]
#[test]
fn a_window_responds_during_a_blocking_call() {
    let source = "extern \"C\" { @blocking Int32 usleep(UInt32 time) }
        entity S {
            Int n
            func slow() {
                _ = unsafe { usleep(900000) }
                n += 100
            }
            func add() { n += 1 }
            view {
                Text(\"n {n}\")
                Button(\"Slow\", slow)
                Button(\"Add\", add)
            }
        }
        try ui.run(\"S\", S())";
    with(source, |user| {
        user.click("Slow");
        user.click("Add");
        assert!(user.shows("\"n 1\""));
        user.waits_for(|u| u.shows("\"n 101\""));
    });
}

#[test]
fn a_flood_of_values_leaves_room_for_the_user() {
    let source = "func pour(Sender<Int> out) { while true { out.send(1) } }
        entity S {
            Int n
            Int clicks
            func begin() { ui.start(collect) }
            func collect() {
                var! (sender, receiver) = channel<Int>(capacity: 1000)
                scope s {
                    s.spawn(() => pour(sender))
                    for x in receiver { n += x }
                }
            }
            func click() { clicks += 1 }
            view {
                Button(\"Begin\", begin)
                Button(\"Click\", click)
                Text(\"clicks {clicks}\")
                Text(\"n {n}\")
            }
        }
        try ui.run(\"S\", S())
        print(\"closed\")";
    let out = with(source, |user| {
        user.click("Begin");
        user.waits_for(|u| !u.shows("\"n 0\""));
        let start = std::time::Instant::now();
        for i in 1..=5 {
            user.click("Click");
            assert!(user.shows(&format!("clicks {i}")));
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
    });
    assert_eq!(out, "closed\n");
}

#[test]
fn errors_and_crashes_in_window_tasks() {
    let out = with(WAITING, |user| {
        user.click("Later");
        user.waits_for(|u| !u.error().is_empty());
        assert!(user.error().contains("cannot write"), "{}", user.error());
        user.click("Add");
        assert_eq!(user.error(), "");
    });
    assert_eq!(out, "closed\n");
    let mut script = Script(
        |user: &mut User| {
            user.click("Add");
            user.click("Break");
            let mut news = News::Screen;
            while news != News::End {
                news = user.session.wait(&mut |_| Ok(None));
            }
        },
        Vec::new(),
    );
    let (out, problem) = run(WAITING, &mut script);
    assert!(out.is_empty() && problem.unwrap().contains("there is no element 1"));
}

#[test]
fn a_cancelled_task_closes_its_window() {
    let source = "entity E { view { Text(\"hi\") } }
        func show() { try ui.run(\"E\", E()) }
        scope s {
            var! window = s.start(show)
            _ = s.spawn(() => fs.walk(\"/no/such/folder\")).join()
            window.cancel()
        }
        try ui.run(\"again\", E())
        print(\"after\")";
    let mut script = Script(|user: &mut User| assert_eq!(user.session.wait(&mut |_| Ok(None)), News::End), Vec::new());
    // The second window is closed by its user at once.
    let mut count = 0;
    struct Two<'s>(&'s mut dyn Frontend, &'s mut i32);
    impl Frontend for Two<'_> {
        fn window(&mut self, title: &str, session: &mut Session) -> Result<(), String> {
            *self.1 += 1;
            if title == "again" { Ok(()) } else { self.0.window(title, session) }
        }
        fn ask(&mut self, _: Ask) -> Result<Option<String>, String> {
            Ok(None)
        }
    }
    let (out, problem) = run(source, &mut Two(&mut script, &mut count));
    assert_eq!((out.as_str(), problem), ("after\n", None));
    // A compiled program opens them too.
    assert!((1..=4).contains(&count));
}
