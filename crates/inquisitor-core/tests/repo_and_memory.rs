use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use inquisitor_core::actions::Action;
use inquisitor_core::config::{load_config, parse_config, AgentConfig};
use inquisitor_core::exec::git;
use inquisitor_core::github::{summarize_checks, RollupItem};
use inquisitor_core::memory::{
    memory_file, recall, remember, tests_passed_for, NewMemoryEntry, Operation, Source,
};
use inquisitor_core::repo::{
    format_state, full_tree_fingerprint, git_common_dir, parse_status, parse_worktrees,
    quick_fingerprint, read_repo_state, Checks, FileStatus, PrLookup,
};
use inquisitor_core::stacks::Stack;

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
fn parses_and_validates_config_and_loads_from_first_root() {
    let defaults = parse_config("{}").unwrap();
    assert_eq!(defaults.protected_branches, vec!["main", "master"]);
    assert_eq!(defaults.max_file_size_mb, 5.0);
    assert_eq!(defaults.test_timeout_ms, 600_000);

    assert!(parse_config(r#"{"maxFileSizeMb": 0}"#).is_err());
    assert!(parse_config(r#"{"testTimeoutMs": 0}"#).is_err());
    // `decider` ya no existe; un `.inquisitor.json` antiguo con esa clave sigue cargando.
    assert!(parse_config(r#"{"decider":"baml"}"#).is_ok());

    let dir = TempDir::new("inquisitor-cfg");
    let wt = dir.0.join("wt");
    let main = dir.0.join("main");
    fs::create_dir_all(&wt).unwrap();
    fs::create_dir_all(&main).unwrap();
    fs::write(
        main.join(".inquisitor.json"),
        r#"{"maxFileSizeMb":10}"#,
    )
    .unwrap();

    let loaded = load_config(&[wt.as_path(), main.as_path()]).unwrap();
    assert_eq!(loaded.max_file_size_mb, 10.0);
}

#[test]
fn summarizes_github_status_check_rollup() {
    assert_eq!(summarize_checks(&[]), Checks::None);
    assert_eq!(
        summarize_checks(&[RollupItem {
            status: Some("COMPLETED".into()),
            conclusion: Some("SUCCESS".into()),
            state: None,
        }]),
        Checks::Success
    );
    assert_eq!(
        summarize_checks(&[RollupItem {
            status: Some("IN_PROGRESS".into()),
            conclusion: None,
            state: None,
        }]),
        Checks::Pending
    );
    assert_eq!(
        summarize_checks(&[
            RollupItem {
                status: Some("IN_PROGRESS".into()),
                conclusion: None,
                state: None,
            },
            RollupItem {
                status: Some("COMPLETED".into()),
                conclusion: Some("FAILURE".into()),
                state: None,
            },
        ]),
        Checks::Failure
    );
}

#[test]
fn remembers_recalls_and_checks_tests_passed_for_fingerprint() {
    let dir = TempDir::new("inquisitor-mem");

    remember(
        &dir.0,
        NewMemoryEntry {
            operation: Operation::Pruebas,
            action: Some(Action::CorrerTests),
            branch: Some("feat/a".into()),
            fingerprint: "fp-1".into(),
            ok: false,
            summary: "fallo".into(),
            source: Source::Cli,
        },
    )
    .unwrap();

    // Una línea corrupta en el archivo no rompe la lectura.
    fs::OpenOptions::new()
        .append(true)
        .open(memory_file(&dir.0))
        .unwrap();

    remember(
        &dir.0,
        NewMemoryEntry {
            operation: Operation::Pruebas,
            action: Some(Action::CorrerTests),
            branch: Some("feat/a".into()),
            fingerprint: "fp-1".into(),
            ok: true,
            summary: "ok".into(),
            source: Source::Mcp,
        },
    )
    .unwrap();
    remember(
        &dir.0,
        NewMemoryEntry {
            operation: Operation::Validar,
            action: Some(Action::SoloValidar),
            branch: Some("feat/b".into()),
            fingerprint: "fp-2".into(),
            ok: true,
            summary: "limpio".into(),
            source: Source::Cli,
        },
    )
    .unwrap();

    let all = recall(&dir.0, None, None);
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].branch.as_deref(), Some("feat/b"));

    let only_a = recall(&dir.0, Some(Some("feat/a")), Some(1));
    assert_eq!(only_a.len(), 1);
    assert!(only_a[0].ok);

    assert!(tests_passed_for(&dir.0, "fp-1"));
    assert!(!tests_passed_for(&dir.0, "fp-2"));
}

#[test]
fn parses_porcelain_status_and_worktrees() {
    let status = "M  staged.rs\0 M dirty.rs\0?? nuevo.txt\0R  dest.rs\0orig.rs\0";
    assert_eq!(
        parse_status(status),
        vec![
            FileStatus {
                path: "staged.rs".into(),
                staged: true,
                unstaged: false,
                untracked: false,
            },
            FileStatus {
                path: "dirty.rs".into(),
                staged: false,
                unstaged: true,
                untracked: false,
            },
            FileStatus {
                path: "nuevo.txt".into(),
                staged: false,
                unstaged: false,
                untracked: true,
            },
            FileStatus {
                path: "dest.rs".into(),
                staged: true,
                unstaged: false,
                untracked: false,
            },
        ]
    );

    let porcelain = [
        "worktree C:/proyectos/demo",
        "HEAD 1111111",
        "branch refs/heads/main",
        "",
        "worktree C:/proyectos/demo.worktrees/login",
        "HEAD 2222222",
        "branch refs/heads/feat/login",
        "prunable gitdir file points to non-existent location",
    ]
    .join("\n");
    let worktrees = parse_worktrees(&porcelain);
    assert_eq!(worktrees.len(), 2);
    assert!(worktrees[0].is_main);
    assert_eq!(worktrees[0].branch.as_deref(), Some("main"));
    assert!(!worktrees[1].is_main);
    assert!(worktrees[1].prunable);
    assert_eq!(worktrees[1].branch.as_deref(), Some("feat/login"));
}

fn init_temp_repo(root: &Path, remote: &Path) {
    git(remote, &["init", "--bare"], None).unwrap();
    git(root, &["init", "-b", "main"], None).unwrap();
    git(root, &["config", "user.name", "Test"], None).unwrap();
    git(
        root,
        &["config", "user.email", "autor@users.noreply.github.com"],
        None,
    )
    .unwrap();
    git(
        root,
        &["remote", "add", "origin", &remote.to_string_lossy()],
        None,
    )
    .unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
    git(root, &["add", "Cargo.toml"], None).unwrap();
    git(root, &["commit", "-m", "chore: inicio"], None).unwrap();
    git(root, &["push", "-u", "origin", "main"], None).unwrap();
}

#[test]
fn reads_repo_state_and_keeps_fingerprint_stable_across_git_add() {
    let sandbox = TempDir::new("inquisitor-repo");
    let remote = sandbox.0.join("remote.git");
    let repo = sandbox.0.join("demo");
    fs::create_dir_all(&remote).unwrap();
    fs::create_dir_all(&repo).unwrap();
    init_temp_repo(&repo, &remote);

    git(&repo, &["checkout", "-b", "feat/login"], None).unwrap();
    fs::write(repo.join("notes.txt"), "cambio\n").unwrap();
    git(&repo, &["add", "notes.txt"], None).unwrap();
    git(&repo, &["commit", "-m", "feat: añade nota"], None).unwrap();

    fs::write(repo.join("extra.txt"), "pendiente\n").unwrap();
    let fp_before_stage = quick_fingerprint(&repo).unwrap();
    git(&repo, &["add", "extra.txt"], None).unwrap();
    let fp_after_stage = quick_fingerprint(&repo).unwrap();
    assert_eq!(fp_before_stage, fp_after_stage);

    let snapshot = read_repo_state(&repo, &AgentConfig::default(), false).unwrap();
    assert_eq!(snapshot.repo_name, "demo");
    assert_eq!(snapshot.state.branch.as_deref(), Some("feat/login"));
    assert_eq!(snapshot.state.default_branch, "main");
    assert!(!snapshot.state.on_protected_branch);
    assert!(snapshot.is_main_worktree);
    assert!(snapshot.has_remote);
    assert_eq!(snapshot.state.commits_ahead_of_default, 1);
    assert_eq!(snapshot.stacks, vec![Stack::Rust]);
    assert_eq!(snapshot.state.pr, PrLookup::NotChecked);
    assert_eq!(snapshot.state.fingerprint, fp_after_stage);

    let summary = format_state(&snapshot);
    assert!(summary.contains("- Rama: feat/login"));
    assert!(summary.contains("Commits por delante: 1"));
    assert!(summary.contains("Stacks: rust"));
}

#[test]
fn content_fingerprint_tracks_untracked_edits_and_survives_partial_commits() {
    let sandbox = TempDir::new("inquisitor-fp-content");
    let remote = sandbox.0.join("remote.git");
    let repo = sandbox.0.join("demo");
    fs::create_dir_all(&remote).unwrap();
    fs::create_dir_all(&repo).unwrap();
    init_temp_repo(&repo, &remote);

    git(&repo, &["checkout", "-b", "feat/lote"], None).unwrap();
    for i in 1..=13 {
        fs::write(repo.join(format!("mod_{i:02}.rs")), format!("pub const V{i}: u32 = {i};\n"))
            .unwrap();
    }

    let fp_initial = quick_fingerprint(&repo).unwrap();

    // Editar un archivo untracked invalida la huella.
    fs::write(repo.join("mod_13.rs"), "pub const V13: u32 = 999;\n").unwrap();
    let fp_after_edit = quick_fingerprint(&repo).unwrap();
    assert_ne!(fp_initial, fp_after_edit);

    // `git add` sin alterar contenido conserva la huella.
    git(&repo, &["add", "mod_01.rs"], None).unwrap();
    assert_eq!(quick_fingerprint(&repo).unwrap(), fp_after_edit);

    // 13 commits parciales secuenciales sin cambiar contenido conservan la misma huella.
    git(&repo, &["commit", "-m", "feat: añade mod 01"], None).unwrap();
    assert_eq!(quick_fingerprint(&repo).unwrap(), fp_after_edit);
    for i in 2..=13 {
        let name = format!("mod_{i:02}.rs");
        git(&repo, &["add", &name], None).unwrap();
        assert_eq!(quick_fingerprint(&repo).unwrap(), fp_after_edit);
        git(&repo, &["commit", "-m", &format!("feat: añade mod {i:02}")], None).unwrap();
        assert_eq!(quick_fingerprint(&repo).unwrap(), fp_after_edit);
    }
}

#[test]
fn full_tree_fingerprint_returns_40_hex_and_matches_quick_prefix() {
    let sandbox = TempDir::new("inquisitor-full-fp");
    let remote = sandbox.0.join("remote.git");
    let repo = sandbox.0.join("demo");
    fs::create_dir_all(&remote).unwrap();
    fs::create_dir_all(&repo).unwrap();
    init_temp_repo(&repo, &remote);

    let full = full_tree_fingerprint(&repo).unwrap();
    assert_eq!(full.len(), 40, "esperaba SHA-1 de 40 hex: {full}");
    assert!(full.chars().all(|c| c.is_ascii_hexdigit()));
    let quick = quick_fingerprint(&repo).unwrap();
    assert!(full.starts_with(&quick));

    let common = git_common_dir(&repo).unwrap();
    assert!(common.is_dir(), "git_common_dir debe existir: {}", common.display());

    fs::write(repo.join("nuevo.txt"), "contenido\n").unwrap();
    let full_after = full_tree_fingerprint(&repo).unwrap();
    assert_ne!(full, full_after);
    assert_eq!(full_after.len(), 40);
}
