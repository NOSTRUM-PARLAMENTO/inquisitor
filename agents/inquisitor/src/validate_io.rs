use std::collections::HashSet;
use std::fs;
use std::path::Path;

use inquisitor_core::exec::git;
use inquisitor_core::validate::{
    is_binary, lines_from_text, parse_added_lines, validate_snapshot, FileSnapshot, Finding, Rule,
    Severity, ValidationReport, ValidationScope,
};

/// Fixed output format: user settings and attributes must not hide lines from the scan.
const DIFF_FLAGS: [&str; 8] = [
    "-U0",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--text",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--diff-filter=ACMR",
];

fn split_z(raw: &str) -> Vec<String> {
    raw.split('\0')
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect()
}

struct Collected {
    tracked: Vec<String>,
    untracked: Vec<String>,
    diff: String,
}

fn collect(
    root: &Path,
    scope: ValidationScope,
    has_head: bool,
    base: Option<&str>,
) -> Result<Collected, String> {
    match scope {
        ValidationScope::Commits => {
            let base_ref =
                base.ok_or_else(|| "La validación de commits necesita una referencia base.".to_string())?;
            let range = format!("{base_ref}...HEAD");
            let names = git(
                root,
                &["diff", &range, "--name-only", "-z", "--diff-filter=ACMR"],
                None,
            )
            .map_err(|e| e.to_string())?;
            let mut diff_args = vec!["diff", &range];
            diff_args.extend_from_slice(&DIFF_FLAGS);
            let mut diff = git(root, &diff_args, None).map_err(|e| e.to_string())?;

            // The net diff omits what a later commit removed, but the push publishes it.
            let commits = format!("{base_ref}..HEAD");
            let log = ["log", &commits, "--no-merges", "--format="];
            let mut name_args = log.to_vec();
            name_args.extend(["--name-only", "-z", "--diff-filter=ACMR"]);
            let history = git(root, &name_args, None).map_err(|e| e.to_string())?;
            let mut patch_args = log.to_vec();
            patch_args.push("-p");
            patch_args.extend_from_slice(&DIFF_FLAGS);
            diff.push('\n');
            diff.push_str(&git(root, &patch_args, None).map_err(|e| e.to_string())?);

            let mut tracked = split_z(&names);
            tracked.extend(split_z(&history).iter().map(|name| name.trim_start().to_string()));
            Ok(Collected {
                tracked,
                untracked: Vec::new(),
                diff,
            })
        }
        ValidationScope::Staged => {
            let names = git(
                root,
                &["diff", "--cached", "--name-only", "-z", "--diff-filter=ACMR"],
                None,
            )
            .map_err(|e| e.to_string())?;
            let mut diff_args = vec!["diff", "--cached"];
            diff_args.extend_from_slice(&DIFF_FLAGS);
            let diff = git(root, &diff_args, None).map_err(|e| e.to_string())?;
            Ok(Collected {
                tracked: split_z(&names),
                untracked: Vec::new(),
                diff,
            })
        }
        ValidationScope::All => {
            let against = if has_head { "HEAD" } else { "--cached" };
            let names = git(
                root,
                &["diff", against, "--name-only", "-z", "--diff-filter=ACMR"],
                None,
            )
            .map_err(|e| e.to_string())?;
            let mut diff_args = vec!["diff", against];
            diff_args.extend_from_slice(&DIFF_FLAGS);
            let diff = git(root, &diff_args, None).map_err(|e| e.to_string())?;
            let untracked = git(
                root,
                &["ls-files", "--others", "--exclude-standard", "-z"],
                None,
            )
            .map_err(|e| e.to_string())?;
            Ok(Collected {
                tracked: split_z(&names),
                untracked: split_z(&untracked),
                diff,
            })
        }
    }
}

pub fn validate_changes(
    root: &Path,
    scope: ValidationScope,
    max_file_size_mb: f64,
    has_head: bool,
    base: Option<&str>,
) -> Result<ValidationReport, String> {
    let collected = collect(root, scope, has_head, base)?;
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for file in collected.tracked.iter().chain(collected.untracked.iter()) {
        if seen.insert(file.clone()) {
            files.push(file.clone());
        }
    }

    let untracked_set: HashSet<&str> = collected.untracked.iter().map(String::as_str).collect();
    let mut added_by_file = parse_added_lines(&collected.diff);
    let max_bytes = max_file_size_mb * 1024.0 * 1024.0;

    let mut snapshots = Vec::with_capacity(files.len());
    for file in files {
        let absolute = root.join(&file);
        let size_bytes = fs::metadata(&absolute).map(|m| m.len()).unwrap_or(0);
        let mut added_lines = added_by_file.remove(&file).unwrap_or_default();
        if (size_bytes as f64) <= max_bytes && untracked_set.contains(file.as_str()) && size_bytes > 0
        {
            if let Ok(bytes) = fs::read(&absolute) {
                added_lines = if is_binary(&bytes) {
                    Vec::new()
                } else {
                    lines_from_text(&String::from_utf8_lossy(&bytes))
                };
            }
        }
        snapshots.push(FileSnapshot {
            path: file,
            size_bytes,
            added_lines,
        });
    }

    // Lines whose path did not match a listed file are scanned too.
    for (path, added_lines) in added_by_file {
        snapshots.push(FileSnapshot {
            path,
            size_bytes: 0,
            added_lines,
        });
    }

    let has_logs_md = root.join("logs.md").exists();
    let mut report = validate_snapshot(scope, &snapshots, max_file_size_mb, has_logs_md);
    append_cervantes_md_findings(root, &mut report);
    Ok(report)
}

/// Si el repo contiene `.cervantes.toml`, aplica validación determinista ES/EN (0 tokens)
/// a los archivos Markdown incluidos en el reporte.
fn append_cervantes_md_findings(root: &Path, report: &mut ValidationReport) {
    let Ok(Some((_, cfg))) = cervantes_core::Config::discover(root) else {
        return;
    };
    let files = report.files.clone();
    for file in files {
        let is_md = Path::new(&file)
            .extension()
            .and_then(|e| e.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("mdx"))
            .unwrap_or(false);
        if !is_md || !root.join(&file).is_file() {
            continue;
        }
        if let Ok(cerv) = cervantes_core::lint_file(root, &file, &cfg) {
            for f in cerv.findings {
                let severity = match f.severity {
                    cervantes_core::Severity::Error => Severity::Error,
                    cervantes_core::Severity::Warning | cervantes_core::Severity::Note => {
                        Severity::Aviso
                    }
                };
                report.findings.push(Finding {
                    severity,
                    rule: Rule::Documentacion,
                    file: f.file,
                    line: Some(f.line),
                    message: format!("cervantes R{}: {} ({})", f.rule, f.reason, f.suggestion),
                });
            }
        }
    }
    report.ok = !report.findings.iter().any(|f| f.severity == Severity::Error);
}

/// Si el repo contiene `.cervantes.toml`, valida el mensaje de commit a 0 tokens.
pub fn validate_commit_with_cervantes(root: &Path, formatted_message: &str) -> Result<(), String> {
    let Ok(Some((_, cfg))) = cervantes_core::Config::discover(root) else {
        return Ok(());
    };
    let report = cervantes_core::lint_commit_message(formatted_message, &cfg);
    if report.verdict == cervantes_core::Verdict::Rejected {
        Err(report.format_compact())
    } else {
        Ok(())
    }
}
