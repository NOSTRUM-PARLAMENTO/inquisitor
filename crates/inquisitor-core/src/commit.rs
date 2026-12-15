use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

pub const MAX_HEADER_LENGTH: usize = 72;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum CommitType {
    Feat,
    Fix,
    Docs,
    Style,
    Refactor,
    Perf,
    Test,
    Build,
    Ci,
    Chore,
    Revert,
}

impl CommitType {
    pub const ALL: [CommitType; 11] = [
        CommitType::Feat,
        CommitType::Fix,
        CommitType::Docs,
        CommitType::Style,
        CommitType::Refactor,
        CommitType::Perf,
        CommitType::Test,
        CommitType::Build,
        CommitType::Ci,
        CommitType::Chore,
        CommitType::Revert,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            CommitType::Feat => "feat",
            CommitType::Fix => "fix",
            CommitType::Docs => "docs",
            CommitType::Style => "style",
            CommitType::Refactor => "refactor",
            CommitType::Perf => "perf",
            CommitType::Test => "test",
            CommitType::Build => "build",
            CommitType::Ci => "ci",
            CommitType::Chore => "chore",
            CommitType::Revert => "revert",
        }
    }

    pub fn parse(value: &str) -> Option<CommitType> {
        CommitType::ALL.into_iter().find(|t| t.as_str() == value)
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct CommitMessage {
    #[serde(rename = "type")]
    pub kind: CommitType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default)]
    pub breaking: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub footers: Vec<String>,
}

impl CommitMessage {
    pub fn new(kind: CommitType, description: impl Into<String>) -> Self {
        CommitMessage {
            kind,
            scope: None,
            description: description.into(),
            body: None,
            breaking: false,
            footers: Vec::new(),
        }
    }
}

static HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?<type>[a-z]+)(?:\((?<scope>[a-z0-9-]+)\))?(?<breaking>!)?: (?<description>\S.*)$")
        .unwrap()
});

fn is_valid_scope(scope: &str) -> bool {
    !scope.is_empty()
        && scope
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn format_header(message: &CommitMessage) -> String {
    let scope = message
        .scope
        .as_deref()
        .map(|s| format!("({s})"))
        .unwrap_or_default();
    let bang = if message.breaking { "!" } else { "" };
    format!("{}{scope}{bang}: {}", message.kind.as_str(), message.description)
}

pub fn format_commit(message: &CommitMessage) -> String {
    let mut parts = vec![format_header(message)];
    if let Some(body) = message.body.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
        parts.push(body.to_string());
    }
    let mut footers = message.footers.clone();
    if message.breaking && !footers.iter().any(|f| f.starts_with("BREAKING CHANGE:")) {
        footers.insert(0, format!("BREAKING CHANGE: {}", message.description));
    }
    if !footers.is_empty() {
        parts.push(footers.join("\n"));
    }
    format!("{}\n", parts.join("\n\n"))
}

pub fn parse_header(header: &str) -> Option<CommitMessage> {
    let caps = HEADER.captures(header.trim())?;
    Some(CommitMessage {
        kind: CommitType::parse(&caps["type"])?,
        scope: caps.name("scope").map(|m| m.as_str().to_string()),
        description: caps["description"].to_string(),
        body: None,
        breaking: caps.name("breaking").is_some(),
        footers: Vec::new(),
    })
}

pub fn validate_commit(message: &CommitMessage) -> Vec<String> {
    let mut errors = Vec::new();
    if let Some(scope) = message.scope.as_deref().filter(|s| !is_valid_scope(s)) {
        errors.push(format!(
            "El scope \"{scope}\" solo admite minúsculas, números y guiones."
        ));
    }
    if message.description.trim().is_empty() {
        errors.push("La descripción está vacía.".to_string());
    }
    if message.description.trim_end().ends_with('.') {
        errors.push("La descripción termina en punto.".to_string());
    }
    if message.description.chars().next().is_some_and(char::is_uppercase) {
        errors.push("La descripción empieza en mayúscula.".to_string());
    }
    let length = format_header(message).chars().count();
    if length > MAX_HEADER_LENGTH {
        errors.push(format!(
            "El título tiene {length} caracteres. Máximo: {MAX_HEADER_LENGTH}."
        ));
    }
    errors
}

static TYPE_RULES: LazyLock<Vec<(CommitType, Regex)>> = LazyLock::new(|| {
    [
        (CommitType::Docs, r"(?i)\.(md|mdx|rst|txt)$|^docs/"),
        (
            CommitType::Test,
            r"(^|/)(tests?|__tests__)/|[._-](test|spec)\.[a-z]+$|(^|/)test_[^/]+\.py$",
        ),
        (CommitType::Ci, r"^\.github/workflows/|^\.gitlab-ci\.yml$"),
        (
            CommitType::Build,
            r"(^|/)(package(-lock)?\.json|Cargo\.(toml|lock)|pyproject\.toml|uv\.lock|MODULE\.bazel|BUILD(\.bazel)?|WORKSPACE(\.bazel)?|tsconfig\.json|vite\.config\.[jt]s)$",
        ),
    ]
    .into_iter()
    .map(|(kind, pattern)| (kind, Regex::new(pattern).unwrap()))
    .collect()
});

/// Propone un tipo cuando todos los archivos pertenecen a una sola categoría. El LLM o la persona eligen en el resto de casos.
pub fn infer_commit_type<S: AsRef<str>>(files: &[S], has_new_files: bool) -> CommitType {
    let matched = TYPE_RULES.iter().find(|(_, rule)| {
        !files.is_empty() && files.iter().all(|f| rule.is_match(f.as_ref()))
    });
    match matched {
        Some((kind, _)) => *kind,
        None if has_new_files => CommitType::Feat,
        None => CommitType::Chore,
    }
}
