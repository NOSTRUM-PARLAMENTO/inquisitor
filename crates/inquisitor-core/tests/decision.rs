use inquisitor_core::actions::Action;
use inquisitor_core::commit::{CommitMessage, CommitType};
use inquisitor_core::decision::{
    action_from_intent, decide_by_rules, enforce_policy, task_from_intent, Decision,
    DecisionInput, DecisionSource,
};
use inquisitor_core::memory::{MemoryEntry, Operation, Source};
use inquisitor_core::repo::{
    Checks, FileStatus, PrInfo, PrLookup, PrState, RepoState, WorktreeInfo,
};

fn modified(path: &str) -> FileStatus {
    FileStatus { path: path.into(), staged: false, unstaged: true, untracked: false }
}

fn worktree(path: &str, branch: &str, is_main: bool) -> WorktreeInfo {
    WorktreeInfo {
        path: path.into(),
        branch: Some(branch.into()),
        head: Some("abc".into()),
        is_main,
        prunable: false,
    }
}

fn state() -> RepoState {
    RepoState {
        branch: Some("feat/login".into()),
        default_branch: "main".into(),
        on_protected_branch: false,
        upstream: None,
        upstream_gone: false,
        ahead: 0,
        commits_ahead_of_default: 0,
        files: vec![],
        worktrees: vec![
            worktree("/repo", "main", true),
            worktree("/repo.worktrees/login", "feat/login", false),
        ],
        pr: PrLookup::Missing,
        fingerprint: "f1".into(),
    }
}

fn input(state: &RepoState) -> DecisionInput<'_> {
    DecisionInput {
        state,
        intent: None,
        task: None,
        recent: &[],
        tests_passed: false,
        has_tests: true,
    }
}

fn proposal(action: Action) -> Decision {
    Decision {
        action,
        reason: "propuesta del LLM".into(),
        source: DecisionSource::Baml,
        task: None,
        commit: None,
        overridden_from: None,
    }
}

#[test]
fn creates_a_worktree_for_a_new_task_and_reuses_an_existing_one() {
    let s = state();
    let new_task = decide_by_rules(&DecisionInput { task: Some("Pagos con Stripe"), ..input(&s) });
    assert_eq!(new_task.action, Action::CrearWorktreeYRama);
    assert_eq!(new_task.task.as_deref(), Some("Pagos con Stripe"));

    let existing = decide_by_rules(&DecisionInput { task: Some("login"), ..input(&s) });
    assert_eq!(existing.action, Action::UsarWorktreeExistente);
}

#[test]
fn runs_tests_before_proposing_a_commit() {
    let s = RepoState { files: vec![modified("src/login.ts")], ..state() };
    assert_eq!(decide_by_rules(&input(&s)).action, Action::CorrerTests);

    let ready = decide_by_rules(&DecisionInput { tests_passed: true, ..input(&s) });
    assert_eq!(ready.action, Action::HacerCommit);
    assert_eq!(ready.commit, Some(CommitMessage::new(CommitType::Chore, "actualiza login.ts")));
}

#[test]
fn does_not_repeat_tests_that_failed_on_the_same_state() {
    let failed = [MemoryEntry {
        at: "2026-10-21T10:00:00Z".into(),
        operation: Operation::Pruebas,
        action: None,
        branch: Some("feat/login".into()),
        fingerprint: "f1".into(),
        ok: false,
        summary: "1 de 1 comandos de prueba fallan.".into(),
        source: Source::Mcp,
    }];
    let s = RepoState { files: vec![modified("a.ts")], ..state() };
    let decision = decide_by_rules(&DecisionInput { recent: &failed, ..input(&s) });
    assert_eq!(decision.action, Action::Esperar);
}

#[test]
fn proposes_a_pr_when_commits_are_unpushed_or_without_pr() {
    let unpushed = RepoState { commits_ahead_of_default: 2, ..state() };
    assert_eq!(decide_by_rules(&input(&unpushed)).action, Action::AbrirOActualizarPr);

    let pushed = RepoState { upstream: Some("origin/feat/login".into()), ..unpushed };
    assert_eq!(decide_by_rules(&input(&pushed)).action, Action::AbrirOActualizarPr);

    let open = RepoState {
        pr: PrLookup::Found(PrInfo {
            number: 7,
            url: "https://github.com/dakuar/repo/pull/7".into(),
            state: PrState::Open,
            is_draft: false,
            title: "feat: login".into(),
            base_ref_name: "main".into(),
            head_ref_name: "feat/login".into(),
            review_decision: None,
            checks: Checks::Success,
        }),
        ..pushed
    };
    let decision = decide_by_rules(&input(&open));
    assert_eq!(decision.action, Action::Esperar);
    assert_eq!(decision.reason, "El PR #7 está abierto y al día. Checks: SUCCESS.");
}

#[test]
fn waits_instead_of_proposing_a_pr_when_gh_was_not_checked() {
    let s = RepoState {
        commits_ahead_of_default: 2,
        upstream: Some("origin/feat/login".into()),
        pr: PrLookup::NotChecked,
        ..state()
    };
    assert_eq!(decide_by_rules(&input(&s)).action, Action::Esperar);
}

#[test]
fn cleans_up_after_the_remote_branch_disappears() {
    let s = RepoState {
        upstream_gone: true,
        upstream: Some("origin/feat/login".into()),
        ..state()
    };
    assert_eq!(decide_by_rules(&input(&s)).action, Action::CerrarYLimpiar);
}

#[test]
fn reads_the_user_intent() {
    assert_eq!(action_from_intent("¿cuál es el estado?"), Some(Action::SoloValidar));
    assert_eq!(action_from_intent("la feature está lista para review"), Some(Action::AbrirOActualizarPr));
    assert_eq!(action_from_intent("terminé esta parte, guárdalo en un commit"), Some(Action::HacerCommit));
    assert_eq!(action_from_intent("abandono esta tarea"), Some(Action::CerrarYLimpiar));
    assert_eq!(action_from_intent("terminé, guárdalo"), Some(Action::HacerCommit));
    assert_eq!(action_from_intent("¿Qué tal va? Revisión, por favor"), Some(Action::AbrirOActualizarPr));
}

#[test]
fn extracts_the_task_name_from_the_intent() {
    assert_eq!(task_from_intent("empiezo la feature de pagos"), "pagos");
    assert_eq!(task_from_intent("Nueva tarea: login con Google"), "login con google");
    assert_eq!(task_from_intent("quiero crear una rama para el buscador"), "el buscador");

    let s = state();
    let decision = decide_by_rules(&DecisionInput { intent: Some("empiezo la feature de pagos"), ..input(&s) });
    assert_eq!(decision.action, Action::CrearWorktreeYRama);
    assert_eq!(decision.task.as_deref(), Some("pagos"));
}

#[test]
fn policy_replaces_a_commit_on_main_with_a_new_branch() {
    let s = RepoState {
        branch: Some("main".into()),
        on_protected_branch: true,
        files: vec![modified("a.ts")],
        ..state()
    };
    let decision = enforce_policy(proposal(Action::HacerCommit), &input(&s));
    assert_eq!(decision.action, Action::CrearWorktreeYRama);
    assert_eq!(decision.overridden_from, Some(Action::HacerCommit));
}

#[test]
fn policy_requires_a_commit_before_the_pr_and_commits_ahead_of_main() {
    let dirty = RepoState { files: vec![modified("a.ts")], ..state() };
    assert_eq!(enforce_policy(proposal(Action::AbrirOActualizarPr), &input(&dirty)).action, Action::HacerCommit);
    let clean = state();
    assert_eq!(enforce_policy(proposal(Action::AbrirOActualizarPr), &input(&clean)).action, Action::Esperar);
}

#[test]
fn policy_does_not_clean_a_branch_with_uncommitted_changes() {
    let s = RepoState { files: vec![modified("a.ts")], ..state() };
    assert_eq!(enforce_policy(proposal(Action::CerrarYLimpiar), &input(&s)).action, Action::SoloValidar);
}

#[test]
fn policy_keeps_a_valid_decision_unchanged() {
    let s = RepoState { files: vec![modified("a.ts")], ..state() };
    assert_eq!(enforce_policy(proposal(Action::HacerCommit), &input(&s)), proposal(Action::HacerCommit));
}

#[test]
fn reads_a_memory_line_written_by_the_typescript_agent() {
    let line = r#"{"at":"2026-10-26T16:33:41.152Z","operation":"decidir","action":"CREAR_WORKTREE_Y_RAMA","branch":"main","fingerprint":"81050f4a0252d030","ok":true,"summary":"Hay 18 archivos modificados en main. Los cambios necesitan una rama propia.","source":"mcp"}"#;
    let entry: MemoryEntry = serde_json::from_str(line).unwrap();
    assert_eq!(entry.operation, Operation::Decidir);
    assert_eq!(entry.action, Some(Action::CrearWorktreeYRama));
    assert_eq!(entry.source, Source::Mcp);
    assert_eq!(serde_json::to_string(&entry).unwrap(), line);
}

#[test]
fn unpushed_commits_on_main_point_to_ship_instead_of_waiting() {
    let mut s = state();
    s.branch = Some("main".into());
    s.on_protected_branch = true;
    s.upstream = Some("origin/main".into());
    s.ahead = 1;
    let decision = decide_by_rules(&input(&s));
    assert_eq!(decision.action, Action::SoloValidar);
    assert!(decision.reason.contains("1 commits sin push"), "{}", decision.reason);
    assert!(decision.reason.contains("`ship`"));
}
