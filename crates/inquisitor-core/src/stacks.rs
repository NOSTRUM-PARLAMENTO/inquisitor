use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::config::TestCommandConfig;
use crate::exec::{exec, find_program, ExecOptions};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "kebab-case")]
pub enum Stack {
    Node,
    Rust,
    Python,
    CppBazel,
}

impl Stack {
    pub fn as_str(self) -> &'static str {
        match self {
            Stack::Node => "node",
            Stack::Rust => "rust",
            Stack::Python => "python",
            Stack::CppBazel => "cpp-bazel",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "kebab-case")]
pub enum TestStatus {
    Ok,
    Fallo,
    SinPruebas,
    NoDisponible,
}

impl TestStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TestStatus::Ok => "ok",
            TestStatus::Fallo => "fallo",
            TestStatus::SinPruebas => "sin-pruebas",
            TestStatus::NoDisponible => "no-disponible",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TestResult {
    pub name: String,
    pub command: String,
    pub status: TestStatus,
    pub code: i32,
    pub duration_ms: u64,
    pub output_tail: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TestRun {
    pub ok: bool,
    pub results: Vec<TestResult>,
}

struct StackRule {
    stack: Stack,
    markers: &'static [&'static str],
    command: fn(&Path) -> Option<String>,
}

const STACK_RULES: &[StackRule] = &[
    StackRule {
        stack: Stack::Node,
        markers: &["package.json"],
        command: node_test_command,
    },
    StackRule {
        stack: Stack::Rust,
        markers: &["Cargo.toml"],
        command: |_| Some("cargo test".to_string()),
    },
    StackRule {
        stack: Stack::Python,
        markers: &[
            "pyproject.toml",
            "setup.py",
            "setup.cfg",
            "pytest.ini",
            "requirements.txt",
        ],
        command: python_test_command,
    },
    StackRule {
        stack: Stack::CppBazel,
        markers: &["MODULE.bazel", "WORKSPACE", "WORKSPACE.bazel"],
        command: |_| {
            let bin = if on_path("bazelisk") {
                "bazelisk"
            } else {
                "bazel"
            };
            Some(format!("{bin} test //..."))
        },
    },
];

fn has_any(root: &Path, files: &[&str]) -> bool {
    files.iter().any(|file| root.join(file).exists())
}

pub fn on_path(name: &str) -> bool {
    find_program(name).is_some()
}

/// Comprueba el programa antes de ejecutarlo: el código de salida de cmd.exe para un comando inexistente varía.
fn program_available(command: &str, root: &Path) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return false;
    }
    let name = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        trimmed.split_whitespace().next().unwrap_or("")
    };
    if name.is_empty() {
        return false;
    }
    if name.contains('/') || name.contains('\\') {
        root.join(name).exists()
    } else {
        on_path(name)
    }
}

#[derive(Deserialize)]
struct PackageJson {
    scripts: Option<HashMap<String, String>>,
}

fn node_test_command(root: &Path) -> Option<String> {
    let content = fs::read_to_string(root.join("package.json")).ok()?;
    let pkg: PackageJson = serde_json::from_str(&content).ok()?;
    let scripts = pkg.scripts?;
    let valid = |value: &str| !value.trim().is_empty() && !value.contains("no test specified");
    let use_verify = scripts.get("verify").is_some_and(|s| valid(s));
    let use_test = !use_verify && scripts.get("test").is_some_and(|s| valid(s));
    if !use_verify && !use_test {
        return None;
    }
    if use_verify {
        if has_any(root, &["pnpm-lock.yaml"]) {
            return Some("pnpm run verify".to_string());
        }
        if has_any(root, &["yarn.lock"]) {
            return Some("yarn verify".to_string());
        }
        if has_any(root, &["bun.lock", "bun.lockb"]) {
            return Some("bun run verify".to_string());
        }
        return Some("npm run verify".to_string());
    }
    if has_any(root, &["pnpm-lock.yaml"]) {
        return Some("pnpm test".to_string());
    }
    if has_any(root, &["yarn.lock"]) {
        return Some("yarn test".to_string());
    }
    if has_any(root, &["bun.lock", "bun.lockb"]) {
        return Some("bun test".to_string());
    }
    Some("npm test".to_string())
}

fn python_test_command(root: &Path) -> Option<String> {
    if has_any(root, &["uv.lock"]) {
        return Some("uv run pytest".to_string());
    }
    let venv_python = if cfg!(windows) {
        r".venv\Scripts\python.exe"
    } else {
        ".venv/bin/python"
    };
    if has_any(root, &[venv_python]) {
        return Some(format!("{venv_python} -m pytest"));
    }
    Some("python -m pytest".to_string())
}

pub fn detect_stacks(root: &Path) -> Vec<Stack> {
    STACK_RULES
        .iter()
        .filter(|rule| has_any(root, rule.markers))
        .map(|rule| rule.stack)
        .collect()
}

/// Con un Acta (`parlamento prove`), es la única prueba: una línea, y lo sellado no se repite.
pub const ACTA_CONFIG: &str = ".parlamento/prove.toml";

pub fn test_commands(
    root: &Path,
    configured: Option<&[TestCommandConfig]>,
) -> Vec<TestCommandConfig> {
    if let Some(tests) = configured {
        return tests.to_vec();
    }
    if root.join(ACTA_CONFIG).is_file() && on_path("parlamento") {
        return vec![TestCommandConfig {
            name: "acta".to_string(),
            command: "parlamento prove".to_string(),
        }];
    }
    STACK_RULES
        .iter()
        .filter(|rule| has_any(root, rule.markers))
        .filter_map(|rule| {
            (rule.command)(root).map(|command| TestCommandConfig {
                name: rule.stack.as_str().to_string(),
                command,
            })
        })
        .collect()
}

// 127: comando no encontrado en sh. 9009: comando no encontrado en cmd.exe.
const PYTEST_NO_TESTS: i32 = 5;

fn status_of(command: &str, code: i32) -> TestStatus {
    if code == 0 {
        return TestStatus::Ok;
    }
    if code == 127 || code == 9009 {
        return TestStatus::NoDisponible;
    }
    if code == PYTEST_NO_TESTS && command.contains("pytest") {
        return TestStatus::SinPruebas;
    }
    TestStatus::Fallo
}

fn tail_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.trim_end().split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

pub fn run_tests(root: &Path, commands: &[TestCommandConfig], timeout_ms: u64) -> TestRun {
    let mut results = Vec::with_capacity(commands.len());

    for test in commands {
        if !program_available(&test.command, root) {
            results.push(TestResult {
                name: test.name.clone(),
                command: test.command.clone(),
                status: TestStatus::NoDisponible,
                code: 127,
                duration_ms: 0,
                output_tail: format!("El programa de `{}` no está en el PATH.", test.command),
            });
            continue;
        }

        let started = Instant::now();
        let result = exec(
            &test.command,
            &[],
            ExecOptions {
                cwd: root,
                input: None,
                timeout_ms: Some(timeout_ms),
                shell: true,
                envs: &[],
            },
        );
        let duration_ms = started.elapsed().as_millis() as u64;
        let status = if result.timed_out {
            TestStatus::Fallo
        } else {
            status_of(&test.command, result.code)
        };
        let output = if result.timed_out {
            format!("Tiempo agotado tras {timeout_ms} ms.\n{}", result.stdout)
        } else {
            format!("{}\n{}", result.stdout, result.stderr)
        };
        results.push(TestResult {
            name: test.name.clone(),
            command: test.command.clone(),
            status,
            code: result.code,
            duration_ms,
            output_tail: tail_lines(&output, 40),
        });
    }

    let ok = results
        .iter()
        .all(|r| matches!(r.status, TestStatus::Ok | TestStatus::SinPruebas));
    TestRun { ok, results }
}

pub fn format_test_run(run: &TestRun) -> String {
    if run.results.is_empty() {
        return "No hay pruebas configuradas ni detectadas.".to_string();
    }
    run.results
        .iter()
        .map(|r| {
            format!(
                "- {} (`{}`): {}, código {}, {:.1} s",
                r.name,
                r.command,
                r.status.as_str(),
                r.code,
                (r.duration_ms as f64) / 1000.0
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
