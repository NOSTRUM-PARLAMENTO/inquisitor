//! `ship`: elige el carril de publicación con `inquisitor_core::lane` y lo ejecuta.
//! El carril se recalcula aquí en cada llamada; ningún llamador (MCP, BAML) lo puede imponer.

use std::collections::HashSet;
use std::path::Path;

use inquisitor_core::actions::Action;
use inquisitor_core::commit::{infer_commit_type, validate_commit, CommitMessage, CommitType};
use inquisitor_core::exec::{git, try_git};
use inquisitor_core::github::active_github_account;
use inquisitor_core::lane::{decide_lane, Lane, LaneInput, LanePlan};
use inquisitor_core::memory::Operation;
use inquisitor_core::validate::ValidationScope;
use serde_json::json;

use crate::operations::{
    self as ops, confirmation_needed, fail, format_limited_list, record, refresh,
    resolve_commit_message, Context, OperationResult, MAX_ITEMS_LISTED,
};
use crate::validate_io::validate_commit_with_cervantes;
use crate::worktrees::start_task;

const NOREPLY: &str = "@users.noreply.github.com";

pub struct ShipRequest<'a> {
    /// Archivos de esta publicación. Vacío: todos los archivos con cambios.
    pub files: &'a [String],
    pub message: Option<&'a CommitMessage>,
    pub title: Option<&'a str>,
    pub body: Option<&'a str>,
    pub confirm: bool,
}

fn lines(raw: &str) -> Vec<String> {
    raw.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
}

/// Rutas de los commits locales sin push de la rama protegida.
fn pending_commit_paths(ctx: &Context) -> Vec<String> {
    let state = &ctx.snapshot.state;
    if !state.on_protected_branch || state.ahead == 0 {
        return Vec::new();
    }
    let range = format!("{}..HEAD", ctx.snapshot.base_ref);
    try_git(Path::new(&ctx.snapshot.root), &["diff", "--name-only", &range])
        .map(|out| lines(&out))
        .unwrap_or_default()
}

fn selected_files(ctx: &Context, requested: &[String]) -> Result<Vec<String>, OperationResult> {
    let changed: HashSet<&str> = ctx.snapshot.state.files.iter().map(|f| f.path.as_str()).collect();
    if requested.is_empty() {
        return Ok(changed.iter().map(|p| p.to_string()).collect());
    }
    let unknown: Vec<&str> = requested
        .iter()
        .map(String::as_str)
        .filter(|f| !changed.contains(f))
        .collect();
    if unknown.is_empty() {
        Ok(requested.to_vec())
    } else {
        Err(fail(
            "Estos archivos no tienen cambios.",
            Some(format_limited_list(&unknown, Some(MAX_ITEMS_LISTED))),
        ))
    }
}

fn default_message(files: &[String], lane: Lane, ctx: &Context) -> CommitMessage {
    let kind = if lane == Lane::DirectoAMain {
        CommitType::Docs
    } else {
        let untracked = ctx.snapshot.state.files.iter().any(|f| f.untracked);
        infer_commit_type(files, untracked)
    };
    let description = match files {
        [only] => format!(
            "actualiza {}",
            Path::new(only).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        ),
        _ => format!("actualiza {} archivos", files.len()),
    };
    CommitMessage::new(kind, description.chars().take(60).collect::<String>())
}

pub fn plan(ctx: &Context, files: &[String]) -> LanePlan {
    let pending = pending_commit_paths(ctx);
    decide_lane(&LaneInput {
        state: &ctx.snapshot.state,
        files,
        pending_commit_paths: &pending,
        config: &ctx.config.publish,
    })
}

pub fn ship(ctx: &Context, req: &ShipRequest) -> Result<OperationResult, String> {
    let files = match selected_files(ctx, req.files) {
        Ok(files) => files,
        Err(result) => return Ok(result),
    };
    let lane_plan = plan(ctx, &files);
    let data = json!({ "lane": lane_plan.lane, "reason": lane_plan.reason, "files": files });
    if lane_plan.lane == Lane::Nada {
        return Ok(OperationResult {
            ok: true,
            summary: lane_plan.reason,
            details: None,
            needs_confirmation: false,
            data: Some(data),
        });
    }
    let message = req
        .message
        .cloned()
        .unwrap_or_else(|| default_message(&files, lane_plan.lane, ctx));
    let errors = validate_commit(&message);
    if !errors.is_empty() {
        return Ok(fail("El mensaje no cumple Conventional Commits.", Some(errors.join("\n"))));
    }

    if !req.confirm && !ctx.config.publish.auto_ship {
        let mut result = confirmation_needed(format!(
            "Carril {}: {}\nArchivos ({}):\n{}",
            lane_plan.lane.name(),
            lane_plan.reason,
            files.len(),
            format_limited_list(&files.iter().map(String::as_str).collect::<Vec<_>>(), Some(MAX_ITEMS_LISTED))
        ));
        result.data = Some(data);
        return Ok(result);
    }

    let mut result = match lane_plan.lane {
        Lane::DirectoAMain => direct_to_main(ctx, &files, &message)?,
        Lane::PrEnRama => commit_then_pr(ctx, &files, &message, req)?,
        Lane::WorktreeYPr => worktree_and_pr(ctx, &files, &message, req)?,
        Lane::Nada => unreachable!(),
    };
    result.summary = format!("[{}] {}", lane_plan.lane.name(), result.summary);
    if result.data.is_none() {
        result.data = Some(data);
    }
    Ok(result)
}

fn check_account(ctx: &Context) -> Option<OperationResult> {
    let expected = ctx.config.github_account.as_deref()?;
    let account = active_github_account(Path::new(&ctx.snapshot.root));
    (account.as_deref() != Some(expected)).then(|| {
        fail(
            format!(
                "La cuenta activa de gh es {}. Se espera {expected}.",
                account.as_deref().unwrap_or("desconocida")
            ),
            None,
        )
    })
}

/// Carril directo: solo documentación. Sin pruebas (no hay código), con validación y sin `--force`.
fn direct_to_main(ctx: &Context, files: &[String], message: &CommitMessage) -> Result<OperationResult, String> {
    let root = Path::new(&ctx.snapshot.root);
    let branch = ctx.snapshot.state.branch.clone().unwrap_or_default();
    if let Some(blocked) = check_account(ctx) {
        return Ok(blocked);
    }
    if ctx.snapshot.has_remote {
        let _ = git(root, &["fetch", "origin", &ctx.snapshot.state.default_branch], None);
    }
    let fresh = refresh(ctx, false)?;
    if fresh.snapshot.behind > 0 {
        return Ok(fail(
            format!(
                "{branch} va {} commit(s) por detrás de origin. Integra con `git pull --ff-only` y repite.",
                fresh.snapshot.behind
            ),
            None,
        ));
    }

    let mut hash = None;
    if !files.is_empty() {
        let selected: HashSet<&str> = files.iter().map(String::as_str).collect();
        let extra_staged: Vec<&str> = fresh
            .snapshot
            .state
            .files
            .iter()
            .filter(|f| f.staged && !selected.contains(f.path.as_str()))
            .map(|f| f.path.as_str())
            .collect();
        if !extra_staged.is_empty() {
            return Ok(fail(
                "Hay archivos en stage que no son de esta publicación. Sácalos del stage o inclúyelos.",
                Some(format_limited_list(&extra_staged, Some(MAX_ITEMS_LISTED))),
            ));
        }
        let formatted = match resolve_commit_message(&ctx.config, message, None) {
            Ok(text) => text,
            Err(error) => return Ok(fail("Coautor no válido.", Some(error))),
        };
        if let Err(details) = validate_commit_with_cervantes(root, &formatted) {
            return Ok(fail("El mensaje no cumple las reglas de Cervantes (.cervantes.toml).", Some(details)));
        }
        let mut add = vec!["add", "--"];
        add.extend(files.iter().map(String::as_str));
        git(root, &add, None).map_err(|e| e.to_string())?;
        let staged = refresh(ctx, false)?;
        let validation = ops::validate(&staged, ValidationScope::Staged)?;
        if !validation.ok {
            return Ok(fail("El commit no se creó: la validación encontró errores.", validation.details));
        }
        // `--only` con rutas: el commit lleva solo estos archivos aunque otros agentes tengan cambios.
        let mut commit = vec!["commit", "-F", "-", "--only", "--"];
        commit.extend(files.iter().map(String::as_str));
        if let Err(error) = git(root, &commit, Some(&formatted)) {
            return Ok(record(&staged, Operation::Commit, fail("git commit falló.", Some(error.to_string())), None));
        }
        let short = git(root, &["rev-parse", "--short", "HEAD"], None).map_err(|e| e.to_string())?;
        hash = Some(short.trim().to_string());
    }

    let committed = refresh(ctx, false)?;
    // El carril se recalcula con los commits ya creados: si alguno toca código, no hay push directo.
    let recheck = plan(&committed, &[]);
    if recheck.lane != Lane::DirectoAMain {
        return Ok(fail(
            format!("Push directo cancelado: {}", recheck.reason),
            Some("Publica esos commits con un PR (`ship` de nuevo los mueve a un worktree).".into()),
        ));
    }
    let validation = ops::validate(&committed, ValidationScope::Commits)?;
    if !validation.ok {
        return Ok(fail("El push no se hizo: los commits contienen errores de validación.", validation.details));
    }
    let range = format!("{}..HEAD", committed.snapshot.base_ref);
    let emails = lines(&git(root, &["log", "--format=%ae", &range], None).map_err(|e| e.to_string())?);
    let allowed = &ctx.config.publish.allowed_author_emails;
    if !allowed.is_empty() {
        let bad: Vec<&str> = emails
            .iter()
            .map(String::as_str)
            .filter(|e| !e.to_ascii_lowercase().ends_with(NOREPLY) && !allowed.iter().any(|a| a.eq_ignore_ascii_case(e)))
            .collect();
        if !bad.is_empty() {
            return Ok(fail("El push no se hizo: hay autores de commit no permitidos.", Some(bad.join("\n"))));
        }
    }
    if let Err(error) = git(root, &["push", "origin", &format!("HEAD:refs/heads/{branch}")], None) {
        return Ok(record(
            &committed,
            Operation::Push,
            fail(
                "git push a la rama principal falló (cambios remotos o rama protegida en GitHub). Sin `--force`.",
                Some(error.to_string()),
            ),
            None,
        ));
    }
    let _ = git(root, &["fetch", "origin", &branch], None);
    let pushed = refresh(ctx, false)?;
    Ok(record(
        &pushed,
        Operation::Push,
        OperationResult {
            ok: true,
            summary: format!(
                "Push directo a {branch}: {} commit(s){}.",
                emails.len(),
                hash.map(|h| format!(", último {h}")).unwrap_or_default()
            ),
            details: validation.details,
            needs_confirmation: false,
            data: None,
        },
        Some(Action::AbrirOActualizarPr),
    ))
}

fn commit_then_pr(ctx: &Context, files: &[String], message: &CommitMessage, req: &ShipRequest) -> Result<OperationResult, String> {
    let mut notes = Vec::new();
    if !files.is_empty() {
        let committed = ops::commit(ctx, message, Some(files))?;
        if !committed.ok {
            return Ok(committed);
        }
        notes.push(committed.summary);
    }
    let fresh = refresh(ctx, false)?;
    let pr = ops::open_or_update_pr(&fresh, req.title, req.body, false, true)?;
    notes.push(pr.summary.clone());
    Ok(OperationResult {
        summary: notes.join(" "),
        ..pr
    })
}

/// Mueve solo `files` a un worktree nuevo, hace commit con pruebas y abre el PR.
/// Si la rama principal tiene commits sin push, el worktree parte de `HEAD` para llevarlos.
fn worktree_and_pr(ctx: &Context, files: &[String], message: &CommitMessage, req: &ShipRequest) -> Result<OperationResult, String> {
    let state = &ctx.snapshot.state;
    let base = (state.on_protected_branch && state.ahead > 0).then_some("HEAD");
    let started = match start_task(
        &ctx.snapshot,
        &message.description,
        message.kind,
        ctx.config.worktree_root.as_deref(),
        !files.is_empty(),
        Some(files),
        base,
    ) {
        Ok(started) => started,
        Err(error) => return Ok(fail("No se pudo preparar el worktree.", Some(error))),
    };
    if started.action == Action::UsarWorktreeExistente && !files.is_empty() {
        return Ok(fail(
            format!("Ya existe el worktree {} ({}). No muevo archivos a un worktree con otra tarea.", started.path, started.branch),
            Some("Pasa otro mensaje de commit (otra descripción) o publica desde ese worktree.".into()),
        ));
    }
    let task_ctx = ops::load_context(Path::new(&started.path), ctx.source, false)?;
    let mut result = commit_then_pr(&task_ctx, files, message, req)?;
    result.summary = format!("Worktree {} ({}). {}", started.path, started.branch, result.summary);
    if !result.ok {
        result.details = Some(format!(
            "Los archivos ya están en {}. Corrige allí y repite `ship` con `repo` en esa ruta.\n{}",
            started.path,
            result.details.unwrap_or_default()
        ));
    }
    Ok(result)
}
