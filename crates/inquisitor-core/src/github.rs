use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::exec::{exec, gh, CommandError, ExecOptions};
use crate::repo::{Checks, PrInfo, PrState};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum MergeMethod {
    Squash,
    Merge,
    Rebase,
}

impl MergeMethod {
    pub fn flag(self) -> &'static str {
        match self {
            MergeMethod::Squash => "--squash",
            MergeMethod::Merge => "--merge",
            MergeMethod::Rebase => "--rebase",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
pub struct RollupItem {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub conclusion: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
}

const FAILED_STATES: &[&str] = &[
    "FAILURE",
    "ERROR",
    "CANCELLED",
    "TIMED_OUT",
    "ACTION_REQUIRED",
    "STARTUP_FAILURE",
];

pub fn summarize_checks(rollup: &[RollupItem]) -> Checks {
    if rollup.is_empty() {
        return Checks::None;
    }
    let has_failed = rollup.iter().any(|item| {
        item.conclusion
            .as_deref()
            .is_some_and(|c| FAILED_STATES.contains(&c))
            || item
                .state
                .as_deref()
                .is_some_and(|s| FAILED_STATES.contains(&s))
    });
    if has_failed {
        return Checks::Failure;
    }
    let pending = rollup.iter().any(|item| {
        item.status
            .as_deref()
            .is_some_and(|status| status != "COMPLETED")
            || matches!(item.state.as_deref(), Some("PENDING" | "EXPECTED"))
    });
    if pending {
        Checks::Pending
    } else {
        Checks::Success
    }
}

const PR_FIELDS: &str =
    "number,url,state,isDraft,title,baseRefName,headRefName,reviewDecision,statusCheckRollup";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPrView {
    number: u64,
    url: String,
    state: PrState,
    is_draft: bool,
    title: String,
    base_ref_name: String,
    head_ref_name: String,
    #[serde(default)]
    review_decision: Option<String>,
    #[serde(default)]
    status_check_rollup: Option<Vec<RollupItem>>,
}

/// Devuelve `None` si `gh` no está instalado, no hay remoto de GitHub o la rama no tiene PR.
pub fn read_pr(root: &Path, branch: &str) -> Option<PrInfo> {
    let result = exec(
        "gh",
        &["pr", "view", branch, "--json", PR_FIELDS],
        ExecOptions {
            cwd: root,
            input: None,
            timeout_ms: Some(20_000),
            shell: false,
            envs: &[],
        },
    );
    if result.code != 0 {
        return None;
    }
    let raw: RawPrView = serde_json::from_str(&result.stdout).ok()?;
    let review_decision = raw.review_decision.filter(|s| !s.is_empty());
    let checks = summarize_checks(raw.status_check_rollup.as_deref().unwrap_or(&[]));
    Some(PrInfo {
        number: raw.number,
        url: raw.url,
        state: raw.state,
        is_draft: raw.is_draft,
        title: raw.title,
        base_ref_name: raw.base_ref_name,
        head_ref_name: raw.head_ref_name,
        review_decision,
        checks,
    })
}

pub fn active_github_account(root: &Path) -> Option<String> {
    let result = exec(
        "gh",
        &["api", "user", "--jq", ".login"],
        ExecOptions {
            cwd: root,
            input: None,
            timeout_ms: Some(20_000),
            shell: false,
            envs: &[],
        },
    );
    if result.code != 0 {
        return None;
    }
    let login = result.stdout.trim();
    (!login.is_empty()).then(|| login.to_string())
}

pub fn create_pr(
    root: &Path,
    base: &str,
    head: &str,
    title: &str,
    body: &str,
    draft: bool,
) -> Result<String, CommandError> {
    let mut args = vec![
        "pr",
        "create",
        "--base",
        base,
        "--head",
        head,
        "--title",
        title,
        "--body-file",
        "-",
    ];
    if draft {
        args.push("--draft");
    }
    gh(root, &args, Some(body)).map(|out| out.trim().to_string())
}

pub fn edit_pr(
    root: &Path,
    number: u64,
    title: Option<&str>,
    body: Option<&str>,
) -> Result<(), CommandError> {
    let num = number.to_string();
    let mut args = vec!["pr", "edit", num.as_str()];
    if let Some(title) = title.filter(|t| !t.is_empty()) {
        args.push("--title");
        args.push(title);
    }
    if body.is_some() {
        args.push("--body-file");
        args.push("-");
    }
    if args.len() == 3 {
        return Ok(());
    }
    gh(root, &args, body).map(|_| ())
}

pub fn comment_pr(root: &Path, pr_ref: &str, body: &str) -> Result<(), CommandError> {
    gh(root, &["pr", "comment", pr_ref, "--body-file", "-"], Some(body)).map(|_| ())
}

pub fn merge_pr(root: &Path, number: u64, method: MergeMethod) -> Result<(), CommandError> {
    let num = number.to_string();
    gh(root, &["pr", "merge", num.as_str(), method.flag()], None).map(|_| ())
}
