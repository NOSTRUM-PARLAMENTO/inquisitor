use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::AgentConfig;
use crate::exec::{git, try_git};
use crate::github::read_pr;
use crate::stacks::{detect_stacks, Stack};

pub use parlamento_guard::git::{full_tree_fingerprint, git_common_dir};

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FileStatus {
    pub path: String,
    pub staged: bool,
    pub unstaged: bool,
    pub untracked: bool,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeInfo {
    pub path: String,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub is_main: bool,
    pub prunable: bool,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "UPPERCASE")]
pub enum PrState {
    Open,
    Closed,
    Merged,
}

impl PrState {
    pub fn as_str(self) -> &'static str {
        match self {
            PrState::Open => "OPEN",
            PrState::Closed => "CLOSED",
            PrState::Merged => "MERGED",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "UPPERCASE")]
pub enum Checks {
    Success,
    Failure,
    Pending,
    None,
}

impl Checks {
    pub fn as_str(self) -> &'static str {
        match self {
            Checks::Success => "SUCCESS",
            Checks::Failure => "FAILURE",
            Checks::Pending => "PENDING",
            Checks::None => "NONE",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PrInfo {
    pub number: u64,
    pub url: String,
    pub state: PrState,
    pub is_draft: bool,
    pub title: String,
    pub base_ref_name: String,
    pub head_ref_name: String,
    pub review_decision: Option<String>,
    pub checks: Checks,
}

/// Sin `gh` no se sabe si existe un PR: `NotChecked` no equivale a `Missing`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(tag = "status", content = "pr", rename_all = "kebab-case")]
pub enum PrLookup {
    NotChecked,
    Missing,
    Found(PrInfo),
}

impl PrLookup {
    pub fn found(&self) -> Option<&PrInfo> {
        match self {
            PrLookup::Found(pr) => Some(pr),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RepoState {
    pub branch: Option<String>,
    pub default_branch: String,
    pub on_protected_branch: bool,
    pub upstream: Option<String>,
    pub upstream_gone: bool,
    pub ahead: u32,
    pub commits_ahead_of_default: u32,
    pub files: Vec<FileStatus>,
    pub worktrees: Vec<WorktreeInfo>,
    pub pr: PrLookup,
    pub fingerprint: String,
}

impl RepoState {
    pub fn branch_label(&self) -> &str {
        self.branch.as_deref().unwrap_or("HEAD desacoplado")
    }

    pub fn protected_or_detached(&self) -> bool {
        self.on_protected_branch || self.branch.is_none()
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RepoSnapshot {
    pub root: String,
    pub main_root: String,
    pub common_dir: String,
    pub repo_name: String,
    pub head: Option<String>,
    pub base_ref: String,
    pub is_main_worktree: bool,
    pub has_remote: bool,
    pub behind: u32,
    pub stacks: Vec<Stack>,
    #[serde(flatten)]
    pub state: RepoState,
}

const STATUS_ARGS: [&str; 4] = ["status", "--porcelain=v1", "-z", "--untracked-files=all"];

fn normalize_path(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().replace('\\', "/");
    text.strip_prefix("//?/").unwrap_or(&text).to_string()
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    let left = normalize_path(a);
    let right = normalize_path(b);
    if cfg!(windows) {
        left.eq_ignore_ascii_case(&right)
    } else {
        left == right
    }
}

pub fn find_repo_root(cwd: &Path) -> Result<PathBuf, String> {
    let out = try_git(cwd, &["rev-parse", "--show-toplevel"])
        .ok_or_else(|| format!("{} no es un repositorio git.", cwd.display()))?;
    Ok(PathBuf::from(out.trim()))
}

/// Formato `git status --porcelain=v1 -z`: "XY ruta\0". Un renombre agrega la ruta original como campo extra.
pub fn parse_status(raw: &str) -> Vec<FileStatus> {
    let fields: Vec<&str> = raw.split('\0').collect();
    let mut files = Vec::new();
    let mut i = 0;
    while i < fields.len() {
        let field = fields[i];
        let bytes = field.as_bytes();
        if bytes.len() < 4 {
            i += 1;
            continue;
        }
        let x = bytes[0] as char;
        let y = bytes[1] as char;
        files.push(FileStatus {
            path: field[3..].to_string(),
            untracked: x == '?',
            staged: !matches!(x, ' ' | '?' | '!'),
            unstaged: !matches!(y, ' ' | '?' | '!'),
        });
        if matches!(x, 'R' | 'C') {
            i += 1;
        }
        i += 1;
    }
    files
}

pub fn parse_worktrees(raw: &str) -> Vec<WorktreeInfo> {
    let normalized = raw.replace("\r\n", "\n");
    normalized
        .split("\n\n")
        .filter_map(|block| {
            let lines: Vec<&str> = block.lines().filter(|line| !line.is_empty()).collect();
            if !lines.first().is_some_and(|line| line.starts_with("worktree ")) {
                return None;
            }
            let value = |key: &str| -> Option<String> {
                let prefix = format!("{key} ");
                lines
                    .iter()
                    .find_map(|line| line.strip_prefix(&prefix))
                    .map(str::to_string)
            };
            let branch = value("branch")
                .map(|b| b.strip_prefix("refs/heads/").unwrap_or(&b).to_string());
            Some((
                value("worktree").unwrap_or_default(),
                value("HEAD"),
                branch,
                lines.iter().any(|line| line.starts_with("prunable")),
            ))
        })
        .enumerate()
        .map(|(index, (path, head, branch, prunable))| WorktreeInfo {
            path,
            head,
            branch,
            is_main: index == 0,
            prunable,
        })
        .collect()
}

fn ahead_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"ahead (\d+)").unwrap())
}

fn behind_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"behind (\d+)").unwrap())
}

fn parse_track(track: &str) -> (u32, u32, bool) {
    let ahead = ahead_re()
        .captures(track)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<u32>().ok())
        .unwrap_or(0);
    let behind = behind_re()
        .captures(track)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<u32>().ok())
        .unwrap_or(0);
    let gone = track.contains("gone");
    (ahead, behind, gone)
}

fn content_tree_fingerprint(root: &Path) -> Result<String, String> {
    let full = full_tree_fingerprint(root)?;
    Ok(full[..full.len().min(16)].to_string())
}

/// Huella por contenido del árbol de trabajo sobre un `GIT_INDEX_FILE` temporal:
/// independiente de `HEAD`, del stage y de `mtime`.
pub fn fingerprint_of(root: &Path, _head: Option<&str>, status_raw: &str) -> String {
    if let Ok(hash) = content_tree_fingerprint(root) {
        return hash;
    }

    // Fallback determinista por contenido si git falla fuera de un repo válido.
    let mut hasher = Sha256::new();
    let mut files = parse_status(status_raw);
    files.sort_by(|a, b| a.path.cmp(&b.path));
    for file in files {
        match fs::read(root.join(&file.path)) {
            Ok(bytes) => {
                hasher.update(file.path.as_bytes());
                hasher.update(b"\0");
                hasher.update(&bytes);
                hasher.update(b"\0");
            }
            Err(_) => {
                hasher.update(format!("{}:eliminado\n", file.path));
            }
        }
    }

    let digest = hasher.finalize();
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Huella por contenido del árbol de trabajo. Se mantiene estable entre commits parciales y `git add`.
pub fn quick_fingerprint(root: &Path) -> Result<String, String> {
    content_tree_fingerprint(root)
}

fn detect_default_branch(root: &Path, protected_branches: &[String]) -> String {
    if let Some(remote_head) = try_git(root, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]) {
        let trimmed = remote_head.trim();
        if !trimmed.is_empty() {
            return trimmed.strip_prefix("origin/").unwrap_or(trimmed).to_string();
        }
    }
    for name in protected_branches {
        let ref_name = format!("refs/heads/{name}");
        if try_git(root, &["rev-parse", "--verify", "-q", &ref_name]).is_some() {
            return name.clone();
        }
    }
    protected_branches
        .first()
        .cloned()
        .unwrap_or_else(|| "main".to_string())
}

pub fn read_repo_state(
    cwd: &Path,
    config: &AgentConfig,
    include_pr: bool,
) -> Result<RepoSnapshot, String> {
    let root_path = find_repo_root(cwd)?;
    let common_dir_raw = git(
        &root_path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        None,
    )
    .map_err(|error| error.to_string())?;
    let branch_raw = try_git(&root_path, &["symbolic-ref", "--short", "-q", "HEAD"]);
    let head_raw = try_git(&root_path, &["rev-parse", "--verify", "-q", "HEAD"]);
    let status_raw = git(&root_path, &STATUS_ARGS, None).map_err(|error| error.to_string())?;
    let worktrees_raw =
        git(&root_path, &["worktree", "list", "--porcelain"], None).map_err(|error| error.to_string())?;
    let remotes_raw = git(&root_path, &["remote"], None).map_err(|error| error.to_string())?;
    let default_branch = detect_default_branch(&root_path, &config.protected_branches);

    let branch = branch_raw
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let head = head_raw
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let worktrees = parse_worktrees(&worktrees_raw);
    let main_root = worktrees
        .first()
        .map(|w| w.path.clone())
        .unwrap_or_else(|| root_path.to_string_lossy().into_owned());
    let has_remote = remotes_raw.lines().any(|line| line.trim() == "origin");
    let remote_base_ref = format!("refs/remotes/origin/{default_branch}");
    let remote_base =
        has_remote && try_git(&root_path, &["rev-parse", "--verify", "-q", &remote_base_ref]).is_some();
    let base_ref = if remote_base {
        format!("origin/{default_branch}")
    } else {
        default_branch.clone()
    };

    let mut upstream = None;
    let mut ahead = 0;
    let mut behind = 0;
    let mut upstream_gone = false;
    if let Some(ref branch_name) = branch {
        let ref_name = format!("refs/heads/{branch_name}");
        let out = git(
            &root_path,
            &[
                "for-each-ref",
                "--format=%(upstream:short)%00%(upstream:track)",
                &ref_name,
            ],
            None,
        )
        .map_err(|error| error.to_string())?;
        let trimmed = out.trim();
        let mut parts = trimmed.split('\0');
        let up = parts.next().unwrap_or("");
        let track_raw = parts.next().unwrap_or("");
        if !up.is_empty() {
            upstream = Some(up.to_string());
        }
        (ahead, behind, upstream_gone) = parse_track(track_raw);
    }

    let commits_ahead_of_default = if head.is_some() && branch.as_deref() != Some(default_branch.as_str()) {
        let range = format!("{base_ref}..HEAD");
        try_git(&root_path, &["rev-list", "--count", &range])
            .and_then(|raw| raw.trim().parse::<u32>().ok())
            .unwrap_or(0)
    } else {
        0
    };

    let pr = match (include_pr && has_remote, branch.as_deref()) {
        (true, Some(branch_name)) => match read_pr(&root_path, branch_name) {
            Some(info) => PrLookup::Found(info),
            None => PrLookup::Missing,
        },
        _ => PrLookup::NotChecked,
    };

    let on_protected_branch = branch
        .as_ref()
        .is_some_and(|b| config.protected_branches.iter().any(|p| p == b));
    let is_main_worktree = same_path(&root_path, Path::new(&main_root));
    let repo_name = Path::new(&main_root)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let files = parse_status(&status_raw);
    let fingerprint = fingerprint_of(&root_path, head.as_deref(), &status_raw);
    let stacks = detect_stacks(&root_path);

    Ok(RepoSnapshot {
        root: root_path.to_string_lossy().into_owned(),
        main_root,
        common_dir: common_dir_raw.trim().to_string(),
        repo_name,
        head,
        base_ref,
        is_main_worktree,
        has_remote,
        behind,
        stacks,
        state: RepoState {
            branch,
            default_branch,
            on_protected_branch,
            upstream,
            upstream_gone,
            ahead,
            commits_ahead_of_default,
            files,
            worktrees,
            pr,
            fingerprint,
        },
    })
}

pub fn changed_paths(state: &RepoState) -> Vec<String> {
    state.files.iter().map(|f| f.path.clone()).collect()
}

/// Rutas sin commit (incluye untracked) del árbol en `root`; vacío si `git status` falla.
pub fn pending_paths(root: &Path) -> Vec<String> {
    try_git(root, &STATUS_ARGS)
        .map(|raw| parse_status(&raw).into_iter().map(|f| f.path).collect())
        .unwrap_or_default()
}

pub fn is_dirty(state: &RepoState) -> bool {
    !state.files.is_empty()
}

pub fn format_state(snapshot: &RepoSnapshot) -> String {
    let state = &snapshot.state;
    let staged = state.files.iter().filter(|f| f.staged).count();
    let unstaged = state.files.iter().filter(|f| f.unstaged).count();
    let untracked = state.files.iter().filter(|f| f.untracked).count();
    let stacks_label = if snapshot.stacks.is_empty() {
        "ninguno".to_string()
    } else {
        snapshot
            .stacks
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };

    let mut lines = vec![
        format!("- Repositorio: {} ({})", snapshot.repo_name, snapshot.root),
        format!(
            "- Rama: {}{}",
            state.branch_label(),
            if state.on_protected_branch {
                " (protegida)"
            } else {
                ""
            }
        ),
        format!(
            "- Rama principal: {}. Commits por delante: {}",
            state.default_branch, state.commits_ahead_of_default
        ),
        format!(
            "- Upstream: {}{}. Sin push: {}. Por detrás: {}",
            state.upstream.as_deref().unwrap_or("ninguno"),
            if state.upstream_gone {
                " (eliminado en el remoto)"
            } else {
                ""
            },
            state.ahead,
            snapshot.behind
        ),
        format!(
            "- Archivos: {staged} en stage, {unstaged} modificados, {untracked} sin seguimiento"
        ),
        format!(
            "- Worktrees: {}. Stacks: {stacks_label}",
            state.worktrees.len()
        ),
    ];
    if let Some(pr) = state.pr.found() {
        lines.push(format!(
            "- PR #{}: {}, checks {}. {}",
            pr.number,
            pr.state.as_str(),
            pr.checks.as_str(),
            pr.url
        ));
    }
    lines.join("\n")
}
