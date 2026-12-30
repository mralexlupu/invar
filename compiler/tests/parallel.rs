//! Scopes, parallel tasks and channels.

use invar::ui::NoWindows;
use std::time::{Duration, Instant};

fn run(source: &str) -> (String, Option<String>) {
    let mut out = Vec::new();
    let result = invar::run(source, vec!["test".into()], &mut out, &mut NoWindows);
    let problem = result.unwrap_or_else(|r| panic!("{source}\n{:?} {:?}", r.errors, r.skipped));
    (String::from_utf8(out).unwrap(), problem.map(|p| p.message))
}

fn prints(source: &str, expected: &str) {
    assert_eq!(run(source), (format!("{expected}\n"), None), "{source}");
}

fn stops(source: &str, expected: &str) {
    let (out, problem) = run(source);
    assert!(problem.as_deref().is_some_and(|p| p.contains(expected)), "{source}\nexpected {expected}\nfound {problem:?} after {out}");
}

fn rejects(source: &str, expected: &str) {
    let errors = invar::check(source).errors;
    let found = errors.iter().any(|e| format!("{} {}", e.message, e.help.as_deref().unwrap_or_default()).contains(expected));
    assert!(found, "{source}\nexpected {expected}\nfound {errors:?}");
}

const ENDLESS: &str = "func endless() { var n = 0\n while true { n = 1 - n } }\n";
const FAILING: &str = "data Broken(String why)\nInt broken(String why) fails Broken { fail Broken(why) }\n";

#[test]
fn tasks_give_their_results() {
    prints(
        "Int square(Int n) { return n * n }
        Int[] squares(Int[] all) {
            scope s {
                var! tasks = all.map(n => s.spawn(() => square(n)))
                return tasks.map(task => task.join())
            }
        }
        print(\"{squares([1, 2, 3, 4, 5, 6, 7, 8, 9, 10])}\")",
        "[1, 4, 9, 16, 25, 36, 49, 64, 81, 100]",
    );
    prints("String hello() { return \"hi\" }\nscope s {\n var! task = s.spawn(hello)\n print(\"{task.join()} {task.join()}\")\n}", "hi hi");
}

#[test]
fn many_more_tasks_than_cores_work() {
    let source = "scope s {
        var! tasks = \"a\".replace(\"a\", \"x \").split(\" \").map(_x => s.spawn(() => 1))
        var! many = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10].map(a => s.spawn(() => {
            scope inner {
                var! parts = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10].map(b => inner.spawn(() => a * b))
                return parts.map(p => p.join()).sum()
            }
        }))
        print(\"{tasks.length} {many.map(m => m.join()).sum()}\")
    }";
    prints(source, "2 3025");
}

#[test]
fn every_kind_of_value_crosses_unchanged() {
    prints(
        "data Point(Int x, Float y, String? name)
        enum Shape { Dot, Line(Point from, Point to) }
        type Code = distinct String
        Point! point = Point(1, 2.5, none)
        scope s {
            var! shape = Shape.Line(point, point with { name: \"b\" })
            var! map = [\"a\": [1, 2], \"b\": []]
            var! rest = (Code(\"c\"), 'd', Date(2027, 1, 15), true)
            Money! price = 12.50
            UInt8! small = 200
            var! task = s.spawn(() => (shape, map, rest, price, small))
            var! result = task.join()
            assert result == (shape, map, rest, price, small)
            print(\"{result}\")
        }",
        "(Line(Point(x: 1, y: 2.5, name: none), Point(x: 1, y: 2.5, name: \"b\")), [\"a\": [1, 2], \"b\": []], (\"c\", 'd', 2027-01-15, true), 12.50, 200)",
    );
}

#[test]
fn a_scope_waits_for_its_tasks() {
    prints(
        "var! (sender, receiver) = channel<Int>(capacity: 100)
        scope s {
            for n in [1, 2, 3] { s.spawn(() => sender.send(n)) }
        }
        sender.close()
        var total = 0
        for n in receiver { total += n }
        print(\"{total}\")",
        "6",
    );
}

#[test]
fn a_failed_task_ends_the_scope() {
    let source = format!(
        "{FAILING}{ENDLESS}
        func work() {{
            scope s {{
                s.spawn(endless)
                s.spawn(() => try broken(\"first\"))
                endless()
            }}
        }}
        work() catch e {{ print(\"caught {{e.why}}\") }}"
    );
    prints(&source, "caught first");
    stops(&format!("{FAILING}scope s {{ s.spawn(() => try broken(\"why\")) }}"), "failed with Broken");
    // Handled inside the task, it is no failure.
    prints(&format!("{FAILING}scope s {{\n var! t = s.spawn(() => broken(\"x\") catch 7)\n print(\"{{t.join()}}\")\n}}"), "7");
}

#[test]
fn a_crash_in_a_task_ends_the_program() {
    stops(&format!("{ENDLESS}Int[] empty = []\nInt[]! none_left = empty\nempty += [1]\nscope s {{\n s.spawn(endless)\n s.spawn(() => none_left[3])\n}}"), "3");
}

#[test]
fn leaving_early_cancels_the_tasks() {
    let start = Instant::now();
    prints(&format!("{ENDLESS}Int early() {{ scope s {{\n s.spawn(endless)\n return 5 }} }}\nprint(\"{{early()}}\")"), "5");
    prints(&format!("{ENDLESS}scope s {{\n var! t = s.spawn(endless)\n t.cancel()\n}}\nprint(\"done\")"), "done");
    prints(&format!("{ENDLESS}for n in [1, 2] {{ scope s {{\n s.spawn(endless)\n if n == 1 {{ continue }}\n break }} }}\nprint(\"out\")"), "out");
    stops(&format!("{ENDLESS}scope s {{\n var! t = s.spawn(endless)\n t.cancel()\n t.join()\n}}"), "this task was cancelled");
    assert!(start.elapsed() < Duration::from_secs(20));
}

#[test]
fn a_task_can_be_kept_in_an_optional() {
    prints(&format!("{ENDLESS}scope s {{\n Task? job = none\n job?.cancel()\n job = s.spawn(endless)\n job.cancel()\n}}\nprint(\"done\")"), "done");
}

#[test]
fn a_task_cannot_open_windows() {
    let source = "entity Empty {\n view { Text(\"a\") }\n}\nfunc show() { try ui.run(\"t\", Empty()) }\nfunc pick() { _ = try ui.ask_open_path() }\n";
    stops(&format!("{source}scope s {{ s.spawn(show) }}"), "a parallel task cannot open a window");
    stops(&format!("{source}scope s {{ s.spawn(pick) }}"), "a parallel task cannot open a dialog");
}

#[test]
fn cancelled_tasks_still_clean_up() {
    let source = format!(
        "{ENDLESS}
        func twice(Sender<Int> out) {{ for n in [1, 2] {{ out.send(n) }} }}
        func work(Sender<Int> ready, Sender<Int> out) {{
            defer twice(out)
            ready.send(0)
            endless()
        }}
        var! (ready, started) = channel<Int>(capacity: 1)
        var! (out, results) = channel<Int>(capacity: 9)
        scope s {{
            var! task = s.spawn(() => work(ready, out))
            _ = started.receive()
            task.cancel()
        }}
        out.close()
        for n in results {{ print(\"{{n}}\") }}"
    );
    prints(&source, "1\n2");
}

#[test]
fn channels_keep_order_and_end() {
    prints(
        "func count(Sender<Int> out) {
            defer out.close()
            var n = 0
            while n < 200 { out.send(n)\n n += 1 }
        }
        var! (sender, receiver) = channel<Int>(capacity: 3)
        var seen = 0
        scope s {
            s.spawn(() => count(sender))
            for n in receiver { assert n == seen\n seen += 1 }
        }
        print(\"{seen} {receiver.receive() == none}\")",
        "200 true",
    );
    // Nobody is left to receive, so sending does not wait.
    prints("Sender<Int> only() {\n var! (sender, _receiver) = channel<Int>(capacity: 1)\n return sender\n}\nvar! sender = only()\nfor n in [1, 2, 3] { sender.send(n) }\nprint(\"ok\")", "ok");
    // The last sender is gone.
    prints("Receiver<Int> only() {\n var! (sender, receiver) = channel<Int>(capacity: 1)\n sender.send(4)\n return receiver\n}\nfor n in only() { print(\"{n}\") }", "4");
    stops("var! (sender, _receiver) = channel<Int>(capacity: 1)\nsender.close()\nsender.send(1)", "this channel is closed");
    stops("var! (_s, _r) = channel<Int>(capacity: 0)", "the capacity of a channel is from 1");
}

#[test]
fn waiting_for_each_other_is_noticed() {
    let stuck = "every task is waiting for another one";
    stops("var! (_sender, receiver) = channel<Int>(capacity: 1)\n_ = receiver.receive()", stuck);
    stops("var! (sender, _receiver) = channel<Int>(capacity: 1)\nsender.send(1)\nsender.send(2)", stuck);
    stops("var! (_sender, receiver) = channel<Int>(capacity: 1)\nscope s {\n s.spawn(() => { _ = receiver.receive() })\n}", stuck);
    stops(
        "var! (a, from_a) = channel<Int>(capacity: 1)\nvar! (b, from_b) = channel<Int>(capacity: 1)
        func pass(Receiver<Int> from, Sender<Int> to) { to.send(from.receive() ?? 0) }
        scope s {\n s.spawn(() => pass(from_a, b))\n s.spawn(() => pass(from_b, a))\n}",
        stuck,
    );
}

#[test]
fn tasks_have_ids_of_their_own() {
    prints(
        "entity Person { String name }
        Id<Person> make() { var! p = Person()\n return p.id }
        scope s {
            var! a = s.spawn(make)
            var! b = s.spawn(make)
            print(\"{a.join() == b.join()} {make() == a.join()}\")
        }",
        "false false",
    );
}

#[test]
fn files_can_be_hashed_and_found() {
    let folder = std::env::temp_dir().join(format!("invar-parallel-{}", std::process::id()));
    std::fs::create_dir_all(folder.join("b/c")).unwrap();
    for (name, text) in [("z.txt", ""), ("b/a.txt", "abc"), ("b/c/d.txt", "x")] {
        std::fs::write(folder.join(name), text).unwrap();
    }
    let path = folder.to_str().unwrap().replace('\\', "/");
    let (out, problem) = run(&format!(
        "for path in fs.walk(\"{path}\") {{
            var! bytes = try fs.read_bytes(path)
            print(\"{{bytes.length}} {{hash.sha256(bytes).hex()}}\")
        }}
        print(\"{{fs.walk(\"{path}/nowhere\")}}\")
        _ = try fs.read_bytes(\"{path}/nowhere\")"
    ));
    std::fs::remove_dir_all(&folder).unwrap();
    let hashes: Vec<&str> = out.lines().collect();
    assert_eq!(hashes.len(), 4, "{out} {problem:?}");
    assert!(hashes.contains(&"3 ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"), "{out}");
    assert!(hashes.contains(&"0 e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"), "{out}");
    assert_eq!(hashes[3], "[]");
    assert!(problem.unwrap().contains("cannot read"));
}

#[test]
fn the_hashing_sample_runs() {
    let folder = std::env::temp_dir().join(format!("invar-sample-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.bin"), "abc").unwrap();
    std::fs::write(folder.join("b.bin"), "").unwrap();
    let sample = concat!(env!("CARGO_MANIFEST_DIR"), "/../samples/06_parallel_hash.invar");
    let run = || std::process::Command::new(env!("CARGO_BIN_EXE_invar")).args(["run", sample]).current_dir(&folder).output().unwrap();
    let good = run();
    std::fs::remove_file(folder.join("b.bin")).unwrap();
    let bad = run();
    std::fs::remove_dir_all(&folder).unwrap();
    let text = String::from_utf8(good.stdout).unwrap();
    assert!(good.status.success(), "{text} {}", String::from_utf8_lossy(&good.stderr));
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].starts_with("ba7816bf") && lines[0].ends_with("  a.bin"), "{text}");
    assert!(lines[1].starts_with("e3b0c442") && lines[1].ends_with("  b.bin"), "{text}");
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("cannot read b.bin"));
}

#[test]
fn only_values_cross() {
    let entity = "entity Counter {\n Int n\n func add() { n += 1 }\n";
    for (source, expected) in [
        (format!("{entity}}}\nvar! c = Counter()\nscope s {{ s.spawn(() => c.add()) }}"), "`c` cannot go to a parallel task, because `Counter` is an entity"),
        (format!("{entity}}}\nscope s {{ s.spawn(() => Counter()) }}"), "the result of this task cannot leave it"),
        (format!("{entity} func go() {{ scope s {{ s.spawn(() => add()) }} }}\n}}"), "`self` cannot go to a parallel task"),
        (format!("{entity} func go() {{ scope s {{ s.spawn(() => {{ n = 2 }}) }} }}\n}}"), "`self` cannot go to a parallel task"),
        (format!("{entity} func go() {{ scope s {{ s.spawn(() => print(\"{{n}}\")) }} }}\n}}"), "`self` cannot go to a parallel task"),
        (format!("{entity}}}\nvar! (_a, _b) = channel<Counter>(capacity: 1)"), "this cannot go through a channel"),
        (format!("{entity}}}\nfunc f(Sender<Counter> _s) {{}}"), "this cannot go through a channel"),
        ("var! f = () => 1\nscope s { s.spawn(() => f()) }".into(), "a function may use anything"),
        ("func go<T>(T x) { scope s { s.spawn(() => { _ = x }) } }".into(), "`T` can be any type"),
        ("scope s { s.spawn(() => { s.spawn(() => 1) }) }".into(), "`s` cannot go to a parallel task"),
        ("var n = 0\nscope s { s.spawn(() => print(\"{n}\")) }\nn = 1".into(), "`n` changes, so a parallel task cannot use it"),
        ("var n = 0\nscope s { s.spawn(() => { n = 1 }) }\nprint(\"{n}\")".into(), "a parallel task cannot change `n`"),
        ("var l = [1]\nscope s { s.spawn(() => { l[0] = 1 }) }\nprint(\"{l}\")".into(), "a parallel task cannot change `l`"),
    ] {
        rejects(&source, expected);
    }
}

#[test]
fn scopes_and_tasks_are_used_as_meant() {
    for (source, expected) in [
        ("scope s { var! t = s\n _ = t }", "`s` is a scope, which can only start tasks"),
        ("scope s { s.stop() }", "a scope has no `stop`"),
        ("scope s { s.spawn(5) }", "`spawn` takes one closure without parameters"),
        ("scope s { s.spawn(n => 5) }", "`spawn` takes one closure without parameters"),
        ("scope s { var! t = s.spawn(() => 1)\n t.join() }", "is not used"),
        ("scope s { var! t = s.spawn(() => 1)\n print(\"{t}\") }", "cannot be written as text"),
        ("var! t = Task(1)", "start one in a `scope`"),
        ("func f(Sender _s) {}", "`Sender` needs the type of its values"),
        ("var! (_a, r) = channel<Int>(capacity: 1)\nfor var n in r { n = 2 }", "cannot be changed there"),
        ("store Shop {\n Int n\n action go() { scope s { s.spawn(() => 1) } }\n}", "cannot be undone"),
        ("store Shop {\n Task? job\n}\n_ = Shop.open(\"x\") catch return", "cannot be saved"),
    ] {
        rejects(source, expected);
    }
    rejects(&format!("{FAILING}void f() fails IoError {{ scope s {{ s.spawn(() => try broken(\"a\")) }} }}"), "`Broken` cannot leave this code");
    rejects(&format!("{FAILING}scope s {{ var! t = s.spawn(() => try broken(\"a\"))\n _ = t.join() }}"), "this can fail with `Broken`");
}

#[test]
fn a_constant_with_an_entity_stays_with_the_program() {
    let source = "entity Counter { Int n }\nconst Counter SHARED = Counter()\nInt read() { return SHARED.n }\nconst Int PLAIN = 4\n";
    prints(&format!("{source}scope s {{ print(\"{{s.spawn(() => PLAIN).join()}} {{read()}}\") }}"), "4 0");
    stops(&format!("{source}scope s {{ s.spawn(read) }}"), "holds an entity, so a parallel task cannot use it");
}

#[test]
fn tasks_do_run_at_the_same_time() {
    // Each waits for the other, so one after the other could not work.
    prints(
        "var! (a, from_a) = channel<Int>(capacity: 1)
        var! (b, from_b) = channel<Int>(capacity: 1)
        Int swap(Sender<Int> to, Receiver<Int> from, Int n) { to.send(n)\n return from.receive() ?? 0 }
        scope s {
            var! x = s.spawn(() => swap(a, from_b, 1))
            var! y = s.spawn(() => swap(b, from_a, 2))
            print(\"{x.join()} {y.join()}\")
        }",
        "2 1",
    );
}
