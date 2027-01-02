//! Small pieces of code: how they are read, and what is said when they are wrong.

use sorrel::ast::*;

/// Writes an expression with every grouping shown.
fn show(e: &Expr) -> String {
    let list = |items: &[Expr]| items.iter().map(show).collect::<Vec<_>>().join(", ");
    match &e.kind {
        ExprKind::Int(n) | ExprKind::Float(n) => n.clone(),
        ExprKind::Name(n) => n.clone(),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::None => "none".into(),
        ExprKind::Variant(n) => format!(".{}", n.text),
        ExprKind::List(items) => format!("[{}]", list(items)),
        ExprKind::Map(entries) => format!("map{}", entries.len()),
        ExprKind::Tuple(items) => format!("tuple({})", list(items)),
        ExprKind::Member { object, name, optional } => {
            format!("{}{}{}", show(object), if *optional { "?." } else { "." }, name.text)
        }
        ExprKind::Index { object, index } => format!("{}[{}]", show(object), show(index)),
        ExprKind::Call { function, types, args } => {
            let args: Vec<_> = args.iter().map(|a| show(&a.value)).collect();
            let types = if types.is_empty() { String::new() } else { format!("<{}>", types.len()) };
            format!("{}{types}({})", show(function), args.join(", "))
        }
        ExprKind::Unary { op, value } => format!("({op:?} {})", show(value)),
        ExprKind::Binary { op, left, right } => format!("({} {op:?} {})", show(left), show(right)),
        ExprKind::Range { start, end, inclusive } => {
            let bound = |bound: &Option<Box<Expr>>| bound.as_ref().map_or(String::new(), |b| show(b));
            format!("({} {} {})", bound(start), if *inclusive { "..=" } else { "..<" }, bound(end))
        }
        ExprKind::Try(value) => format!("(try {})", show(value)),
        ExprKind::Fallback { value, fallback } => format!("({} ?? {})", show(value), show(fallback)),
        ExprKind::Catch { value, fallback } => format!("({} catch {})", show(value), show(fallback)),
        ExprKind::CatchBlock { value, error, .. } => format!("({} catch {} block)", show(value), error.text),
        ExprKind::Return(value) => format!("return {}", value.as_ref().map_or("nothing".into(), |v| show(v))),
        ExprKind::Fail(value) => format!("fail {}", show(value)),
        ExprKind::Continue => "continue".into(),
        ExprKind::With { object, fields } => format!("({} with {})", show(object), fields.len()),
        ExprKind::Closure { params, body, .. } => match &**body {
            Body::Expr(body) => format!("({} => {})", params.len(), show(body)),
            Body::Block(_) => format!("({} => block)", params.len()),
        },
        other => format!("{other:?}"),
    }
}

fn stmts(source: &str) -> Vec<StmtKind> {
    let (file, errors) = sorrel::parse(source);
    assert_eq!(errors, [], "in {source}");
    file.items
        .into_iter()
        .map(|item| match item.kind {
            ItemKind::Stmt(stmt) => stmt.kind,
            other => panic!("not a statement: {other:?}"),
        })
        .collect()
}

fn read(source: &str) -> String {
    match stmts(source).as_slice() {
        [StmtKind::Expr(e)] => show(e),
        other => panic!("not one expression: {other:?}"),
    }
}

#[test]
fn operators_group_as_the_spec_says() {
    for (source, expected) in [
        ("1 + 2 * 3", "(1 Add (2 Mul 3))"),
        ("a - b - c", "((a Sub b) Sub c)"),
        ("not a == b and c or d", "(((Not (a Equal b)) And c) Or d)"),
        ("try a() ?? b", "((try a()) ?? b)"),
        ("try a.b().c", "(try a.b().c)"),
        ("a + 1 ?? 0", "((a Add 1) ?? 0)"),
        ("a ?? return none", "(a ?? return none)"),
        ("a() catch continue", "(a() catch continue)"),
        ("a() catch e { b }", "(a() catch e block)"),
        ("-a.b", "(Negate a.b)"),
        ("a?.b[1]", "a?.b[1]"),
        ("(a, b) => a + b", "(2 => (a Add b))"),
        ("() => { a }", "(0 => block)"),
        ("a with { b: 1 }", "(a with 1)"),
        ("[:]", "map0"),
        ("[\"a\": 1, \"b\": 2]", "map2"),
        ("a < b", "(a Less b)"),
        ("0..<n + 1", "(0 ..< (n Add 1))"),
        ("a[1..]", "a[(1 ..< )]"),
        ("a[..=-1]", "a[( ..= (Negate 1))]"),
        ("channel<Hit>(1)", "channel<1>(1)"),
    ] {
        assert_eq!(read(source), expected, "in {source}");
    }
}

#[test]
fn lines_end_and_continue_as_the_spec_says() {
    assert_eq!(stmts("a\nb").len(), 2);
    assert_eq!(stmts("a\n-b").len(), 2);
    assert_eq!(stmts("a\n(b)").len(), 2);
    assert_eq!(read("a\n  .b()\n  .c()"), "a.b().c()");
    assert_eq!(read("a +\n b"), "(a Add b)");
    assert_eq!(read("f(a\n + b,\n c,\n)"), "f((a Add b), c)");
}

#[test]
fn declarations_are_told_apart_from_assignments() {
    let declared = |source| match stmts(source).remove(0) {
        StmtKind::Declare { ty, constant, names, value } => {
            let optional = matches!(ty, Some(Type { kind: TypeKind::Optional(_), .. }));
            (ty.is_some(), optional, constant, names.len(), value.is_some())
        }
        other => panic!("{source} is {other:?}"),
    };
    assert_eq!(declared("String name"), (true, false, false, 1, false));
    assert_eq!(declared("String? name"), (true, true, false, 1, false));
    assert_eq!(declared("String! name = a"), (true, false, true, 1, true));
    assert_eq!(declared("String?! name = a"), (true, true, true, 1, true));
    assert_eq!(declared("var x = 5"), (false, false, false, 1, true));
    assert_eq!(declared("var! (a, b) = c"), (false, false, true, 2, true));
    assert_eq!(declared("Map<String, Int[]> m"), (true, false, false, 1, false));
    assert!(matches!(stmts("x = 5")[0], StmtKind::Assign { op: AssignOp::Set, .. }));
    assert!(matches!(stmts("x[1] += 5")[0], StmtKind::Assign { op: AssignOp::Add, .. }));
}

#[test]
fn a_guard_ends_at_its_arrow() {
    let source = "match x {\n n if n > limit => a\n _ => b\n}";
    let StmtKind::Expr(Expr { kind: ExprKind::Match { arms, .. }, .. }) = stmts(source).remove(0) else { panic!() };
    assert_eq!(arms.len(), 2);
    assert_eq!(show(arms[0].guard.as_ref().unwrap()), "(n Greater limit)");
}

#[test]
fn strings_hold_code_and_escapes() {
    let StmtKind::Expr(Expr { kind: ExprKind::Str(parts), .. }) = stmts(r#""a\{ {f("x{y}")}\n""#).remove(0) else {
        panic!()
    };
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0], StrPart::Text("a{ ".into()));
    assert_eq!(parts[2], StrPart::Text("\n".into()));
}

#[test]
fn mistakes_are_explained() {
    for (source, line, column, message, help) in [
        ("String! name", 1, 9, "needs a value", "remove the `!`"),
        ("let x = 5", 1, 1, "no `let`", "var! x"),
        ("x: Int = 5", 1, 1, "type comes before", "Int x"),
        ("string name = a", 1, 1, "not a type", "`String`"),
        ("a = null", 1, 5, "no `null`", "`none`"),
        ("a = b && c", 1, 7, "not an operator", "`and`"),
        ("a = !b", 1, 5, "not an operator", "`not`"),
        ("a;", 1, 2, "do not end", "remove it"),
        ("Int?? x", 1, 4, "another optional", "single"),
        ("a == b == c", 1, 8, "cannot be chained", "`and`"),
        ("if a = b { }", 1, 6, "assigns", "`==`"),
        ("func f() { Row { } }", 1, 16, "only views", "view"),
        ("func f(Int! a) { }", 1, 11, "always constant", "remove"),
        ("data Line(Int! a)", 1, 14, "always constant", "remove"),
        ("data line(Int a)", 1, 6, "not a valid name", "capital"),
        ("func f(a: Int) { }", 1, 8, "type comes before", "Int count"),
        ("const Int limit = 5", 1, 11, "all capitals", "LIMIT"),
        ("entity Staff(Person! p) {\n expose name\n}", 2, 9, "related entity", "name.name"),
        ("f(a: 1, 2)", 1, 9, "needs a label", "labelled"),
        ("a = \"x{}\"", 1, 7, "no value", "literal brace"),
        ("if var x = a { }", 1, 4, "always constant", "`var!`"),
        ("while var! x = a = b { }", 1, 18, "assigns", "`==`"),
        ("a = (Int x, y) => x", 1, 5, "only some", "all of them"),
        ("a = (Int! x) => x", 1, 9, "always constant", "remove"),
        ("a = 1..5", 1, 6, "whether the end", "`..<`"),
        ("a = b[..]", 1, 7, "expected a value", "items[1..]"),
        ("match a {\n 1..5 => b\n}", 2, 3, "whether the end", "`..=`"),
        ("match a {\n [.., b, ..] => b\n}", 2, 10, "at most one", "which elements"),
        ("a = \"\"\"b\"\"\"", 1, 5, "on the line after", "line break"),
        ("a = \"\"\"\n b", 1, 5, "no closing", "line of its own"),
        ("a = \"\"\"\n  b\n c\n  \"\"\"", 3, 1, "indented less", "closing"),
        ("a = \"\"\"\n b\\\n \"\"\"", 2, 3, "nothing follows", "backslash"),
        ("func f() fails Oops { }", 1, 10, "already infers", "`func`"),
    ] {
        let (_, errors) = sorrel::parse(source);
        assert_eq!(errors.len(), 1, "in {source}: {errors:?}");
        let error = &errors[0];
        assert!(error.message.contains(message), "in {source}: {}", error.message);
        assert!(error.help.as_ref().unwrap().contains(help), "in {source}: {:?}", error.help);
        assert_eq!(error.position(source), (line, column), "in {source}");
    }
}

#[test]
fn one_run_reports_every_mistake() {
    let source = "func f() {\n  a = null\n  b = 1\n  c = !d\n}\ndata line(Int x)\nfunc g() { }\n";
    let (file, errors) = sorrel::parse(source);
    let lines: Vec<_> = errors.iter().map(|e| e.position(source).0).collect();
    assert_eq!(lines, [2, 4, 6]);
    assert_eq!(file.items.len(), 2, "the functions around the mistakes are still read");
}

#[test]
fn an_unclosed_block_is_reported_once() {
    let (_, errors) = sorrel::parse("func f() {\n if a {\n  if b {\n");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].message.contains("never closed"));
}

#[test]
fn very_deep_code_is_an_error_not_a_crash() {
    for (open, close) in [("(", ")"), ("[", "]"), ("not ", ""), ("-", ""), ("try ", ""), ("if a { ", "}")] {
        let source = format!("{}a{}", open.repeat(50_000), close.repeat(50_000));
        let (_, errors) = sorrel::parse(&source);
        assert!(errors.iter().any(|e| e.message.contains("too deeply")), "for {open}");
    }
}

#[test]
fn an_error_points_at_the_code() {
    let source = "a = 1\nb = !c\n";
    let (_, errors) = sorrel::parse(source);
    let expected = "error: `!` is not an operator\n --> x.sor:2:5\n  |\n2 | b = !c\n  |     ^\n  = help: write `not`\n";
    assert_eq!(errors[0].render("x.sor", source), expected);
}
