//! Changing collections in place, and adding with `+=`.

use sorrel::ui::NoWindows;

fn run(source: &str) -> (String, Option<String>) {
    let mut out = Vec::new();
    let problem = sorrel::run(source, vec!["test".into()], &mut out, &mut NoWindows).unwrap_or_else(|r| panic!("{source}\n{:?}", r.errors));
    (String::from_utf8(out).unwrap(), problem.map(|p| p.message))
}

/// The value from before each change must stay as it was.
#[test]
fn changes_do_not_reach_older_values() {
    let job = "data J(Int level, String name): Ord {\n Order compare(J other) => compare(other.level, level)\n}\n";
    for (source, expected) in [
        ("PriorityQueue<J> q = [J(1, \"a\")]\nvar! old = q\nq = q.add(J(5, \"b\"))\nq = q.add(J(5, \"c\"))\nq += [J(9, \"d\")]\nq += [J(1, \"e\"), J(7, \"f\")]\nprint(\"{q.to_list().map(j => j.name)} {old.length}\")\nq = q.without_first()\nprint(\"{q.first?.name}\")", "[\"d\", \"f\", \"b\", \"c\", \"a\", \"e\"] 1\nf\n"),
        ("SortedSet<Int> s = [3, 1]\nvar! old = s\ns += [2]\ns += [2]\ns -= [1]\ns -= [9]\ns = s.remove(3)\ns += [7, 5]\nprint(\"{s} {old}\")", "[2, 5, 7] [1, 3]\n"),
        ("SortedMap<J, Int> m = [J(1, \"a\"): 1, J(2, \"b\"): 2]\nvar! old = m\nm = m.remove(J(1, \"other\"))\nm = m.remove(J(8, \"\"))\nprint(\"{m.keys().map(k => k.name)} {old.length}\")", "[\"b\"] 2\n"),
        ("Deque<Int> d = [1]\nvar! old = d\nd = d.add_last(2)\nd = d.add_first(0)\nd += [3, 4]\nd = d.without_first()\nd = d.without_last()\nprint(\"{d} {old} {d + [9]} {d}\")", "[1, 2, 3] [1] [1, 2, 3, 9] [1, 2, 3]\n"),
        ("Deque<Int> d = []\nd += [1]\nd = d.without_first()\nd = d.without_first()\nd += [2]\nprint(\"{d} {d.length}\")", "[2] 1\n"),
        ("Bag<String> b = [\"x\"]\nvar! old = b\nb += [\"x\", \"y\"]\nb = b.add(\"z\", 2)\nb -= [\"y\", \"z\", \"none\"]\nprint(\"{b} {old} {b.length} {b - [\"x\"]}\")", "[\"x\", \"x\", \"z\"] [\"x\"] 3 [\"x\", \"z\"]\n"),
        ("BitSet b = [1]\nvar! old = b\nb = b.add(200)\nb += [7]\nb += [0, 9]\nb = b.remove(200)\nb -= [9]\nb = b.remove(-4)\nprint(\"{b} {old} {b == [0, 1, 7]} {b.last}\")", "[0, 1, 7] [1] true 7\n"),
        ("Grid<Int> g = Grid(2, 2, 0)\nvar! old = g\ng = g.set(1, 1, 5)\nprint(\"{g} {old}\")", "[[0, 0], [0, 5]] [[0, 0], [0, 0]]\n"),
        ("MultiMap<Int, Int> m = [1: 1]\nvar! old = m\nm = m.add(1, 2)\nm = m.add(3, 4)\nm = m.remove(3)\nprint(\"{m.get(1)} {m.length} {old.length}\")\nBiMap<Int, String> b = [1: \"a\", 2: \"b\"]\nb = b.remove(1)\nprint(\"{b.key_of(\"a\") == none} {b.length}\")", "[1, 2] 2 1\ntrue 1\n"),
        // What is added reads the variable, or changes it.
        ("Deque<Int> d = [1, 2]\nd = d.add_last(d.length)\nvar! f = () => { d = d.add_last(8)\n return 9 }\nd = d.add_last(f())\nprint(\"{d}\")", "[1, 2, 2, 9]\n"),
        ("entity E() {\n PriorityQueue<Int> q = [5]\n action push(Int x) { q = q.add(x)\n q += [x]\n if x == 2 { fail Bad(x) } }\n}\ndata Bad(Int n)\nE! e = E()\ntry e.push(1)\ne.push(2) catch _x { print(\"no\") }\nprint(\"{e.q}\")", "no\n[1, 1, 5]\n"),
    ] {
        assert_eq!(run(&format!("{job}{source}")), (expected.into(), None), "{source}");
    }
}

#[test]
fn a_change_that_is_not_possible_stops_the_program() {
    for (source, expected) in [
        ("var g = Grid(2, 2, 0)\ndefer print(\"{g.rows}\")\ng = g.set(2, 0, 1)", "there is no row 2"),
        ("Bag<Int> b = [1]\nb = b.add(1, -1)\nprint(\"{b}\")", "0 or more"),
        ("BitSet b = [1]\nb = b.add(-1)\nprint(\"{b}\")", "holds numbers from 0"),
    ] {
        let (_, problem) = run(source);
        assert!(problem.as_deref().is_some_and(|p| p.contains(expected)), "{source}\n{problem:?}");
    }
}

#[test]
fn many_changes_are_quick() {
    for source in [
        "PriorityQueue<Int> q\nfor i in 1..=20000 { q = q.add((i * 7919) % 1000003) }\nwhile q.first != none { q = q.without_first() }",
        "Deque<Int> d\nfor i in 1..=20000 { d = d.add_last(i) }\nwhile d.first != none { d = d.without_first() }",
        "SortedSet<Int> s\nfor i in 1..=20000 { s += [i] }\nfor i in 1..=20000 { s -= [i] }\nprint(\"{s}\")",
        "Bag<Int> b\nfor i in 1..=20000 { b = b.add(i) }\nprint(\"{b.length}\")",
        "Grid<Int> g = Grid(100, 200, 0)\nfor i in 0..<20000 { g = g.set(i / 200, i % 200, i) }\nprint(\"{g.rows}\")",
    ] {
        let start = std::time::Instant::now();
        assert_eq!(run(source).1, None);
        // If each change copied everything, this would take minutes.
        assert!(start.elapsed().as_secs() < 20, "{source} took {:?}", start.elapsed());
    }
}
