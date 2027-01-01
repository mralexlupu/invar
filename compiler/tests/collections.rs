//! `HashMap`, `HashSet`, `SortedMap`, `SortedSet`, `Deque` and `PriorityQueue`.

use invar::ui::NoWindows;

fn run(source: &str) -> (String, Option<String>) {
    let mut out = Vec::new();
    let result = invar::run(source, vec!["test".into()], &mut out, &mut NoWindows);
    let problem = result.unwrap_or_else(|r| panic!("{source}\n{:?} {:?}", r.errors, r.skipped));
    (String::from_utf8(out).unwrap(), problem.map(|p| p.message))
}

#[test]
fn collections_do_what_they_say() {
    for (source, expected) in [
        ("HashMap<String, Int> m = [\"a\": 1, \"b\": 2]\nm[\"c\"] = 3\nm[\"a\"] = 9\nprint(\"{m[\"a\"] ?? 0} {m[\"z\"] ?? 0} {m.length} {m.contains_key(\"b\")} {m.keys().sort()} {m.values().sum()}\")", "9 0 3 true [\"a\", \"b\", \"c\"] 14"),
        ("HashMap<Int, Int> a\nHashMap<Int, Int> b\nfor i in 1..=500 { a[i] = i }\nfor i in (1..=500).reverse() { b[i] = i }\nprint(\"{a == b} {a.keys() == b.keys()} {a.keys() == a.keys().sort()}\")", "true true false"),
        ("HashSet<Int> s = [3, 1, 3]\ns += [5]\ns -= [1]\nprint(\"{s.length} {s.contains(5)} {s.contains(1)} {s.to_list().sort()} {(s + [7]).length} {s.intersect([5, 8]).to_list()} {s.is_subset_of([3, 5, 6])}\")", "2 true false [3, 5] 3 [5] true"),
        ("HashSet<Int> s\nSortedMap<Int, Int> m\nDeque<Int> d\nprint(\"{s} {m} {d} {d.is_empty()} {s.length} {d.first == none}\")", "[] [:] [] true 0 true"),
        ("SortedSet<Int> s = [5, 2, 9, 2]\ns += [7, 1]\nprint(\"{s} {s.first ?? 0} {s.last ?? 0} {s.floor(6) ?? 0} {s.floor(0) == none} {s.ceiling(6) ?? 0} {s.ceiling(10) == none} {s.range(2, 7)} {s.range(3, 4)} {s.floor(5) ?? 0}\")", "[1, 2, 5, 7, 9] 1 9 5 true 7 true [2, 5, 7] [] 5"),
        ("SortedMap<String, Int> m = [\"pear\": 3, \"apple\": 1]\nm[\"fig\"] = 2\nprint(\"{m} {m.first?.key ?? \"\"} {m.last?.value ?? 0} {m.floor(\"g\")?.key ?? \"\"} {m.ceiling(\"b\")?.key ?? \"\"} {m.range(\"b\", \"pear\")} {m.remove(\"fig\")} {m[\"fig\"] ?? 0}\")", "[\"apple\": 1, \"fig\": 2, \"pear\": 3] apple 3 fig fig [\"fig\": 2, \"pear\": 3] [\"apple\": 1, \"pear\": 3] 2"),
        ("SortedMap<Int, Int> m = [1: 10, 2: 20]\nprint(\"{m.map_values(v => \"<{v}>\")} {m.filter((k, _v) => k > 1)} {m.set(3, 30)} {m.update(1, o => (o ?? 0) + 1)} {m.update(5, o => (o ?? 0) + 1)} {m.merge([2: 1, 9: 9], (a, b) => a + b)} {m}\")", "[1: \"<10>\", 2: \"<20>\"] [2: 20] [1: 10, 2: 20, 3: 30] [1: 11, 2: 20] [1: 10, 2: 20, 5: 1] [1: 10, 2: 21, 9: 9] [1: 10, 2: 20]"),
        ("HashMap<Int, Int> m = [1: 10, 2: 20]\nprint(\"{m.map_values(v => v + 1).values().sum()} {m.filter((k, _v) => k > 1)} {m.merge([2: 1], (a, b) => a + b)[2] ?? 0} {m.update(2, o => (o ?? 0) * 2)[2] ?? 0} {m.remove(1)} {m.entries().length}\")", "32 [2: 20] 21 40 [2: 20] 2"),
        ("Deque<Int> d = [1, 2]\nd += [3]\nd = d.add_first(0)\nprint(\"{d} {d.first ?? 9} {d.last ?? 9} {d.get(1) ?? 9} {d.get(7) == none} {d.without_first()} {d.without_last()} {d.length}\")\nwhile var! x = d.first { d = d.without_first()\n print(\"{x}\") }\nprint(\"{d.without_first()} {d.without_last()}\")", "[0, 1, 2, 3] 0 3 1 true [1, 2, 3] [0, 1, 2] 4\n0\n1\n2\n3\n[] []"),
        ("PriorityQueue<Int> q = [5, 1, 4]\nq += [2, 1]\nprint(\"{q} {q.first ?? 0} {q.length}\")\nq = q.without_first()\nprint(\"{q} {q.contains(4)} {q.contains(9)}\")", "[1, 1, 2, 4, 5] 1 5\n[1, 2, 4, 5] true false"),
        ("data Job(Int level, String name): Ord {\n Order compare(Job other) => compare(other.level, level)\n}\nPriorityQueue<Job> q = [Job(1, \"low\"), Job(5, \"a\"), Job(3, \"mid\"), Job(5, \"b\")]\nq += [Job(5, \"c\"), Job(9, \"top\")]\nprint(\"{q.to_list().map(j => j.name)}\")", "[\"top\", \"a\", \"b\", \"c\", \"mid\", \"low\"]"),
        ("data Job(Int level, String name): Ord {\n Order compare(Job other) => compare(other.level, level)\n}\nSortedMap<Job, Int> m = [Job(1, \"x\"): 1]\nm[Job(4, \"y\")] = 2\nm[Job(1, \"z\")] = 3\nprint(\"{m.entries().map(e => \"{e.key.level}{e.key.name}{e.value}\")} {m[Job(4, \"\")] ?? 0}\")\nSortedSet<Job> s = [Job(1, \"a\"), Job(2, \"b\"), Job(1, \"c\")]\nprint(\"{s.to_list().map(j => j.name)}\")", "[\"4y2\", \"1x3\"] 2\n[\"b\", \"a\"]"),
        ("SortedSet<(Int, String)> s = [(2, \"b\"), (1, \"z\"), (2, \"a\")]\nprint(\"{s}\")\nPriorityQueue<(Decimal, String)> q = [(2.5, \"x\"), (1, \"y\")]\nprint(\"{q}\")", "[(1, \"z\"), (2, \"a\"), (2, \"b\")]\n[(1, \"y\"), (2.5, \"x\")]"),
        ("SortedSet<Int> a = [1, 2, 3]\nvar! b = a\na += [4]\na -= [1]\nDeque<Int> c = [1]\nvar! d = c\nc += [2]\nprint(\"{a} {b} {c} {d}\")", "[2, 3, 4] [1, 2, 3] [1, 2] [1]"),
        ("SortedSet<Int> s\nfor i in 1..=3000 { s += [(i * 7919) % 3001] }\nvar ok = s.to_list() == s.to_list().sort() and s.length == 3000\nfor i in 1..=3000 { if i % 3 != 0 { s -= [i] } }\nprint(\"{ok} {s.length}  {s.to_list().all(x => x % 3 == 0)}\")", "true 1000  true"),
        ("Deque<Int> d\nfor i in 1..=2000 { d += [i]\n if i % 2 == 0 { d = d.without_first() } }\nprint(\"{d.length} {d.first ?? 0} {d.get(500) ?? 0} {d.last ?? 0} {d.to_list().is_sorted()}\")", "1000 1001 1501 2000 true"),
        ("var t = 0\nfor x in SortedSet([3, 1, 2]) { t = t * 10 + x }\nvar! a = Atomic(0)\nparallel for x in HashSet([1, 2, 2]) { a.add(x) }\nprint(\"{t} {a.get()}\")", "123 3"),
        ("print(\"{SortedMap([\"b\": 1, \"a\": 2])} {HashMap([1: 2])} {PriorityQueue([3, 1])} {Deque<Int>()} {HashSet<String>().length}\")\nSortedSet<Int> s = SortedSet([])\nprint(\"{s}\")", "[\"a\": 2, \"b\": 1] [1: 2] [1, 3] [] 0\n[]"),
        ("Deque<Int> d = [3, 1, 2]\nprint(\"{d.filter(x => x > 1)} {d.any(x => x == 1)} {d.all(x => x > 1)} {d.count(x => x > 1)} {d.fold(100, (a, b) => a - b)} {d.contains(2)}\")", "[3, 2] true false 2 94 true"),
        ("Map<SortedSet<Int>, Int> m = [SortedSet([1, 2]): 5]\nSortedSet<Int> k = [2]\nk += [1]\nprint(\"{m[k] ?? 0} {SortedSet([1]) == SortedSet([1, 1])} {Deque([1, 2]) == Deque([2, 1])}\")", "5 true false"),
        ("data P(HashMap<String, Int> a, SortedMap<Int, Int> b, SortedSet<Int> c, Deque<String> d, PriorityQueue<Int> e, HashSet<Int> f)\nvar! p = P([\"x\": 1], [2: 3, 1: 4], [3, 1], [\"q\"], [9, 8], [4])\nprint(json.encode(p))\nP back = json.decode(json.encode(p)) catch return\nprint(\"{back == p}\")\nP e = json.decode(\"\\{\\\"a\\\":\\{},\\\"b\\\":\\{},\\\"c\\\":[5,4,5],\\\"d\\\":[],\\\"e\\\":[2,1,2],\\\"f\\\":[1,1]}\") catch x { print(x.message)\n return }\nprint(\"{e.a} {e.b} {e.c} {e.e} {e.f}\")", "{\"a\":{\"x\":1},\"b\":[[1,4],[2,3]],\"c\":[1,3],\"d\":[\"q\"],\"e\":[8,9],\"f\":[4]}\ntrue\n[:] [:] [4, 5] [1, 2, 2] [1]"),
        ("SortedMap<Int, Int> m = [1: 1]\nvar! n = m\nscope s { var! t = s.spawn(() => { var x = n\n x[2] = 2\n return x })\n m[3] = 3\n print(\"{t.join()} {m} {n}\") }", "[1: 1, 2: 2] [1: 1, 3: 3] [1: 1]"),
        ("entity G() { HashMap<String, Int> scores\n PriorityQueue<Int> todo\n action win(String w) { scores[w] = (scores[w] ?? 0) + 1\n todo += [scores.length] } }\nG! g = G()\ntry g.win(\"a\")\ntry g.win(\"a\")\ntry g.win(\"b\")\nprint(\"{g.scores[\"a\"] ?? 0} {g.todo}\")", "2 [1, 1, 2]"),
        ("entity G() { SortedSet<Int> s\n rule \"few\": s.length < 3\n action add(Int x) { s += [x] } }\nstore T { G? g\n action go() { g = G() } }\nT! t = T.in_memory()\ntry t.go()\nvar! g = t.g ?? return\nfor i in [1, 2, 3] { g.add(i) catch _e { print(\"no\") } }\nprint(\"{g.s}\")", "no\n[1, 2]"),
        ("T? least<T: Ord>(T[] a) => SortedSet(a).first\nHashMap<K, Int> counts<K: Hash>(K[] a) { HashMap<K, Int> m\n for x in a { m[x] = (m[x] ?? 0) + 1 }\n return m }\nprint(\"{least([4, 2]) ?? 0} {counts([\"a\", \"b\", \"a\"])[\"a\"] ?? 0}\")", "2 2"),
        ("extend<T> Deque<T> { T? second => get(1) }\nprint(\"{Deque([1, 2]).second ?? 0}\")", "2"),
        ("data Deque(Int n)\nentity HashMap(Int n) { }\nprint(\"{Deque(4).n} {HashMap(5).n}\")", "4 5"),
        ("HashMap<String, Int[]> m\nm[\"a\"] = (m[\"a\"] ?? []) + [1]\nm[\"a\"] = (m[\"a\"] ?? []) + [2]\nprint(\"{m}\")", "[\"a\": [1, 2]]"),
        ("SortedSet<Int> s = [3, 1, 2]\nHashMap<Int, Int> m = [1: 5]\nprint(\"{s.iterate().map(x => x * 2).take(2).to_list()} {m.iterate().map(e => e.value).to_list()}\")", "[2, 4] [5]"),
        ("data P(Int x, HashMap<Int, Int> m)\nvar p = P(1, [1: 1])\np.x = 5\np.m[2] = 7\nP[] all = [p]\nall[0].m[1] = 9\nall[0].x = 6\nprint(\"{p.x} {p.m[2] ?? 0} {all[0].x} {all[0].m[1] ?? 0} {p.m[1] ?? 0}\")", "5 7 6 9 1"),
        ("data P(Int x)\nHashMap<String, P> m = [\"a\": P(1)]\nvar! old = m\nm[\"a\"].x = 5\nm[\"a\"].x += 1\nSortedMap<Int, SortedMap<Int, Int[]>> n = [1: [2: [0, 0]]]\nn[1][2][1] = 5\nn[1][3] = [4]\nprint(\"{m} {old} {n}\")", "[\"a\": P(x: 6)] [\"a\": P(x: 1)] [1: [2: [0, 5], 3: [4]]]"),
    ] {
        assert_eq!(run(source), (format!("{expected}\n"), None), "{source}");
    }
}

#[test]
fn a_missing_key_cannot_be_changed_inside() {
    let (_, problem) = run("HashMap<Int, Int[]> m\nm[1][0] = 2\nprint(\"{m}\")");
    assert_eq!(problem.as_deref(), Some("the map has no such key"));
}

#[test]
fn mistakes_with_collections_are_found() {
    for (source, expected) in [
        ("data P(Int x)\nSortedSet<P> s\nprint(\"{s.length}\")", "`SortedSet` needs `Ord`, but `P` has no order"),
        ("HashMap<Float, Int> m\nprint(\"{m.length}\")", "`HashMap` needs `Hash`, but `Float` cannot be a key"),
        ("HashMap<Int> m\nprint(\"a\")", "`HashMap` takes 2 types"),
        ("HashMap<Int, Int> m\nfor x in m { print(\"a\") }", "use `.entries()`"),
        ("Deque<Int?> d\nprint(\"{d.length}\")", "cannot hold optional values"),
        ("HashMap<Int, Int> m\nm[\"a\"] = 1", "expected `Int`, found `String`"),
        ("HashMap<Int, Int> m\nvar! n = m + m\nprint(\"{n.length}\")", "`+` does not work with"),
        ("PriorityQueue<Int> q\nq -= [1]", "`-` does not work with"),
        ("Deque<Int> q\nq = q.add(1)", "write `items += [item]`"),
        ("SortedSet<Int> s = [\"a\"]", "expected `Int`, found `String`"),
        ("data Job(Int level, String name): Ord {\n Order compare(Job other) => compare(other.level, level)\n}\nentity E(Int n) { SortedSet<Job> jobs }\nstore S { table E es }\n_ = S.open(\"x\") catch return", "the order of `Job` is the program's own"),
    ] {
        let errors = invar::check(source).errors;
        let found = errors.iter().any(|e| format!("{} {}", e.message, e.help.as_deref().unwrap_or_default()).contains(expected));
        assert!(found, "{source}\nexpected {expected}\nfound {errors:?}");
    }
}

#[test]
fn collections_are_saved() {
    let path = std::env::temp_dir().join(format!("invar-collections-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let store = "data P(Int x)
        entity All(Int n) {
            HashMap<String, P> a
            SortedMap<Int, String> b
            SortedSet<(Int, String)> c
            Deque<P> d
            PriorityQueue<Date> e
            HashSet<P> f
            action fill() {
                a[\"k\"] = P(1)
                b[5] = \"five\"
                b[2] = \"two\"
                c += [(2, \"b\"), (1, \"z\")]
                d += [P(3), P(2)]
                e += [Date(2027, 1, 15), Date(2026, 1, 1)]
                f += [P(7)]
            }
        }
        store S {
            table All rows
            action go() { try rows.add(All(1)).fill() }
        }
        ";
    let file = path.to_str().unwrap().replace('\\', "/");
    assert_eq!(run(&format!("{store}S! s = try S.open(\"{file}\")\ntry s.go()\ntry s.saved()")), (String::new(), None));
    let read = format!("{store}S! s = try S.open(\"{file}\")\nfor r in s.rows {{ print(\"{{r.a}} {{r.b}} {{r.c}} {{r.d}} {{r.e}} {{r.f}} {{r.b.floor(4)?.value ?? \"\"}}\") }}");
    let shown = "[\"k\": P(x: 1)] [2: \"two\", 5: \"five\"] [(1, \"z\"), (2, \"b\")] [P(x: 3), P(x: 2)] [2026-01-01, 2027-01-15] [P(x: 7)] two\n";
    assert_eq!(run(&read), (shown.into(), None));
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn tests_can_make_up_collections() {
    let source = "test \"sorted\" for SortedSet<Int> s, Int x { assert (s + [x]).contains(x) and s.to_list().is_sorted() }
        test \"hashed\" for HashMap<Int, String> m, Int k { assert m.set(k, \"a\")[k] == \"a\" and not m.remove(k).contains_key(k) }
        test \"queue\" for PriorityQueue<Int> q { assert q.to_list().is_sorted() }";
    let results = invar::test(source, &mut Vec::new()).unwrap_or_else(|r| panic!("{:?}", r.errors));
    let failures: Vec<_> = results.iter().filter_map(|r| r.failure.as_ref().map(|d| (&r.name, &d.message, &d.help))).collect();
    assert!(results.len() == 3 && failures.is_empty(), "{failures:?}");
}
