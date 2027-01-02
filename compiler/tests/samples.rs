//! Every sample must parse, and must produce the tree a reader would expect.

use sorrel::ast::*;
use std::{fs, path::PathBuf};

fn sample_files() -> Vec<PathBuf> {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../samples");
    let mut files: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "sor"))
        .collect();
    files.sort();
    assert!(files.len() >= 13, "samples are missing: found {}", files.len());
    files
}

fn sample(prefix: &str) -> File {
    let path = sample_files().into_iter().find(|p| p.file_name().unwrap().to_str().unwrap().starts_with(prefix));
    let (file, errors) = sorrel::parse(&fs::read_to_string(path.unwrap()).unwrap());
    assert_eq!(errors, []);
    file
}

#[test]
fn every_sample_parses() {
    let mut problems = String::new();
    for path in sample_files() {
        let source = fs::read_to_string(&path).unwrap();
        let (file, errors) = sorrel::parse(&source);
        assert!(!file.items.is_empty(), "{} has no items", path.display());
        for error in errors {
            problems += &error.render(&path.display().to_string(), &source);
        }
    }
    assert!(problems.is_empty(), "\n{problems}");
}

#[test]
fn match_arms_are_separate_cases() {
    let file = sample("03_");
    let ItemKind::Enum { variants, members, .. } = &file.items[0].kind else { panic!() };
    assert_eq!(variants.len(), 2);
    let MemberKind::Computed { value, .. } = &members[0].kind else { panic!() };
    let ExprKind::Match { arms, .. } = &value.kind else { panic!() };
    assert_eq!(arms.len(), 2);
}

#[test]
fn invoicing_app_has_the_expected_parts() {
    let file = sample("12_");
    let count = |test: fn(&ItemKind) -> bool| file.items.iter().filter(|item| test(&item.kind)).count();
    assert_eq!(count(|k| matches!(k, ItemKind::Data(_))), 3);
    assert_eq!(count(|k| matches!(k, ItemKind::Entity(_))), 3);
    assert_eq!(count(|k| matches!(k, ItemKind::Store { .. })), 1);
    assert_eq!(count(|k| matches!(k, ItemKind::Function(_))), 3);
    assert_eq!(count(|k| matches!(k, ItemKind::Const { .. })), 2);
    assert_eq!(count(|k| matches!(k, ItemKind::Stmt(_))), 2);
    assert_eq!(count(|k| matches!(k, ItemKind::Test { .. })), 4);

    let invoice = file.items.iter().find_map(|item| match &item.kind {
        ItemKind::Entity(entity) if entity.name.text == "Invoice" => Some(entity),
        _ => None,
    });
    let invoice = invoice.unwrap();
    assert!(invoice.header[0].constant);
    let count = |test: fn(&MemberKind) -> bool| invoice.members.iter().filter(|m| test(&m.kind)).count();
    assert_eq!(count(|k| matches!(k, MemberKind::Field { .. })), 3);
    assert_eq!(count(|k| matches!(k, MemberKind::Computed { .. })), 6);
    assert_eq!(count(|k| matches!(k, MemberKind::Rule { .. })), 3);
    assert_eq!(count(|k| matches!(k, MemberKind::Action { when: Some(_), .. })), 4);
}

/// Half-typed files are normal in an editor. They must give errors, never a crash or a hang.
#[test]
fn damaged_samples_do_not_crash() {
    for path in sample_files() {
        let source = fs::read_to_string(&path).unwrap();
        let cuts: Vec<usize> = source.char_indices().map(|(i, _)| i).collect();
        for &cut in cuts.iter().step_by(7) {
            sorrel::parse(&source[..cut]);
            sorrel::parse(&source[cut..]);
        }
        let (tokens, _) = sorrel::lexer::lex(&source);
        for token in tokens.iter().step_by(3) {
            sorrel::parse(&format!("{}{}", &source[..token.span.start], &source[token.span.end..]));
        }
    }
}
