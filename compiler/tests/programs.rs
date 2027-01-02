//! Programs that take unusual ways through the code generator. What they print comes from the interpreter that Sorrel had
//! before, so compiled code does the same. That of `sized_numbers` is checked by hand.

use sorrel::ui::NoWindows;

#[test]
fn compiled_programs_print_what_they_should() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/programs");
    let mut count = 0;
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "sor") {
            continue;
        }
        let read = |path: &std::path::Path| std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
        let (source, expected) = (read(&path), read(&path.with_extension("out")));
        let mut out = Vec::new();
        match sorrel::run(&source, vec!["test".into()], &mut out, &mut NoWindows) {
            Ok(problem) => assert_eq!((String::from_utf8(out).unwrap(), problem), (expected, None), "{}", path.display()),
            Err(report) => panic!("{}: {:?} {:?}", path.display(), report.errors, report.skipped),
        }
        count += 1;
    }
    assert!(count > 10);
}
