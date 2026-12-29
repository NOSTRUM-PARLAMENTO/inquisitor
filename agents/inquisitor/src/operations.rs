use std::collections::HashSet;
use std::path::Path;

use inquisitor_core::actions::{Action, Risk};
use inquisitor_core::commit::{
    append_co_author, format_commit, parse_co_author_spec, validate_commit, CommitMessage,
    CommitType,
};
use inquisitor_core::config::{load_config, AgentConfig, CoAuthorMode, DeciderMode};
use inquisitor_core::decision::{
    decide_by_rules, enforce_policy, propose_commit, Decision, DecisionInput, DecisionSource,
};
use inquisitor_core::exec::{git, try_git};
use inquisitor_core::github::{
    active_github_account, comment_pr, create_pr, edit_pr, merge_pr, read_pr, MergeMethod,
};
use inquisitor_core::memory::{
    recall, remember, tests_passed_for, NewMemoryEntry, Operation, Source,
};
use inquisitor_core::repo::{
    find_repo_root, format_state, read_repo_state, same_path, Checks, PrState, RepoSnapshot,
};
use inquisitor_core::stacks::{format_test_run, run_tests, test_commands, TestStatus};
use inquisitor_core::validate::{format_findings, ValidationScope};
use inquisitor_core::worktree::find_worktree_for_task;
use serde::Serialize;
use serde_json::{json, Value};

use crate::validate_io::{validate_changes, validate_commit_with_cervantes};
use crate::worktrees::{cleanup_branch, start_task};

pub struct Context {
    pub config: AgentConfig,
    pub snapshot: RepoSnapshot,
    pub source: Source,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct OperationResult {
    pub ok: bool,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    /// `true`: la operación no se ejecutó. Repite la llamada con `confirm: true` tras la aprobación del usuario.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_confirmation: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

pub fn load_context(cwd: &Path, source: Source, include_pr: bool) -> Result<Context, String> {
    let root = find_repo_root(cwd)?;
    let common_dir_raw = git(
        &root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        None,
    )
    .map_err(|e| e.to_string())?;
    let common_dir = Path::new(common_dir_raw.trim());
    let main_parent = common_dir.parent().unwrap_or(common_dir);
    let config = load_config(&[root.as_path(), main_parent])?;
    let snapshot = read_repo_state(&root, &config, include_pr)?;
    Ok(Context {
        config,
        snapshot,
        source,
    })
}

pub(crate) fn refresh(ctx: &Context, include_pr: bool) -> Result<Context, String> {
    let snapshot = read_repo_state(Path::new(&ctx.snapshot.root), &ctx.config, include_pr)?;
    Ok(Context {
        config: ctx.config.clone(),
        snapshot,
        source: ctx.source,
    })
}

pub(crate) fn record(
    ctx: &Context,
    operation: Operation,
    result: OperationResult,
    action: Option<Action>,
) -> OperationResult {
    let _ = remember(
        Path::new(&ctx.snapshot.common_dir),
        NewMemoryEntry {
            operation,
            action,
            branch: ctx.snapshot.state.branch.clone(),
            fingerprint: ctx.snapshot.state.fingerprint.clone(),
            ok: result.ok,
            summary: result.summary.clone(),
            source: ctx.source,
        },
    );
    result
}

pub(crate) fn fail(summary: impl Into<String>, details: Option<String>) -> OperationResult {
    OperationResult {
        ok: false,
        summary: summary.into(),
        details,
        needs_confirmation: false,
        data: None,
    }
}

pub(crate) fn confirmation_needed(plan: String) -> OperationResult {
    OperationResult {
        ok: false,
        needs_confirmation: true,
        summary: "Esta acción necesita confirmación. Muestra el plan al usuario y repite la llamada con `confirm: true`."
            .to_string(),
        details: Some(plan),
        data: None,
    }
}

fn feature_branch_guard(snapshot: &RepoSnapshot) -> Option<OperationResult> {
    let state = &snapshot.state;
    let Some(branch) = &state.branch else {
        return Some(fail("HEAD está desacoplado. Cambia a una rama antes.", None));
    };
    if state.on_protected_branch {
        return Some(fail(
            format!("{branch} es una rama protegida. Crea una rama con `start`."),
            None,
        ));
    }
    None
}

pub const MAX_ITEMS_LISTED: usize = 20;

pub(crate) fn format_limited_list(items: &[&str], limit: Option<usize>) -> String {
    let total = items.len();
    let cap = limit.unwrap_or(total);
    let mut lines: Vec<String> = items.iter().take(cap).map(|item| (*item).to_string()).collect();
    if total > cap {
        lines.push(format!("... (total: {total}, omitidos: {})", total - cap));
    }
    lines.join("\n")
}

pub fn status(ctx: &Context) -> OperationResult {
    status_with_options(ctx, false)
}

pub fn status_with_options(ctx: &Context, verbose: bool) -> OperationResult {
    let recent_entries = recall(Path::new(&ctx.snapshot.common_dir), None, Some(5));
    let recent = recent_entries
        .iter()
        .map(|entry| {
            let op = serde_json::to_value(entry.operation)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            let action_part = entry
                .action
                .map(|a| format!(" {}", a.name()))
                .unwrap_or_default();
            format!(
                "- {} {}{} ({}): {}",
                entry.at,
                op,
                action_part,
                if entry.ok { "ok" } else { "error" },
                entry.summary
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let recent_text = if recent.is_empty() {
        "- ninguna".to_string()
    } else {
        recent
    };

    let files_section = if ctx.snapshot.state.files.is_empty() {
        String::new()
    } else {
        let paths: Vec<&str> = ctx
            .snapshot
            .state
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect();
        let limit = if verbose { None } else { Some(MAX_ITEMS_LISTED) };
        format!("\n\nRutas:\n{}", format_limited_list(&paths, limit))
    };

    OperationResult {
        ok: true,
        summary: format!(
            "{} en {}.",
            ctx.snapshot.repo_name,
            ctx.snapshot.state.branch_label()
        ),
        details: Some(format!(
            "{}{files_section}\n\nAcciones recientes:\n{recent_text}",
            format_state(&ctx.snapshot)
        )),
        needs_confirmation: false,
        data: serde_json::to_value(&ctx.snapshot).ok().map(|v| json!({ "state": v })),
    }
}

pub fn decide_next(ctx: &Context, intent: Option<&str>, task: Option<&str>) -> Decision {
    let common_dir = Path::new(&ctx.snapshot.common_dir);
    let recent: Vec<_> = recall(common_dir, None, Some(100))
        .into_iter()
        .filter(|entry| entry.operation != Operation::Decidir)
        .take(10)
        .collect();
    let tests_passed = tests_passed_for(common_dir, &ctx.snapshot.state.fingerprint);
    let has_tests = !test_commands(
        Path::new(&ctx.snapshot.root),
        ctx.config.tests.as_deref(),
    )
    .is_empty();

    let input = DecisionInput {
        state: &ctx.snapshot.state,
        intent,
        task,
        recent: &recent,
        tests_passed,
        has_tests,
    };

    let mut proposal = decide_by_rules(&input);
    if ctx.config.decider == DeciderMode::Baml {
        proposal.reason = format!(
            "{} El decisor BAML a pedido aún no está habilitado en Rust; se usaron reglas.",
            proposal.reason
        );
    }
    let decision = enforce_policy(proposal, &input);

    let _ = remember(
        common_dir,
        NewMemoryEntry {
            operation: Operation::Decidir,
            action: Some(decision.action),
            branch: ctx.snapshot.state.branch.clone(),
            fingerprint: ctx.snapshot.state.fingerprint.clone(),
            ok: true,
            summary: decision.reason.clone(),
            source: ctx.source,
        },
    );
    decision
}

pub fn format_decision(decision: &Decision) -> String {
    let risk = match decision.action.risk() {
        Risk::Baja => "baja",
        Risk::Media => "media",
        Risk::Alta => "alta",
    };
    let source = match decision.source {
        DecisionSource::Baml => "baml",
        DecisionSource::Reglas => "reglas",
    };

    let mut lines = vec![
        format!(
            "Acción: {} (riesgo {risk}, origen {source})",
            decision.action.name()
        ),
        format!("Motivo: {}", decision.reason),
    ];
    if let Some(overridden) = decision.overridden_from {
        lines.push(format!(
            "La política sustituyó la propuesta {}.",
            overridden.name()
        ));
    }
    if let Some(task) = &decision.task {
        lines.push(format!("Tarea: {task}"));
    }
    if let Some(commit) = &decision.commit {
        let header = format_commit(commit)
            .lines()
            .next()
            .unwrap_or("")
            .to_string();
        lines.push(format!("Commit propuesto: {header}"));
    }
    lines.join("\n")
}

pub fn validate(ctx: &Context, scope: ValidationScope) -> Result<OperationResult, String> {
    let report = validate_changes(
        Path::new(&ctx.snapshot.root),
        scope,
        ctx.config.max_file_size_mb,
        ctx.snapshot.head.is_some(),
        Some(&ctx.snapshot.base_ref),
    )?;
    let result = OperationResult {
        ok: report.ok,
        summary: if report.ok {
            "La validación no encontró errores.".to_string()
        } else {
            "La validación encontró errores.".to_string()
        },
        details: Some(format_findings(&report)),
        needs_confirmation: false,
        data: serde_json::to_value(&report)
            .ok()
            .map(|v| json!({ "report": v })),
    };
    Ok(record(ctx, Operation::Validar, result, None))
}

pub fn test(ctx: &Context, force: bool) -> OperationResult {
    let common_dir = Path::new(&ctx.snapshot.common_dir);
    if !force && tests_passed_for(common_dir, &ctx.snapshot.state.fingerprint) {
        return OperationResult {
            ok: true,
            summary:
                "Las pruebas ya pasaron con este estado exacto del árbol de trabajo. No se repiten."
                    .to_string(),
            details: None,
            needs_confirmation: false,
            data: None,
        };
    }

    let root = Path::new(&ctx.snapshot.root);
    let commands = test_commands(root, ctx.config.tests.as_deref());
    let run = run_tests(root, &commands, ctx.config.test_timeout_ms);

    let failed_output: String = run
        .results
        .iter()
        .filter(|r| matches!(r.status, TestStatus::Fallo | TestStatus::NoDisponible))
        .map(|r| format!("\n### {}\n{}", r.name, r.output_tail))
        .collect::<Vec<_>>()
        .join("\n");
    let passed = run
        .results
        .iter()
        .filter(|r| r.status == TestStatus::Ok)
        .count();
    let total = run.results.len();

    let result = OperationResult {
        ok: run.ok,
        summary: if run.ok {
            format!("{passed} de {total} comandos de prueba pasan.")
        } else {
            format!("{} de {total} comandos de prueba fallan.", total - passed)
        },
        details: Some(format!("{}{failed_output}", format_test_run(&run))),
        needs_confirmation: false,
        data: serde_json::to_value(&run).ok().map(|v| json!({ "run": v })),
    };
    record(ctx, Operation::Pruebas, result, None)
}

pub fn start(
    ctx: &Context,
    task: &str,
    commit_type: Option<CommitType>,
    carry_changes: bool,
    confirm: bool,
) -> OperationResult {
    let existing = find_worktree_for_task(&ctx.snapshot.state.worktrees, task);
    if carry_changes && existing.is_none() && !ctx.snapshot.state.files.is_empty() && !confirm {
        let paths: Vec<&str> = ctx
            .snapshot
            .state
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect();
        let plan = format!(
            "Mover {} ruta(s) sin commit desde {} al nuevo worktree de \"{task}\" mediante stash por SHA:\n{}",
            paths.len(),
            ctx.snapshot.root,
            format_limited_list(&paths, Some(MAX_ITEMS_LISTED))
        );
        return confirmation_needed(plan);
    }
    match start_task(
        &ctx.snapshot,
        task,
        commit_type.unwrap_or(CommitType::Feat),
        ctx.config.worktree_root.as_deref(),
        carry_changes,
        None,
        None,
    ) {
        Ok(started) => {
            let verb = if started.action == Action::CrearWorktreeYRama {
                "Creé"
            } else {
                "Ya existe"
            };
            let mut detail_parts = Vec::new();
            if started.carried_changes {
                detail_parts.push("Los cambios sin commit se movieron al worktree nuevo.".to_string());
            } else if carry_changes && !ctx.snapshot.state.files.is_empty() {
                detail_parts.push(format!(
                    "El worktree ya existía: los cambios sin commit no se movieron y siguen en {}.",
                    ctx.snapshot.root
                ));
            }
            detail_parts.extend(started.warnings.iter().cloned());
            let details = (!detail_parts.is_empty()).then(|| detail_parts.join("\n"));
            let result = OperationResult {
                ok: true,
                summary: format!(
                    "{verb} el worktree {} con la rama {}.",
                    started.path, started.branch
                ),
                details,
                needs_confirmation: false,
                data: serde_json::to_value(&started).ok(),
            };
            record(ctx, Operation::CrearWorktree, result, Some(started.action))
        }
        Err(error) => record(
            ctx,
            Operation::CrearWorktree,
            fail("No se pudo preparar el worktree.", Some(error)),
            None,
        ),
    }
}

pub(crate) fn resolve_commit_message(
    config: &AgentConfig,
    message: &CommitMessage,
    explicit_co_author: Option<&str>,
) -> Result<String, String> {
    let base = format_commit(message);
    let allowed_domains: &[String] = config
        .co_author
        .as_ref()
        .map(|c| c.allowed_domains.as_slice())
        .unwrap_or(&[]);

    if let Some(raw) = explicit_co_author {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("off")
            || trimmed.eq_ignore_ascii_case("none")
        {
            return Ok(base);
        }
        let (name, email) = parse_co_author_spec(trimmed)?;
        return append_co_author(&base, &name, &email, allowed_domains);
    }

    if let Some(co) = &config.co_author {
        if co.mode == CoAuthorMode::Explicit {
            return append_co_author(&base, &co.name, &co.email, &co.allowed_domains);
        }
    }

    Ok(base)
}

pub fn commit(
    ctx: &Context,
    message: &CommitMessage,
    files: Option<&[String]>,
) -> Result<OperationResult, String> {
    commit_with_co_author(ctx, message, files, None)
}

pub fn commit_with_co_author(
    ctx: &Context,
    message: &CommitMessage,
    files: Option<&[String]>,
    co_author: Option<&str>,
) -> Result<OperationResult, String> {
    if let Some(guard) = feature_branch_guard(&ctx.snapshot) {
        return Ok(guard);
    }
    let message_errors = validate_commit(message);
    if !message_errors.is_empty() {
        return Ok(fail(
            "El mensaje no cumple Conventional Commits.",
            Some(message_errors.join("\n")),
        ));
    }
    let formatted = match resolve_commit_message(&ctx.config, message, co_author) {
        Ok(text) => text,
        Err(error) => return Ok(fail("Coautor no válido.", Some(error))),
    };

    let state = &ctx.snapshot.state;
    let changed: HashSet<&str> = state.files.iter().map(|f| f.path.as_str()).collect();
    let root = Path::new(&ctx.snapshot.root);
    if let Err(details) = validate_commit_with_cervantes(root, &formatted) {
        return Ok(fail(
            "El mensaje no cumple las reglas de Cervantes (.cervantes.toml).",
            Some(details),
        ));
    }

    if let Some(requested) = files.filter(|list| !list.is_empty()) {
        let requested_set: HashSet<&str> = requested.iter().map(String::as_str).collect();
        let extra_staged: Vec<&str> = state
            .files
            .iter()
            .filter(|f| f.staged && !requested_set.contains(f.path.as_str()))
            .map(|f| f.path.as_str())
            .collect();
        if !extra_staged.is_empty() {
            return Ok(fail(
                "Hay archivos en stage que no están en `files`. Inclúyelos o sácalos del stage antes de commitear.",
                Some(format_limited_list(&extra_staged, Some(MAX_ITEMS_LISTED))),
            ));
        }
        let unknown: Vec<&str> = requested
            .iter()
            .map(String::as_str)
            .filter(|f| !changed.contains(f))
            .collect();
        if !unknown.is_empty() {
            return Ok(fail(
                "Estos archivos no tienen cambios.",
                Some(format_limited_list(&unknown, Some(MAX_ITEMS_LISTED))),
            ));
        }
        // Añade solo los archivos nombrados. Nunca `git add -A`.
        let mut add_args = vec!["add", "--"];
        add_args.extend(requested.iter().map(String::as_str));
        git(root, &add_args, None).map_err(|e| e.to_string())?;
    } else if !state.files.iter().any(|f| f.staged) {
        let all_changed: Vec<&str> = state.files.iter().map(|f| f.path.as_str()).collect();
        return Ok(fail(
            "No hay archivos en stage. Indica los archivos del commit.",
            Some(format_limited_list(&all_changed, Some(MAX_ITEMS_LISTED))),
        ));
    }

    let staged = refresh(ctx, false)?;
    let dirty_outside_stage: Vec<&str> = staged
        .snapshot
        .state
        .files
        .iter()
        .filter(|f| f.unstaged || f.untracked)
        .map(|f| f.path.as_str())
        .collect();
    if !dirty_outside_stage.is_empty() {
        return Ok(fail(
            "Commit parcial rechazado: hay cambios fuera del stage en el árbol de trabajo (las pruebas deben validar exactamente el commit).",
            Some(format_limited_list(
                &dirty_outside_stage,
                Some(MAX_ITEMS_LISTED),
            )),
        ));
    }
    let validation = validate(&staged, ValidationScope::Staged)?;
    if !validation.ok {
        return Ok(fail(
            "El commit no se creó: la validación encontró errores.",
            validation.details,
        ));
    }
    let tests = test(&staged, false);
    if !tests.ok {
        return Ok(fail(
            "El commit no se creó: las pruebas fallan.",
            tests.details,
        ));
    }

    if let Err(error) = git(root, &["commit", "-F", "-"], Some(&formatted)) {
        return Ok(record(
            &staged,
            Operation::Commit,
            fail("git commit falló.", Some(error.to_string())),
            None,
        ));
    }

    let hash = git(root, &["rev-parse", "--short", "HEAD"], None)
        .map_err(|e| e.to_string())?
        .trim()
        .to_string();
    let committed = refresh(ctx, false)?;
    // Registra las pruebas para la huella por contenido tras cada commit (incluidos parciales).
    let _ = remember(
        Path::new(&ctx.snapshot.common_dir),
        NewMemoryEntry {
            operation: Operation::Pruebas,
            action: None,
            branch: committed.snapshot.state.branch.clone(),
            fingerprint: committed.snapshot.state.fingerprint.clone(),
            ok: true,
            summary: format!("Heredado del commit {hash}."),
            source: ctx.source,
        },
    );

    let header = formatted.lines().next().unwrap_or("");
    let details = [validation.details, Some(tests.summary)]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");

    let result = OperationResult {
        ok: true,
        summary: format!(
            "Commit {hash} en {}: {header}",
            ctx.snapshot.state.branch_label()
        ),
        details: (!details.is_empty()).then_some(details),
        needs_confirmation: false,
        data: Some(json!({ "hash": hash })),
    };
    Ok(record(
        &committed,
        Operation::Commit,
        result,
        Some(Action::HacerCommit),
    ))
}

#[derive(Clone, Debug)]
pub struct BatchCommit {
    pub files: Vec<String>,
    pub message: CommitMessage,
}

pub fn commit_batch(ctx: &Context, commits: &[BatchCommit]) -> Result<OperationResult, String> {
    commit_batch_with_co_author(ctx, commits, None)
}

pub fn commit_batch_with_co_author(
    ctx: &Context,
    commits: &[BatchCommit],
    co_author: Option<&str>,
) -> Result<OperationResult, String> {
    if commits.is_empty() {
        return Ok(fail("El lote de commits está vacío.", None));
    }
    if let Some(guard) = feature_branch_guard(&ctx.snapshot) {
        return Ok(guard);
    }

    let common_dir = Path::new(&ctx.snapshot.common_dir);
    let root = Path::new(&ctx.snapshot.root);
    let policy_input = DecisionInput {
        state: &ctx.snapshot.state,
        intent: None,
        task: None,
        recent: &[],
        tests_passed: tests_passed_for(common_dir, &ctx.snapshot.state.fingerprint),
        has_tests: !test_commands(root, ctx.config.tests.as_deref()).is_empty(),
    };

    let mut formatted_messages: Vec<String> = Vec::with_capacity(commits.len());
    for (index, group) in commits.iter().enumerate() {
        let enforced = enforce_policy(
            Decision {
                action: Action::HacerCommit,
                reason: "Lote de commits.".to_string(),
                task: None,
                commit: Some(group.message.clone()),
                source: DecisionSource::Reglas,
                overridden_from: None,
            },
            &policy_input,
        );
        if enforced.action != Action::HacerCommit {
            return Ok(fail(
                format!(
                    "Lote rechazado por política en commit {} de {}: {}",
                    index + 1,
                    commits.len(),
                    enforced.reason
                ),
                None,
            ));
        }

        let message_errors = validate_commit(&group.message);
        if !message_errors.is_empty() {
            return Ok(fail(
                format!(
                    "El mensaje del commit {} de {} no cumple Conventional Commits.",
                    index + 1,
                    commits.len()
                ),
                Some(message_errors.join("\n")),
            ));
        }
        let formatted = match resolve_commit_message(&ctx.config, &group.message, co_author) {
            Ok(text) => text,
            Err(error) => {
                return Ok(fail(
                    format!(
                        "Coautor no válido en commit {} de {}.",
                        index + 1,
                        commits.len()
                    ),
                    Some(error),
                ));
            }
        };
        if let Err(details) = validate_commit_with_cervantes(root, &formatted) {
            return Ok(fail(
                format!(
                    "El mensaje del commit {} de {} no cumple las reglas de Cervantes.",
                    index + 1,
                    commits.len()
                ),
                Some(details),
            ));
        }
        if group.files.is_empty() {
            return Ok(fail(
                format!(
                    "El commit {} de {} no especifica archivos explícitos.",
                    index + 1,
                    commits.len()
                ),
                None,
            ));
        }
        formatted_messages.push(formatted);
    }

    // Limpia el índice antes del lote para evitar que entren archivos pre-stageados ajenos.
    git(root, &["reset", "-q"], None).map_err(|e| e.to_string())?;

    let pre_batch = refresh(ctx, false)?;
    let tests = test(&pre_batch, false);
    if !tests.ok {
        return Ok(fail(
            "El lote no se creó: las pruebas fallan.",
            tests.details,
        ));
    }

    let mut created: Vec<String> = Vec::with_capacity(commits.len());
    let mut hashes: Vec<String> = Vec::with_capacity(commits.len());
    let mut last_ctx = pre_batch;

    for (index, group) in commits.iter().enumerate() {
        let current = refresh(&last_ctx, false)?;
        let changed: HashSet<&str> = current
            .snapshot
            .state
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect();
        let unknown: Vec<&str> = group
            .files
            .iter()
            .map(String::as_str)
            .filter(|f| !changed.contains(f))
            .collect();
        if !unknown.is_empty() {
            return Ok(fail(
                format!(
                    "Lote detenido en commit {} de {}: estos archivos no tienen cambios.",
                    index + 1,
                    commits.len()
                ),
                Some(format_limited_list(&unknown, Some(MAX_ITEMS_LISTED))),
            ));
        }

        // Añade solo los archivos nombrados del grupo. Nunca `git add -A`.
        let mut add_args = vec!["add", "--"];
        add_args.extend(group.files.iter().map(String::as_str));
        git(root, &add_args, None).map_err(|e| e.to_string())?;

        let staged = refresh(&current, false)?;
        let validation = validate(&staged, ValidationScope::Staged)?;
        if !validation.ok {
            let _ = git(root, &["reset", "-q"], None);
            return Ok(fail(
                format!(
                    "Lote detenido en commit {} de {}: la validación encontró errores.",
                    index + 1,
                    commits.len()
                ),
                validation.details,
            ));
        }

        let formatted = &formatted_messages[index];
        if let Err(error) = git(root, &["commit", "-F", "-"], Some(formatted)) {
            let _ = git(root, &["reset", "-q"], None);
            return Ok(record(
                &staged,
                Operation::Commit,
                fail(
                    format!(
                        "Lote detenido en commit {} de {}: git commit falló.",
                        index + 1,
                        commits.len()
                    ),
                    Some(error.to_string()),
                ),
                None,
            ));
        }

        let hash = git(root, &["rev-parse", "--short", "HEAD"], None)
            .map_err(|e| e.to_string())?
            .trim()
            .to_string();
        let committed = refresh(&staged, false)?;
        let _ = remember(
            common_dir,
            NewMemoryEntry {
                operation: Operation::Pruebas,
                action: None,
                branch: committed.snapshot.state.branch.clone(),
                fingerprint: committed.snapshot.state.fingerprint.clone(),
                ok: true,
                summary: format!("Heredado del commit {hash}."),
                source: ctx.source,
            },
        );
        let header = formatted.lines().next().unwrap_or("");
        created.push(format!("- {hash}: {header}"));
        hashes.push(hash);
        last_ctx = committed;
    }

    let details_lines = [created.join("\n"), tests.summary]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");

    let result = OperationResult {
        ok: true,
        summary: format!(
            "{} commits creados en {}.",
            hashes.len(),
            last_ctx.snapshot.state.branch_label()
        ),
        details: (!details_lines.is_empty()).then_some(details_lines),
        needs_confirmation: false,
        data: Some(json!({ "hashes": hashes })),
    };
    Ok(record(
        &last_ctx,
        Operation::Commit,
        result,
        Some(Action::HacerCommit),
    ))
}

pub fn push(ctx: &Context, confirm: bool) -> Result<OperationResult, String> {
    if let Some(guard) = feature_branch_guard(&ctx.snapshot) {
        return Ok(guard);
    }
    let state = &ctx.snapshot.state;
    if !state.files.is_empty() {
        return Ok(fail(
            format!(
                "Hay {} archivos sin commit. Haz commit o descártalos antes del push.",
                state.files.len()
            ),
            None,
        ));
    }
    if !ctx.snapshot.has_remote {
        return Ok(fail("El repositorio no tiene el remoto `origin`.", None));
    }
    let branch = state.branch.as_deref().unwrap_or("");
    let count = if state.ahead > 0 {
        state.ahead
    } else {
        state.commits_ahead_of_default
    };
    if !confirm {
        return Ok(confirmation_needed(format!(
            "Push de {branch} a origin ({count} commits)."
        )));
    }

    let root = Path::new(&ctx.snapshot.root);
    if let Some(expected_account) = &ctx.config.github_account {
        let account = active_github_account(root);
        if account.as_deref() != Some(expected_account.as_str()) {
            return Ok(fail(
                format!(
                    "La cuenta activa de gh es {}. Se espera {expected_account}.",
                    account.as_deref().unwrap_or("desconocida")
                ),
                None,
            ));
        }
    }

    let validation = validate(ctx, ValidationScope::Commits)?;
    if !validation.ok {
        return Ok(fail(
            "El push no se hizo: los commits contienen errores de validación.",
            validation.details,
        ));
    }
    let tests = test(ctx, false);
    if !tests.ok {
        return Ok(fail(
            "El push no se hizo: las pruebas fallan.",
            tests.details,
        ));
    }

    // Sin `--force`: si el remoto tiene commits nuevos, git rechaza el push y la persona decide.
    if let Err(error) = git(root, &["push", "-u", "origin", branch], None) {
        return Ok(record(
            ctx,
            Operation::Push,
            fail(
                "git push falló. Si el remoto tiene commits nuevos, integra esos cambios y repite.",
                Some(error.to_string()),
            ),
            None,
        ));
    }

    Ok(record(
        ctx,
        Operation::Push,
        OperationResult {
            ok: true,
            summary: format!("Push de {branch} a origin."),
            details: Some(tests.summary),
            needs_confirmation: false,
            data: None,
        },
        None,
    ))
}

fn default_pr_content(snapshot: &RepoSnapshot) -> Result<(String, String), String> {
    let range = format!("{}..HEAD", snapshot.base_ref);
    let log_out = git(
        Path::new(&snapshot.root),
        &["log", &range, "--format=%s"],
        None,
    )
    .map_err(|e| e.to_string())?;
    let subjects: Vec<&str> = log_out
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let title = if subjects.len() == 1 {
        subjects[0].to_string()
    } else {
        snapshot.state.branch_label().to_string()
    };
    let mut body_lines = vec!["## Changes".to_string(), String::new()];
    for subject in subjects {
        body_lines.push(format!("- {subject}"));
    }
    body_lines.push(String::new());
    body_lines.push("## Verification".to_string());
    body_lines.push(String::new());
    body_lines.push(
        "- El agente validó los commits y ejecutó las pruebas antes del push.".to_string(),
    );
    Ok((title, body_lines.join("\n")))
}

pub fn open_or_update_pr(
    ctx: &Context,
    title: Option<&str>,
    body: Option<&str>,
    draft: bool,
    confirm: bool,
) -> Result<OperationResult, String> {
    if let Some(guard) = feature_branch_guard(&ctx.snapshot) {
        return Ok(guard);
    }
    let branch = ctx.snapshot.state.branch.as_deref().unwrap_or("");
    if !confirm {
        return Ok(confirmation_needed(format!(
            "Push de {branch} y creación o actualización de su pull request."
        )));
    }

    if ctx.snapshot.state.ahead > 0 || ctx.snapshot.state.upstream.is_none() {
        let pushed = push(ctx, true)?;
        if !pushed.ok {
            return Ok(pushed);
        }
    }

    let refreshed = refresh(ctx, false)?;
    let root = Path::new(&refreshed.snapshot.root);
    let head = refreshed.snapshot.state.branch.as_deref().unwrap_or("");

    if let Some(existing) = read_pr(root, head) {
        if existing.state == PrState::Open {
            return match edit_pr(root, existing.number, title, body) {
                Ok(()) => Ok(record(
                    ctx,
                    Operation::Pr,
                    OperationResult {
                        ok: true,
                        summary: format!("PR #{} actualizado: {}", existing.number, existing.url),
                        details: None,
                        needs_confirmation: false,
                        data: Some(json!({ "url": existing.url })),
                    },
                    None,
                )),
                Err(error) => Ok(record(
                    ctx,
                    Operation::Pr,
                    fail(
                        "gh no pudo crear o actualizar el PR.",
                        Some(error.to_string()),
                    ),
                    None,
                )),
            };
        }
    }

    let (default_title, default_body) = default_pr_content(&refreshed.snapshot)?;
    let pr_title = title.unwrap_or(&default_title);
    let pr_body = body.unwrap_or(&default_body);

    match create_pr(
        root,
        &refreshed.snapshot.state.default_branch,
        head,
        pr_title,
        pr_body,
        draft,
    ) {
        Ok(url) => Ok(record(
            ctx,
            Operation::Pr,
            OperationResult {
                ok: true,
                summary: format!("PR creado: {url}"),
                details: None,
                needs_confirmation: false,
                data: Some(json!({ "url": url })),
            },
            Some(Action::AbrirOActualizarPr),
        )),
        Err(error) => Ok(record(
            ctx,
            Operation::Pr,
            fail(
                "gh no pudo crear o actualizar el PR.",
                Some(error.to_string()),
            ),
            None,
        )),
    }
}

pub fn comment(ctx: &Context, body: &str, confirm: bool) -> OperationResult {
    let Some(branch) = ctx.snapshot.state.branch.as_deref() else {
        return fail("HEAD está desacoplado.", None);
    };
    if !confirm {
        return confirmation_needed(format!("Comentario público en el PR de {branch}:\n\n{body}"));
    }
    match comment_pr(Path::new(&ctx.snapshot.root), branch, body) {
        Ok(()) => record(
            ctx,
            Operation::PrComentario,
            OperationResult {
                ok: true,
                summary: format!("Comentario publicado en el PR de {branch}."),
                details: None,
                needs_confirmation: false,
                data: None,
            },
            None,
        ),
        Err(error) => record(
            ctx,
            Operation::PrComentario,
            fail("gh no pudo publicar el comentario.", Some(error.to_string())),
            None,
        ),
    }
}

pub fn merge(ctx: &Context, method: MergeMethod, confirm: bool) -> OperationResult {
    if let Some(guard) = feature_branch_guard(&ctx.snapshot) {
        return guard;
    }
    let branch = ctx.snapshot.state.branch.as_deref().unwrap_or("");
    let root = Path::new(&ctx.snapshot.root);
    let Some(pr) = read_pr(root, branch).filter(|p| p.state == PrState::Open) else {
        return fail(format!("{branch} no tiene un PR abierto."), None);
    };
    if pr.is_draft {
        return fail(format!("El PR #{} es un borrador.", pr.number), None);
    }
    if matches!(pr.checks, Checks::Failure | Checks::Pending) {
        return fail(
            format!(
                "Los checks del PR #{} están en {}.",
                pr.number,
                pr.checks.as_str()
            ),
            None,
        );
    }
    if pr.review_decision.as_deref() == Some("CHANGES_REQUESTED") {
        return fail(
            format!(
                "El PR #{} tiene cambios solicitados en la review.",
                pr.number
            ),
            None,
        );
    }

    let method_name = match method {
        MergeMethod::Squash => "squash",
        MergeMethod::Merge => "merge",
        MergeMethod::Rebase => "rebase",
    };
    if !confirm {
        return confirmation_needed(format!(
            "Merge ({method_name}) del PR #{} \"{}\" en {}.\nDespués elimina el worktree, la rama local {branch} y origin/{branch}.",
            pr.number, pr.title, pr.base_ref_name
        ));
    }

    match merge_pr(root, pr.number, method) {
        Ok(()) => {
            let merged = record(
                ctx,
                Operation::PrMerge,
                OperationResult {
                    ok: true,
                    summary: format!("PR #{} mergeado con {method_name}.", pr.number),
                    details: None,
                    needs_confirmation: false,
                    data: Some(json!({ "url": pr.url })),
                },
                None,
            );
            let cleanup = cleanup_after_merge(ctx, branch);
            OperationResult {
                summary: format!("{} {}", merged.summary, cleanup.summary),
                details: cleanup.details,
                data: Some(json!({ "url": pr.url, "cleanup": cleanup.data })),
                ..merged
            }
        }
        Err(error) => record(
            ctx,
            Operation::PrMerge,
            fail(
                format!("gh no pudo mergear el PR #{}.", pr.number),
                Some(error.to_string()),
            ),
            None,
        ),
    }
}

/// Ruta del worktree de `branch` si tiene cambios sin commit.
fn dirty_worktree(snapshot: &RepoSnapshot, branch: &str) -> Result<Option<String>, String> {
    let Some(wt) = snapshot
        .state
        .worktrees
        .iter()
        .find(|w| w.branch.as_deref() == Some(branch))
    else {
        return Ok(None);
    };
    let dirty =
        git(Path::new(&wt.path), &["status", "--porcelain"], None).map_err(|e| e.to_string())?;
    Ok((!dirty.trim().is_empty()).then(|| wt.path.clone()))
}

/// Tras un merge correcto borra worktree, rama local y rama remota para no acumular ramas.
/// No toca un worktree con cambios sin commit: lo informa y deja el cierre a `cleanup`.
fn cleanup_after_merge(ctx: &Context, branch: &str) -> OperationResult {
    let pending = |reason: String| {
        fail(
            format!("No limpié {branch}: {reason} Ciérrala con `cleanup` cuando puedas."),
            None,
        )
    };
    match dirty_worktree(&ctx.snapshot, branch) {
        Ok(Some(path)) => return pending(format!("el worktree {path} tiene cambios sin commit.")),
        Err(error) => return pending(error),
        Ok(None) => {}
    }
    match cleanup_branch(&ctx.snapshot, branch, true, true) {
        Ok(result) => {
            let left_cwd = result.removed_worktree.as_deref().is_some_and(|path| {
                same_path(Path::new(path), Path::new(&ctx.snapshot.root))
            });
            let suffix = if left_cwd {
                format!(" Continúa en {}.", ctx.snapshot.main_root)
            } else {
                String::new()
            };
            record(
                ctx,
                Operation::Limpiar,
                OperationResult {
                    ok: true,
                    summary: format!("Limpié {branch}: worktree, rama local y remota.{suffix}"),
                    details: None,
                    needs_confirmation: false,
                    data: serde_json::to_value(&result).ok(),
                },
                Some(Action::CerrarYLimpiar),
            )
        }
        Err(error) => record(ctx, Operation::Limpiar, pending(error), None),
    }
}

pub fn cleanup(
    ctx: &Context,
    branch_override: Option<&str>,
    abandon: bool,
    delete_remote: bool,
    confirm: bool,
) -> Result<OperationResult, String> {
    let state = &ctx.snapshot.state;
    let Some(branch) = branch_override.or(state.branch.as_deref()) else {
        return Ok(fail("Indica la rama que quieres cerrar.", None));
    };
    if ctx.config.protected_branches.iter().any(|p| p == branch) {
        return Ok(fail(format!("{branch} es una rama protegida."), None));
    }

    let worktree = state
        .worktrees
        .iter()
        .find(|w| w.branch.as_deref() == Some(branch));
    if let Some(path) = dirty_worktree(&ctx.snapshot, branch)? {
        return Ok(fail(
            format!("El worktree {path} tiene cambios sin commit. Guárdalos o descártalos antes."),
            None,
        ));
    }

    let main_root = Path::new(&ctx.snapshot.main_root);
    let pr = if ctx.snapshot.has_remote {
        read_pr(main_root, branch)
    } else {
        None
    };
    let pr_merged = pr.as_ref().is_some_and(|p| p.state == PrState::Merged);
    let ancestor_merged =
        try_git(main_root, &["merge-base", "--is-ancestor", branch, &ctx.snapshot.base_ref])
            .is_some();
    if !pr_merged && !ancestor_merged && !abandon {
        return Ok(fail(
            format!(
                "{branch} no está mergeada en {}. Para abandonar la tarea, repite con `abandon: true`.",
                state.default_branch
            ),
            None,
        ));
    }

    let mode = if abandon && !pr_merged && !ancestor_merged {
        "abandono"
    } else {
        "merge"
    };
    let plan = [
        format!("Cierre de {branch} por {mode}."),
        match worktree {
            Some(wt) => format!("- Elimina el worktree {}.", wt.path),
            None => "- La rama no tiene worktree.".to_string(),
        },
        format!("- Elimina la rama local {branch}."),
        if delete_remote {
            format!("- Elimina la rama remota origin/{branch}.")
        } else {
            "- Conserva la rama remota.".to_string()
        },
    ]
    .join("\n");

    if !confirm {
        return Ok(confirmation_needed(plan));
    }

    match cleanup_branch(
        &ctx.snapshot,
        branch,
        pr_merged || mode == "abandono",
        delete_remote,
    ) {
        Ok(result) => {
            let left_cwd = worktree
                .is_some_and(|wt| same_path(Path::new(&wt.path), Path::new(&ctx.snapshot.root)));
            let suffix = if left_cwd {
                format!(" Continúa en {}.", ctx.snapshot.main_root)
            } else {
                String::new()
            };
            Ok(record(
                ctx,
                Operation::Limpiar,
                OperationResult {
                    ok: true,
                    summary: format!("Cerré {branch} ({mode}).{suffix}"),
                    details: Some(plan),
                    needs_confirmation: false,
                    data: serde_json::to_value(&result).ok(),
                },
                Some(Action::CerrarYLimpiar),
            ))
        }
        Err(error) => Ok(record(
            ctx,
            Operation::Limpiar,
            fail(format!("No se pudo cerrar {branch}."), Some(error)),
            None,
        )),
    }
}

/// Ejecuta la acción de una decisión. Los llamadores piden confirmación antes de las acciones de riesgo alto.
pub fn execute(
    ctx: &Context,
    decision: &Decision,
    confirm: bool,
    carry_changes: bool,
) -> Result<OperationResult, String> {
    match decision.action {
        Action::CrearWorktreeYRama => {
            let Some(task) = decision.task.as_deref() else {
                return Ok(fail(
                    "Falta el nombre de la tarea para crear la rama y el worktree.",
                    None,
                ));
            };
            Ok(start(
                ctx,
                task,
                decision.commit.as_ref().map(|c| c.kind),
                carry_changes,
                confirm,
            ))
        }
        Action::UsarWorktreeExistente => {
            let existing = decision
                .task
                .as_deref()
                .and_then(|task| find_worktree_for_task(&ctx.snapshot.state.worktrees, task));
            match existing {
                Some(wt) => Ok(OperationResult {
                    ok: true,
                    summary: format!(
                        "Trabaja en {} (rama {}).",
                        wt.path,
                        wt.branch.as_deref().unwrap_or("")
                    ),
                    details: None,
                    needs_confirmation: false,
                    data: Some(json!({ "path": wt.path })),
                }),
                None => Ok(fail("No encontré el worktree de la tarea.", None)),
            }
        }
        Action::HacerCommit => {
            let message = decision
                .commit
                .clone()
                .unwrap_or_else(|| propose_commit(&ctx.snapshot.state));
            let files: Vec<String> = ctx
                .snapshot
                .state
                .files
                .iter()
                .map(|f| f.path.clone())
                .collect();
            commit(ctx, &message, Some(&files))
        }
        Action::AbrirOActualizarPr => open_or_update_pr(ctx, None, None, false, confirm),
        Action::CerrarYLimpiar => cleanup(ctx, None, false, false, confirm),
        Action::SoloValidar => {
            let mut validation = validate(ctx, ValidationScope::All)?;
            validation.details = Some(format!(
                "{}\n\n{}",
                format_state(&ctx.snapshot),
                validation.details.unwrap_or_default()
            ));
            Ok(validation)
        }
        Action::CorrerTests => Ok(test(ctx, false)),
        Action::Esperar => Ok(OperationResult {
            ok: true,
            summary: decision.reason.clone(),
            details: None,
            needs_confirmation: false,
            data: None,
        }),
    }
}
