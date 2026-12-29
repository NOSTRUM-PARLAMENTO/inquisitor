use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::actions::Action;
use crate::commit::{infer_commit_type, CommitMessage};
use crate::memory::{MemoryEntry, Operation};
use crate::repo::{PrLookup, PrState, RepoState};
use crate::text::normalize;
use crate::worktree::find_worktree_for_task;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum DecisionSource {
    Baml,
    Reglas,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    pub action: Action,
    pub reason: String,
    pub source: DecisionSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<CommitMessage>,
    /// Acción que propuso el decisor antes de que la política la sustituyera.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overridden_from: Option<Action>,
}

impl Decision {
    fn rule(action: Action, reason: impl Into<String>) -> Self {
        Decision {
            action,
            reason: reason.into(),
            source: DecisionSource::Reglas,
            task: None,
            commit: None,
            overridden_from: None,
        }
    }

    fn with_task(mut self, task: String) -> Self {
        self.task = Some(task);
        self
    }

    fn with_commit(mut self, commit: CommitMessage) -> Self {
        self.commit = Some(commit);
        self
    }
}

pub struct DecisionInput<'a> {
    pub state: &'a RepoState,
    pub intent: Option<&'a str>,
    pub task: Option<&'a str>,
    pub recent: &'a [MemoryEntry],
    pub tests_passed: bool,
    pub has_tests: bool,
}

// El orden importa: "la feature está lista para review" es un PR, no una tarea nueva.
// Los patrones no llevan tildes porque `normalize` las elimina antes de comparar.
static INTENT_RULES: LazyLock<Vec<(Regex, Action)>> = LazyLock::new(|| {
    [
        (r"\b(estado|status|valida(r)?)\b", Action::SoloValidar),
        (r"\b(pruebas?|tests?)\b", Action::CorrerTests),
        (r"\b(pr|pull request|review|revision)\b", Action::AbrirOActualizarPr),
        (
            r"\b(cerrar|cierra|limpia\w*|abandon\w*|mergead[oa]|merge)\b",
            Action::CerrarYLimpiar,
        ),
        (r"\b(commit|guard\w*)\b", Action::HacerCommit),
        (
            r"\b(nuev[oa]|empie\w*|empez\w*|inici\w*|feature|tarea)\b",
            Action::CrearWorktreeYRama,
        ),
    ]
    .into_iter()
    .map(|(pattern, action)| (Regex::new(pattern).unwrap(), action))
    .collect()
});

static TASK_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:quiero\s+)?(?:empie\w*|empez\w*|inici\w*|crea\w*|abr\w*)?\s*(?:(?:la|el|una?)\s+)?(?:nuev[oa]\s+)?(?:feature|tarea|rama|funcionalidad)?\s*(?:de|para|:)?\s+").unwrap()
});

pub fn action_from_intent(intent: &str) -> Option<Action> {
    let text = normalize(intent);
    INTENT_RULES
        .iter()
        .find(|(pattern, _)| pattern.is_match(&text))
        .map(|(_, action)| *action)
}

/// "empiezo la feature de pagos" → "pagos".
pub fn task_from_intent(intent: &str) -> String {
    let text = normalize(intent);
    let task = TASK_PREFIX.replace(&text, "");
    let task = task.trim();
    if task.is_empty() {
        intent.to_string()
    } else {
        task.to_string()
    }
}

pub fn propose_commit(state: &RepoState) -> CommitMessage {
    let paths: Vec<&str> = state.files.iter().map(|f| f.path.as_str()).collect();
    let kind = infer_commit_type(&paths, state.files.iter().any(|f| f.untracked));
    let description = match paths.as_slice() {
        [only] => {
            let name = Path::new(only)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| only.to_string());
            format!("actualiza {name}")
        }
        _ => format!("actualiza {} archivos", paths.len()),
    };
    CommitMessage::new(kind, description.chars().take(60).collect::<String>())
}

fn tests_failed_for(input: &DecisionInput) -> bool {
    input
        .recent
        .iter()
        .find(|e| e.operation == Operation::Pruebas && e.fingerprint == input.state.fingerprint)
        .is_some_and(|e| !e.ok)
}

fn decide_without_intent(input: &DecisionInput) -> Decision {
    let state = input.state;
    let changed = state.files.len();
    let branch = state.branch_label();
    let pr = state.pr.found();

    if changed == 0 {
        if let Some(pr) = pr.filter(|pr| pr.state == PrState::Merged) {
            return Decision::rule(
                Action::CerrarYLimpiar,
                format!("El PR #{} de {branch} está mergeado y no hay cambios pendientes.", pr.number),
            );
        }
        if state.upstream_gone && !state.on_protected_branch {
            return Decision::rule(
                Action::CerrarYLimpiar,
                format!("La rama remota de {branch} ya no existe. Esto indica un PR mergeado o cerrado."),
            );
        }
    }
    if changed > 0 {
        if state.protected_or_detached() {
            return Decision::rule(
                Action::CrearWorktreeYRama,
                format!("Hay {changed} archivos modificados en {branch}. Los cambios necesitan una rama propia; `ship` elige el carril (solo docs: directo a {branch})."),
            );
        }
        if tests_failed_for(input) {
            return Decision::rule(
                Action::Esperar,
                format!("Las pruebas fallaron con los {changed} archivos actuales. Corrige el error antes del commit."),
            );
        }
        if input.has_tests && !input.tests_passed {
            return Decision::rule(
                Action::CorrerTests,
                format!("Hay {changed} archivos modificados en {branch} sin pruebas ejecutadas sobre ellos."),
            );
        }
        let tested = if input.has_tests {
            "Las pruebas pasan"
        } else {
            "El proyecto no tiene pruebas"
        };
        return Decision::rule(
            Action::HacerCommit,
            format!("Hay {changed} archivos modificados en {branch}. {tested}."),
        )
        .with_commit(propose_commit(state));
    }
    if !state.protected_or_detached() && state.commits_ahead_of_default > 0 {
        let ahead = state.commits_ahead_of_default;
        if state.ahead > 0 || state.upstream.is_none() {
            return Decision::rule(
                Action::AbrirOActualizarPr,
                format!("{branch} tiene {ahead} commits por delante de {} sin push.", state.default_branch),
            );
        }
        if state.pr == PrLookup::Missing {
            return Decision::rule(
                Action::AbrirOActualizarPr,
                format!("{branch} tiene {ahead} commits en el remoto y ningún PR."),
            );
        }
    }
    if state.on_protected_branch && state.ahead > 0 {
        return Decision::rule(
            Action::SoloValidar,
            format!(
                "{branch} tiene {} commits sin push. Publícalos con `ship`: solo docs van directo; con código, worktree y PR.",
                state.ahead
            ),
        );
    }
    if let Some(pr) = pr.filter(|pr| pr.state == PrState::Open) {
        return Decision::rule(
            Action::Esperar,
            format!("El PR #{} está abierto y al día. Checks: {}.", pr.number, pr.checks.as_str()),
        );
    }
    Decision::rule(Action::Esperar, format!("{branch} no tiene cambios ni commits pendientes."))
}

pub fn decide_by_rules(input: &DecisionInput) -> Decision {
    let intent = input.intent.filter(|i| !i.is_empty());
    let intent_action = intent.and_then(action_from_intent);
    let task = match (input.task.filter(|t| !t.is_empty()), intent) {
        (Some(task), _) => Some(task.to_string()),
        (None, Some(intent)) if intent_action == Some(Action::CrearWorktreeYRama) => {
            Some(task_from_intent(intent))
        }
        _ => None,
    };
    if let Some(task) = task {
        return match find_worktree_for_task(&input.state.worktrees, &task) {
            Some(existing) => Decision::rule(
                Action::UsarWorktreeExistente,
                format!(
                    "El worktree {} ya tiene la rama {}.",
                    existing.path,
                    existing.branch.as_deref().unwrap_or_default()
                ),
            ),
            None => Decision::rule(
                Action::CrearWorktreeYRama,
                format!("No existe un worktree para la tarea \"{task}\"."),
            ),
        }
        .with_task(task);
    }
    if let (Some(action), Some(intent)) = (intent_action, intent) {
        let decision = Decision::rule(
            action,
            format!("La intención \"{intent}\" corresponde a {}.", action.name()),
        );
        return if action == Action::HacerCommit {
            decision.with_commit(propose_commit(input.state))
        } else {
            decision
        };
    }
    decide_without_intent(input)
}

/// La política se aplica a toda decisión, venga de BAML o de las reglas. El LLM no puede saltarla.
pub fn enforce_policy(decision: Decision, input: &DecisionInput) -> Decision {
    let state = input.state;
    let changed = state.files.len();
    let branch = state.branch_label();
    let blocked = state.protected_or_detached();

    let replacement = match decision.action {
        Action::HacerCommit if blocked => Some((
            Action::CrearWorktreeYRama,
            format!("No se hace commit en {branch}. Crea una rama para la tarea."),
        )),
        Action::HacerCommit if changed == 0 => Some((
            Action::SoloValidar,
            "No hay archivos modificados para el commit.".to_string(),
        )),
        Action::AbrirOActualizarPr if blocked => Some((
            if changed > 0 {
                Action::CrearWorktreeYRama
            } else {
                Action::SoloValidar
            },
            format!("No se abre un PR desde {branch}."),
        )),
        Action::AbrirOActualizarPr if changed > 0 => Some((
            Action::HacerCommit,
            format!("Hay {changed} archivos sin commit. Haz commit antes del PR."),
        )),
        Action::AbrirOActualizarPr if state.commits_ahead_of_default == 0 => Some((
            Action::Esperar,
            format!("{branch} no tiene commits por delante de {}.", state.default_branch),
        )),
        Action::CerrarYLimpiar if blocked => Some((
            Action::SoloValidar,
            format!("La rama {branch} no se cierra."),
        )),
        Action::CerrarYLimpiar if changed > 0 => Some((
            Action::SoloValidar,
            format!(
                "Hay {changed} archivos sin commit en {branch}. Guárdalos o descártalos antes de limpiar."
            ),
        )),
        Action::CorrerTests if !input.has_tests => Some((
            Action::SoloValidar,
            "El proyecto no tiene pruebas configuradas ni detectadas.".to_string(),
        )),
        _ => None,
    };

    match replacement {
        Some((action, reason)) => Decision {
            overridden_from: Some(decision.action),
            action,
            reason,
            ..decision
        },
        None => decision,
    }
}
