use inquisitor_core::commit::{
    append_co_author, format_commit, infer_commit_type, parse_co_author_spec, parse_header,
    validate_co_author_email, validate_commit, CommitMessage, CommitType,
};
use inquisitor_core::config::{parse_config, CoAuthorMode};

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

#[test]
fn appends_co_author_for_single_multiline_trailers_and_dedupes() {
    let email = "369538350+parlamentoagent@users.noreply.github.com";

    // Una línea: separa con línea en blanco y no altera cabecera (<= 72).
    let single = "feat(core): añade soporte\n";
    let with_co = append_co_author(single, "Parlamento", email, &[]).unwrap();
    assert_eq!(
        with_co,
        format!("feat(core): añade soporte\n\nCo-authored-by: Parlamento <{email}>\n")
    );
    assert_eq!(with_co.lines().next().unwrap(), "feat(core): añade soporte");

    // Multilínea con cuerpo: separa con línea en blanco tras el cuerpo.
    let multiline = "feat(core): añade soporte\n\nAgrega configuración opcional.\n";
    let with_co_multi = append_co_author(multiline, "Parlamento", email, &[]).unwrap();
    assert_eq!(
        with_co_multi,
        format!(
            "feat(core): añade soporte\n\nAgrega configuración opcional.\n\nCo-authored-by: Parlamento <{email}>\n"
        )
    );

    // Con bloque de trailers existente: anexa en el mismo bloque sin doble línea en blanco.
    let with_trailer = "feat(core): añade soporte\n\nSigned-off-by: Dev <1+dev@users.noreply.github.com>\n";
    let appended = append_co_author(with_trailer, "Parlamento", email, &[]).unwrap();
    assert_eq!(
        appended,
        format!(
            "feat(core): añade soporte\n\nSigned-off-by: Dev <1+dev@users.noreply.github.com>\nCo-authored-by: Parlamento <{email}>\n"
        )
    );

    // Deduplicación case-insensitive: no duplica si el trailer ya existe.
    let existing = format!(
        "feat(core): añade soporte\n\nco-authored-by: PARLAMENTO <{}>\n",
        email.to_uppercase()
    );
    let deduped = append_co_author(&existing, "Parlamento", email, &[]).unwrap();
    assert_eq!(
        deduped
            .lines()
            .filter(|l| l.to_ascii_lowercase().starts_with("co-authored-by:"))
            .count(),
        1
    );
}

#[test]
fn validates_co_author_email_and_config_defaults() {
    let noreply = "369538350+parlamentoagent@users.noreply.github.com";
    let personal = format!("{}@{}", "persona", "privado.example");
    let custom = format!("{}@{}", "bot", "parlamento.example");

    assert!(validate_co_author_email(noreply, &[]).is_ok());
    assert!(validate_co_author_email(&personal, &[]).is_err());
    assert!(validate_co_author_email(&custom, &["parlamento.example".to_string()]).is_ok());
    assert_eq!(
        parse_co_author_spec(&format!("Parlamento <{noreply}>")).unwrap(),
        ("Parlamento".to_string(), noreply.to_string())
    );

    let default_cfg = parse_config("{}").unwrap();
    assert!(default_cfg.co_author.is_none());

    let off_cfg = parse_config(&format!(
        r#"{{"coAuthor":{{"name":"Parlamento","email":"{noreply}"}}}}"#
    ))
    .unwrap();
    let co = off_cfg.co_author.unwrap();
    assert_eq!(co.mode, CoAuthorMode::Off);
    assert_eq!(co.name, "Parlamento");
    assert_eq!(co.email, noreply);

    let explicit_cfg = parse_config(&format!(
        r#"{{"coAuthor":{{"name":"Parlamento","email":"{noreply}","mode":"explicit"}}}}"#
    ))
    .unwrap();
    assert_eq!(explicit_cfg.co_author.unwrap().mode, CoAuthorMode::Explicit);

    assert!(parse_config(&format!(
        r#"{{"coAuthor":{{"name":"Alguien","email":"{personal}","mode":"explicit"}}}}"#
    ))
    .is_err());
}
