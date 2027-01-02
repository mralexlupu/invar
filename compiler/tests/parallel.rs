//! Scopes, parallel tasks and channels.

use sorrel::ui::NoWindows;
use std::time::{Duration, Instant};

fn run(source: &str) -> (String, Option<String>) {
    let mut out = Vec::new();
    let result = sorrel::run(source, vec!["test".into()], &mut out, &mut NoWindows);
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
    let errors = sorrel::check(source).errors;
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
            Decimal! price = 12.50
            UInt8! small = 200
            Set<Int>! set = [2, 1, 2]
            var! task = s.spawn(() => (shape, map, rest, price, small, set))
            var! result = task.join()
            assert result == (shape, map, rest, price, small, set)
            print(\"{result}\")
        }",
        "(Line(Point(x: 1, y: 2.5, name: none), Point(x: 1, y: 2.5, name: \"b\")), [\"a\": [1, 2], \"b\": []], (\"c\", 'd', 2027-01-15, true), 12.5, 200, [2, 1])",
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
    let folder = std::env::temp_dir().join(format!("sorrel-parallel-{}", std::process::id()));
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
    let folder = std::env::temp_dir().join(format!("sorrel-sample-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.bin"), "abc").unwrap();
    std::fs::write(folder.join("b.bin"), "").unwrap();
    let sample = concat!(env!("CARGO_MANIFEST_DIR"), "/../samples/06_parallel_hash.sor");
    let run = || std::process::Command::new(env!("CARGO_BIN_EXE_sorrel")).args(["run", sample]).current_dir(&folder).output().unwrap();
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
        ("void run(() => Int f) { scope s { s.spawn(() => { _ = f() }) } }".into(), "a function may use anything unless its type is marked `sendable`"),
        ("func go<T>(T x) { scope s { s.spawn(() => { _ = x }) } }".into(), "`T` can be any type"),
        ("scope s { s.spawn(() => { s.spawn(() => 1) }) }".into(), "`s` cannot go to a parallel task"),
        ("var n = 0\nscope s { s.spawn(() => print(\"{n}\")) }\nn = 1".into(), "`n` changes, so a parallel task cannot use it"),
        ("var n = 0\nscope s { s.spawn(() => { n = 1 }) }\nprint(\"{n}\")".into(), "a parallel task cannot change `n`"),
        ("var l = [1]\nscope s { s.spawn(() => { l[0] = 1 }) }\nprint(\"{l}\")".into(), "a parallel task cannot change `l`"),
    ] {
        rejects(&source, expected);
    }
}

const EACH: &str = "U[] each<T: Sendable, U: Sendable>(T[] items, sendable (T) => U work) {
    scope s {
        var! tasks = items.map(item => s.spawn(() => work(item)))
        return tasks.map(t => t.join())
    }
}
";

#[test]
fn closures_cross_with_what_they_use() {
    for (source, expected) in [
        // Passed on through a parameter, by name and as a closure.
        ("Int double(Int n) => n * 2\nInt! k = 3\nprint(\"{each([1, 2, 3], n => n * k)} {each([4, 5], double)}\")", "[3, 6, 9] [8, 10]"),
        // Held in a constant, and used by another closure.
        ("Int! k = 3\n(Int) => Int! scale = n => n * k\n(Int) => Int! more = n => scale(n) + 1\nscope s { print(\"{s.spawn(() => more(2)).join()}\") }\nprint(\"{each([1], more)}\")", "7\n[4]"),
        ("sendable () => Int! f = () => 5\nvar! g = () => 6\nscope s { print(\"{s.spawn(f).join()} {s.spawn(g).join()}\") }", "5 6"),
        // In fields, lists, results and channels.
        ("data Job(String name, sendable (Int) => Int work)\nInt! k = 10\nJob[]! jobs = [Job(\"a\", n => n + k), Job(\"b\", n => n * k)]\n\
          scope s { print(\"{jobs.map(j => s.spawn(() => (j.work)(2))).map(t => t.join())}\") }", "[12, 20]"),
        ("var! (jobs, inbox) = channel<sendable () => Int>(capacity: 4)\nscope s {\n var! t = s.spawn(() => {\n var sum = 0\n for job in inbox { sum += job() }\n return sum\n })\n\
          for i in [1, 2, 3] { jobs.send(() => i * i) }\n jobs.close()\n print(\"{t.join()}\")\n}", "14"),
        ("scope s {\n var! t = s.spawn(() => {\n Int! k = 4\n sendable (Int) => Int! f = n => n + k\n return f\n })\n var! f = t.join()\n print(\"{f(1)}\")\n}", "5"),
        // It may take what cannot cross itself, because each task makes its own.
        ("entity Counter { Int n\n void add() { n += 1 } }\nsendable (Counter) => Int! f = c => { c.add()\n return c.n }\nscope s { print(\"{s.spawn(() => f(Counter())).join()}\") }", "1"),
        ("data P(Int x) {\n sendable () => Int adder() { return () => x + 1 }\n}\nscope s { print(\"{s.spawn(P(2).adder()).join()}\") }", "3"),
        // A marked function fits where an unmarked one is wanted.
        ("Int twice((Int) => Int f) => f(f(1))\nsendable (Int) => Int! f = n => n + 1\nprint(\"{twice(f)}\")", "3"),
        // `sendable` is still a name.
        ("Int sendable(Int n) => n\nprint(\"{sendable(2)}\")", "2"),
    ] {
        prints(&format!("{EACH}{source}\n_ = each([1], n => n)"), expected);
    }
}

#[test]
fn closures_that_use_shared_things_stay() {
    let counter = "entity Counter {\n Int n\n void add() { n += 1 }\n}\nvar! c = Counter()\n";
    for (source, expected) in [
        (format!("{counter}_ = each([1], n => n + c.n)"), "this function cannot go to a parallel task, because it uses `c`, and `Counter` is an entity"),
        (format!("{counter}() => Int! f = () => c.n\n() => Int! g = () => f()\nscope s {{ s.spawn(() => {{ _ = g() }}) }}"), "`g` cannot go to a parallel task, because it uses `f`"),
        (format!("{counter}() => Int! f = () => c.n\nscope s {{ s.spawn(f) }}"), "because it uses `c`"),
        (format!("{counter}sendable () => Int! _f = () => c.n"), "it uses `c`"),
        ("var n = 0\n_ = each([1], x => { n += x\n return x })\nprint(\"{n}\")".into(), "it changes `n`, which is outside it"),
        ("var n = 0\n_ = each([1], x => x + n)\nn = 1".into(), "`n` changes, so a parallel task cannot use it"),
        ("var n = 0\n() => Int! f = () => n\nscope s { s.spawn(f) }\nn = 1".into(), "`n` changes, so a parallel task cannot use it"),
        ("Int! k = 1\n(Int) => Int f = n => n + k\n_ = each([1], f)\nf = n => n".into(), "`f` changes"),
        ("void go((Int) => Int f) { _ = each([1], f) }".into(), "marked `sendable`"),
        ("void go<T>(T[] all) { _ = each(all, x => 1) }".into(), "`each` needs `T: Sendable`"),
        (format!("{counter}_ = each([c], x => 1)"), "`each` needs `T: Sendable`"),
        ("void f(sendable (Int) _x) { }".into(), "only functions are marked"),
    ] {
        let source = format!("{EACH}{source}\n");
        let report = sorrel::check(&source);
        assert!(report.errors.iter().any(|d| d.message.contains(expected)), "{source}\nexpected: {expected}\nfound: {:?}", report.errors);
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

// ---------------------------------------------------------------- Shared values

#[test]
fn shared_values_lose_no_change() {
    let work = "scope s {\n for _i in [1, 2, 3, 4, 5, 6, 7, 8] {\n s.spawn(() => {\n var n = 0\n while n < 500 {\n n += 1\n CHANGE\n }\n })\n }\n}\n";
    prints(&format!("var! m = Mutex(0)\n{}print(\"{{m.get()}}\")", work.replace("CHANGE", "m.update(x => x + 1)")), "4000");
    prints(&format!("var! a = Atomic(0)\n{}print(\"{{a.get()}}\")", work.replace("CHANGE", "a.add(1)")), "4000");
    prints(&format!("var! a = Atomic(0)\nvar! m = Mutex<Set<Int>>([])\n{}print(\"{{m.get().length}}\")", work.replace("CHANGE", "if n % 10 == 0 {\n Int! id = a.next()\n m.update(x => x + [id])\n }")), "400");
    // The change may wait, and nobody else gets in between.
    prints(
        "var! m = Mutex(0)
        scope s {
            for i in [1, 2, 3, 4] {
                s.start(() => m.update(x => {
                    scope inner { return inner.spawn(() => x + i).join() }
                }))
            }
        }
        print(\"{m.get()}\")",
        "10",
    );
}

#[test]
fn shared_values_do_what_they_say() {
    prints(
        "Mutex<String[]>! m = Mutex([])
        m.set([\"a\", \"b\"])
        var! first = m.update_with(all => (all.drop(1), all.first ?? \"\"))
        print(\"{first} {m.get()}\")
        var! a = Atomic(5)
        print(\"{a.next()} {a.replace(6, 1)} {a.replace(6, 2)} {a.get()}\")
        a.set(-1)
        print(\"{a.get()}\")",
        "a [\"b\"]\n6 true false 1\n-1",
    );
    // Reading does not wait. An error or a cancelled task leaves the old value, and lets others in.
    prints("var! m = Mutex(1)\nm.update(x => x + m.get())\nprint(\"{m.get()}\")", "2");
    prints(&format!("{FAILING}var! m = Mutex(1)\nm.update(_x => try broken(\"no\")) catch _e {{ }}\nm.update(x => x + 1)\nprint(\"{{m.get()}}\")"), "2");
    prints(
        &format!("{ENDLESS}var! m = Mutex(1)
        var! (started, is_started) = channel<Int>(capacity: 1)
        scope s {{
            var! t = s.spawn(() => m.update(x => {{ started.send(1)\n endless()\n return x }}))
            _ = is_started.receive()
            t.cancel()
            m.update(x => x + 1)
        }}
        print(\"{{m.get()}}\")"),
        "2",
    );
    // It can be sent, and kept in values and entities.
    prints("data Box(Mutex<Int> inside)\nentity Page { Atomic hits = Atomic(0) }\nvar! b = Box(Mutex(1))\nvar! p = Page()\nvar! hits = p.hits\nscope s { s.spawn(() => { b.inside.set(7)\n hits.add(2) }) }\nprint(\"{b.inside.get()} {p.hits.get()}\")", "7 2");
}

#[test]
fn shared_values_that_cannot_work_are_reported() {
    let itself = "it would wait for itself";
    stops("var! m = Mutex(1)\nm.update(x => { m.set(3)\n return x })", itself);
    stops("var! m = Mutex(1)\nm.update(x => { scope s { s.spawn(() => m.set(3)) }\n return x })", itself);
    stops("var! a = Atomic(Int.max)\na.add(1)", "too large");
    stops("const Atomic HITS = Atomic(0)\nscope s { s.spawn(() => HITS.add(1)) }", "a parallel task cannot use it");
    // Each holds what the other wants.
    stops(
        "var! a = Mutex(1)
        var! b = Mutex(1)
        var! (x, from_x) = channel<Int>(capacity: 1)
        var! (y, from_y) = channel<Int>(capacity: 1)
        scope s {
            s.spawn(() => a.update(n => { x.send(1)\n _ = from_y.receive()\n b.set(2)\n return n }))
            s.spawn(() => b.update(n => { y.send(1)\n _ = from_x.receive()\n a.set(2)\n return n }))
        }",
        "every task is waiting for another one",
    );
    for (source, expected) in [
        ("entity C { Int n }\nvar! _m = Mutex(C())", "cannot go to a parallel task"),
        ("entity C { Int n }\nvoid f(Mutex<C> _m) {}", "this cannot be in a `Mutex`"),
        ("void f(Mutex _m) {}", "`Mutex` needs the type of its values"),
        ("var! m = Mutex(1)\nprint(\"{m}\")", ".get()"),
        ("var! m = Mutex(1)\nm.set(\"a\")", "expected `Int`"),
        ("var! m = Mutex(1)\nprint(\"{m == m}\")", "cannot be compared"),
        ("var! _a = Atomic(1.5)", "expected `Int`"),
        ("store Shop {\n Mutex<Int> m = Mutex(1)\n action go() { m.set(2) }\n}", "cannot be undone"),
        ("pure Int f(Mutex<Int> m) => m.get()", "pure"),
        ("store Shop {\n Atomic a = Atomic(1)\n}\n_ = Shop.open(\"x\") catch return", "cannot be saved"),
    ] {
        rejects(source, expected);
    }
}

// ---------------------------------------------------------------- Tasks that take turns

#[test]
fn tasks_on_one_thread_share_entities() {
    prints(
        "entity Counter { Int n\n func add(Int by) { n += by } }
        var! counter = Counter()
        var! (sender, receiver) = channel<Int>(capacity: 1)
        func feed(Sender<Int> to) { for n in [1, 2, 3] { to.send(n) }\n to.close() }
        func take(Receiver<Int> from, Counter into) { for n in from { into.add(n) } }
        var steps = 0
        scope s {
            s.start(() => { take(receiver, counter)\n steps += 1 })
            s.start(() => { feed(sender)\n steps += 1 })
        }
        print(\"{counter.n} {steps}\")",
        "6 2",
    );
    // The result can be an entity too.
    prints("entity Box { Int n }\nscope s {\n var! made = s.start(() => Box())\n print(\"{made.join().n} {made.join() == made.join()}\")\n}", "0 true");
}

#[test]
fn turns_change_only_while_waiting() {
    prints(
        "var! (sender, receiver) = channel<Int>(capacity: 1)
        scope s {
            s.start(() => { print(\"a\")\n _ = receiver.receive()\n print(\"b\") })
            s.start(() => { print(\"c\")\n sender.send(1)\n print(\"d\") })
            print(\"-\")
        }",
        "-\na\nc\nd\nb",
    );
}

#[test]
fn started_tasks_fail_crash_and_end_like_others() {
    let catches = "work() catch e { print(\"caught {e.why}\") }";
    prints(
        &format!("{FAILING}func work() {{\n var! (_s, r) = channel<Int>(capacity: 1)\n scope s {{\n s.start(() => {{ _ = r.receive() }})\n s.start(() => try broken(\"first\"))\n _ = r.receive()\n }}\n}}\n{catches}"),
        "caught first",
    );
    // An error may hold an entity here.
    prints("entity E { Int n }\ndata Bad(E why)\nfunc work() { scope s { s.start(() => { fail Bad(E()) }) } }\nwork() catch e { print(\"{e.why.n}\") }", "0");
    // The failure cancels the code that waits for the task too.
    prints(&format!("{FAILING}func f() {{ scope s {{\n var! t = s.start(() => try broken(\"x\"))\n print(\"{{t.join() catch 5}}\")\n }} }}\nf() catch _e {{ print(\"then\") }}"), "then");
    stops("Int[] few\nscope s { s.start(() => few[2]) }", "there is no element 2");
    prints("Int f() {\n var! (_s, r) = channel<Int>(capacity: 1)\n scope s {\n s.start(() => { defer print(\"clean\")\n _ = r.receive() })\n wait(Duration.millis(1))\n return 3 }\n}\nprint(\"{f()}\")", "clean\n3");
    stops("var! (_s, r) = channel<Int>(capacity: 1)\nscope s { s.start(() => { _ = r.receive() })\n s.start(() => { _ = r.receive() }) }", "every task is waiting for another one");
    stops("void deep(Int n) { _ = n\n more(n + 1) }\nvoid more(Int n) { deep(n) }\nscope s { s.start(() => more(0)) }", "too deeply");
}

#[test]
fn a_cancelled_task_takes_nothing_more() {
    prints(
        "var! (sender, receiver) = channel<Int>(capacity: 9)
        var! (done, finished) = channel<Int>(capacity: 9)
        var taken = 0
        scope s {
            var! task = s.start(() => { for n in receiver { taken += n\n done.send(n) } })
            sender.send(1)
            _ = finished.receive()
            sender.send(10)
            task.cancel()
        }
        print(\"{taken} {receiver.receive() ?? 0}\")",
        "1 10",
    );
}

#[test]
fn both_kinds_of_tasks_work_together() {
    prints(
        "Int square(Int n) { return n * n }
        Int part(Int from) {
            var total = 0
            scope s {
                for n in [1, 2, 3] {
                    s.start(() => { total += s.spawn(() => square(from + n)).join() })
                }
            }
            return total
        }
        scope all {
            var! tasks = [0, 10, 20].map(n => all.spawn(() => part(n)))
            print(\"{tasks.map(t => t.join())}\")
        }",
        "[14, 434, 1454]",
    );
}

#[test]
fn many_tasks_take_turns() {
    let source = "var total = 0
        var! (sender, receiver) = channel<Int>(capacity: 2)
        Int[] numbers
        while numbers.length < 300 { numbers += [numbers.length] }
        scope s {
            for n in numbers { s.start(() => sender.send(n)) }
            for n in numbers { _ = n\n s.start(() => { total += receiver.receive() ?? 0 }) }
        }
        print(\"{total}\")";
    prints(source, "44850");
}

#[test]
fn functions_start_tasks_in_the_scope_of_their_caller() {
    prints(
        "Task<Int> double(Scope s, Int n) => s.spawn(() => n * 2)
        void both(Scope inside, Int n, Sender<Int> to) {
            _ = double(inside, n)
            inside.start(() => to.send(double(inside, n).join()))
        }
        entity Counter {
            Int n
            void later(Scope s) { s.start(() => { n += 1 }) }
        }
        var! (to, from) = channel<Int>(capacity: 4)
        var! c = Counter()
        scope s {
            print(\"{double(s, 4).join()}\")
            both(s, 5, to)
            c.later(s)
            print(\"{c.n}\")
        }
        print(\"{from.receive() ?? 0} {c.n}\")",
        "8\n0\n10 1",
    );
    // The tasks belong to the outer scope, so the inner one does not wait for them.
    prints(
        "void wait(Scope s, Receiver<Int> from) { s.start(() => print(\"got {from.receive() ?? 0}\")) }
        var! (to, from) = channel<Int>(capacity: 1)
        scope outer {
            scope _inner { wait(outer, from) }
            print(\"inner ended\")
            to.send(3)
        }",
        "inner ended\ngot 3",
    );
    prints("trait Job { void run(Scope s) }\ndata Hello(String name): Job {\n void run(Scope s) { s.spawn(() => print(name)) }\n}\nvoid go(Job job, Scope s) { job.run(s) }\nscope s { go(Hello(\"a\"), s) }", "a");
    prints("void go(Scope s) { s.spawn(() => print(\"a\")) }\nvar! f = go\nscope s { f(s) }", "a");
    // Leaving the scope early cancels them.
    prints(&format!("{ENDLESS}void go(Scope s) {{ s.spawn(endless) }}\nInt early() {{ scope s {{\n go(s)\n return 5 }} }}\nprint(\"{{early()}}\")"), "5");
    stops("void go(Scope s) {\n Int[] few\n s.spawn(() => few[2])\n}\nscope s { go(s) }", "there is no element 2");

    let only = "only a parameter of a function can be a `Scope`";
    for (source, expected) in [
        ("data Kept(Scope s)", only),
        ("entity Kept { Scope? s }", only),
        ("Scope find() { }", only),
        ("void go(Scope[] all) { _ = all }", only),
        ("void go(Scope? s) { _ = s }", only),
        ("void go((Scope) => void f) { _ = f }", only),
        ("void go(Mutex<Scope> s) { _ = s }", only),
        ("var! s = Scope()", "write `scope s { ... }`"),
        ("void go(Scope s) {}\ngo(5)", "expected `Scope`"),
        ("void go(Scope s) { var! t = s\n _ = t }", "which can only start tasks"),
        ("void go(Scope s) { s.spawn(() => { s.spawn(() => 1) }) }", "`s` cannot go to a parallel task"),
        ("void go(Scope s) { s.spawn(() => 1) }\nscope s { s.spawn(() => go(s)) }", "`s` cannot go to a parallel task"),
        ("void go<T>(T x) { _ = x }\nscope s { go(s) }", "which can only start tasks"),
        ("pure void go(Scope s) { s.spawn(() => 1) }", "starts a parallel task"),
        ("extern \"C\" { void go(Scope s) }", "`Scope`"),
    ] {
        rejects(source, expected);
    }
    for start in ["start", "spawn"] {
        rejects(&format!("{FAILING}void go(Scope s) {{ s.{start}(() => try broken(\"a\")) }}"), "this task can fail with `Broken`, and `s` belongs to the caller");
        prints(&format!("{FAILING}void go(Scope s) {{ s.{start}(() => {{ _ = broken(\"a\") catch _e {{ print(\"caught\")\n return }} }}) }}\nscope s {{ go(s) }}"), "caught");
    }
}

#[test]
fn start_takes_one_function() {
    rejects("scope s { s.start(5) }", "`start` takes one function without parameters");
    rejects("scope s { s.start(n => 5) }", "takes 1 value");
    rejects("scope s { s.start() }", "`start` takes one function without parameters");
    rejects("func f() { ui.start(3) }", "`start` takes one function without parameters");
    rejects(&format!("{FAILING}void f() {{ scope s {{ s.start(() => try broken(\"a\")) }} }}"), "`Broken` cannot leave this code");
    stops("ui.start(() => 1)", "`ui.start` works only while a window is open");
}

#[test]
fn shared_values_stay_apart() {
    // What one task changes, no other sees, although they start with the same list.
    let lists = "data P(String name, Int[] parts)\n\
        P[]! all = [P(\"a\", [1, 2]), P(\"b\", [3])]\n\
        scope s {\n var! tasks = [1, 2, 3, 4].map(n => s.spawn(() => {\n var mine = all\n\
        for i in 0..<200 {\n mine[0].parts += [n]\n mine += [P(\"{n}-{i}\", [n])]\n }\n\
        return mine[0].parts.sum() + mine.length\n }))\n\
        for t in tasks { print(\"{t.join()}\") }\n}\n\
        print(\"{all.length} {all[0].parts.length}\")";
    // A list that was sent before it held a closure is copied from then on, with what the closure has captured.
    let closures = "(sendable () => Int)[] work = []\n\
        Int run_all((sendable () => Int)[] all) {\n var total = 0\n for f in all { total += f() }\n return total\n}\n\
        for n in [5, 6, 7] {\n var! now = work\n scope s {\n var! t = s.spawn(() => run_all(now))\n print(\"{t.join()}\")\n }\n\
        work += [() => n]\n}";
    let maps = "Map<String, Int[]> m = [\"a\": [1]]\nvar! first = m\n\
        scope s {\n var! t = s.spawn(() => {\n var mine = first\n mine[\"b\"] = [2, 3]\n return mine\n })\n\
        m[\"c\"] = []\n var! got = t.join()\n print([got, m, first].map(x => x.keys().join(\",\")).join(\" \"))\n}";
    for (source, expected) in [(lists, "405\n605\n805\n1005\n2 2"), (closures, "0\n5\n11"), (maps, "a,b a,c a")] {
        prints(source, expected);
    }
}

#[test]
fn threads_are_used_again() {
    // Many more tasks than a system allows threads, in several scopes, and tasks that wait for others in between.
    for (source, expected) in [
        ("var! n = Atomic(0)\nfor _r in 1..=5 { scope s { for i in 1..=3000 { s.spawn(() => n.add(i)) } } }\nprint(\"{n.get()}\")", "22507500"),
        ("Int deep(Int n) {\n if n == 0 { return 0 }\n scope s {\n var! a = s.spawn(() => deep(n - 1))\n var! b = s.spawn(() => deep(n - 1))\n return a.join() + b.join() + 1\n }\n}\nprint(\"{deep(8)}\")", "255"),
    ] {
        prints(source, expected);
    }
}

const WORK: &str = "data Bad(Int n)\ndata Worse(String why)\nInt load(Int n) fails Bad { if n == 3 { fail Bad(n) }\n return n }\nInt parse(Int n) fails Worse { if n == 20 { fail Worse(\"twenty\") }\n return n }\nvoid busy(Int n) { var i = 0\n while i < n * 1000 { i += 1 } }\n";

#[test]
fn pipelines_and_parallel_values_give_their_results() {
    for (source, expected) in [
        ("print(\"{[1, 2, 3].pipeline().run().length}\")", "3"),
        ("Int[] e\nprint(\"{e.pipeline().stage(n => n + 1).stage(n => \"{n}\").batch(3).run()}\")", "[]"),
        ("var! r = [8,7,6,5,4,3,2,1].pipeline().stage(n => { busy(n * 5)\n return n * 2 }, at_once: 4).run()\nprint(\"{r}\")", "[16, 14, 12, 10, 8, 6, 4, 2]"),
        ("var! r = [8,7,6,5,4,3,2,1].pipeline().stage(n => { busy(n * 5)\n return n * 2 }, at_once: 4).run(ordered: false).sum()\nprint(\"{r}\")", "72"),
        ("print(\"{[1,2,3,4,5].pipeline().stage(n => if n % 2 == 0 { n } else { none }, at_once: 2).stage(n => n).run()}\")", "[2, 4]"),
        ("print(\"{[1,2,3].pipeline().stage_many(n => [n, n * 10], at_once: 3).stage(n => n + 1, waiting: 10).run()}\")", "[2, 11, 3, 21, 4, 31]"),
        ("print(\"{[1,2,3].pipeline().stage_with(0, (sum, n) => (sum + n, sum + n)).run()}\")", "[1, 3, 6]"),
        ("print(\"{[1,2,3,4,5].pipeline().batch(2).run()}\")", "[[1, 2], [3, 4], [5]]"),
        ("var total = 0\n[1,2,3].pipeline().stage(n => n * 2).each(n => { total += n })\nprint(\"{total}\")", "12"),
        ("for x in [1,2,3,4].pipeline().stage(n => n * 2) { if x == 2 { continue }\n if x == 6 { break }\n print(\"{x}\") }\nprint(\"end\")", "4\nend"),
        ("var! r = [1,2,3,4].pipeline().stage(n => try load(n)).stage(n => n * 2).run() catch e { [e.n * 100] }\nprint(\"{r}\")", "[300]"),
        ("var! r = [1,2,4].pipeline().stage(n => try load(n)).stage(n => try parse(n * 10)).run() catch e { match e { Bad b => [b.n]\n Worse w => [w.why.length] } }\nprint(\"{r}\")", "[6]"),
        ("Int[] go(Int[] a) fails Bad => try a.pipeline().stage(n => try load(n)).run()\nprint(\"{(go([1, 3]) catch e { [e.n] })}\")", "[3]"),
        ("[1,2,3].pipeline().each(n => { _ = try load(n) }) catch e { print(\"bad {e.n}\") }", "bad 3"),
        ("var! b = Buffer<Int>()\nfor i in 1..=10000 { b.add(i) }\nvar! r = b.freeze().parallel_map(n => n * 2)\nprint(\"{r.length} {r.sum()} {r[0]} {r[9999]}\")", "10000 100010000 2 20000"),
        ("print(\"{[1,2,3].parallel_map(n => try load(n), at_once: 2) catch [0]}\")", "[0]"),
        ("print(\"{[1,2,3,4,5,6].parallel_filter(n => n > 3)}\")", "[4, 5, 6]"),
        ("var! (a, b) = parallel (1 + 1, \"x\")\nprint(\"{a}{b}\")", "2x"),
        ("(Int, Int) go() fails Bad => parallel (try load(1), try load(3))\nvar! r = go() catch e { (e.n, 0) }\nprint(\"{r}\")", "(3, 0)"),
        ("parallel (print(\"x\"), print(\"x\"))", "x\nx"),
        ("Int parallel(Int a, Int b) => a + b\nprint(\"{parallel(1, 2)}\")", "3"),
        ("var! (s, r) = channel<Int>(capacity: 2)\nscope t { t.spawn(() => { for i in 1..=5 { s.send(i) }\n s.close() })\n print(\"{r.pipeline().stage(n => n * n, at_once: 3).run()}\") }", "[1, 4, 9, 16, 25]"),
        ("var! p = [1,2].pipeline().stage(n => n + 1)\nprint(\"{p.run()} {p.stage(n => n * 2).run()}\")", "[2, 3] [4, 6]"),
        ("entity C() { Int n\n action add(Int x) { n += x } }\nC! c = C()\n[1,2,3].pipeline().stage(n => n * 2).each(n => { c.add(n) catch return })\nprint(\"{c.n}\")", "12"),
        ("print(\"{[[1,2],[3]].parallel_map(l => l.parallel_map(n => n + 1).sum())}\")", "[5, 4]"),
        ("U[] both<T: Sendable, M: Sendable, U: Sendable, E: Sendable>(T[] items, sendable (T) => M fails E a, sendable (M) => U fails E b) fails E => try items.pipeline().stage(a).stage(b).run()\nprint(\"{both([1, 2], n => n + 1, n => \"<{n}>\")}\")\nprint(\"{(both([1, 3], load, n => n) catch e { [e.n * 7] })}\")", "[\"<2>\", \"<3>\"]\n[21]"),
    ] {
        prints(&format!("{WORK}{source}"), expected);
    }
    stops(&format!("{WORK}{}", "print(\"{[1,0].pipeline().stage(n => 10 / n).run()}\")"), "divides by zero");
    stops(&format!("{WORK}{}", "print(\"{[1].pipeline().stage(n => n, at_once: 0).run()}\")"), "`at_once` is from 1 to 1000");
}

#[test]
fn mistakes_in_pipelines_are_found() {
    for (source, expected) in [
        ("var t = 0\n_ = [1].pipeline().stage(n => { t += n\n return n }).run()", "because it changes `t`, which is outside it"),
        ("entity C() { Int n }\nC! c = C()\nprint(\"{[1].pipeline().stage(n => n + c.n).run()}\")", "`C` is an entity"),
        ("[1].pipeline().stage(n => print(\"{n}\")).each(x => print(\"a\"))", "this work gives no value"),
        ("print(\"{[1].pipeline().stage(n => try load(n)).run()}\")", "write `try`"),
        ("for x in [1].pipeline().stage(n => try load(n)) { print(\"{x}\") }", "for x in try"),
        ("void f() { for x in try [1].pipeline().stage(n => n) { print(\"{x}\") } }", "nothing here can fail"),
        ("[1].pipeline().stage(n => n)", "is not used"),
        ("print(\"{parallel (1)}\")", "at least two values"),
        ("entity C() { Int n }\nC! c = C()\nprint(\"{parallel (c.n, 1)}\")", "`C` is an entity"),
        ("pure Int[] f(Int[] a) => a.parallel_map(n => n)", "must be pure"),
        ("var! x = parallel (print(\"a\"), 1)", "some of these give a value"),
        ("void f(Pipeline<Int> p) { }", "no type named `Pipeline`"),
    ] {
        rejects(&format!("{WORK}{source}"), expected);
    }
}

#[test]
fn stages_work_at_the_same_time() {
    // The first stage ends its second item only once the second stage has begun the first one.
    prints(
        "var! (begun, wait_for) = channel<Int>(capacity: 10)
        var! r = [1, 2, 3].pipeline().stage(n => {
            if n > 1 { _ = wait_for.receive() }
            return n
        }).stage(n => {
            begun.send(n)
            return n * 10
        }).run()
        print(\"{r}\")",
        "[10, 20, 30]",
    );
    // Both values wait for each other.
    prints(
        "var! (a, from_a) = channel<Int>(capacity: 1)
        var! (b, from_b) = channel<Int>(capacity: 1)
        Int swap(Sender<Int> to, Receiver<Int> from, Int n) {
            to.send(n)
            return from.receive() ?? 0
        }
        print(\"{parallel (swap(a, from_b, 1), swap(b, from_a, 2))}\")",
        "(2, 1)",
    );
}

#[test]
fn a_fast_stage_waits_for_a_slow_one() {
    // How far the first stage is ahead when the end gets an item: one that the last stage holds, and one on each belt
    // and in each stage.
    prints(
        "var! begun = Atomic(0)
        var b = Buffer<Int>()
        for i in 1..=300 { b.add(i) }
        var most = 0
        var done = 0
        b.freeze().pipeline().stage(n => {
            begun.add(1)
            return n
        }).stage(n => n).each(_n => {
            done += 1
            if begun.get() - done > most { most = begun.get() - done }
        })
        print(\"{done} {most < 8}\")",
        "300 true",
    );
}

#[test]
fn errors_and_breaks_end_all_stages() {
    // Without that, these would never end.
    let source = "data Bad(Int n)
        var! (sender, receiver) = channel<Int>(capacity: 1)
        scope s {
            var! feeder = s.spawn(() => { while true { sender.send(1) } })
            var n = 0
            for x in receiver.pipeline().stage(x => x + 1, at_once: 3) {
                n += x
                if n >= 20 { break }
            }
            print(\"{n}\")
            var! r = receiver.pipeline().stage_with(0, (seen, x) => (seen + x, seen)).stage(x => { if x == 5 { fail Bad(x) }
 return x }).run() catch e { [e.n] }
            print(\"{r}\")
            feeder.cancel()
        }";
    prints(source, "20\n[5]");
}

#[test]
fn pipelines_work_with_generic_types() {
    let source = "data Page<T>(T[] items)
        entity Sum<T>(T first) {
            T[] all
            action add(T item) { all += [item] }
        }
        extend<T: Sendable> Page<T> {
            Page<U> each_item<U: Sendable, E: Sendable>(sendable (T) => U fails E work) fails E => Page(try items.parallel_map(work))
        }
        var! page = Page([1, 2, 3]).each_item(n => \"<{n}>\")
        var! sum = Sum(\"a\")
        page.items.pipeline().stage(t => Page([t])).each(p => { sum.add(p.items[0]) catch return })
        print(\"{sum.all}\")";
    prints(source, "[\"<1>\", \"<2>\", \"<3>\"]");
}

#[test]
fn parallel_loops_and_folds_work() {
    for (source, expected) in [
        ("var! t = Atomic(0)\nparallel for i in 1..=10 { t.add(i) }\nprint(\"{t.get()}\")", "55"),
        ("var! t = Atomic(0)\nparallel(at_once: 2) for x in [1, 2, 3] { t.add(x) }\nprint(\"{t.get()}\")", "6"),
        ("var! t = Atomic(0)\nparallel for (a, b) in [(1, 2), (3, 4)] { t.add(a * b) }\nprint(\"{t.get()}\")", "14"),
        ("var! t = Atomic(0)\nparallel for x in [1, 2, 3] { if x == 2 { continue }\n t.add(x) }\nprint(\"{t.get()}\")", "4"),
        ("var! t = Atomic(0)\nparallel for x in [1, 2, 3] { for y in [x, 100] { t.add(y)\n break } }\nprint(\"{t.get()}\")", "6"),
        ("var! t = Atomic(0)\nparallel for a in [1, 2] { parallel for b in [1, 2] { t.add(a * b) } }\nprint(\"{t.get()}\")", "9"),
        ("void go() fails Bad { parallel for x in [1, 3] { _ = try load(x) } }\ngo() catch e { print(\"bad {e.n}\") }", "bad 3"),
        ("var! t = Atomic(0)\nvar! (s, r) = channel<Int>(capacity: 2)\nscope w { w.spawn(() => { for i in 1..=5 { s.send(i) }\n s.close() })\n parallel for x in r { t.add(x) } }\nprint(\"{t.get()}\")", "15"),
        ("var! t = Atomic(0)\nparallel for x in [1, 2, 2].to_set() { t.add(x) }\nparallel for x in 5..<5 { t.add(x) }\nprint(\"{t.get()}\")", "3"),
        ("var! t = Atomic(0)\nparallel for x in [1, 2] { var! f = (Int y) => { return y * 4 }\n t.add(f(x)) }\nprint(\"{t.get()}\")", "12"),
        ("var! b = Buffer<Int>()\nfor i in 1..=5000 { b.add(i) }\nvar! a = b.freeze()\nvar! sum = a.parallel_fold(0, (t, n) => t + n, (x, y) => x + y)\nvar! list = a.parallel_fold([0].drop(1), (t, n) => t + [n], (x, y) => x + y)\nprint(\"{sum} {list == a}\")", "12502500 true"),
        ("Int[] e\nprint(\"{[\"a\", \"bcd\"].parallel_fold(0, (n, s) => n + s.length, (x, y) => x + y)} {e.parallel_fold(7, (t, n) => t + n, (x, y) => x + y)}\")", "4 7"),
        ("print(\"{[1, 3].parallel_fold(0, (t, n) => t + try load(n), (x, y) => x + y) catch -1}\")", "-1"),
        ("print(\"{[3, 1, 2, 1].parallel_sort_by(n => -n)} {[\"b2\", \"a\", \"b1\"].parallel_sort_by(s => s.take_first())}\")\nextend String { String take_first() => if starts_with(\"a\") { \"a\" } else { \"b\" } }", "[3, 2, 1, 1] [\"a\", \"b2\", \"b1\"]"),
    ] {
        prints(&format!("{WORK}{source}"), expected);
    }
    stops("parallel(at_once: 0) for x in [1] { print(\"{x}\") }", "`at_once` is from 1 to 1000");
    stops("parallel for x in [0] { print(\"{1 / x}\") }", "divides by zero");
    for (source, expected) in [
        ("parallel for x in [1] { if x == 1 { break } }", "cannot end a `parallel for`"),
        ("void f() { parallel for x in [1] { if x == 1 { return } } }", "cannot leave a `parallel for`"),
        ("var t = 0\nparallel for x in [1] { t += x }\nprint(\"{t}\")", "cannot change `t`"),
        ("entity C() { Int n }\nC! c = C()\nparallel for x in [1] { print(\"{x + c.n}\") }", "`C` is an entity"),
        ("parallel for x in [1] { _ = load(x) }", "write `try`"),
        ("void go() { parallel for x in [1] { _ = try load(x) } }", "add `fails Bad`"),
        ("parallel for x in [\"a\": 1] { print(\"a\") }", "cannot go over `Map<String, Int>`"),
        ("var a = [1]\nparallel for var x in a { x = 2 }", "cannot be changed in a `parallel for`"),
        ("parallel(at_once: 2, b: 3) for x in [1] { print(\"{x}\") }", "takes only `at_once`"),
        ("pure void f() { parallel for _x in [1] { } }", "must be pure"),
    ] {
        rejects(&format!("{WORK}{source}"), expected);
    }
}

/// An entity for actors.
const STOCK: &str = "entity Stock() {\n Int count\n String[] log\n String? last => log.last\n action add(Int n) when n > 0 { count += n\n log += [\"{n}\"] }\n}\n";

#[test]
fn actors_and_races_work() {
    for (source, expected) in [
        ("func endless() { var n = 0\n while true { n = 1 - n } }\nvar! r = race([() => { endless()\n return 1 }, () => 2])\nprint(\"{r}\")", "2"),
        ("var! r = race([() => try load(3)]) catch e { e.n * 2 }\nprint(\"{r}\")", "6"),
        ("var! r = race([() => try load(3), () => try load(3), () => try load(3)]) catch e { -e.n }\nprint(\"{r}\")", "-3"),
        ("void endless2() { while true { } }\nvar! r = race([() => try load(3), () => { endless2()\n return try parse(1) }]) catch e { match e { Bad b => b.n\n Worse w => w.why.length } }\nprint(\"{r}\")", "3"),
        ("var! r = first_success([() => try load(3), () => try parse(5)]) catch _e { 0 }\nprint(\"{r}\")", "5"),
        ("var! r = first_success([() => try load(3), () => try parse(20)]) catch e { match e { Bad b => b.n\n Worse w => w.why.length } }\nprint(\"{r}\")", "6"),
        ("(sendable () => Int)[] works = []\nfor n in [5, 5] { works += [() => n] }\nprint(\"{race(works)}\")", "5"),
        ("Decimal d = race([() => 1.5])\nprint(\"{d}\")", "1.5"),
        ("race([() => print(\"x\")])", "x"),
        ("Int? r = race([() => [1].first])\nprint(\"{r ?? 0}\")", "1"),
        ("Int race(Int a) => a\nprint(\"{race(4)}\")", "4"),
        ("scope s { var! shop = s.actor(() => Stock())\n shop.tell(x => { x.add(5) catch return })\n shop.tell(x => { x.add(7) catch return })\n print(\"{shop.ask(x => x.count)} {shop.ask(x => x.log)}\") }\nprint(\"end\")", "12 [\"5\", \"7\"]\nend"),
        ("scope s { var! shop = s.actor(() => Stock())\n print(shop.ask(x => { try x.add(0)\n return \"ok\" }) catch \"refused\") }", "refused"),
        ("scope s { var! shop = s.actor(() => Stock())\n print(shop.ask(x => x.last) ?? \"nothing\") }", "nothing"),
        ("scope s { var! shop = s.actor(() => Stock())\n parallel for i in 1..=100 { try shop.ask(x => try x.add(i)) }\n print(\"{shop.ask(x => x.count)} {shop.ask(x => x.log.length)}\") }", "5050 100"),
        ("scope s { var! shop = s.actor(() => Stock())\n var! (go, wait_for) = channel<Int>(capacity: 1)\n shop.tell(x => { Int! before = x.count\n Int! more = wait_for.receive() ?? 0\n x.add(before + more) catch return })\n shop.tell(x => { x.add(x.count) catch return })\n go.send(4)\n print(\"{shop.ask(x => x.count)}\") }", "8"),
        ("scope s { var! a = s.actor(() => Stock())\n var! b = s.actor(() => Stock())\n a.tell(x => { b.tell(y => { y.add(3) catch return })\n x.add(1) catch return })\n print(\"{a.ask(x => x.count)}\")\n print(\"{b.ask(x => x.count)}\") }", "1\n3"),
        ("Int count_of(Actor<Stock> shop) => shop.ask(x => x.count)\nscope s { print(\"{count_of(s.actor(() => Stock()))}\") }", "0"),
        ("scope s { var! shop = s.actor(() => Stock(), waiting: 1)\n for i in 1..=50 { shop.tell(x => { x.add(i) catch return }) }\n print(\"{shop.ask(x => x.count)}\") }", "1275"),
        ("entity Box<T>(T item) { }\nscope s { var! b = s.actor(() => Box(\"hi\"))\n print(b.ask(x => x.item)) }", "hi"),
        ("entity Actor(String name) { }\nActor! a = Actor(\"Ann\")\nprint(a.name)", "Ann"),
        ("entity It(Int n)\nstore Shop { table It items\n action add(Int n) { _ = items.add(It(n)) } }\nscope s { var! shop = s.actor(() => Shop.in_memory())\n try shop.ask(x => try x.add(4))\n print(\"{shop.ask(x => x.items.map(i => i.n))}\") }", "[4]"),
    ] {
        prints(&format!("{WORK}{STOCK}{source}"), expected);
    }
    for (source, expected) in [
        ("scope s { var! a = s.actor(() => Stock())\n print(\"{a.ask(_x => a.ask(y => y.count))}\") }", "this actor asks itself"),
        ("scope s { var! a = s.actor(() => Stock())\n var! b = s.actor(() => Stock())\n print(\"{a.ask(_x => b.ask(_y => a.ask(z => z.count)))}\") }", "every task is waiting for another one"),
        ("scope s { var! a = s.actor(() => Stock())\n print(\"{a.ask(x => 1 / x.count)}\") }", "divides by zero"),
        ("(sendable () => Int)[] w\nprint(\"{race(w)}\")", "nothing to run in this list"),
        ("func endless() { var n = 0\n while true { n = 1 - n } }\nvar! r = race([() => 1 / [0][0], () => { endless()\n return 1 }])\nprint(\"{r}\")", "divides by zero"),
        // A scope waits for its actors, and this one never ends, because something outside still has it.
        ("Actor<Stock>[] kept = []\nscope s { kept += [s.actor(() => Stock())] }\nprint(\"{kept.length}\")", "every task is waiting for another one"),
    ] {
        stops(&format!("{WORK}{STOCK}{source}"), expected);
    }
}

#[test]
fn mistakes_with_actors_and_races_are_found() {
    for (source, expected) in [
        ("scope s { var! a = s.actor(() => Stock())\n a.tell(x => try x.add(1)) }", "nobody would know"),
        ("scope s { var! a = s.actor(() => Stock())\n print(\"{a.ask(x => x).count}\") }", "`Stock` cannot go to a parallel task"),
        ("scope s { _ = s.actor(() => 5) }", "an actor owns an entity"),
        ("Stock! o = Stock()\nscope s { var! a = s.actor(() => Stock())\n print(\"{a.ask(x => x.count + o.count)}\") }", "`Stock` is an entity"),
        ("var n = 0\nscope s { var! a = s.actor(() => Stock())\n a.tell(x => { n = x.count }) }\nprint(\"{n}\")", "because it changes `n`"),
        ("scope s { var! a = s.actor(() => Stock())\n a.ask(x => try x.add(1)) }", "write `try`"),
        ("print(\"{race([() => 1, () => \"a\"])}\")", "the ones before give `Int`"),
        ("print(\"{race([1, 2])}\")", "not a function"),
        ("print(\"{race([() => try load(1)])}\")", "write `try`"),
        ("Stock! o = Stock()\nprint(\"{race([() => o.count])}\")", "`Stock` is an entity"),
        ("(() => Int)[] w = [() => 1]\nprint(\"{race(w)}\")", "needs a list of `sendable` functions"),
        ("void f(Actor<Int> _a) { }", "`Actor` needs an entity"),
    ] {
        rejects(&format!("{WORK}{STOCK}{source}"), expected);
    }
}

#[test]
fn limits_broadcasts_and_shared_maps_work() {
    for (source, expected) in [
        ("var! l = Limit(2)\nvar! now = Atomic(0)\nvar! most = Mutex(0)\nparallel(at_once: 8) for _i in 1..=40 { l.run(() => { var! n = now.next()\n most.update(m => if n > m { n } else { m })\n busy(2)\n now.add(-1) }) }\nprint(\"{most.get() <= 2} {now.get()}\")", "true 0"),
        ("var! l = Limit(1)\nprint(\"{l.run(() => 5)} {l.run(() => [1].first) ?? 0}\")", "5 1"),
        ("var! l = Limit(1)\nfor n in [3, 3, 1] { print(\"{l.run(() => try load(n)) catch e { -e.n }}\") }", "-3\n-3\n1"),
        ("Int f(Limit l, Int n) => l.run(() => n)\nprint(\"{f(Limit(3), 4)}\")", "4"),
        ("entity C() { Int n\n action add() { n += 1 } }\nC! c = C()\nLimit(1).run(() => { c.add() catch return })\nprint(\"{c.n}\")", "1"),
        ("data Limit(Int a)\nprint(\"{Limit(4).a}\")", "4"),
        ("var! news = broadcast<Int>(capacity: 4)\nscope s { var! tasks = [1, 2, 3].map(k => { var! r = news.receiver()\n return s.spawn(() => { var sum = 0\n for x in r { sum += x * k }\n return sum }) })\n for i in 1..=10 { news.send(i) }\n news.close()\n print(\"{tasks.map(t => t.join())}\") }", "[55, 110, 165]"),
        ("var! news = broadcast<Int>(capacity: 4)\nvar! a = news.receiver()\nnews.send(1)\nvar! b = news.receiver()\nnews.send(2)\nnews.close()\nprint(\"{a.receive() ?? 0}{a.receive() ?? 0}{a.receive() ?? 0} {b.receive() ?? 0}{b.receive() ?? 0} {news.receiver().receive() ?? -1}\")", "120 20 -1"),
        ("var! news = broadcast<Int>(capacity: 1)\nvoid once(Broadcast<Int> n) { var! r = n.receiver()\n n.send(1)\n print(\"{r.receive() ?? 0}\") }\nonce(news)\nfor i in 1..=5 { news.send(i) }\nprint(\"sent\")", "1\nsent"),
        ("var! news = broadcast<Int>(capacity: 2)\nvar! a = news.receiver()\nvar! b = news.receiver()\nscope s { var! x = s.spawn(() => { Int[] l = []\n for v in a { l += [v] }\n return l })\n var! y = s.spawn(() => { Int[] l = []\n for v in b { l += [v] }\n return l })\n parallel for i in 1..=60 { news.send(i) }\n news.close()\n print(\"{x.join() == y.join()} {x.join().length}\") }", "true 60"),
        ("Receiver<Int> go() { var! n = broadcast<Int>(capacity: 2)\n var! r = n.receiver()\n n.send(8)\n return r }\nfor x in go() { print(\"{x}\") }", "8"),
        ("var! m = SharedMap<String, Int>()\nm.set(\"b\", 1)\nm.set(\"a\", 2)\nm.set(\"b\", 3)\nprint(\"{m.get(\"b\") ?? 0} {m.get(\"x\") ?? 0} {m.length()} {m.to_map()}\")\nm.remove(\"b\")\nm.remove(\"zz\")\nprint(\"{m.to_map()}\")", "3 0 2 [\"b\": 3, \"a\": 2]\n[\"a\": 2]"),
        ("SharedMap<Int, Int> m = SharedMap()\nparallel(at_once: 8) for i in 0..<400 { m.update(i % 4, old => { busy(1)\n return (old ?? 0) + 1 }) }\nprint(\"{m.to_map().values()}\")", "[100, 100, 100, 100]"),
        ("var! m = SharedMap<String, Int>()\nm.set(\"a\", 1)\nm.update(\"a\", o => try load((o ?? 0) + 2)) catch e { print(\"bad {e.n}\") }\nm.update(\"a\", o => try load((o ?? 0) + 1)) catch _e { print(\"no\") }\nprint(\"{m.get(\"a\") ?? 0}\")", "bad 3\n2"),
        ("var! m = SharedMap<String, Int>()\nm.update(\"a\", _o => { m.set(\"b\", 5)\n return m.get(\"b\") ?? 0 })\nprint(\"{m.to_map()}\")", "[\"b\": 5, \"a\": 5]"),
        ("Int f(SharedMap<String, Int[]> m) { m.update(\"a\", o => (o ?? []) + [1])\n return m.get(\"a\")?.length ?? 0 }\nvar! m = SharedMap<String, Int[]>()\nprint(\"{f(m)}{f(m)}\")", "12"),
        ("var! m = SharedMap<Int, sendable () => Int>()\nfor i in [1, 2] { m.set(i, () => i * 10) }\nvar! f = m.get(2) ?? return\nprint(\"{f()} {m.to_map().length}\")", "20 2"),
        ("data P(Int x, String n)\nvar! m = SharedMap<P, P[]>()\nm.set(P(1, \"a\"), [P(2, \"b\")])\nprint(\"{m.get(P(1, \"a\"))?.length ?? 0}\")", "1"),
    ] {
        prints(&format!("{WORK}{source}"), expected);
    }
    for (source, expected) in [
        ("var! m = SharedMap<String, Int>()\nm.update(\"a\", _o => { m.set(\"a\", 5)\n return 1 })", "this key is already being changed"),
        ("print(\"{Limit(0).run(() => 1)}\")", "a limit is at least 1"),
        ("var! l = Limit(1)\nprint(\"{l.run(() => l.run(() => 1))}\")", "every task is waiting for another one"),
        ("var! n = broadcast<Int>(capacity: 1)\nn.close()\nn.send(1)", "this broadcast is closed"),
        ("var! n = broadcast<Int>(capacity: 1)\nvar! r = n.receiver()\nn.send(1)\nn.send(2)\nprint(\"{r.receive() ?? 0}\")", "every task is waiting for another one"),
        ("var! n = broadcast<Int>(capacity: 0)\nn.send(1)", "the capacity of a broadcast"),
    ] {
        stops(&format!("{WORK}{source}"), expected);
    }
    for (source, expected) in [
        ("var! m = SharedMap<Float, Int>()\nm.set(1.0, 1)", "`Float` cannot be a key"),
        ("entity C() { Int n }\nvar! m = SharedMap<Int, C>()\nm.set(1, C())", "`C` cannot go to a parallel task"),
        ("var! m = SharedMap()\nprint(\"{m.length()}\")", "the type `K` of `SharedMap` is not clear"),
        ("void f(SharedMap<Int> _m) { }", "`SharedMap` takes 2 types"),
        ("var! l = Limit()\nprint(\"{l.run(() => 1)}\")", "still needs `Int at_once`"),
        ("print(\"{Limit(1).run(() => try load(1))}\")", "write `try`"),
        ("entity C() { Int n }\nvar! b = broadcast<C>(capacity: 1)\nb.send(C())", "`C` is an entity"),
        ("var! b = broadcast<Int>(capacity: 1)\nb.send(\"a\")", "expected `Int`"),
        ("pure Int f(SharedMap<Int, Int> m) => m.get(1) ?? 0", "must be pure"),
        ("store S { Limit l = Limit(1) }\n_ = S.open(\"x\") catch return", "cannot be saved"),
    ] {
        rejects(&format!("{WORK}{source}"), expected);
    }
}

#[test]
fn parallel_sorting_uses_the_order_of_a_type() {
    prints(
        "data K(Int n, String s): Ord {\n    Order compare(K other) => compare(other.n, n)\n}\n\
         print(\"{[1, 3, 2].parallel_sort_by(n => K(n, \"\"))} {[2, 1].parallel_sort_by(n => (0, n))}\")",
        "[3, 2, 1] [1, 2]",
    );
}
