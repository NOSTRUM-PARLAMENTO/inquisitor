use std::path::{Path, PathBuf};

use inquisitor_core::actions::Action;
use inquisitor_core::commit::CommitType;
use inquisitor_core::exec::{git, try_git};
use inquisitor_core::repo::{is_dirty, RepoSnapshot};
use inquisitor_core::worktree::{branch_for_task, find_worktree_for_task, slugify};
use serde::Serialize;

/// Por defecto los worktrees viven junto al repositorio: `<padre>/<repo>.worktrees/<tarea>`.
pub fn worktree_path_for(main_root: &Path, slug: &str, worktree_root: Option<&str>) -> PathBuf {
    let base = match worktree_root {
        Some(custom) => PathBuf::from(custom),
        None => {
            let parent = main_root.parent().unwrap_or(main_root);
            let name = main_root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "repo".to_string());
            parent.join(format!("{name}.worktrees"))
        }
    };
    base.join(slug)
}

#[derive(Serialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct StartTaskResult {
    pub action: Action,
    pub path: String,
    pub branch: String,
    pub carried_changes: bool,
    pub uncommitted_left_behind: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

fn drop_stash_by_sha(cwd: &Path, sha: &str) -> Result<(), String> {
    let list = git(cwd, &["stash", "list", "--format=%gd %H"], None).map_err(|e| e.to_string())?;
    for line in list.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(ref_name), Some(hash)) = (parts.next(), parts.next()) {
            if hash == sha {
                git(cwd, &["stash", "drop", ref_name], None).map_err(|e| e.to_string())?;
                return Ok(());
            }
        }
    }
    Ok(())
}

pub fn start_task(
    snapshot: &RepoSnapshot,
    task: &str,
    commit_type: CommitType,
    worktree_root: Option<&str>,
    carry_changes: bool,
) -> Result<StartTaskResult, String> {
    let dirty_count = snapshot.state.files.len();
    if let Some(existing) = find_worktree_for_task(&snapshot.state.worktrees, task) {
        if let Some(branch) = &existing.branch {
            let mut warnings = Vec::new();
            if dirty_count > 0 {
                warnings.push(format!(
                    "Hay {dirty_count} ruta(s) sin commit en {} que no estarán en el worktree.",
                    snapshot.root
                ));
            }
            return Ok(StartTaskResult {
                action: Action::UsarWorktreeExistente,
                path: existing.path.clone(),
                branch: branch.clone(),
                carried_changes: false,
                uncommitted_left_behind: dirty_count,
                warnings,
            });
        }
    }

    let slug = slugify(task);
    if slug.is_empty() {
        return Err(format!(
            "La tarea \"{task}\" no produce un nombre de rama válido."
        ));
    }
    if snapshot.head.is_none() {
        return Err(
            "El repositorio no tiene commits. Crea el primer commit en la rama principal."
                .to_string(),
        );
    }

    let branch = branch_for_task(task, commit_type);
    let main_root = Path::new(&snapshot.main_root);
    let target = worktree_path_for(main_root, &slug, worktree_root);
    if target.exists() {
        return Err(format!(
            "La carpeta {} ya existe y no es un worktree de este repositorio.",
            target.display()
        ));
    }

    let mut warnings = Vec::new();
    if snapshot.has_remote {
        if let Err(fetch_err) = git(
            main_root,
            &["fetch", "origin", &snapshot.state.default_branch],
            None,
        ) {
            let base_date = try_git(main_root, &["log", "-1", "--format=%ci", &snapshot.base_ref])
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "desconocida".to_string());
            warnings.push(format!(
                "git fetch origin {} falló ({fetch_err}); el worktree parte de la base local {} (fecha: {base_date}).",
                snapshot.state.default_branch, snapshot.base_ref
            ));
        }
    }
    let ref_name = format!("refs/heads/{branch}");
    let branch_exists = try_git(main_root, &["rev-parse", "--verify", "-q", &ref_name]).is_some();

    let root = Path::new(&snapshot.root);
    let carry = carry_changes && is_dirty(&snapshot.state);
    let stash_sha = if carry {
        let msg = format!("inquisitor: {branch}");
        git(root, &["stash", "push", "--include-untracked", "-m", &msg], None)
            .map_err(|e| e.to_string())?;
        Some(
            git(root, &["rev-parse", "refs/stash"], None)
                .map_err(|e| e.to_string())?
                .trim()
                .to_string(),
        )
    } else {
        None
    };

    let target_str = target.to_string_lossy().into_owned();
    let add_result = if branch_exists {
        git(main_root, &["worktree", "add", &target_str, &branch], None)
    } else {
        // `--no-track`: sin él, la rama nueva sigue a origin/main y `git push` apuntaría a main.
        git(
            main_root,
            &[
                "worktree",
                "add",
                "--no-track",
                "-b",
                &branch,
                &target_str,
                &snapshot.base_ref,
            ],
            None,
        )
    };

    if let Err(error) = add_result {
        if let Some(sha) = stash_sha.as_deref() {
            if git(root, &["stash", "apply", sha], None).is_ok() {
                let _ = drop_stash_by_sha(root, sha);
            }
        }
        return Err(error.to_string());
    }

    if let Some(sha) = stash_sha.as_deref() {
        if let Err(error) = git(&target, &["stash", "apply", sha], None) {
            // Git conserva el stash: deshace lo que creó esta llamada y devuelve los cambios por SHA explícito.
            let undo = || -> Result<(), String> {
                let run = |cwd: &Path, args: &[&str]| {
                    git(cwd, args, None).map(|_| ()).map_err(|e| e.to_string())
                };
                run(main_root, &["worktree", "remove", "--force", &target_str])?;
                if !branch_exists {
                    run(main_root, &["branch", "-D", &branch])?;
                }
                run(root, &["stash", "apply", sha])?;
                drop_stash_by_sha(root, sha)
            };
            return Err(match undo() {
                Ok(()) => format!(
                    "Los cambios chocan con {branch}. No creé el worktree y los cambios siguen en {}.\n{error}",
                    root.display()
                ),
                Err(undo_error) => format!(
                    "Los cambios chocan con {branch} y no pude deshacer todo. Siguen en `git stash list` (SHA {sha}).\n{error}\n{undo_error}"
                ),
            });
        }
        let _ = drop_stash_by_sha(main_root, sha);
    }

    let uncommitted_left_behind = if carry { 0 } else { dirty_count };
    if uncommitted_left_behind > 0 {
        warnings.push(format!(
            "Hay {uncommitted_left_behind} ruta(s) sin commit en {} que no estarán en el worktree.",
            snapshot.root
        ));
    }

    Ok(StartTaskResult {
        action: Action::CrearWorktreeYRama,
        path: target_str,
        branch,
        carried_changes: carry,
        uncommitted_left_behind,
        warnings,
    })
}

#[derive(Serialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CleanupResult {
    pub removed_worktree: Option<String>,
    pub deleted_branch: bool,
    pub deleted_remote: bool,
}

/// `force_delete`: la rama se mergeó con squash o se abandona. `git branch -d` no reconoce un squash como merge.
pub fn cleanup_branch(
    snapshot: &RepoSnapshot,
    branch: &str,
    force_delete: bool,
    delete_remote: bool,
) -> Result<CleanupResult, String> {
    let worktree = snapshot
        .state
        .worktrees
        .iter()
        .find(|w| w.branch.as_deref() == Some(branch));
    if worktree.is_some_and(|w| w.is_main) {
        return Err(format!(
            "La rama {branch} está activa en el worktree principal. Cambia a {} antes.",
            snapshot.state.default_branch
        ));
    }

    let cwd = Path::new(&snapshot.main_root);
    if let Some(wt) = worktree {
        git(cwd, &["worktree", "remove", &wt.path], None).map_err(|e| e.to_string())?;
    }
    git(
        cwd,
        &["branch", if force_delete { "-D" } else { "-d" }, branch],
        None,
    )
    .map_err(|e| e.to_string())?;

    let deleted_remote = delete_remote
        && snapshot.has_remote
        && try_git(cwd, &["push", "origin", "--delete", branch]).is_some();

    git(cwd, &["worktree", "prune"], None).map_err(|e| e.to_string())?;
    if snapshot.has_remote {
        let _ = try_git(cwd, &["fetch", "--prune", "origin"]);
    }

    Ok(CleanupResult {
        removed_worktree: worktree.map(|w| w.path.clone()),
        deleted_branch: true,
        deleted_remote,
    })
}
