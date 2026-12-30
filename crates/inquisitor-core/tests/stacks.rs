use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use inquisitor_core::config::TestCommandConfig;
use inquisitor_core::stacks::{
    detect_stacks, format_test_run, on_path, run_tests, test_commands, Stack, TestRun, TestStatus,
};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn detects_bazel_and_prefers_bazelisk_when_on_path() {
    let dir = TempDir::new("inquisitor-stacks");
    fs::write(dir.0.join("MODULE.bazel"), "").unwrap();

    assert_eq!(detect_stacks(&dir.0), vec![Stack::CppBazel]);
    let program = if on_path("bazelisk") {
        "bazelisk"
    } else {
        "bazel"
    };
    assert_eq!(
        test_commands(&dir.0, None),
        vec![TestCommandConfig {
            name: "cpp-bazel".into(),
            command: format!("{program} test //..."),
        }]
    );
}

#[test]
fn marks_missing_program_as_unavailable_without_executing() {
    let dir = TempDir::new("inquisitor-stacks");
    let run = run_tests(
        &dir.0,
        &[TestCommandConfig {
            name: "x".into(),
            command: "programa-inexistente-inquisitor --version".into(),
        }],
        10_000,
    );
    assert!(!run.ok);
    assert_eq!(run.results[0].status, TestStatus::NoDisponible);
    assert_eq!(run.results[0].code, 127);
}

#[test]
fn distinguishes_failing_test_from_missing_program() {
    let dir = TempDir::new("inquisitor-stacks");
    let run = run_tests(
        &dir.0,
        &[TestCommandConfig {
            name: "falla".into(),
            command: r#"node -e "process.exit(2)""#.into(),
        }],
        10_000,
    );
    assert!(!run.ok);
    assert_eq!(run.results[0].status, TestStatus::Fallo);
    assert_eq!(run.results[0].code, 2);
}

#[test]
fn detects_node_rust_and_python_commands_and_formats_empty_run() {
    let dir = TempDir::new("inquisitor-stacks");
    fs::write(
        dir.0.join("package.json"),
        r#"{"scripts":{"test":"vitest run"}}"#,
    )
    .unwrap();
    fs::write(dir.0.join("pnpm-lock.yaml"), "").unwrap();
    fs::write(dir.0.join("Cargo.toml"), "[package]\nname = \"x\"").unwrap();
    fs::write(dir.0.join("pyproject.toml"), "").unwrap();
    fs::write(dir.0.join("uv.lock"), "").unwrap();

    assert_eq!(
        detect_stacks(&dir.0),
        vec![Stack::Node, Stack::Rust, Stack::Python]
    );
    assert_eq!(
        test_commands(&dir.0, None),
        vec![
            TestCommandConfig {
                name: "node".into(),
                command: "pnpm test".into(),
            },
            TestCommandConfig {
                name: "rust".into(),
                command: "cargo test".into(),
            },
            TestCommandConfig {
                name: "python".into(),
                command: "uv run pytest".into(),
            },
        ]
    );
    assert_eq!(
        format_test_run(&TestRun {
            ok: true,
            results: vec![],
        }),
        "No hay pruebas configuradas ni detectadas."
    );
}

#[test]
fn run_tests_does_not_inherit_anthropic_api_key() {
    let previous = std::env::var_os("ANTHROPIC_API_KEY");
    std::env::set_var("ANTHROPIC_API_KEY", "no-debe-llegar-al-hijo");
    let dir = TempDir::new("inquisitor-env-child");
    let run = run_tests(
        &dir.0,
        &[TestCommandConfig {
            name: "sin-clave".into(),
            command: r#"node -e "process.exit(process.env.ANTHROPIC_API_KEY ? 1 : 0)""#.into(),
        }],
        10_000,
    );
    match previous {
        Some(val) => std::env::set_var("ANTHROPIC_API_KEY", val),
        None => std::env::remove_var("ANTHROPIC_API_KEY"),
    }
    assert!(run.ok, "{:?}", run.results);
    assert_eq!(run.results[0].status, TestStatus::Ok);
    assert_eq!(run.results[0].code, 0);
}

#[test]
fn node_prefers_exact_verify_script_and_ignores_variants() {
    let dir_verify = TempDir::new("inquisitor-verify-exact");
    fs::write(
        dir_verify.0.join("package.json"),
        r#"{"scripts":{"verify":"npm test && npm run lint","test":"vitest run"}}"#,
    )
    .unwrap();
    assert_eq!(
        test_commands(&dir_verify.0, None),
        vec![TestCommandConfig {
            name: "node".into(),
            command: "npm run verify".into(),
        }]
    );

    let dir_variants = TempDir::new("inquisitor-verify-variants");
    fs::write(
        dir_variants.0.join("package.json"),
        r#"{"scripts":{"Verify":"echo nope","verify:security":"echo nope","test":"vitest run"}}"#,
    )
    .unwrap();
    fs::write(dir_variants.0.join("pnpm-lock.yaml"), "").unwrap();
    assert_eq!(
        test_commands(&dir_variants.0, None),
        vec![TestCommandConfig {
            name: "node".into(),
            command: "pnpm test".into(),
        }]
    );
}

#[test]
fn an_acta_replaces_stack_detection_when_parlamento_is_on_path() {
    let dir = TempDir::new("inquisitor-acta");
    fs::write(dir.0.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    fs::create_dir_all(dir.0.join(".parlamento")).unwrap();
    fs::write(dir.0.join(".parlamento/prove.toml"), "").unwrap();

    let names: Vec<String> = test_commands(&dir.0, None).into_iter().map(|t| t.command).collect();
    if on_path("parlamento") {
        assert_eq!(names, ["parlamento prove"]);
    } else {
        assert_eq!(names, ["cargo test"], "sin parlamento en el PATH, detecta la pila");
    }
    let configured = [TestCommandConfig { name: "x".into(), command: "make check".into() }];
    assert_eq!(test_commands(&dir.0, Some(&configured))[0].command, "make check");
}
