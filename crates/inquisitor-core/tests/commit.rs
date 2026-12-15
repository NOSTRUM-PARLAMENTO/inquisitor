use inquisitor_core::commit::{
    format_commit, infer_commit_type, parse_header, validate_commit, CommitMessage, CommitType,
};

#[test]
fn formats_header_body_and_breaking_change() {
    let message = CommitMessage {
        scope: Some("auth".into()),
        body: Some("Usa OAuth.".into()),
        breaking: true,
        ..CommitMessage::new(CommitType::Feat, "añade login")
    };
    assert_eq!(
        format_commit(&message),
        "feat(auth)!: añade login\n\nUsa OAuth.\n\nBREAKING CHANGE: añade login\n"
    );
}

#[test]
fn parses_a_valid_header_and_rejects_unknown_types() {
    assert_eq!(
        parse_header("fix(api): corrige el timeout"),
        Some(CommitMessage {
            scope: Some("api".into()),
            ..CommitMessage::new(CommitType::Fix, "corrige el timeout")
        })
    );
    assert_eq!(parse_header("arregla cosas"), None);
    assert_eq!(parse_header("feature: algo"), None);
}

#[test]
fn reports_every_broken_rule() {
    let message = CommitMessage {
        scope: Some("Auth UI".into()),
        ..CommitMessage::new(CommitType::Feat, "Añade login.")
    };
    assert_eq!(
        validate_commit(&message),
        vec![
            "El scope \"Auth UI\" solo admite minúsculas, números y guiones.",
            "La descripción termina en punto.",
            "La descripción empieza en mayúscula.",
        ]
    );
    assert_eq!(
        validate_commit(&CommitMessage::new(CommitType::Docs, "x".repeat(70))),
        vec!["El título tiene 76 caracteres. Máximo: 72."]
    );
}

#[test]
fn infers_the_type_from_the_files() {
    assert_eq!(infer_commit_type(&["README.md", "docs/design.md"], false), CommitType::Docs);
    assert_eq!(infer_commit_type(&["src/a.test.ts", "tests/test_b.py"], false), CommitType::Test);
    assert_eq!(infer_commit_type(&[".github/workflows/ci.yml"], false), CommitType::Ci);
    assert_eq!(infer_commit_type(&["package.json", "Cargo.toml"], false), CommitType::Build);
    assert_eq!(infer_commit_type(&["src/app.ts", "README.md"], true), CommitType::Feat);
    assert_eq!(infer_commit_type(&["src/app.ts"], false), CommitType::Chore);
}
