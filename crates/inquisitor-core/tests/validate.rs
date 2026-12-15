use std::collections::BTreeMap;

use inquisitor_core::validate::{
    check_documentation, check_file_name, check_file_size, format_findings, is_binary,
    lines_from_text, parse_added_lines, scan_line, validate_snapshot, AddedLine, FileSnapshot,
    Finding, Rule, Severity, ValidationScope,
};

// Los valores se construyen en tiempo de ejecución: este archivo no contiene secretos que el guardia detecte.
fn aws_key() -> String {
    format!("AK{}{}", "IA", "Q".repeat(16))
}

fn github_token() -> String {
    format!("ghp{}{}", "_", "a1".repeat(18))
}

fn anthropic_key() -> String {
    format!("sk-{}{}", "ant-", "x".repeat(30))
}

fn private_key_header() -> String {
    format!("-----BEGIN OPENSSH {}", "PRIVATE KEY-----")
}

#[test]
fn detects_secrets_with_exact_messages() {
    let cases = [
        (format!("const key = \"{}\";", aws_key()), "Posible access key de AWS."),
        (format!("token={}", github_token()), "Posible token de GitHub."),
        (format!("ANTHROPIC={}", anthropic_key()), "Posible clave de Anthropic."),
        (private_key_header(), "Posible clave privada."),
        (
            format!("password: \"{}\"", "p".repeat(14)),
            "Posible credencial asignada en el código.",
        ),
    ];

    for (text, message) in cases {
        let added = AddedLine { line: 3, text };
        assert_eq!(
            scan_line("src/config.ts", &added),
            vec![Finding {
                severity: Severity::Error,
                rule: Rule::Secreto,
                file: "src/config.ts".into(),
                line: Some(3),
                message: message.into(),
            }]
        );
    }
}

#[test]
fn detects_debug_code_only_for_matching_language() {
    let rules = |file: &str, text: &str| -> Vec<Rule> {
        scan_line(
            file,
            &AddedLine {
                line: 1,
                text: text.into(),
            },
        )
        .into_iter()
        .map(|f| f.rule)
        .collect()
    };

    assert_eq!(rules("src/app.ts", "console.log(x)"), vec![Rule::Depuracion]);
    assert_eq!(rules("main.py", "breakpoint()"), vec![Rule::Depuracion]);
    assert_eq!(rules("src/lib.rs", "dbg!(x);"), vec![Rule::Depuracion]);
    assert_eq!(rules("src/main.cpp", r#"printf("DEBUG %d", n);"#), vec![Rule::Depuracion]);
    assert!(scan_line(
        "README.md",
        &AddedLine {
            line: 1,
            text: "console.log(x)".into(),
        }
    )
    .is_empty());
}

#[test]
fn detects_merge_conflict_markers() {
    let found = scan_line(
        "a.txt",
        &AddedLine {
            line: 9,
            text: "<<<<<<< HEAD".into(),
        },
    );
    assert_eq!(
        found,
        vec![Finding {
            severity: Severity::Error,
            rule: Rule::Conflicto,
            file: "a.txt".into(),
            line: Some(9),
            message: "Marcador de conflicto de merge.".into(),
        }]
    );
}

#[test]
fn rejects_env_and_key_files_but_allows_templates() {
    assert_eq!(
        check_file_name(".env").map(|f| f.rule),
        Some(Rule::ArchivoProhibido)
    );
    assert_eq!(
        check_file_name("config/.env.production").map(|f| f.rule),
        Some(Rule::ArchivoProhibido)
    );
    assert_eq!(
        check_file_name(r"config\.env.local").map(|f| f.rule),
        Some(Rule::ArchivoProhibido)
    );
    assert_eq!(
        check_file_name("certs/server.pem").map(|f| f.rule),
        Some(Rule::ArchivoProhibido)
    );
    assert_eq!(
        check_file_name("ssh/id_ed25519").map(|f| f.rule),
        Some(Rule::ArchivoProhibido)
    );
    assert_eq!(check_file_name(".env.example"), None);
    assert_eq!(check_file_name(".env.sample"), None);
    assert_eq!(check_file_name(".env.template"), None);
}

#[test]
fn parses_added_lines_with_line_numbers() {
    let diff = [
        "diff --git a/src/a.ts b/src/a.ts",
        "--- a/src/a.ts",
        "+++ b/src/a.ts",
        "@@ -3,0 +4,2 @@",
        "+const a = 1;",
        "+const b = 2;",
        "@@ -10 +12 @@",
        "-old",
        "+new",
        "diff --git a/old.ts b/old.ts",
        "--- a/old.ts",
        "+++ /dev/null",
    ]
    .join("\n");

    let expected = BTreeMap::from([(
        "src/a.ts".to_string(),
        vec![
            AddedLine {
                line: 4,
                text: "const a = 1;".into(),
            },
            AddedLine {
                line: 5,
                text: "const b = 2;".into(),
            },
            AddedLine {
                line: 12,
                text: "new".into(),
            },
        ],
    )]);

    assert_eq!(parse_added_lines(&diff), expected);
}

#[test]
fn checks_file_size_and_documentation_rules() {
    let six_mb = 6 * 1024 * 1024;
    assert_eq!(
        check_file_size("assets/video.bin", six_mb, 5.0),
        Some(Finding {
            severity: Severity::Error,
            rule: Rule::ArchivoGrande,
            file: "assets/video.bin".into(),
            line: None,
            message: "Ocupa 6.0 MB. Máximo: 5 MB.".into(),
        })
    );
    assert_eq!(check_file_size("src/app.rs", 1024, 5.0), None);

    assert_eq!(
        check_documentation(&["src/app.rs".into()], true).map(|f| f.rule),
        Some(Rule::Documentacion)
    );
    assert_eq!(
        check_documentation(&["src/app.rs".into(), "logs.md".into()], true),
        None
    );
    assert_eq!(
        check_documentation(&["README.md".into(), "docs/guide.mdx".into()], true),
        None
    );
    assert_eq!(check_documentation(&["src/app.rs".into()], false), None);
}

#[test]
fn detects_binary_and_splits_lines_from_text() {
    assert!(is_binary(&[b'a', 0, b'b']));
    assert!(!is_binary(b"texto normal\nsegunda linea"));
    assert_eq!(
        lines_from_text("uno\r\ndos"),
        vec![
            AddedLine {
                line: 1,
                text: "uno".into()
            },
            AddedLine {
                line: 2,
                text: "dos".into()
            },
        ]
    );
}

#[test]
fn validates_snapshot_and_formats_findings() {
    let clean = validate_snapshot(
        ValidationScope::Staged,
        &[FileSnapshot {
            path: "README.md".into(),
            size_bytes: 20,
            added_lines: vec![AddedLine {
                line: 1,
                text: "hola".into(),
            }],
        }],
        5.0,
        true,
    );
    assert!(clean.ok);
    assert_eq!(
        format_findings(&clean),
        "Validación sin hallazgos en 1 archivos."
    );

    let report = validate_snapshot(
        ValidationScope::All,
        &[
            FileSnapshot {
                path: "src/app.rs".into(),
                size_bytes: 100,
                added_lines: vec![AddedLine {
                    line: 4,
                    text: "dbg!(value);".into(),
                }],
            },
            FileSnapshot {
                path: "data/huge.bin".into(),
                size_bytes: 6 * 1024 * 1024,
                added_lines: vec![AddedLine {
                    line: 1,
                    text: "<<<<<<< HEAD".into(),
                }],
            },
        ],
        5.0,
        true,
    );
    assert!(!report.ok);
    assert_eq!(
        format_findings(&report),
        [
            "1 errores y 2 avisos en 2 archivos.",
            "- [aviso] depuracion: src/app.rs:4. Código de depuración: `dbg!`.",
            "- [error] archivo-grande: data/huge.bin. Ocupa 6.0 MB. Máximo: 5 MB.",
            "- [aviso] documentacion: logs.md. El cambio modifica código y `logs.md` no tiene una entrada nueva.",
        ]
        .join("\n")
    );
}

#[test]
fn parlamento_noreply_passes_privacy_guards_while_personal_email_stays_blocked() {
    let noreply_line =
        "Co-authored-by: Parlamento <369538350+parlamentoagent@users.noreply.github.com>";
    assert!(
        !parlamento_guard::contains_personal(noreply_line),
        "El correo noreply de Parlamento no debe disparar PERSONAL"
    );
    assert!(scan_line(
        "README.md",
        &AddedLine {
            line: 1,
            text: noreply_line.to_string(),
        }
    )
    .is_empty());

    // Construido en tiempo de ejecución para que el propio test no contenga correos personales literales.
    let personal_line = format!("Co-authored-by: Dev <{}@{}>", "usuario", "privado.example");
    assert!(
        parlamento_guard::contains_personal(&personal_line),
        "Un correo personal no permitido debe seguir bloqueado por parlamento_guard"
    );
}
