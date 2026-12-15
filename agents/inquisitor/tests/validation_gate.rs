use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use inquisitor::validate_io::validate_changes;
use inquisitor_core::exec::git;
use inquisitor_core::validate::{Rule, ValidationScope};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Repo(PathBuf);

impl Repo {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("inquisitor-gate-{}-{id}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let repo = Self(dir);
        repo.git(&["init", "-b", "main"]);
        repo.git(&["config", "user.name", "Prueba"]);
        repo.git(&["config", "user.email", "autor@users.noreply.github.com"]);
        repo.git(&["config", "core.autocrlf", "false"]);
        repo.write("a.txt", b"a\n");
        repo.commit();
        repo.git(&["switch", "-c", "feat/x"]);
        repo
    }

    fn git(&self, args: &[&str]) {
        git(&self.0, args, None).unwrap();
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        fs::write(self.0.join(name), bytes).unwrap();
    }

    fn commit(&self) {
        self.git(&["add", "."]);
        self.git(&["commit", "-m", "c"]);
    }

    fn rules(&self, scope: ValidationScope) -> Vec<Rule> {
        let report = validate_changes(&self.0, scope, 5.0, true, Some("main")).unwrap();
        report.findings.into_iter().map(|finding| finding.rule).collect()
    }

    fn staged(&self, name: &str, bytes: &[u8]) -> Vec<Rule> {
        self.write(name, bytes);
        self.git(&["add", "."]);
        self.rules(ValidationScope::Staged)
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn token() -> String {
    format!("ghp{}{}\n", "_", "x".repeat(36))
}

#[test]
fn a_line_that_looks_like_a_header_does_not_hide_the_rest() {
    for first in ["++ falso", "++ b/otro.txt", "++ /dev/null", "@@ -1 +1 @@"] {
        let text = format!("{first}\n{}", token());
        assert_eq!(Repo::new().staged("b.txt", text.as_bytes()), [Rule::Secreto], "{first}");
    }
}

#[test]
fn a_removed_line_that_looks_like_a_header_does_not_hide_the_rest() {
    let repo = Repo::new();
    repo.write("b.txt", b"-- a/x\nfin\n");
    repo.commit();
    let text = format!("{}fin\n", token());
    assert_eq!(repo.staged("b.txt", text.as_bytes()), [Rule::Secreto]);
}

#[test]
fn every_path_is_scanned() {
    for name in ["con espacio.txt", "clavé.txt", "it's.txt"] {
        let rules = Repo::new().staged(name, token().as_bytes());
        assert_eq!(rules, [Rule::Secreto], "{name}");
    }
}

#[test]
fn diff_settings_do_not_hide_lines() {
    for key in ["diff.mnemonicPrefix", "diff.noprefix"] {
        let repo = Repo::new();
        repo.git(&["config", key, "true"]);
        assert_eq!(repo.staged("b.txt", token().as_bytes()), [Rule::Secreto], "{key}");
    }
    for attribute in ["*.txt -diff\n", "*.txt binary\n"] {
        let repo = Repo::new();
        repo.write(".git/info/attributes", attribute.as_bytes());
        assert_eq!(repo.staged("b.txt", token().as_bytes()), [Rule::Secreto], "{attribute}");
    }
}

#[test]
fn utf16_is_scanned() {
    let bytes: Vec<u8> = [0xFEFF]
        .into_iter()
        .chain(token().encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    assert_eq!(Repo::new().staged("b.txt", &bytes), [Rule::Secreto]);
}

#[test]
fn the_push_scope_sees_what_a_later_commit_removed() {
    let repo = Repo::new();
    repo.write("b.txt", token().as_bytes());
    repo.write(".env", b"X=1\n");
    repo.commit();
    repo.git(&["rm", "b.txt", ".env"]);
    repo.git(&["commit", "-m", "r"]);
    let rules = repo.rules(ValidationScope::Commits);
    assert!(rules.contains(&Rule::Secreto), "{rules:?}");
    assert!(rules.contains(&Rule::ArchivoProhibido), "{rules:?}");
}

#[test]
fn the_push_scope_ignores_commits_already_in_the_base() {
    let repo = Repo::new();
    repo.git(&["switch", "main"]);
    repo.write("b.txt", token().as_bytes());
    repo.commit();
    repo.git(&["switch", "feat/x"]);
    repo.git(&["merge", "main"]);
    repo.write("c.txt", b"limpio\n");
    repo.commit();
    assert_eq!(repo.rules(ValidationScope::Commits), []);
}

#[test]
fn clean_text_and_binary_pass() {
    let repo = Repo::new();
    assert_eq!(repo.staged("b.txt", b"hola\n"), []);
    assert_eq!(repo.staged("b.bin", &[0, 159, 146, 150, 10, 0, 255]), []);
}
