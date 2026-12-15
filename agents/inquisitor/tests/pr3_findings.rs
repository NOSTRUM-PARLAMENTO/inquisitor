use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use inquisitor_core::exec::git;

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Lab(PathBuf);

impl Lab {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("inquisitor-pr3-{}-{id}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// Runs the binary with an isolated home directory.
    fn run(&self, cwd: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_inquisitor"))
            .args(args)
            .current_dir(cwd)
            .env("USERPROFILE", &self.0)
            .env("HOME", &self.0)
            .output()
            .unwrap()
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    fn repo(&self) -> PathBuf {
        let (repo, remote) = (self.0.join("app"), self.0.join("remote.git"));
        let path = |dir: &Path| dir.to_string_lossy().into_owned();
        git(&self.0, &["init", "--bare", "-b", "main", &path(&remote)], None).unwrap();
        git(&self.0, &["init", "-b", "main", &path(&repo)], None).unwrap();
        for (key, value) in [
            ("user.name", "Prueba"),
            ("user.email", "autor@users.noreply.github.com"),
            ("core.autocrlf", "false"),
        ] {
            git(&repo, &["config", key, value], None).unwrap();
        }
        fs::write(repo.join("a.txt"), "a\n").unwrap();
        git(&repo, &["add", "."], None).unwrap();
        git(&repo, &["commit", "-m", "i"], None).unwrap();
        git(&repo, &["remote", "add", "origin", &path(&remote)], None).unwrap();
        git(&repo, &["push", "-u", "origin", "main"], None).unwrap();
        git(&repo, &["remote", "set-head", "origin", "main"], None).unwrap();
        repo
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn register_never_overwrites_a_cursor_file_it_cannot_read() {
    for bytes in [
        &b"{ \"mcpServers\": { \"otro\": {}, } }"[..],
        b"{ // nota\n}",
        b"{ \"mcpServers\": {",
        b"[]",
        b"{ \"mcpServers\": [] }",
        b"{ \"x\": \"\xff\" }",
    ] {
        let lab = Lab::new();
        let file = lab.write(".cursor/mcp.json", bytes);
        let output = lab.run(&lab.0, &["register", "--cursor"]);
        assert!(!output.status.success(), "{}", text(&output));
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }
}

#[test]
fn register_keeps_other_cursor_servers() {
    for prefix in ["", "\u{feff}"] {
        let lab = Lab::new();
        let json = format!("{prefix}{{ \"mcpServers\": {{ \"otro\": {{ \"command\": \"x\" }} }} }}");
        let file = lab.write(".cursor/mcp.json", json.as_bytes());
        assert!(lab.run(&lab.0, &["register", "--cursor"]).status.success());
        let saved = fs::read_to_string(&file).unwrap();
        assert!(saved.contains("\"otro\"") && saved.contains("\"inquisitor\""), "{saved}");
    }
}

#[test]
fn register_creates_missing_files_and_accepts_empty_ones() {
    let lab = Lab::new();
    assert!(lab.run(&lab.0, &["register", "--cursor", "--codex"]).status.success());
    assert!(lab.0.join(".cursor/mcp.json").is_file() && lab.0.join(".codex/config.toml").is_file());
    lab.write(".cursor/mcp.json", b"");
    assert!(lab.run(&lab.0, &["register", "--cursor"]).status.success());
}

#[test]
fn register_never_overwrites_a_codex_file_it_cannot_read() {
    let lab = Lab::new();
    let bytes = b"model = \"\xff\"\n";
    let file = lab.write(".codex/config.toml", bytes);
    assert!(!lab.run(&lab.0, &["register", "--codex"]).status.success());
    assert_eq!(fs::read(&file).unwrap(), bytes);
}

#[test]
fn a_failed_client_does_not_stop_the_others() {
    let lab = Lab::new();
    let bytes = b"{ roto";
    let file = lab.write(".cursor/mcp.json", bytes);
    let output = lab.run(&lab.0, &["register", "--cursor", "--codex"]);
    assert!(!output.status.success());
    assert_eq!(fs::read(&file).unwrap(), bytes);
    let codex = fs::read_to_string(lab.0.join(".codex/config.toml")).unwrap();
    assert!(codex.contains("[mcp_servers.inquisitor]"), "{codex}");
}

#[test]
fn init_never_overwrites_files_it_cannot_read() {
    let lab = Lab::new();
    let repo = lab.repo();
    let bytes = b"# Reglas \xff\n";
    let file = lab.write("app/AGENTS.md", bytes);
    let output = lab.run(&repo, &["init", "--agents-md"]);
    assert!(!output.status.success(), "AGENTS.md: {}", text(&output));
    assert_eq!(fs::read(&file).unwrap(), bytes, "AGENTS.md");
}

#[test]
fn a_carry_that_conflicts_restores_everything() {
    for existing_branch in [false, true] {
        let lab = Lab::new();
        let repo = lab.repo();
        if existing_branch {
            git(&repo, &["branch", "feat/mover"], None).unwrap();
        }
        fs::write(repo.join("a.txt"), "local\n").unwrap();
        git(&repo, &["commit", "-am", "local"], None).unwrap();
        fs::write(repo.join("a.txt"), "sucio\n").unwrap();
        fs::write(repo.join("nuevo.txt"), "nuevo\n").unwrap();

        for _ in 0..2 {
            let output = lab.run(&repo, &["start", "mover", "--carry", "--yes"]);
            assert!(!output.status.success(), "{}", text(&output));
            assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "sucio\n");
            assert_eq!(fs::read_to_string(repo.join("nuevo.txt")).unwrap(), "nuevo\n");
            assert_eq!(git(&repo, &["stash", "list"], None).unwrap(), "");
            let worktrees = git(&repo, &["worktree", "list"], None).unwrap();
            assert_eq!(worktrees.lines().count(), 1, "{worktrees}");
            let branch = git(&repo, &["branch", "--list", "feat/mover"], None).unwrap();
            assert_eq!(!branch.is_empty(), existing_branch, "{branch}");
        }
    }
}

#[test]
fn a_carry_into_an_existing_worktree_says_the_changes_stayed() {
    let lab = Lab::new();
    let repo = lab.repo();
    assert!(lab.run(&repo, &["start", "mover"]).status.success());
    fs::write(repo.join("a.txt"), "sucio\n").unwrap();
    let output = text(&lab.run(&repo, &["start", "mover", "--carry"]));
    assert!(output.contains("no se movieron"), "{output}");
    assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "sucio\n");
}

#[test]
fn a_clean_carry_moves_the_changes() {
    let lab = Lab::new();
    let repo = lab.repo();
    fs::write(repo.join("a.txt"), "sucio\n").unwrap();
    let output = lab.run(&repo, &["start", "mover", "--carry", "--yes"]);
    assert!(output.status.success(), "{}", text(&output));
    let moved = lab.0.join("app.worktrees/mover/a.txt");
    assert_eq!(fs::read_to_string(moved).unwrap(), "sucio\n");
    assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "a\n");
}
