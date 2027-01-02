//! Lengths of time, moments, and what waits for them.

use sorrel::ui::NoWindows;

const WORK: &str = "data Bad(Int n)\ndata Worse(String why)\nInt load(Int n) fails Bad { if n == 3 { fail Bad(n) }\n return n }\nInt parse(Int n) fails Worse { if n == 20 { fail Worse(\"twenty\") }\n return n }\nvoid busy(Int n) { var i = 0\n while i < n * 1000 { i += 1 } }\n";

fn run(source: &str) -> (String, Option<String>) {
    let mut out = Vec::new();
    let result = sorrel::run(source, vec!["test".into()], &mut out, &mut NoWindows);
    let problem = result.unwrap_or_else(|r| panic!("{source}\n{:?} {:?}", r.errors, r.skipped));
    (String::from_utf8(out).unwrap(), problem.map(|p| p.message))
}

fn prints(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        assert_eq!(run(&format!("{WORK}{source}")), (format!("{expected}\n"), None), "{source}");
    }
}

#[test]
fn times_are_values() {
    prints(&[
        ("print(\"{Duration.minutes(90)} {Duration.millis(1500)} {Duration.seconds(0)} {Duration.hours(2) - Duration.hours(3)} {Duration.days(1)}\")", "1 h 30 min 1.5 s 0 s -1 h 24 h"),
        ("var! d = Duration.seconds(90)\nprint(\"{d * 2} {3 * d} {d + Duration.millis(1)} {d > Duration.minutes(1)} {d == Duration.seconds(90)} {d.to_minutes()} {d.to_seconds()}\")", "3 min 4 min 30 s 1 min 30.001 s true true 1 90"),
        ("print(\"{[Duration.seconds(3), Duration.millis(5)].sort()} {max(Duration.hours(1), Duration.minutes(61))}\")", "[0.005 s, 3 s] 1 h 1 min"),
        ("var! a = Instant.parse(\"2027-01-15T09:30:00Z\") ?? return\nprint(\"{a + Duration.hours(20)} {a - Duration.millis(1)} {(a + Duration.days(2)) - a} {Instant.parse(\"x\") == none}\")", "2027-01-16T05:30:00Z 2027-01-15T09:29:59.999Z 48 h true"),
        ("Map<Duration, Int> m = [Duration.seconds(1): 5]\nprint(\"{m[Duration.millis(1000)] ?? 0}\")", "5"),
        ("data P(Duration d, Instant? at)\nvar! p = P(Duration.millis(1500), Instant.parse(\"2027-01-15T09:30:00.5Z\"))\nprint(json.encode(p))\nP back = json.decode(json.encode(p)) catch return\nprint(\"{back == p}\")", "{\"d\":\"PT1.5S\",\"at\":\"2027-01-15T09:30:00.5Z\"}\ntrue"),
        ("data P(Duration d)\nP p = json.decode(\"\\{\\\"d\\\": \\\"5\\\"}\") catch e { print(e.message)\n return }\nprint(\"{p.d}\")", "in `d`: `5` is not a length of time such as PT90S"),
        ("data Duration(Int n)\ndata Instant(Int n)\nvoid wait(Int n) { print(\"{n}\") }\nwait(Duration(4).n + Instant(1).n)", "5"),
        ("void f(Duration d = Duration.seconds(2)) { print(\"{d}\") }\nf()", "2 s"),
    ]);
}

#[test]
fn programs_wait_repeat_and_give_up() {
    prints(&[
        ("var! t0 = Instant.now()\nwait(Duration.millis(60))\nvar! ms = (Instant.now() - t0).to_millis()\nprint(\"{ms >= 60 and ms < 8000}\")", "true"),
        ("scope s { s.start(() => { wait(Duration.millis(30))\n print(\"b\") })\n s.start(() => { wait(Duration.millis(5))\n print(\"a\") })\n s.spawn(() => { wait(Duration.millis(70))\n print(\"c\") }) }\nprint(\"d\")", "a\nb\nc\nd"),
        ("var! t0 = Instant.now()\nparallel(at_once: 50) for _i in 1..=100 { wait(Duration.millis(50)) }\nvar! ms = (Instant.now() - t0).to_millis()\nprint(\"{ms >= 100 and ms < 8000}\")", "true"),
        ("var! n = Atomic(0)\nInt go(Atomic n) fails Bad { var! k = n.next()\n if k < 3 { fail Bad(k) }\n return k }\nprint(\"{retry(() => try go(n)) catch -1} {n.get()}\")", "3 3"),
        ("var! t0 = Instant.now()\nvar! n = Atomic(0)\nvar! r = retry(() => { _ = n.next()\n return try load(3) }, times: 4, wait: Duration.millis(10)) catch e { e.n * 100 }\nprint(\"{r} {n.get()}\")\nvar! ms = (Instant.now() - t0).to_millis()\nprint(\"{ms >= 30 and ms < 8000}\")", "300 4\ntrue"),
        ("print(\"{retry(() => [1].get(4)) == none}\")", "true"),
        ("var n = 0\nevery(Duration.millis(10), () => { n += 1\n if n == 4 { fail Bad(n) } }) catch e { print(\"{e.n}\") }", "4"),
        ("var! n = Atomic(0)\nscope s { var! t = s.spawn(() => every(Duration.millis(5), () => { n.add(1) }))\n wait(Duration.millis(60))\n t.cancel() }\nprint(\"{n.get() >= 1 and n.get() <= 14}\")", "true"),
        ("print(\"{within(Duration.seconds(5), () => 7) catch -1}\")", "7"),
        ("func endless() { var n = 0\n while true { n = 1 - n } }\nvar! t0 = Instant.now()\nvar! r = within(Duration.millis(40), () => { endless()\n return 1 }) catch e { print(e.message)\n -1 }\nprint(\"{r}\")\nvar! ms = (Instant.now() - t0).to_millis()\nprint(\"{ms >= 40 and ms < 8000}\")", "this took longer than 0.04 s\n-1\ntrue"),
        ("var! t0 = Instant.now()\nwithin(Duration.millis(30), () => wait(Duration.seconds(20))) catch _e { print(\"late\") }\nvar! ms = (Instant.now() - t0).to_millis()\nprint(\"{ms >= 30 and ms < 8000}\")", "late\ntrue"),
        ("func endless() { var n = 0\n while true { n = 1 - n } }\nvar! t0 = Instant.now()\nwithin(Duration.millis(40), () => { scope s { s.spawn(() => endless())\n s.spawn(() => wait(Duration.seconds(9))) } }) catch _e { print(\"late\") }\nvar! ms = (Instant.now() - t0).to_millis()\nprint(\"{ms >= 40 and ms < 8000}\")", "late\ntrue"),
        ("func endless() { var n = 0\n while true { n = 1 - n } }\nfor _i in 1..=10 { within(Duration.millis(8), () => { scope s { var! t = s.spawn(() => { endless()\n return 1 })\n _ = t.join() } }) catch _e { print(\"late\") } }", "late\nlate\nlate\nlate\nlate\nlate\nlate\nlate\nlate\nlate"),
        ("within(Duration.millis(20), () => { defer print(\"closed\")\n wait(Duration.seconds(9)) }) catch _e { print(\"late\") }", "closed\nlate"),
        ("var! r = within(Duration.seconds(9), () => { return within(Duration.millis(15), () => { wait(Duration.seconds(8))\n return 1 }) catch _e { 2 } }) catch _e { 3 }\nprint(\"{r}\")", "2"),
        ("var! r = within(Duration.millis(15), () => { return within(Duration.seconds(9), () => { wait(Duration.seconds(8))\n return 1 }) catch _e { 2 } }) catch _e { 3 }\nprint(\"{r}\")", "3"),
        ("entity C() { Int n\n action add() { n += 1 } }\nC! c = C()\nwithin(Duration.seconds(1), () => { c.add() catch return }) catch return\nprint(\"{c.n}\")", "1"),
        ("var! r = within(Duration.seconds(1), () => try load(3)) catch e { match e { Bad b => b.n\n TimedOut _t => 0 } }\nprint(\"{r}\")", "3"),
        ("var! r = within(Duration.millis(20), () => race([() => { wait(Duration.seconds(5))\n return 1 }, () => { wait(Duration.seconds(6))\n return 2 }])) catch _e { 3 }\nprint(\"{r}\")", "3"),
        ("var! r = within(Duration.millis(30), () => [1, 2].pipeline().stage(n => { wait(Duration.seconds(9))\n return n }).run()) catch _e { [0] }\nprint(\"{r}\")", "[0]"),
        ("var! (s, r) = channel<Int>(capacity: 1)\nvar! x = within(Duration.millis(20), () => r.receive() ?? 1) catch _e { 2 }\ns.close()\nprint(\"{x}\")", "2"),
        ("var! (s, r) = channel<Int>(capacity: 20)\nscope w { w.spawn(() => { for i in [1, 2, 3] { s.send(i) }\n wait(Duration.millis(500))\n s.send(4)\n s.send(5)\n s.close() })\n Int[] got = []\n for x in r.debounce(Duration.millis(100)) { got += [x] }\n print(\"{got}\") }", "[3, 5]"),
        ("var! (s, r) = channel<Int>(capacity: 20)\nscope w { w.spawn(() => { for i in [1, 2, 3] { s.send(i) }\n wait(Duration.millis(500))\n s.send(4)\n s.send(5)\n s.close() })\n Int[] got = []\n for x in r.throttle(Duration.millis(200)) { got += [x] }\n print(\"{got}\") }", "[1, 4]"),
        ("var! (s, r) = channel<Int>(capacity: 20)\ns.send(1)\ns.send(2)\ns.close()\nprint(\"{r.debounce(Duration.millis(5)).pipeline().stage(n => n * 2).run()} {r.debounce(Duration.millis(5)).receive() == none}\")", "[4] true"),
    ]);
}

#[test]
fn mistakes_with_times_are_found() {
    for (source, expected) in [
        ("every(Duration.seconds(0), () => print(\"a\"))", "must be longer than 0"),
        ("print(\"{retry(() => 1, times: 0)}\")", "`times` is at least 1"),
        ("print(\"{Duration.days(200000000)}\")", "too long for a `Duration`"),
        ("print(\"{Instant.now() + Duration.days(20000000)}\")", "not in the years 0 to 9999"),
        ("var! (s, r) = channel<Int>(capacity: 1)\ns.close()\nprint(\"{r.debounce(Duration.seconds(1)).throttle(Duration.seconds(1)).receive() ?? 0}\")", "already leaves out values"),
    ] {
        let (out, problem) = run(source);
        assert!(problem.as_deref().is_some_and(|p| p.contains(expected)), "{source}\nexpected {expected}\nfound {problem:?} after {out}");
    }
    for (source, expected) in [
        ("print(\"{Duration.seconds(1) + 1}\")", "does not work with `Duration` and `Int`"),
        ("print(\"{Instant.now() + Instant.now()}\")", "does not work with `Instant` and `Instant`"),
        ("pure Instant f() => Instant.now()", "reads the clock"),
        ("entity C() { Int n\n action go() { wait(Duration.seconds(1)) } }", "uses `wait`, which cannot be undone"),
        ("print(\"{Duration.weeks(1)}\")", "`Duration` has no `weeks`"),
        ("print(\"{Duration(5)}\")", "write something like `Duration.seconds(5)`"),
        ("print(\"{within(Duration.seconds(1), () => 1)}\")", "this can fail with `TimedOut`"),
        ("void f() fails TimedOut { print(\"{try within(Duration.seconds(1), () => try load(1))}\") }", "add `| Bad`"),
    ] {
        let errors = sorrel::check(&format!("{WORK}{source}")).errors;
        let found = errors.iter().any(|e| format!("{} {}", e.message, e.help.as_deref().unwrap_or_default()).contains(expected));
        assert!(found, "{source}\nexpected {expected}\nfound {errors:?}");
    }
}

#[test]
fn times_are_saved() {
    let path = std::env::temp_dir().join(format!("sorrel-times-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let store = "entity Run(Duration took, Instant! at, Duration? rest)
        store Log {
            table Run runs
            action add(Duration d, Instant at) { _ = runs.add(Run(d, at, none)) }
        }
        ";
    let file = path.to_str().unwrap().replace('\\', "/");
    let write = format!("{store}Log! log = try Log.open(\"{file}\")\ntry log.add(Duration.millis(-90250), Instant.parse(\"2027-01-15T09:30:00.25Z\") ?? return)\ntry log.saved()");
    assert_eq!(run(&write), (String::new(), None));
    let read = format!("{store}Log! log = try Log.open(\"{file}\")\nfor r in log.runs {{ print(\"{{r.took}} {{r.at}} {{r.rest == none}}\") }}");
    assert_eq!(run(&read), ("-1 min 30.25 s 2027-01-15T09:30:00.25Z true\n".into(), None));
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn tests_can_make_up_times() {
    let source = "data P(Duration d, Instant at)
        test \"adding and taking away\" for P p { assert p.at + p.d - p.d == p.at }
        test \"json\" for P p {
            P back = try json.decode(json.encode(p))
            assert back == p
        }";
    let results = sorrel::test(source, &mut Vec::new()).unwrap_or_else(|r| panic!("{:?}", r.errors));
    let failures: Vec<_> = results.iter().filter_map(|r| r.failure.as_ref().map(|d| (&r.name, &d.message, &d.help))).collect();
    assert!(results.len() == 2 && failures.is_empty(), "{failures:?}");
}
