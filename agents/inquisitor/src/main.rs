use std::collections::HashMap;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use inquisitor::install::{init_project, register_clients, Client};
use inquisitor::mcp;
use inquisitor::operations::{self as ops, OperationResult};
use inquisitor_core::actions::{Action, Risk};
use inquisitor_core::commit::{parse_header, CommitMessage, CommitType};
use inquisitor_core::github::MergeMethod;
use inquisitor_core::memory::{recall, Source};
use inquisitor_core::validate::ValidationScope;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn help_text() -> String {
    format!(
        "inquisitor {VERSION}: agente de Git en Rust y servidor MCP.

Uso: inquisitor <comando> [opciones]

Estado y decisión
  status [--pr]                     Estado del repositorio y acciones recientes.
  decide [--intent T] [--task T]    Siguiente acción recomendada, con el motivo.
  agent [--intent T] [--task T] [--yes]
                                    Decide y ejecuta paso a paso. Pide confirmación salvo con --yes.
  memory [--limit N]                Acciones recientes del agente.

Acciones
  validate [--scope all|staged|commits]
  test [--force]
  start <tarea> [--type feat] [--carry] [--yes]
  commit -m \"<tipo>(<scope>): <descripción>\" [--body T] [--co-author \"Nombre <email>\"] [archivos...]
  ship [-m \"<tipo>: <desc>\"] [--title T] [--pr-body T] [--yes] [archivos...]
                                    Elige el carril (directo a main, PR o worktree+PR) y publica.
  push [--yes]
  pr [--title T] [--body T] [--draft] [--yes]
  comment <texto> [--yes]
  merge [--method squash|merge|rebase] [--yes]
  cleanup [--branch R] [--abandon] [--delete-remote] [--yes]

Servicios
  mcp                               Servidor MCP por stdio.

Instalación
  register [--claude] [--cursor] [--codex] [--antigravity]
                                            Registra el servidor MCP en cada cliente.
  init [--agents-md]                        Prepara el proyecto actual: regla de Cursor, AGENTS.md.

Opción común: --repo RUTA (por defecto, la carpeta actual)."
    )
}

#[derive(Default)]
struct CliArgs {
    positionals: Vec<String>,
    flags: HashMap<String, bool>,
    values: HashMap<String, String>,
}

fn parse_cli(raw: &[String]) -> Result<CliArgs, String> {
    let value_opts = [
        "repo", "intent", "task", "limit", "scope", "type", "message", "body", "title", "method",
        "branch", "co-author",
    ];
    let bool_opts = [
        "pr",
        "yes",
        "force",
        "carry",
        "draft",
        "abandon",
        "delete-remote",
        "claude",
        "cursor",
        "codex",
        "antigravity",
        "agents-md",
        "help",
    ];

    let mut out = CliArgs::default();
    let mut i = 0;
    while i < raw.len() {
        let arg = &raw[i];
        if arg == "--" {
            out.positionals.extend(raw[i + 1..].iter().cloned());
            break;
        }
        let key = match arg.as_str() {
            "-h" => Some("help"),
            "-y" => Some("yes"),
            "-m" => Some("message"),
            _ if arg.starts_with("--") => Some(&arg[2..]),
            _ => None,
        };
        if let Some(name) = key {
            if let Some((opt, val)) = name.split_once('=') {
                if value_opts.contains(&opt) {
                    out.values.insert(opt.to_string(), val.to_string());
                    i += 1;
                    continue;
                }
            }
            if bool_opts.contains(&name) {
                out.flags.insert(name.to_string(), true);
                i += 1;
                continue;
            }
            if value_opts.contains(&name) {
                let next = raw
                    .get(i + 1)
                    .ok_or_else(|| format!("Falta el valor para --{name}."))?;
                out.values.insert(name.to_string(), next.clone());
                i += 2;
                continue;
            }
            return Err(format!("Opción desconocida: {arg}. Ejecuta inquisitor --help."));
        }
        out.positionals.push(arg.clone());
        i += 1;
    }
    Ok(out)
}

impl CliArgs {
    fn flag(&self, name: &str) -> bool {
        self.flags.get(name).copied().unwrap_or(false)
    }

    fn val(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }
}

fn out(text: &str) {
    println!("{text}");
}

fn print_result(result: &OperationResult) -> i32 {
    match result.details.as_deref().filter(|d| !d.is_empty()) {
        Some(details) => out(&format!("{}\n{details}", result.summary)),
        None => out(&result.summary),
    }
    if !result.ok && !result.needs_confirmation {
        1
    } else {
        0
    }
}

fn ask(question: &str) -> bool {
    if !io::stdin().is_terminal() {
        return false;
    }
    print!("{question} (s/N) ");
    let _ = io::stdout().flush();
    let mut answer = String::new();
    if io::stdin().read_line(&mut answer).is_err() {
        return false;
    }
    let trimmed = answer.trim().to_lowercase();
    matches!(trimmed.as_str(), "s" | "si" | "sí")
}

fn ask_text(question: &str) -> String {
    if !io::stdin().is_terminal() {
        return String::new();
    }
    print!("{question} ");
    let _ = io::stdout().flush();
    let mut answer = String::new();
    let _ = io::stdin().read_line(&mut answer);
    answer.trim().to_string()
}

fn confirmed(
    yes: bool,
    mut run: impl FnMut(bool) -> Result<OperationResult, String>,
) -> Result<i32, String> {
    let first = run(yes)?;
    if !first.needs_confirmation {
        return Ok(print_result(&first));
    }
    out(first.details.as_deref().unwrap_or(""));
    if ask("¿Continuar?") {
        let second = run(true)?;
        return Ok(print_result(&second));
    }
    if io::stdin().is_terminal() {
        out("Cancelado.");
    } else {
        out("Cancelado: usa --yes para confirmar sin terminal interactiva.");
    }
    Ok(0)
}

fn parse_commit_type(raw: Option<&str>) -> Result<Option<CommitType>, String> {
    let Some(value) = raw else {
        return Ok(None);
    };
    CommitType::parse(value).map(Some).ok_or_else(|| {
        let allowed = CommitType::ALL
            .iter()
            .map(|t| t.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        format!("--type admite: {allowed}.")
    })
}

const STOP_AFTER: &[Action] = &[
    Action::SoloValidar,
    Action::UsarWorktreeExistente,
    Action::CrearWorktreeYRama,
    Action::CerrarYLimpiar,
    Action::Esperar,
];

fn agent_loop(repo: &Path, cli: &CliArgs) -> Result<i32, String> {
    let mut goal: Option<Action> = None;
    let mut previous = String::new();
    for step in 1..=6 {
        let ctx = ops::load_context(repo, Source::Cli, true)?;
        let mut decision = if step == 1 {
            ops::decide_next(&ctx, cli.val("intent"), cli.val("task"))
        } else {
            ops::decide_next(&ctx, None, None)
        };
        if goal.is_none() {
            goal = Some(decision.overridden_from.unwrap_or(decision.action));
        }
        out(&format!("\nPaso {step}\n{}", ops::format_decision(&decision)));
        let key = format!(
            "{}:{}",
            decision.action.name(),
            ctx.snapshot.state.fingerprint
        );
        if decision.action == Action::Esperar || key == previous {
            return Ok(0);
        }
        previous = key;

        if decision.action == Action::CrearWorktreeYRama && decision.task.is_none() {
            let entered = ask_text("Nombre de la tarea:");
            if entered.is_empty() {
                out("Sin nombre de tarea. Fin.");
                return Ok(0);
            }
            decision.task = Some(entered);
        }
        if decision.action.risk() != Risk::Baja
            && !cli.flag("yes")
            && !ask(&format!("¿Ejecutar {}?", decision.action.name()))
        {
            out("Cancelado.");
            return Ok(0);
        }
        let carry_changes = if decision.action == Action::CrearWorktreeYRama
            && !ctx.snapshot.state.files.is_empty()
        {
            if cli.flag("carry") {
                true
            } else {
                ask(&format!(
                    "¿Mover los {} archivos sin commit al worktree nuevo?",
                    ctx.snapshot.state.files.len()
                ))
            }
        } else {
            false
        };
        let result = ops::execute(&ctx, &decision, true, carry_changes)?;
        let code = print_result(&result);
        if !result.ok || Some(decision.action) == goal || STOP_AFTER.contains(&decision.action) {
            return Ok(code);
        }
    }
    Ok(0)
}

fn run_cli() -> Result<i32, String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let cli = parse_cli(&raw)?;
    if cli.flag("help") || cli.positionals.is_empty() {
        out(&help_text());
        return Ok(0);
    }

    let command = cli.positionals[0].as_str();
    let args = &cli.positionals[1..];
    let repo = match cli.val("repo") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_dir().map_err(|e| e.to_string())?,
    };

    match command {
        "status" => {
            let ctx = ops::load_context(&repo, Source::Cli, cli.flag("pr"))?;
            Ok(print_result(&ops::status(&ctx)))
        }
        "decide" => {
            let ctx = ops::load_context(&repo, Source::Cli, true)?;
            let decision = ops::decide_next(&ctx, cli.val("intent"), cli.val("task"));
            out(&ops::format_decision(&decision));
            Ok(0)
        }
        "agent" => agent_loop(&repo, &cli),
        "memory" => {
            let ctx = ops::load_context(&repo, Source::Cli, false)?;
            let limit = cli
                .val("limit")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(20);
            let entries = recall(Path::new(&ctx.snapshot.common_dir), None, Some(limit));
            let text = serde_json::to_string_pretty(&entries).map_err(|e| e.to_string())?;
            out(&text);
            Ok(0)
        }
        "validate" => {
            let scope = match cli.val("scope").unwrap_or("all") {
                "all" => ValidationScope::All,
                "staged" => ValidationScope::Staged,
                "commits" => ValidationScope::Commits,
                _ => return Err("--scope admite all, staged o commits.".to_string()),
            };
            let ctx = ops::load_context(&repo, Source::Cli, false)?;
            Ok(print_result(&ops::validate(&ctx, scope)?))
        }
        "test" => {
            let ctx = ops::load_context(&repo, Source::Cli, false)?;
            Ok(print_result(&ops::test(&ctx, cli.flag("force"))))
        }
        "start" => {
            let joined = args.join(" ");
            let task = if !joined.is_empty() {
                joined.as_str()
            } else {
                cli.val("task").unwrap_or("")
            };
            if task.is_empty() {
                return Err("Uso: inquisitor start <tarea>.".to_string());
            }
            let ctx = ops::load_context(&repo, Source::Cli, false)?;
            let kind = parse_commit_type(cli.val("type"))?;
            confirmed(cli.flag("yes"), |confirm| {
                Ok(ops::start(&ctx, task, kind, cli.flag("carry"), confirm))
            })
        }
        "commit" => {
            let header = cli
                .val("message")
                .and_then(parse_header)
                .ok_or_else(|| {
                    "Uso: inquisitor commit -m \"<tipo>(<scope>): <descripción>\" [archivos...]."
                        .to_string()
                })?;
            let message = CommitMessage {
                body: cli.val("body").map(str::to_string),
                ..header
            };
            let ctx = ops::load_context(&repo, Source::Cli, false)?;
            let files: Option<&[String]> = (!args.is_empty()).then_some(args);
            Ok(print_result(&ops::commit_with_co_author(
                &ctx,
                &message,
                files,
                cli.val("co-author"),
            )?))
        }
        "ship" => {
            let message = match cli.val("message") {
                Some(raw) => Some(CommitMessage {
                    body: cli.val("body").map(str::to_string),
                    ..parse_header(raw).ok_or_else(|| {
                        "Uso: inquisitor ship [-m \"<tipo>(<scope>): <descripción>\"] [archivos...].".to_string()
                    })?
                }),
                None => None,
            };
            let ctx = ops::load_context(&repo, Source::Cli, false)?;
            confirmed(cli.flag("yes"), |confirm| {
                inquisitor::ship::ship(
                    &ctx,
                    &inquisitor::ship::ShipRequest {
                        files: args,
                        message: message.as_ref(),
                        title: cli.val("title"),
                        body: cli.val("pr-body"),
                        confirm,
                    },
                )
            })
        }
        "push" => {
            let ctx = ops::load_context(&repo, Source::Cli, false)?;
            confirmed(cli.flag("yes"), |confirm| ops::push(&ctx, confirm))
        }
        "pr" => {
            let ctx = ops::load_context(&repo, Source::Cli, false)?;
            confirmed(cli.flag("yes"), |confirm| {
                ops::open_or_update_pr(
                    &ctx,
                    cli.val("title"),
                    cli.val("body"),
                    cli.flag("draft"),
                    confirm,
                )
            })
        }
        "comment" => {
            let ctx = ops::load_context(&repo, Source::Cli, false)?;
            let body = args.join(" ");
            confirmed(cli.flag("yes"), |confirm| Ok(ops::comment(&ctx, &body, confirm)))
        }
        "merge" => {
            let method = match cli.val("method").unwrap_or("squash") {
                "squash" => MergeMethod::Squash,
                "merge" => MergeMethod::Merge,
                "rebase" => MergeMethod::Rebase,
                _ => return Err("--method admite squash, merge o rebase.".to_string()),
            };
            let ctx = ops::load_context(&repo, Source::Cli, false)?;
            confirmed(cli.flag("yes"), |confirm| Ok(ops::merge(&ctx, method, confirm)))
        }
        "cleanup" => {
            let ctx = ops::load_context(&repo, Source::Cli, false)?;
            confirmed(cli.flag("yes"), |confirm| {
                ops::cleanup(
                    &ctx,
                    cli.val("branch"),
                    cli.flag("abandon"),
                    cli.flag("delete-remote"),
                    confirm,
                )
            })
        }
        "mcp" => mcp::run_stdio(),
        "register" => {
            let mut targets = Vec::new();
            if cli.flag("claude") {
                targets.push(Client::Claude);
            }
            if cli.flag("cursor") {
                targets.push(Client::Cursor);
            }
            if cli.flag("codex") {
                targets.push(Client::Codex);
            }
            if cli.flag("antigravity") {
                targets.push(Client::Antigravity);
            }
            if targets.is_empty() {
                targets = vec![
                    Client::Claude,
                    Client::Cursor,
                    Client::Codex,
                    Client::Antigravity,
                ];
            }
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let agent_dir = manifest_dir.exists().then_some(manifest_dir.as_path());
            let result = register_clients(&targets, &exe, agent_dir);
            out(&result.messages.join("\n"));
            if result.errors.is_empty() {
                Ok(0)
            } else {
                Err(result.errors.join("\n"))
            }
        }
        "init" => {
            let ctx = ops::load_context(&repo, Source::Cli, false)?;
            let messages = init_project(Path::new(&ctx.snapshot.root), cli.flag("agents-md"))?;
            out(&messages.join("\n"));
            Ok(0)
        }
        other => Err(format!(
            "Comando desconocido: {other}. Ejecuta inquisitor --help."
        )),
    }
}

fn main() -> ExitCode {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if manifest_dir.exists() {
        inquisitor::env_file::load_env_file(&manifest_dir.join(".env"));
    }
    match run_cli() {
        Ok(0) => ExitCode::SUCCESS,
        Ok(code) => ExitCode::from(code.clamp(1, 255) as u8),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
