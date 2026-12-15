use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use inquisitor_core::commit::{CommitMessage, CommitType};
use inquisitor_core::github::{read_pr, MergeMethod};
use inquisitor_core::memory::{recall, Source};
use inquisitor_core::validate::ValidationScope;
use serde_json::{json, Value};

use crate::operations::{self as ops, OperationResult};

const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";
pub const MAX_DETAILS_BYTES: usize = 4096;

const INSTRUCTIONS: &str = "inquisitor gestiona Git: worktrees, ramas, commits convencionales, validación, pruebas y PRs.
Llama a git_decide con la intención del usuario y ejecuta la herramienta indicada.
Acciones con confirm (push, PR, comentario, merge, limpieza) exigen confirm=true tras aprobación del usuario.
Pasa siempre repo con la ruta absoluta del proyecto o worktree.";

pub fn run_stdio() -> Result<i32, String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve(stdin.lock(), stdout.lock())?;
    Ok(0)
}

pub fn serve<R: BufRead, W: Write>(reader: R, mut writer: W) -> Result<(), String> {
    for line in reader.lines() {
        let line = line.map_err(|error| format!("Error leyendo stdin MCP: {error}"))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(trimmed) {
            Ok(message) => handle_message(&message),
            Err(error) => Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": {
                    "code": -32700,
                    "message": format!("Parse error: {error}")
                }
            })),
        };
        if let Some(payload) = response {
            let serialized =
                serde_json::to_string(&payload).map_err(|error| error.to_string())?;
            writeln!(writer, "{serialized}").map_err(|error| error.to_string())?;
            writer.flush().map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

pub fn handle_message(message: &Value) -> Option<Value> {
    let id = message.get("id").cloned();
    let method = match message.get("method").and_then(Value::as_str) {
        Some(method) => method,
        None => {
            return id.map(|req_id| {
                rpc_error(req_id, -32600, "Invalid Request: falta el campo method")
            });
        }
    };

    // Notificaciones (sin id): no emiten respuesta.
    let req_id = id?;
    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "initialize" => {
            let protocol_version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            Some(rpc_ok(
                req_id,
                json!({
                    "protocolVersion": protocol_version,
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "inquisitor",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": INSTRUCTIONS
                }),
            ))
        }
        "ping" => Some(rpc_ok(req_id, json!({}))),
        "tools/list" => Some(rpc_ok(req_id, json!({ "tools": tool_definitions() }))),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(rpc_error(
                    req_id,
                    -32602,
                    "Invalid params: falta params.name",
                ));
            };
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            Some(rpc_ok(req_id, call_tool(name, &arguments)))
        }
        _ => Some(rpc_error(
            req_id,
            -32601,
            &format!("Method not found: {method}"),
        )),
    }
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

fn truncate_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    const SUFFIX: &str = "\n...(truncado)";
    let budget = max_bytes.saturating_sub(SUFFIX.len());
    let mut end = budget.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + SUFFIX.len());
    out.push_str(&text[..end]);
    out.push_str(SUFFIX);
    out
}

fn reply(result: OperationResult) -> Value {
    reply_with_verbose(result, false)
}

fn reply_with_verbose(result: OperationResult, verbose: bool) -> Value {
    let details = result
        .details
        .filter(|d| !d.is_empty())
        .map(|d| {
            if verbose {
                d
            } else {
                truncate_bytes(&d, MAX_DETAILS_BYTES)
            }
        });
    let text = match details {
        Some(details) => format!("{}\n\n{details}", result.summary),
        None => result.summary,
    };
    let is_error = !result.ok && !result.needs_confirmation;
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error
    })
}

fn text_ok(value: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": value.into() }],
        "isError": false
    })
}

fn text_error(value: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": value.into() }],
        "isError": true
    })
}

fn resolve_repo(args: &Value) -> Result<PathBuf, String> {
    match args.get("repo").and_then(Value::as_str) {
        Some(path) if !path.trim().is_empty() => Ok(PathBuf::from(path)),
        _ => std::env::current_dir().map_err(|e| e.to_string()),
    }
}

fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn opt_bool(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn opt_string_vec(args: &Value, key: &str) -> Option<Vec<String>> {
    args.get(key).and_then(Value::as_array).map(|items| {
        items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    })
}

fn parse_commit_type(raw: &str) -> Result<CommitType, String> {
    CommitType::parse(raw).ok_or_else(|| format!("Tipo de commit no válido: {raw}"))
}

fn parse_scope(raw: Option<&str>) -> Result<ValidationScope, String> {
    match raw.unwrap_or("all") {
        "all" => Ok(ValidationScope::All),
        "staged" => Ok(ValidationScope::Staged),
        "commits" => Ok(ValidationScope::Commits),
        other => Err(format!("Scope no válido: {other}")),
    }
}

fn parse_method(raw: Option<&str>) -> Result<MergeMethod, String> {
    match raw.unwrap_or("squash") {
        "squash" => Ok(MergeMethod::Squash),
        "merge" => Ok(MergeMethod::Merge),
        "rebase" => Ok(MergeMethod::Rebase),
        other => Err(format!("Método de merge no válido: {other}")),
    }
}

fn call_tool(name: &str, args: &Value) -> Value {
    match dispatch_tool(name, args) {
        Ok(value) => value,
        Err(error) => text_error(error),
    }
}

fn parse_commit_message(obj: &Value) -> Result<CommitMessage, String> {
    let kind = parse_commit_type(
        opt_str(obj, "type").ok_or_else(|| "Falta el parámetro type.".to_string())?,
    )?;
    let description = opt_str(obj, "description")
        .ok_or_else(|| "Falta el parámetro description.".to_string())?
        .to_string();
    Ok(CommitMessage {
        kind,
        scope: opt_str(obj, "scope").map(str::to_string),
        description,
        body: opt_str(obj, "body").map(str::to_string),
        breaking: opt_bool(obj, "breaking"),
        footers: opt_string_vec(obj, "footers").unwrap_or_default(),
    })
}

fn parse_batch_commits(value: &Value) -> Result<Vec<ops::BatchCommit>, String> {
    let items = value
        .as_array()
        .ok_or_else(|| "El parámetro commits debe ser una lista.".to_string())?;
    let mut batch = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let files = opt_string_vec(item, "files").ok_or_else(|| {
            format!("El commit {} del lote no incluye la lista files.", idx + 1)
        })?;
        let msg_source = item.get("message").filter(|v| v.is_object()).unwrap_or(item);
        let message = parse_commit_message(msg_source)
            .map_err(|e| format!("Error en commit {} del lote: {e}", idx + 1))?;
        batch.push(ops::BatchCommit { files, message });
    }
    Ok(batch)
}

fn dispatch_tool(name: &str, args: &Value) -> Result<Value, String> {
    let repo = resolve_repo(args)?;
    match name {
        "git_state" => {
            let verbose = opt_bool(args, "verbose");
            let ctx = ops::load_context(&repo, Source::Mcp, opt_bool(args, "includePr"))?;
            Ok(reply_with_verbose(
                ops::status_with_options(&ctx, verbose),
                verbose,
            ))
        }
        "git_decide" => {
            let ctx = ops::load_context(&repo, Source::Mcp, true)?;
            let decision =
                ops::decide_next(&ctx, opt_str(args, "intent"), opt_str(args, "task"));
            Ok(text_ok(ops::format_decision(&decision)))
        }
        "git_validate" => {
            let ctx = ops::load_context(&repo, Source::Mcp, false)?;
            let scope = parse_scope(opt_str(args, "scope"))?;
            Ok(reply(ops::validate(&ctx, scope)?))
        }
        "git_run_tests" => {
            let ctx = ops::load_context(&repo, Source::Mcp, false)?;
            Ok(reply(ops::test(&ctx, opt_bool(args, "force"))))
        }
        "git_start_task" => {
            let task = opt_str(args, "task")
                .filter(|t| !t.trim().is_empty())
                .ok_or_else(|| "Falta el parámetro task.".to_string())?;
            let commit_type = opt_str(args, "type").map(parse_commit_type).transpose()?;
            let ctx = ops::load_context(&repo, Source::Mcp, false)?;
            Ok(reply(ops::start(
                &ctx,
                task,
                commit_type,
                opt_bool(args, "carryChanges"),
                opt_bool(args, "confirm"),
            )))
        }
        "git_commit" => {
            let ctx = ops::load_context(&repo, Source::Mcp, false)?;
            let co_author = opt_str(args, "coAuthor");
            if let Some(commits_val) = args.get("commits").filter(|v| !v.is_null()) {
                let batch = parse_batch_commits(commits_val)?;
                return Ok(reply(ops::commit_batch_with_co_author(
                    &ctx, &batch, co_author,
                )?));
            }
            let message = parse_commit_message(args)?;
            let files = opt_string_vec(args, "files");
            Ok(reply(ops::commit_with_co_author(
                &ctx,
                &message,
                files.as_deref(),
                co_author,
            )?))
        }
        "git_push" => {
            let ctx = ops::load_context(&repo, Source::Mcp, false)?;
            Ok(reply(ops::push(&ctx, opt_bool(args, "confirm"))?))
        }
        "git_pr_open_or_update" => {
            let ctx = ops::load_context(&repo, Source::Mcp, false)?;
            Ok(reply(ops::open_or_update_pr(
                &ctx,
                opt_str(args, "title"),
                opt_str(args, "body"),
                opt_bool(args, "draft"),
                opt_bool(args, "confirm"),
            )?))
        }
        "git_pr_status" => {
            let ctx = ops::load_context(&repo, Source::Mcp, false)?;
            let pr = ctx
                .snapshot
                .state
                .branch
                .as_deref()
                .and_then(|branch| read_pr(Path::new(&ctx.snapshot.root), branch));
            match pr {
                Some(info) => Ok(text_ok(
                    serde_json::to_string(&info).map_err(|e| e.to_string())?,
                )),
                None => Ok(text_ok(format!(
                    "{} no tiene PR o gh no está disponible.",
                    ctx.snapshot.state.branch.as_deref().unwrap_or("HEAD")
                ))),
            }
        }
        "git_pr_comment" => {
            let body = opt_str(args, "body")
                .ok_or_else(|| "Falta el parámetro body.".to_string())?;
            let ctx = ops::load_context(&repo, Source::Mcp, false)?;
            Ok(reply(ops::comment(&ctx, body, opt_bool(args, "confirm"))))
        }
        "git_pr_merge" => {
            let method = parse_method(opt_str(args, "method"))?;
            let ctx = ops::load_context(&repo, Source::Mcp, false)?;
            Ok(reply(ops::merge(&ctx, method, opt_bool(args, "confirm"))))
        }
        "git_cleanup" => {
            let ctx = ops::load_context(&repo, Source::Mcp, false)?;
            Ok(reply(ops::cleanup(
                &ctx,
                opt_str(args, "branch"),
                opt_bool(args, "abandon"),
                opt_bool(args, "deleteRemote"),
                opt_bool(args, "confirm"),
            )?))
        }
        "git_memory" => {
            let ctx = ops::load_context(&repo, Source::Mcp, false)?;
            let verbose = opt_bool(args, "verbose");
            let branch = opt_str(args, "branch").map(Some);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .unwrap_or(20);
            let entries = recall(Path::new(&ctx.snapshot.common_dir), branch, Some(limit));
            let serialized = serde_json::to_string(&entries).map_err(|e| e.to_string())?;
            let output = if verbose {
                serialized
            } else {
                truncate_bytes(&serialized, MAX_DETAILS_BYTES)
            };
            Ok(text_ok(output))
        }
        other => Err(format!("Herramienta desconocida: {other}")),
    }
}

fn repo_prop() -> Value {
    json!({ "type": "string", "description": "Ruta absoluta del repo o worktree." })
}

fn confirm_prop() -> Value {
    json!({ "type": "boolean", "description": "true tras aprobación del usuario." })
}

fn commit_types_enum() -> Value {
    json!(CommitType::ALL
        .iter()
        .map(|t| t.as_str())
        .collect::<Vec<_>>())
}

pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "git_state",
            "title": "Estado de Git",
            "description": "Estado del repo, rutas, worktrees y acciones recientes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": repo_prop(),
                    "includePr": { "type": "boolean" },
                    "verbose": { "type": "boolean" }
                }
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "git_decide",
            "title": "Decidir acción",
            "description": "Decide la siguiente acción Git sin ejecutar cambios.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": repo_prop(),
                    "intent": { "type": "string" },
                    "task": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "git_validate",
            "title": "Validar cambios",
            "description": "Detecta secretos, archivos prohibidos/grandes, conflictos y depuración.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": repo_prop(),
                    "scope": { "type": "string", "enum": ["all", "staged", "commits"] }
                }
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "git_run_tests",
            "title": "Ejecutar pruebas",
            "description": "Ejecuta pruebas del stack usando caché por contenido.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": repo_prop(),
                    "force": { "type": "boolean" }
                }
            }
        }),
        json!({
            "name": "git_start_task",
            "title": "Iniciar tarea",
            "description": "Crea o reutiliza rama y worktree para la tarea.",
            "inputSchema": {
                "type": "object",
                "required": ["task"],
                "properties": {
                    "repo": repo_prop(),
                    "task": { "type": "string" },
                    "type": { "type": "string", "enum": commit_types_enum() },
                    "carryChanges": { "type": "boolean" },
                    "confirm": { "type": "boolean" }
                }
            }
        }),
        json!({
            "name": "git_commit",
            "title": "Commit convencional",
            "description": "Valida, prueba y crea un commit o un lote de commits.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": repo_prop(),
                    "type": { "type": "string", "enum": commit_types_enum() },
                    "scope": { "type": "string" },
                    "description": { "type": "string" },
                    "body": { "type": "string" },
                    "breaking": { "type": "boolean" },
                    "footers": { "type": "array", "items": { "type": "string" } },
                    "coAuthor": { "type": "string" },
                    "files": { "type": "array", "items": { "type": "string" } },
                    "commits": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["files"],
                            "properties": {
                                "files": { "type": "array", "items": { "type": "string" } },
                                "type": { "type": "string", "enum": commit_types_enum() },
                                "scope": { "type": "string" },
                                "description": { "type": "string" },
                                "body": { "type": "string" },
                                "breaking": { "type": "boolean" },
                                "footers": { "type": "array", "items": { "type": "string" } },
                                "message": { "type": "object" }
                            }
                        }
                    }
                }
            }
        }),
        json!({
            "name": "git_push",
            "title": "Push de rama",
            "description": "Valida commits, prueba y hace push sin --force.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": repo_prop(),
                    "confirm": confirm_prop()
                }
            }
        }),
        json!({
            "name": "git_pr_open_or_update",
            "title": "Abrir o actualizar PR",
            "description": "Hace push si falta y crea o actualiza el PR.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": repo_prop(),
                    "title": { "type": "string" },
                    "body": { "type": "string" },
                    "draft": { "type": "boolean" },
                    "confirm": confirm_prop()
                }
            }
        }),
        json!({
            "name": "git_pr_status",
            "title": "Estado del PR",
            "description": "Estado, borrador, review y checks del PR actual.",
            "inputSchema": {
                "type": "object",
                "properties": { "repo": repo_prop() }
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "git_pr_comment",
            "title": "Comentar PR",
            "description": "Publica un comentario en el PR actual.",
            "inputSchema": {
                "type": "object",
                "required": ["body"],
                "properties": {
                    "repo": repo_prop(),
                    "body": { "type": "string" },
                    "confirm": confirm_prop()
                }
            }
        }),
        json!({
            "name": "git_pr_merge",
            "title": "Merge de PR",
            "description": "Mergea el PR abierto si checks pasan y sin cambios solicitados.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": repo_prop(),
                    "method": { "type": "string", "enum": ["squash", "merge", "rebase"] },
                    "confirm": confirm_prop()
                }
            },
            "annotations": { "destructiveHint": true }
        }),
        json!({
            "name": "git_cleanup",
            "title": "Cerrar y limpiar",
            "description": "Elimina worktree y rama tras merge o con abandon=true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": repo_prop(),
                    "branch": { "type": "string" },
                    "abandon": { "type": "boolean" },
                    "deleteRemote": { "type": "boolean" },
                    "confirm": confirm_prop()
                }
            },
            "annotations": { "destructiveHint": true }
        }),
        json!({
            "name": "git_memory",
            "title": "Memoria del agente",
            "description": "Lista acciones recientes del agente en el repo.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": repo_prop(),
                    "branch": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1 },
                    "verbose": { "type": "boolean" }
                }
            },
            "annotations": { "readOnlyHint": true }
        }),
    ]
}
