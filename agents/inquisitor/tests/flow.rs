use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use inquisitor::operations::{self as ops};
use inquisitor_core::actions::Action;
use inquisitor_core::commit::{CommitMessage, CommitType};
use inquisitor_core::exec::git;
use inquisitor_core::memory::{recall, Operation, Source};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Sandbox {
    dir: PathBuf,
    main: PathBuf,
}

impl Sandbox {
    fn new(tests_json: &str) -> Self {
        // Aísla las pruebas de la configuración global de coautor del equipo.
        std::env::remove_var("INQUISITOR_CO_AUTHOR");
        std::env::remove_var("INQUISITOR_CO_AUTHOR_MODE");
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("inquisitor-flow-{}-{id}", std::process::id()));
        let remote = dir.join("remote.git");
        let main = dir.join("app");
        fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "--bare", "-b", "main", &remote.to_string_lossy()], None).unwrap();
        git(&dir, &["init", "-b", "main", &main.to_string_lossy()], None).unwrap();
        git(&main, &["config", "user.name", "Prueba"], None).unwrap();
        git(&main, &["config", "user.email", "autor@users.noreply.github.com"], None).unwrap();
        fs::write(
            main.join(".inquisitor.json"),
            format!(r#"{{"decider":"reglas","tests":{tests_json}}}"#),
        )
        .unwrap();
        fs::write(main.join("README.md"), "# App\n").unwrap();
        git(&main, &["add", "."], None).unwrap();
        git(&main, &["commit", "-m", "chore: inicia el proyecto"], None).unwrap();
        git(&main, &["remote", "add", "origin", &remote.to_string_lossy()], None).unwrap();
        git(&main, &["push", "-u", "origin", "main"], None).unwrap();
        git(&main, &["remote", "set-head", "origin", "main"], None).unwrap();
        Self { dir, main }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn git_trim(cwd: &Path, args: &[&str]) -> String {
    git(cwd, args, None).unwrap().trim().to_string()
}

#[test]
fn full_flow_creates_worktree_tests_commits_pushes_and_cleans_up() {
    let sb = Sandbox::new(r#"[{"name":"unit","command":"node --version"}]"#);

    let ctx = ops::load_context(&sb.main, Source::Cli, false).unwrap();
    let started = ops::start(&ctx, "Formulario de login", None, false, false);
    assert!(started.ok);
    let data = started.data.unwrap();
    let worktree = PathBuf::from(data["path"].as_str().unwrap());
    assert_eq!(data["branch"].as_str().unwrap(), "feat/formulario-de-login");
    assert_eq!(
        worktree.parent().unwrap().file_name().unwrap().to_str().unwrap(),
        "app.worktrees"
    );

    fs::write(worktree.join("login.ts"), "export const login = () => true;\n").unwrap();
    let ctx = ops::load_context(&worktree, Source::Cli, false).unwrap();
    assert_eq!(ops::decide_next(&ctx, None, None).action, Action::CorrerTests);
    assert_eq!(ops::test(&ctx, false).summary, "1 de 1 comandos de prueba pasan.");

    let ctx = ops::load_context(&worktree, Source::Cli, false).unwrap();
    let commit_decision = ops::decide_next(&ctx, None, None);
    assert_eq!(commit_decision.action, Action::HacerCommit);
    let proposed = commit_decision.commit.unwrap();
    assert_eq!(proposed.kind, CommitType::Feat);
    assert_eq!(proposed.description, "actualiza login.ts");

    let message = CommitMessage {
        scope: Some("auth".into()),
        ..CommitMessage::new(CommitType::Feat, "añade el formulario de login")
    };
    let committed = ops::commit(&ctx, &message, Some(&["login.ts".to_string()])).unwrap();
    assert!(committed.ok);
    assert_eq!(
        git_trim(&worktree, &["log", "-1", "--format=%s"]),
        "feat(auth): añade el formulario de login"
    );

    let ctx = ops::load_context(&worktree, Source::Cli, false).unwrap();
    assert_eq!(
        ops::decide_next(&ctx, None, None).action,
        Action::AbrirOActualizarPr
    );
    let unconfirmed = ops::push(&ctx, false).unwrap();
    assert!(unconfirmed.needs_confirmation);
    let pushed = ops::push(&ctx, true).unwrap();
    assert!(pushed.ok);
    assert!(
        git_trim(&sb.main, &["ls-remote", "--heads", "origin", "feat/formulario-de-login"])
            .contains("refs/heads/feat/formulario-de-login")
    );
    assert_eq!(
        pushed.details.as_deref(),
        Some("Las pruebas ya pasaron con este estado exacto del árbol de trabajo. No se repiten.")
    );

    let main_ctx = ops::load_context(&sb.main, Source::Cli, false).unwrap();
    let not_merged =
        ops::cleanup(&main_ctx, Some("feat/formulario-de-login"), false, false, true).unwrap();
    assert!(not_merged.summary.contains("no está mergeada en main"));

    git(&sb.main, &["merge", "--ff-only", "feat/formulario-de-login"], None).unwrap();
    git(&sb.main, &["push", "origin", "main"], None).unwrap();

    let main_ctx = ops::load_context(&sb.main, Source::Cli, false).unwrap();
    let cleaned =
        ops::cleanup(&main_ctx, Some("feat/formulario-de-login"), false, true, true).unwrap();
    assert!(cleaned.ok);
    assert!(!worktree.exists());
    assert_eq!(
        git_trim(&sb.main, &["branch", "--list", "feat/formulario-de-login"]),
        ""
    );
    assert_eq!(
        git_trim(&sb.main, &["ls-remote", "--heads", "origin", "feat/formulario-de-login"]),
        ""
    );

    let main_ctx = ops::load_context(&sb.main, Source::Cli, false).unwrap();
    let ops_recorded: Vec<Operation> = recall(Path::new(&main_ctx.snapshot.common_dir), None, Some(50))
        .into_iter()
        .map(|e| e.operation)
        .collect();
    for expected in [
        Operation::CrearWorktree,
        Operation::Pruebas,
        Operation::Commit,
        Operation::Push,
        Operation::Limpiar,
    ] {
        assert!(ops_recorded.contains(&expected), "falta {expected:?}");
    }
}

#[test]
fn blocks_commit_on_main_with_secret_or_with_failing_tests() {
    let sb = Sandbox::new(r#"[{"name":"unit","command":"node --version"}]"#);

    fs::write(sb.main.join("a.ts"), "export const a = 1;\n").unwrap();
    let main_ctx = ops::load_context(&sb.main, Source::Cli, false).unwrap();
    let on_main = ops::commit(
        &main_ctx,
        &CommitMessage::new(CommitType::Feat, "añade a"),
        Some(&["a.ts".to_string()]),
    )
    .unwrap();
    assert_eq!(
        on_main.summary,
        "main es una rama protegida. Crea una rama con `start`."
    );

    // I01: sin confirm, carryChanges devuelve el plan sin tocar árbol ni stash.
    let unconfirmed = ops::start(&main_ctx, "secreto", None, true, false);
    assert!(!unconfirmed.ok);
    assert!(unconfirmed.needs_confirmation);
    assert!(sb.main.join("a.ts").exists());
    assert!(git_trim(&sb.main, &["stash", "list"]).is_empty());

    let started = ops::start(&main_ctx, "secreto", None, true, true);
    assert!(started.ok);
    let details = started.details.as_deref().unwrap_or("");
    assert!(details.starts_with("Los cambios sin commit se movieron al worktree nuevo."));
    // Checkpoint: los cambios traídos van en un commit antes de lanzar un agente.
    assert!(details.contains("Haz commit antes de lanzar un agente"), "{details}");
    let data = started.data.unwrap();
    assert_eq!(data["checkpoint"]["total"].as_u64(), Some(1));
    assert_eq!(data["checkpoint"]["files"][0].as_str(), Some("a.ts"));
    let worktree = PathBuf::from(data["path"].as_str().unwrap());
    assert!(worktree.join("a.ts").exists());
    assert!(!sb.main.join("a.ts").exists());

    let fake_aws = format!("AK{}{}", "IA", "Z".repeat(16));
    fs::write(
        worktree.join("config.ts"),
        format!("export const key = \"{fake_aws}\";\n"),
    )
    .unwrap();
    let wt_ctx = ops::load_context(&worktree, Source::Cli, false).unwrap();
    let blocked = ops::commit(
        &wt_ctx,
        &CommitMessage::new(CommitType::Feat, "añade la configuración"),
        Some(&["a.ts".to_string(), "config.ts".to_string()]),
    )
    .unwrap();
    assert_eq!(
        blocked.summary,
        "El commit no se creó: la validación encontró errores."
    );
    assert!(blocked
        .details
        .as_deref()
        .unwrap_or("")
        .contains("config.ts:1. Posible access key de AWS."));

    git(&worktree, &["reset", "-q"], None).unwrap();
    fs::write(
        worktree.join(".inquisitor.json"),
        r#"{"decider":"reglas","tests":[{"name":"falla","command":"node -e \"process.exit(3)\""}]}"#,
    )
    .unwrap();
    fs::write(
        worktree.join("config.ts"),
        "export const key = process.env.KEY;\n",
    )
    .unwrap();
    let wt_ctx = ops::load_context(&worktree, Source::Cli, false).unwrap();
    let failing = ops::commit(
        &wt_ctx,
        &CommitMessage::new(CommitType::Feat, "añade la configuración"),
        Some(&[
            ".inquisitor.json".to_string(),
            "a.ts".to_string(),
            "config.ts".to_string(),
        ]),
    )
    .unwrap();
    assert_eq!(
        failing.summary,
        "El commit no se creó: las pruebas fallan."
    );
}

#[test]
fn batch_commit_resets_prestaged_secret_stops_on_error_and_runs_tests_once() {
    let sb = Sandbox::new("[]");
    let counter_file = sb.dir.join("test-runs.log");
    let counter_js = counter_file.to_string_lossy().replace('\\', "/");
    fs::write(
        sb.main.join(".inquisitor.json"),
        format!(
            r#"{{"decider":"reglas","tests":[{{"name":"count","command":"node -e \"require('fs').appendFileSync('{counter_js}', '1\\n')\""}}]}}"#
        ),
    )
    .unwrap();
    git(&sb.main, &["add", ".inquisitor.json"], None).unwrap();
    git(&sb.main, &["commit", "-m", "chore: agrega contador"], None).unwrap();
    git(&sb.main, &["push", "origin", "main"], None).unwrap();

    let main_ctx = ops::load_context(&sb.main, Source::Cli, false).unwrap();
    let started = ops::start(&main_ctx, "lote-seguro", None, false, false);
    assert!(started.ok);
    let worktree = PathBuf::from(started.data.unwrap()["path"].as_str().unwrap());

    // T7 (enmienda Senado): credencial pre-stageada en .git/index y borrada en disco.
    let fake_aws = format!("AK{}{}", "IA", "Q".repeat(16));
    fs::write(
        worktree.join("secreto.txt"),
        format!("TOKEN={fake_aws}\n"),
    )
    .unwrap();
    git(&worktree, &["add", "secreto.txt"], None).unwrap();
    fs::remove_file(worktree.join("secreto.txt")).unwrap();

    fs::write(worktree.join("uno.ts"), "export const uno = 1;\n").unwrap();
    fs::write(worktree.join("dos.ts"), "export const dos = 2;\n").unwrap();

    let wt_ctx = ops::load_context(&worktree, Source::Cli, false).unwrap();
    let batch = ops::commit_batch(
        &wt_ctx,
        &[
            ops::BatchCommit {
                files: vec!["uno.ts".into()],
                message: CommitMessage::new(CommitType::Feat, "añade uno"),
            },
            ops::BatchCommit {
                files: vec!["dos.ts".into()],
                message: CommitMessage::new(CommitType::Feat, "añade dos"),
            },
        ],
    )
    .unwrap();
    assert!(batch.ok, "fallo inesperado: {}", batch.summary);
    assert_eq!(
        fs::read_to_string(&counter_file).unwrap().lines().count(),
        1,
        "las pruebas deben correr 1 sola vez en el lote"
    );

    // Ningún commit del lote debe contener secreto.txt.
    let committed_files = git_trim(&worktree, &["log", "main..HEAD", "--name-only", "--format="]);
    assert!(
        !committed_files.contains("secreto.txt"),
        "secreto.txt entró al historial: {committed_files}"
    );
    assert!(committed_files.contains("uno.ts"));
    assert!(committed_files.contains("dos.ts"));

    // T9: editar un archivo untracked invalida la caché de pruebas.
    fs::write(worktree.join("tres.ts"), "export const tres = 3;\n").unwrap();
    let wt_ctx = ops::load_context(&worktree, Source::Cli, false).unwrap();
    let rerun = ops::test(&wt_ctx, false);
    assert!(rerun.ok);
    assert_eq!(
        fs::read_to_string(&counter_file).unwrap().lines().count(),
        2,
        "nuevo archivo untracked debe invalidar caché de pruebas"
    );

    // T7/T9: lote con secreto en el segundo commit se detiene en el índice 2 y no hace push.
    fs::write(
        worktree.join("malo.ts"),
        format!("export const k = \"{fake_aws}\";\n"),
    )
    .unwrap();
    let wt_ctx = ops::load_context(&worktree, Source::Cli, false).unwrap();
    let stopped = ops::commit_batch(
        &wt_ctx,
        &[
            ops::BatchCommit {
                files: vec!["tres.ts".into()],
                message: CommitMessage::new(CommitType::Feat, "añade tres"),
            },
            ops::BatchCommit {
                files: vec!["malo.ts".into()],
                message: CommitMessage::new(CommitType::Feat, "añade malo"),
            },
        ],
    )
    .unwrap();
    assert!(!stopped.ok);
    assert!(
        stopped.summary.contains("commit 2 de 2"),
        "resumen: {}",
        stopped.summary
    );
    assert_eq!(
        git_trim(&sb.main, &["ls-remote", "--heads", "origin", "feat/lote-seguro"]),
        "",
        "el lote no debe hacer push"
    );
}

#[test]
fn source_never_invokes_force_push_or_git_add_all() {
    let roots = [
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../crates/inquisitor-core/src"),
    ];
    for dir in roots {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let content = fs::read_to_string(&path).unwrap();
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if file_name != "worktrees.rs" {
                assert!(
                    !content.contains("\"--force\""),
                    "prohibido --force en {}",
                    path.display()
                );
            }
            assert!(
                !content.contains("\"--force-with-lease\"")
                    && !content.contains("\"--no-verify\"")
                    && !content.contains("\"--amend\"")
                    && !content.contains("\"--hard\""),
                "flag prohibida en {}",
                path.display()
            );
            assert!(
                !content.contains("\"add\", \"-A\"") && !content.contains("\"add\", \".\""),
                "prohibido git add -A / . en {}",
                path.display()
            );
        }
    }
}

#[test]
fn isolation_guards_i01_sha_i02_i03_i05_i07() {
    let sb = Sandbox::new(r#"[{"name":"ok","command":"node --version"}]"#);

    // I07: cambios sin commit en main sin carryChanges avisan cuántas rutas quedan fuera.
    fs::write(sb.main.join("pendiente.txt"), "borrador\n").unwrap();
    let main_ctx = ops::load_context(&sb.main, Source::Cli, false).unwrap();
    let wt_a = ops::start(&main_ctx, "tarea-a", None, false, false);
    assert!(wt_a.ok, "{}", wt_a.summary);
    let wt_a_data = wt_a.data.unwrap();
    assert_eq!(wt_a_data["uncommittedLeftBehind"].as_u64(), Some(1));
    // Worktree limpio: sin checkpoint pendiente.
    assert!(wt_a_data.get("checkpoint").is_none());
    assert!(wt_a
        .details
        .as_deref()
        .unwrap_or("")
        .contains("1 ruta(s) sin commit"));
    let worktree_a = PathBuf::from(wt_a_data["path"].as_str().unwrap());

    // Enmienda Senado P007-T1: un stash previo en otro worktree no se pierde cuando carryChanges usa SHA explícito.
    fs::write(worktree_a.join("otro-stash.txt"), "guardado en A\n").unwrap();
    git(
        &worktree_a,
        &["stash", "push", "--include-untracked", "-m", "stash-previo-a"],
        None,
    )
    .unwrap();
    let stash_before = git_trim(&sb.main, &["rev-parse", "refs/stash"]);

    let main_ctx = ops::load_context(&sb.main, Source::Cli, false).unwrap();
    let wt_b = ops::start(&main_ctx, "tarea-b", None, true, true);
    assert!(wt_b.ok, "{}", wt_b.summary);
    let worktree_b = PathBuf::from(wt_b.data.unwrap()["path"].as_str().unwrap());
    assert!(worktree_b.join("pendiente.txt").exists());
    // El stash previo de worktree_a sigue intacto y recuperable.
    assert_eq!(git_trim(&sb.main, &["rev-parse", "refs/stash"]), stash_before);
    git(&worktree_a, &["stash", "pop"], None).unwrap();
    assert!(worktree_a.join("otro-stash.txt").exists());

    // I02: git_commit con files rechaza stage ajeno sin alterarlo.
    fs::write(worktree_b.join("uno.ts"), "export const uno = 1;\n").unwrap();
    fs::write(worktree_b.join("dos.ts"), "export const dos = 2;\n").unwrap();
    git(&worktree_b, &["add", "uno.ts"], None).unwrap();
    let ctx_b = ops::load_context(&worktree_b, Source::Cli, false).unwrap();
    let rejected_stage = ops::commit(
        &ctx_b,
        &CommitMessage::new(CommitType::Feat, "solo dos"),
        Some(&["dos.ts".to_string()]),
    )
    .unwrap();
    assert!(!rejected_stage.ok);
    assert!(rejected_stage.summary.contains("stage"));
    assert!(rejected_stage
        .details
        .as_deref()
        .unwrap_or("")
        .contains("uno.ts"));
    // El stage ajeno quedó intacto.
    assert_eq!(
        git_trim(&worktree_b, &["diff", "--cached", "--name-only"]),
        "uno.ts"
    );

    // I03: commit parcial con cambios fuera del stage se rechaza.
    let rejected_dirty = ops::commit(
        &ctx_b,
        &CommitMessage::new(CommitType::Feat, "solo uno"),
        Some(&["uno.ts".to_string()]),
    )
    .unwrap();
    assert!(!rejected_dirty.ok);
    assert!(rejected_dirty.summary.contains("Commit parcial rechazado"));
    assert!(rejected_dirty
        .details
        .as_deref()
        .unwrap_or("")
        .contains("dos.ts"));

    // I05: remoto inaccesible produce advertencia con referencia base y fecha.
    git(
        &sb.main,
        &["remote", "set-url", "origin", "file:///ruta-inexistente-inquisitor-i05"],
        None,
    )
    .unwrap();
    let main_ctx = ops::load_context(&sb.main, Source::Cli, false).unwrap();
    let wt_c = ops::start(&main_ctx, "tarea-c", None, false, false);
    assert!(wt_c.ok, "{}", wt_c.summary);
    let details_c = wt_c.details.as_deref().unwrap_or("");
    assert!(
        details_c.contains("git fetch origin main falló") && details_c.contains("fecha:"),
        "esperaba aviso de fetch fallido, obtuve: {details_c}"
    );
}

#[test]
fn co_author_respects_defaults_flag_precedence_and_batch() {
    let sb = Sandbox::new("[]");
    let main_ctx = ops::load_context(&sb.main, Source::Cli, false).unwrap();
    let started = ops::start(&main_ctx, "coautoria-parlamento", None, false, false);
    assert!(started.ok, "{}", started.summary);
    let wt = PathBuf::from(started.data.unwrap()["path"].as_str().unwrap());

    // Sin flag ni config, el mensaje no cambia.
    fs::write(wt.join("uno.ts"), "export const a = 1;\n").unwrap();
    let ctx = ops::load_context(&wt, Source::Cli, false).unwrap();
    let c1 = ops::commit(
        &ctx,
        &CommitMessage::new(CommitType::Feat, "agrega uno"),
        Some(&["uno.ts".to_string()]),
    )
    .unwrap();
    assert!(c1.ok, "{}", c1.summary);
    let msg1 = git_trim(&wt, &["log", "-1", "--format=%B"]);
    assert!(!msg1.contains("Co-authored-by:"));

    // Con flag explícito en commit simple, agrega trailer de Parlamento.
    let parlamento = "Parlamento <369538350+parlamentoagent@users.noreply.github.com>";
    fs::write(wt.join("dos.ts"), "export const b = 2;\n").unwrap();
    let ctx = ops::load_context(&wt, Source::Cli, false).unwrap();
    let c2 = ops::commit_with_co_author(
        &ctx,
        &CommitMessage::new(CommitType::Feat, "agrega dos"),
        Some(&["dos.ts".to_string()]),
        Some(parlamento),
    )
    .unwrap();
    assert!(c2.ok, "{}", c2.summary);
    let msg2 = git_trim(&wt, &["log", "-1", "--format=%B"]);
    assert!(msg2.contains(&format!("Co-authored-by: {parlamento}")));

    // Precedencia: config en modo explicit se aplica sola, y flag "off" la desactiva.
    fs::write(
        wt.join(".inquisitor.json"),
        r#"{"coAuthor":{"name":"Parlamento","email":"369538350+parlamentoagent@users.noreply.github.com","mode":"explicit"}}"#,
    )
    .unwrap();
    let ctx = ops::load_context(&wt, Source::Cli, false).unwrap();
    let c3 = ops::commit_with_co_author(
        &ctx,
        &CommitMessage::new(CommitType::Chore, "configura coautor"),
        Some(&[".inquisitor.json".to_string()]),
        Some("off"),
    )
    .unwrap();
    assert!(c3.ok, "{}", c3.summary);
    let msg3 = git_trim(&wt, &["log", "-1", "--format=%B"]);
    assert!(!msg3.contains("Co-authored-by:"));

    // Lote (commits[]) hereda coAuthor de config (explicit) en todos los commits.
    fs::write(wt.join("tres.ts"), "export const c = 3;\n").unwrap();
    fs::write(wt.join("cuatro.ts"), "export const d = 4;\n").unwrap();
    let ctx = ops::load_context(&wt, Source::Cli, false).unwrap();
    let batch = ops::commit_batch_with_co_author(
        &ctx,
        &[
            ops::BatchCommit {
                files: vec!["tres.ts".to_string()],
                message: CommitMessage::new(CommitType::Feat, "agrega tres"),
            },
            ops::BatchCommit {
                files: vec!["cuatro.ts".to_string()],
                message: CommitMessage::new(CommitType::Feat, "agrega cuatro"),
            },
        ],
        None,
    )
    .unwrap();
    assert!(batch.ok, "{}", batch.summary);
    let log_last_two = git_trim(&wt, &["log", "-2", "--format=%B---"]);
    assert_eq!(
        log_last_two
            .matches(&format!("Co-authored-by: {parlamento}"))
            .count(),
        2
    );
}

#[test]
fn parlamento_folder_adds_co_author_without_changing_author() {
    let sb = Sandbox::new("[]");
    let main_ctx = ops::load_context(&sb.main, Source::Cli, false).unwrap();
    let started = ops::start(&main_ctx, "coautor-por-defecto", None, false, false);
    assert!(started.ok, "{}", started.summary);
    let wt = PathBuf::from(started.data.unwrap()["path"].as_str().unwrap());

    fs::create_dir_all(wt.join(".parlamento")).unwrap();
    fs::write(wt.join(".parlamento/manifest.toml"), "version = 1\n").unwrap();
    let ctx = ops::load_context(&wt, Source::Cli, false).unwrap();
    let c = ops::commit(
        &ctx,
        &CommitMessage::new(CommitType::Chore, "agrega parlamento"),
        Some(&[".parlamento/manifest.toml".to_string()]),
    )
    .unwrap();
    assert!(c.ok, "{}", c.summary);
    assert!(git_trim(&wt, &["log", "-1", "--format=%B"])
        .contains("Co-authored-by: Parlamento <369538350+parlamentoagent@users.noreply.github.com>"));
    assert_eq!(
        git_trim(&wt, &["log", "-1", "--format=%ae"]),
        "autor@users.noreply.github.com"
    );
}
