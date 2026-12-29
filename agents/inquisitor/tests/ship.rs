use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use inquisitor::operations as ops;
use inquisitor::ship::{ship, ShipRequest};
use inquisitor_core::commit::{CommitMessage, CommitType};
use inquisitor_core::exec::git;
use inquisitor_core::memory::Source;

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Sandbox {
    dir: PathBuf,
    main: PathBuf,
    remote: PathBuf,
}

impl Sandbox {
    fn new(publish_json: &str) -> Self {
        std::env::remove_var("INQUISITOR_CO_AUTHOR");
        std::env::remove_var("INQUISITOR_CO_AUTHOR_MODE");
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("inquisitor-ship-{}-{id}", std::process::id()));
        let remote = dir.join("remote.git");
        let main = dir.join("app");
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "--bare", "-b", "main", &remote.to_string_lossy()], None).unwrap();
        git(&dir, &["init", "-b", "main", &main.to_string_lossy()], None).unwrap();
        git(&main, &["config", "user.name", "Prueba"], None).unwrap();
        git(&main, &["config", "user.email", "autor@users.noreply.github.com"], None).unwrap();
        fs::write(
            main.join(".inquisitor.json"),
            format!(
                r#"{{"decider":"reglas","tests":[{{"name":"ok","command":"node --version"}}],"publish":{publish_json}}}"#
            ),
        )
        .unwrap();
        fs::create_dir_all(main.join("docs")).unwrap();
        fs::create_dir_all(main.join("src")).unwrap();
        fs::write(main.join("README.md"), "# App\n").unwrap();
        fs::write(main.join("docs/guia.md"), "# Guía\n").unwrap();
        fs::write(main.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        fs::write(main.join("src/otro.rs"), "pub fn b() {}\n").unwrap();
        git(&main, &["add", "."], None).unwrap();
        git(&main, &["commit", "-m", "chore: inicia el proyecto"], None).unwrap();
        git(&main, &["remote", "add", "origin", &remote.to_string_lossy()], None).unwrap();
        git(&main, &["push", "-u", "origin", "main"], None).unwrap();
        git(&main, &["remote", "set-head", "origin", "main"], None).unwrap();
        Self { dir, main, remote }
    }

    fn remote_head(&self, branch: &str) -> Option<String> {
        git(&self.remote, &["rev-parse", "--verify", "-q", &format!("refs/heads/{branch}")], None)
            .ok()
            .map(|s| s.trim().to_string())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn head(cwd: &Path) -> String {
    git(cwd, &["rev-parse", "HEAD"], None).unwrap().trim().to_string()
}

fn status(cwd: &Path) -> String {
    git(cwd, &["status", "--porcelain"], None).unwrap()
}

fn run(main: &Path, files: &[&str], message: Option<CommitMessage>, confirm: bool) -> ops::OperationResult {
    let ctx = ops::load_context(main, Source::Cli, false).unwrap();
    let files: Vec<String> = files.iter().map(|f| f.to_string()).collect();
    ship(
        &ctx,
        &ShipRequest {
            files: &files,
            message: message.as_ref(),
            title: None,
            body: None,
            confirm,
        },
    )
    .unwrap()
}

#[test]
fn docs_only_change_goes_straight_to_main_and_leaves_other_agents_files() {
    let sb = Sandbox::new("{}");
    fs::write(sb.main.join("docs/guia.md"), "# Guía\n\nNuevo paso.\n").unwrap();
    // Otro agente tiene código sin commit en el mismo árbol.
    fs::write(sb.main.join("src/otro.rs"), "pub fn b() { todo_otro() }\n").unwrap();

    let plan = run(&sb.main, &["docs/guia.md"], None, false);
    assert!(plan.needs_confirmation, "{plan:?}");
    assert_eq!(plan.data.as_ref().unwrap()["lane"], "DIRECTO_A_MAIN");

    let done = run(&sb.main, &["docs/guia.md"], None, true);
    assert!(done.ok, "{done:?}");
    assert!(done.summary.starts_with("[DIRECTO_A_MAIN]"), "{}", done.summary);
    assert_eq!(sb.remote_head("main").unwrap(), head(&sb.main));
    let msg = git(&sb.main, &["log", "-1", "--format=%s", "--name-only"], None).unwrap();
    assert!(msg.starts_with("docs: actualiza guia.md"), "{msg}");
    assert!(!msg.contains("src/otro.rs"));
    assert!(status(&sb.main).contains("src/otro.rs"), "el cambio del otro agente sigue sin commit");
}

#[test]
fn code_change_on_main_moves_only_its_files_to_a_new_worktree_and_pushes_the_branch() {
    let sb = Sandbox::new("{}");
    fs::write(sb.main.join("src/lib.rs"), "pub fn a() -> u8 { 1 }\n").unwrap();
    fs::write(sb.main.join("src/otro.rs"), "pub fn b() { todo_otro() }\n").unwrap();
    let main_before = head(&sb.main);

    let message = CommitMessage::new(CommitType::Feat, "devuelve uno");
    let done = run(&sb.main, &["src/lib.rs"], Some(message), true);
    assert!(done.summary.starts_with("[WORKTREE_Y_PR]"), "{done:?}");
    // Sin GitHub real el PR falla, pero la rama ya está en el remoto con su commit.
    let branch_head = sb.remote_head("feat/devuelve-uno").expect("rama en el remoto");
    assert_ne!(branch_head, main_before);
    assert_eq!(head(&sb.main), main_before, "main no recibe commits de código");
    assert_eq!(sb.remote_head("main").unwrap(), main_before);
    let left = status(&sb.main);
    assert!(left.contains("src/otro.rs") && !left.contains("src/lib.rs"), "{left}");
}

#[test]
fn unpushed_code_commit_on_main_is_published_from_head_through_a_worktree() {
    let sb = Sandbox::new("{}");
    fs::write(sb.main.join("src/lib.rs"), "pub fn a() -> u8 { 2 }\n").unwrap();
    git(&sb.main, &["commit", "-am", "feat: devuelve dos"], None).unwrap();
    let local = head(&sb.main);

    let plan = run(&sb.main, &[], None, false);
    assert_eq!(plan.data.as_ref().unwrap()["lane"], "WORKTREE_Y_PR", "{plan:?}");

    let message = CommitMessage::new(CommitType::Feat, "publica dos");
    let done = run(&sb.main, &[], Some(message), true);
    assert!(done.summary.starts_with("[WORKTREE_Y_PR]"), "{done:?}");
    assert_eq!(sb.remote_head("feat/publica-dos").unwrap(), local);
    assert_ne!(sb.remote_head("main").unwrap(), local, "el código no llega a main sin PR");
}

#[test]
fn feature_branch_uses_its_own_pr_and_auto_ship_skips_confirmation() {
    let sb = Sandbox::new(r#"{"autoShip":true}"#);
    git(&sb.main, &["switch", "-c", "fix/ajuste"], None).unwrap();
    fs::write(sb.main.join("src/lib.rs"), "pub fn a() -> u8 { 3 }\n").unwrap();

    let message = CommitMessage::new(CommitType::Fix, "ajusta a");
    let done = run(&sb.main, &[], Some(message), false);
    assert!(!done.needs_confirmation, "autoShip no pide confirm: {done:?}");
    assert!(done.summary.starts_with("[PR_EN_RAMA]"), "{done:?}");
    assert_eq!(sb.remote_head("fix/ajuste").unwrap(), head(&sb.main));
}

#[test]
fn direct_lane_can_be_disabled_and_locked_paths_force_a_pr() {
    let sb = Sandbox::new(r#"{"directMain":false}"#);
    fs::write(sb.main.join("README.md"), "# App\n\nMás.\n").unwrap();
    let plan = run(&sb.main, &["README.md"], None, false);
    assert_eq!(plan.data.as_ref().unwrap()["lane"], "WORKTREE_Y_PR", "{plan:?}");

    let sb = Sandbox::new("{}");
    fs::write(sb.main.join(".inquisitor.json"), r#"{"decider":"reglas"}"#).unwrap();
    let plan = run(&sb.main, &[".inquisitor.json"], None, false);
    assert_eq!(plan.data.as_ref().unwrap()["lane"], "WORKTREE_Y_PR", "{plan:?}");
}
