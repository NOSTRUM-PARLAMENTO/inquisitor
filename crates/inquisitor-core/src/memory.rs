use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::actions::Action;

const MAX_LINES: usize = 500;
const KEEP_LINES: usize = 300;
const DEFAULT_RECALL_LIMIT: usize = 20;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "kebab-case")]
pub enum Operation {
    Decidir,
    Validar,
    Pruebas,
    Commit,
    CrearWorktree,
    Push,
    Pr,
    PrComentario,
    PrMerge,
    Limpiar,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Cli,
    Mcp,
}

/// Una línea de `<git-common-dir>/inquisitor/memory.jsonl`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct MemoryEntry {
    pub at: String,
    pub operation: Operation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
    pub branch: Option<String>,
    pub fingerprint: String,
    pub ok: bool,
    pub summary: String,
    pub source: Source,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NewMemoryEntry {
    pub operation: Operation,
    pub action: Option<Action>,
    pub branch: Option<String>,
    pub fingerprint: String,
    pub ok: bool,
    pub summary: String,
    pub source: Source,
}

/// La memoria vive en la carpeta común de git: todos los worktrees la comparten y git no la versiona.
pub fn memory_file(common_dir: &Path) -> PathBuf {
    common_dir.join("inquisitor").join("memory.jsonl")
}

fn read_lines(file: &Path) -> Vec<String> {
    let Ok(content) = fs::read_to_string(file) else {
        return Vec::new();
    };
    content
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// Cada proceso solo agrega líneas: la CLI y el servidor MCP escriben a la vez sin perder entradas.
pub fn remember(common_dir: &Path, entry: NewMemoryEntry) -> Result<MemoryEntry, String> {
    let file = memory_file(common_dir);
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let full = MemoryEntry {
        at: now_iso_utc(),
        operation: entry.operation,
        action: entry.action,
        branch: entry.branch,
        fingerprint: entry.fingerprint,
        ok: entry.ok,
        summary: entry.summary,
        source: entry.source,
    };
    let serialized = serde_json::to_string(&full).map_err(|error| error.to_string())?;
    let mut handle = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        .map_err(|error| error.to_string())?;
    writeln!(handle, "{serialized}").map_err(|error| error.to_string())?;
    drop(handle);

    let lines = read_lines(&file);
    // `Plan 034` L-04: deterministic 0-token FAIL->PASS lesson draft capture for Validar/Pruebas.
    if full.ok && matches!(full.operation, Operation::Validar | Operation::Pruebas) && lines.len() >= 2
    {
        if let Ok(prev) = serde_json::from_str::<MemoryEntry>(&lines[lines.len() - 2]) {
            if !prev.ok && prev.operation == full.operation {
                if let Ok(Some(store)) = darwin_core::lessons::LessonStore::open_from_env() {
                    let repo_root = common_dir.parent().unwrap_or(common_dir);
                    let op_label = match full.operation {
                        Operation::Validar => "inquisitor-validar",
                        Operation::Pruebas => "inquisitor-pruebas",
                        _ => "inquisitor-check",
                    };
                    let _ = store.capture_fail_to_pass(
                        repo_root,
                        op_label,
                        &prev.summary,
                        darwin_core::lessons::now_epoch_secs(),
                    );
                }
            }
        }
    }
    if lines.len() > MAX_LINES {
        let kept = &lines[lines.len() - KEEP_LINES..];
        let compacted = format!("{}\n", kept.join("\n"));
        fs::write(&file, compacted).map_err(|error| error.to_string())?;
    }
    Ok(full)
}

pub fn recall(
    common_dir: &Path,
    branch: Option<Option<&str>>,
    limit: Option<usize>,
) -> Vec<MemoryEntry> {
    let mut entries: Vec<MemoryEntry> = read_lines(&memory_file(common_dir))
        .into_iter()
        .filter_map(|line| serde_json::from_str::<MemoryEntry>(&line).ok())
        .filter(|entry| match branch {
            None => true,
            Some(expected) => entry.branch.as_deref() == expected,
        })
        .collect();
    let max = limit.unwrap_or(DEFAULT_RECALL_LIMIT);
    let start = entries.len().saturating_sub(max);
    entries.drain(..start);
    entries.reverse();
    entries
}

pub fn tests_passed_for(common_dir: &Path, fingerprint: &str) -> bool {
    recall(common_dir, None, Some(MAX_LINES))
        .into_iter()
        .find(|entry| entry.operation == Operation::Pruebas && entry.fingerprint == fingerprint)
        .is_some_and(|entry| entry.ok)
}

fn now_iso_utc() -> String {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let total_seconds = duration.as_secs();
    let millis = duration.subsec_millis();

    let secs_of_day = total_seconds % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil_from_days algorithm (UTC, proleptic Gregorian).
    let z = (total_seconds / 86_400) as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if month <= 2 { 1 } else { 0 };

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l04_fail_to_pass_in_repo_without_parlamento_emits_one_draft_lesson_at_zero_tokens() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("inq_l04_{}_{nanos}", std::process::id()));
        let common_dir = root.join("fake_repo").join(".git");
        let lessons_file = root.join("external_lessons.jsonl");
        fs::create_dir_all(&common_dir).unwrap();
        std::env::set_var(darwin_core::lessons::LESSONS_ENV, &lessons_file);

        let fail = NewMemoryEntry {
            operation: Operation::Pruebas,
            action: None,
            branch: Some("feat/test".into()),
            fingerprint: "fp1".into(),
            ok: false,
            summary: "cargo test failed".into(),
            source: Source::Cli,
        };
        let pass = NewMemoryEntry {
            operation: Operation::Pruebas,
            action: None,
            branch: Some("feat/test".into()),
            fingerprint: "fp2".into(),
            ok: true,
            summary: "cargo test passed".into(),
            source: Source::Cli,
        };
        remember(&common_dir, fail).unwrap();
        remember(&common_dir, pass).unwrap();

        let store = darwin_core::lessons::LessonStore::open(&lessons_file).unwrap();
        let list = store.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].status, darwin_core::lessons::LessonStatus::Draft);

        std::env::remove_var(darwin_core::lessons::LESSONS_ENV);
        let _ = fs::remove_dir_all(&root);
    }
}
