//! Removing from maps and sets, which leaves gaps inside them that nobody should see.

use sorrel::ui::NoWindows;

fn run(source: &str) -> String {
    let mut out = Vec::new();
    let problem = sorrel::run(source, vec!["test".into()], &mut out, &mut NoWindows).unwrap_or_else(|r| panic!("{source}\n{:?}", r.errors));
    assert!(problem.is_none(), "{source}\n{problem:?}");
    String::from_utf8(out).unwrap()
}

#[test]
fn maps_and_sets_without_some_keys() {
    for (source, expected) in [
        ("Map<Int, Int> m\nfor i in 1..=9 { m[i] = i }\nvar! old = m\nm = m.remove(2)\nfor i in 3..=8 { m = m.remove(i) }\nm = m.remove(50)\nm[2] = 0\nprint(\"{m} {m.length} {old.length} {m.keys()} {m == [2: 0, 9: 9, 1: 1]}\")", "[1: 1, 9: 9, 2: 0] 3 9 [1, 9, 2] true\n"),
        ("var s = [1, 2, 3].to_set()\nvar! t = s\ns = s.remove(1)\nprint(\"{s} {t}\")", "[2, 3] [1, 2, 3]\n"),
        // The argument changes the variable after it was read.
        ("Map<Int, Int> m = [1: 1, 2: 2, 3: 3]\nvar! f = () => { m = m.remove(1)\n return 2 }\nm = m.remove(f())\nprint(\"{m}\")", "[1: 1, 3: 3]\n"),
        ("entity E() {\n Map<Int, Int> m = [1: 1, 2: 2]\n action cut(Int k) {\n m = m.remove(k)\n if k == 2 { fail Bad(k) }\n }\n}\ndata Bad(Int n)\nE! e = E()\ntry e.cut(1)\ne.cut(2) catch _x { print(\"no\") }\nprint(\"{e.m}\")", "no\n[2: 2]\n"),
    ] {
        assert_eq!(run(source), expected, "{source}");
    }
}

#[test]
fn removing_many_keys_is_quick() {
    let start = std::time::Instant::now();
    let source = "Map<Int, Int> m\nfor i in 1..=30000 { m[i] = i }\nfor i in 1..=30000 { m = m.remove(i) }\nprint(\"{m.length}\")";
    assert_eq!(run(source), "0\n");
    // It took minutes here when every removal copied the map.
    assert!(start.elapsed().as_secs() < 20, "took {:?}", start.elapsed());
}
