use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use inquisitor::mcp::{handle_message, tool_definitions};
use inquisitor_core::exec::git;
use serde_json::{json, Value};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct TempRepo(PathBuf);

impl TempRepo {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("inquisitor-mcp-{}-{id}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-b", "main"], None).unwrap();
        git(&dir, &["config", "user.name", "Prueba"], None).unwrap();
        git(&dir, &["config", "user.email", "autor@users.noreply.github.com"], None).unwrap();
        fs::write(
            dir.join(".inquisitor.json"),
            r#"{"decider":"reglas","tests":[]}"#,
        )
        .unwrap();
        git(&dir, &["add", "."], None).unwrap();
        git(&dir, &["commit", "-m", "chore: inicia"], None).unwrap();
        fs::write(dir.join("nuevo.ts"), "export {};\n").unwrap();
        Self(dir)
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn call_tool(name: &str, arguments: Value) -> Value {
    let response = handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    }))
    .unwrap();
    response["result"].clone()
}

fn text_of(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap()
}

#[test]
fn exposes_all_fourteen_git_workflow_tools() {
    let response = handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/list"
    }))
    .unwrap();
    let mut names: Vec<&str> = response["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "git_cleanup",
            "git_commit",
            "git_decide",
            "git_memory",
            "git_pr_comment",
            "git_pr_merge",
            "git_pr_open_or_update",
            "git_pr_status",
            "git_push",
            "git_run_tests",
            "git_ship",
            "git_start_task",
            "git_state",
            "git_validate",
        ]
    );
}

#[test]
fn decides_branch_creation_rejects_commit_on_main_and_asks_confirmation_before_cleanup() {
    let repo = TempRepo::new();
    let repo_str = repo.0.to_string_lossy().into_owned();

    let decide = call_tool("git_decide", json!({ "repo": repo_str }));
    assert!(text_of(&decide).contains("Acción: CREAR_WORKTREE_Y_RAMA (riesgo media, origen reglas)"));

    let commit = call_tool(
        "git_commit",
        json!({
            "repo": repo_str,
            "type": "feat",
            "description": "añade nuevo",
            "files": ["nuevo.ts"]
        }),
    );
    assert_eq!(commit["isError"], json!(true));
    assert_eq!(
        text_of(&commit),
        "main es una rama protegida. Crea una rama con `start`."
    );

    git(&repo.0, &["switch", "-q", "-c", "feat/x"], None).unwrap();
    git(&repo.0, &["commit", "-q", "--allow-empty", "-m", "feat: trabajo sin mergear"], None)
        .unwrap();
    git(&repo.0, &["switch", "-q", "main"], None).unwrap();

    let cleanup = call_tool(
        "git_cleanup",
        json!({ "repo": repo_str, "branch": "feat/x", "abandon": true }),
    );
    assert_eq!(cleanup["isError"], json!(false));
    assert!(text_of(&cleanup).contains("Esta acción necesita confirmación."));
    assert!(text_of(&cleanup).contains("Cierre de feat/x por abandono."));
    assert_eq!(
        git(&repo.0, &["branch", "--list", "feat/x"], None).unwrap().trim(),
        "feat/x"
    );
}

#[test]
fn measures_mcp_schema_responses_and_multicommit_test_runs() {
    let schemas_bytes = serde_json::to_string(&tool_definitions()).unwrap().len();

    let repo = TempRepo::new();
    let repo_str = repo.0.to_string_lossy().into_owned();
    let counter_file = repo.0.join(".test-runs.log");
    let counter_js = counter_file.to_string_lossy().replace('\\', "/");
    fs::write(
        repo.0.join(".gitignore"),
        ".test-runs.log\n",
    )
    .unwrap();
    fs::write(
        repo.0.join(".inquisitor.json"),
        format!(
            r#"{{"decider":"reglas","tests":[{{"name":"count","command":"node -e \"require('fs').appendFileSync('{counter_js}', '1\\n')\""}}]}}"#
        ),
    )
    .unwrap();
    git(&repo.0, &["add", ".gitignore", ".inquisitor.json"], None).unwrap();
    git(&repo.0, &["commit", "-m", "chore: configura contador de pruebas"], None).unwrap();
    git(&repo.0, &["switch", "-q", "-c", "feat/medicion"], None).unwrap();

    fs::write(repo.0.join("uno.ts"), "export const uno = 1;\n").unwrap();
    fs::write(repo.0.join("dos.ts"), "export const dos = 2;\n").unwrap();
    fs::write(repo.0.join("tres.ts"), "export const tres = 3;\n").unwrap();

    let state_bytes = serde_json::to_string(&call_tool("git_state", json!({ "repo": repo_str })))
        .unwrap()
        .len();
    let decide_bytes = serde_json::to_string(&call_tool("git_decide", json!({ "repo": repo_str })))
        .unwrap()
        .len();
    let validate_bytes =
        serde_json::to_string(&call_tool("git_validate", json!({ "repo": repo_str })))
            .unwrap()
            .len();

    let c1 = call_tool(
        "git_commit",
        json!({
            "repo": repo_str,
            "commits": [
                { "type": "feat", "description": "añade uno", "files": ["uno.ts"] },
                { "type": "feat", "description": "añade dos", "files": ["dos.ts"] },
                { "type": "feat", "description": "añade tres", "files": ["tres.ts"] }
            ]
        }),
    );
    assert_eq!(c1["isError"], json!(false));

    let commit_bytes = serde_json::to_string(&c1).unwrap().len();
    let memory_bytes = serde_json::to_string(&call_tool("git_memory", json!({ "repo": repo_str })))
        .unwrap()
        .len();
    let test_runs = fs::read_to_string(&counter_file)
        .unwrap_or_default()
        .lines()
        .count();

    eprintln!(
        "MCP_METRICS schemas={schemas_bytes} state={state_bytes} decide={decide_bytes} validate={validate_bytes} commit={commit_bytes} memory={memory_bytes} test_runs={test_runs}"
    );
    // T6: esquemas estrictamente por debajo de la línea base de T1 (6755 B).
    // 6000 B con 14 herramientas (`git_ship` añade ~350 B).
    assert!(
        schemas_bytes < 6000,
        "esquemas demasiado grandes: {schemas_bytes} B (base T1: 6755 B)"
    );
    // T2: 3 commits parciales secuenciales ejecutan las pruebas 1 sola vez.
    assert_eq!(test_runs, 1);
}

#[test]
fn compacts_findings_and_limits_verbose_to_state_and_memory() {
    // T5: verbose solo existe en git_state y git_memory.
    let tools = tool_definitions();
    let verbose_tools: Vec<&str> = tools
        .iter()
        .filter(|tool| tool["inputSchema"]["properties"].get("verbose").is_some())
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(verbose_tools, vec!["git_state", "git_memory"]);

    // T5: 100 hallazgos sintéticos se truncan a 20 y result.details <= 4096 B.
    let repo = TempRepo::new();
    let repo_str = repo.0.to_string_lossy().into_owned();
    let mut noisy = String::new();
    for i in 1..=100 {
        noisy.push_str(&format!("console.log('linea {i}');\n"));
    }
    fs::write(repo.0.join("ruido.ts"), noisy).unwrap();

    let validated = call_tool("git_validate", json!({ "repo": repo_str }));
    let text = text_of(&validated);
    assert!(
        text.len() <= 4096,
        "git_validate excedió 4096 B: {} B",
        text.len()
    );
    assert!(text.contains("total: 100, omitidos: 80"), "salida: {text}");

    // T5: git_decide devuelve 1 solo formato compacto (sin bloque JSON pretty duplicado).
    let decided = call_tool("git_decide", json!({ "repo": repo_str }));
    let decide_text = text_of(&decided);
    assert!(decide_text.contains("Acción:"));
    assert!(!decide_text.contains("\"action\":"));
}

#[test]
fn mcp_batch_commit_and_confirm_guards() {
    let repo = TempRepo::new();
    let repo_str = repo.0.to_string_lossy().into_owned();

    // T9: lote en rama protegida -> rechazo.
    let on_main = call_tool(
        "git_commit",
        json!({
            "repo": repo_str,
            "commits": [
                { "files": ["nuevo.ts"], "type": "feat", "description": "añade nuevo" }
            ]
        }),
    );
    assert_eq!(on_main["isError"], json!(true));
    assert!(text_of(&on_main).contains("rama protegida"));

    git(&repo.0, &["switch", "-q", "-c", "feat/lote-mcp"], None).unwrap();
    fs::write(repo.0.join("b.ts"), "export const b = 2;\n").unwrap();

    // T7: lote con formato {files, message} y {files, type, description}.
    let batch = call_tool(
        "git_commit",
        json!({
            "repo": repo_str,
            "commits": [
                {
                    "files": ["nuevo.ts"],
                    "message": { "type": "feat", "description": "añade nuevo" }
                },
                {
                    "files": ["b.ts"],
                    "type": "feat",
                    "description": "añade b"
                }
            ]
        }),
    );
    assert_eq!(batch["isError"], json!(false), "error: {}", text_of(&batch));
    assert!(text_of(&batch).contains("2 commits creados"));

    // T9: acciones públicas sin confirm=true no ejecutan nada.
    let pr = call_tool(
        "git_pr_open_or_update",
        json!({ "repo": repo_str, "title": "Prueba" }),
    );
    assert_eq!(pr["isError"], json!(false));
    assert!(text_of(&pr).contains("necesita confirmación"));

    let comment = call_tool(
        "git_pr_comment",
        json!({ "repo": repo_str, "body": "hola", "confirm": false }),
    );
    assert_eq!(comment["isError"], json!(false));
    assert!(text_of(&comment).contains("necesita confirmación"));
}
