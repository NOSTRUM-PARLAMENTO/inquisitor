use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use inquisitor::env_file::load_env_file;
use inquisitor::operations as ops;
use inquisitor_core::exec::git;
use inquisitor_core::memory::Source;

static NEXT: AtomicU32 = AtomicU32::new(0);
static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    account: Option<OsString>,
    path: Option<OsString>,
}

impl EnvGuard {
    fn new(bin_dir: &Path) -> Self {
        let account = std::env::var_os("INQUISITOR_GITHUB_ACCOUNT");
        let path = std::env::var_os("PATH");
        std::env::remove_var("INQUISITOR_GITHUB_ACCOUNT");

        let mut dirs = vec![bin_dir.to_path_buf()];
        if let Some(existing) = &path {
            dirs.extend(std::env::split_paths(existing));
        }
        let joined = std::env::join_paths(dirs).unwrap();
        std::env::set_var("PATH", joined);

        Self { account, path }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.account {
            Some(val) => std::env::set_var("INQUISITOR_GITHUB_ACCOUNT", val),
            None => std::env::remove_var("INQUISITOR_GITHUB_ACCOUNT"),
        }
        match &self.path {
            Some(val) => std::env::set_var("PATH", val),
            None => std::env::remove_var("PATH"),
        }
    }
}

struct TempEnvRepo {
    dir: PathBuf,
    repo: PathBuf,
    bin: PathBuf,
}

impl TempEnvRepo {
    fn new(gh_account: &str) -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("inquisitor-env-{}-{id}", std::process::id()));
        let remote = dir.join("remote.git");
        let repo = dir.join("app");
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();

        let remote_str = remote.to_string_lossy().into_owned();
        let repo_str = repo.to_string_lossy().into_owned();
        git(&dir, &["init", "--bare", "-b", "main", &remote_str], None).unwrap();
        git(&dir, &["init", "-b", "main", &repo_str], None).unwrap();
        for (key, value) in [
            ("user.name", "Prueba"),
            ("user.email", "autor@users.noreply.github.com"),
            ("core.autocrlf", "false"),
        ] {
            git(&repo, &["config", key, value], None).unwrap();
        }
        fs::write(
            repo.join(".inquisitor.json"),
            r#"{"decider":"reglas","tests":[]}"#,
        )
        .unwrap();
        fs::write(repo.join(".gitignore"), ".env\n").unwrap();
        git(&repo, &["add", ".inquisitor.json", ".gitignore"], None).unwrap();
        git(&repo, &["commit", "-m", "chore: inicia el proyecto"], None).unwrap();
        git(&repo, &["remote", "add", "origin", &remote_str], None).unwrap();
        git(&repo, &["push", "-u", "origin", "main"], None).unwrap();
        git(&repo, &["remote", "set-head", "origin", "main"], None).unwrap();

        git(&repo, &["checkout", "-b", "feat/prueba-env"], None).unwrap();
        fs::write(repo.join("nota.txt"), "hola\n").unwrap();
        git(&repo, &["add", "nota.txt"], None).unwrap();
        git(&repo, &["commit", "-m", "feat: agrega nota"], None).unwrap();

        write_fake_gh(&bin, gh_account);

        Self { dir, repo, bin }
    }
}

impl Drop for TempEnvRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(unix)]
fn write_fake_gh(bin: &Path, account: &str) {
    use std::os::unix::fs::PermissionsExt;

    let path = bin.join("gh");
    fs::write(&path, format!("#!/bin/sh\nprintf '%s\\n' '{account}'\n")).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
}

#[cfg(windows)]
fn write_fake_gh(bin: &Path, account: &str) {
    let path = bin.join("gh.cmd");
    fs::write(&path, format!("@echo off\r\necho {account}\r\n")).unwrap();
}

fn prepend_path(bin: &Path) -> OsString {
    let mut dirs = vec![bin.to_path_buf()];
    if let Some(existing) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&existing));
    }
    std::env::join_paths(dirs).unwrap()
}

#[test]
fn push_fails_when_gh_account_differs_from_agent_env_file() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let sb = TempEnvRepo::new("cuenta-b");
    let _env = EnvGuard::new(&sb.bin);

    let agent_env = sb.dir.join("agent.env");
    fs::write(&agent_env, "INQUISITOR_GITHUB_ACCOUNT=cuenta-a\n").unwrap();
    load_env_file(&agent_env);

    let ctx = ops::load_context(&sb.repo, Source::Cli, false).unwrap();
    let result = ops::push(&ctx, true).unwrap();

    assert!(!result.ok);
    assert_eq!(
        result.summary,
        "La cuenta activa de gh es cuenta-b. Se espera cuenta-a."
    );
    let remote_branch = git(
        &sb.repo,
        &["ls-remote", "--heads", "origin", "feat/prueba-env"],
        None,
    )
    .unwrap();
    assert_eq!(remote_branch.trim(), "");
}

#[test]
fn push_ignores_env_file_in_observed_repo() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let sb = TempEnvRepo::new("cuenta-b");
    let _env = EnvGuard::new(&sb.bin);

    fs::write(sb.repo.join(".env"), "INQUISITOR_GITHUB_ACCOUNT=cuenta-a\n").unwrap();
    load_env_file(&sb.dir.join("inexistente.env"));

    let ctx = ops::load_context(&sb.repo, Source::Cli, false).unwrap();
    assert_eq!(ctx.config.github_account, None);

    let result = ops::push(&ctx, true).unwrap();
    assert!(result.ok, "{}", result.summary);
    assert!(!result.summary.contains("cuenta"), "{}", result.summary);
    let remote_branch = git(
        &sb.repo,
        &["ls-remote", "--heads", "origin", "feat/prueba-env"],
        None,
    )
    .unwrap();
    assert!(remote_branch.contains("refs/heads/feat/prueba-env"));

    if !Path::new(env!("CARGO_MANIFEST_DIR")).join(".env").exists() {
        let sb_bin = TempEnvRepo::new("cuenta-b");
        fs::write(
            sb_bin.repo.join(".env"),
            "INQUISITOR_GITHUB_ACCOUNT=cuenta-a\n",
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_inquisitor"))
            .args(["push", "--yes"])
            .current_dir(&sb_bin.repo)
            .env_remove("INQUISITOR_GITHUB_ACCOUNT")
            .env("PATH", prepend_path(&sb_bin.bin))
            .output()
            .unwrap();
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.status.success(), "{combined}");
        assert!(!combined.contains("cuenta"), "{combined}");
        let pushed = git(
            &sb_bin.repo,
            &["ls-remote", "--heads", "origin", "feat/prueba-env"],
            None,
        )
        .unwrap();
        assert!(pushed.contains("refs/heads/feat/prueba-env"));
    }
}
