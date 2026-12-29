use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

pub const MAX_HEADER_LENGTH: usize = 72;
pub const GITHUB_NOREPLY_SUFFIX: &str = "@users.noreply.github.com";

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
        match value {
            "feat" => Some(CommitType::Feat),
            "fix" => Some(CommitType::Fix),
            "docs" => Some(CommitType::Docs),
            "style" => Some(CommitType::Style),
            "refactor" => Some(CommitType::Refactor),
            "perf" => Some(CommitType::Perf),
            "test" => Some(CommitType::Test),
            "build" => Some(CommitType::Build),
            "ci" => Some(CommitType::Ci),
            "chore" => Some(CommitType::Chore),
            "revert" => Some(CommitType::Revert),
            _ => None,
        }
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

fn is_valid_scope(scope: &str) -> bool {
    !scope.is_empty()
        && scope
            .as_bytes()
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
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
    let s = header.trim();
    let bytes = s.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() && bytes[pos].is_ascii_lowercase() {
        pos += 1;
    }
    if pos == 0 {
        return None;
    }
    let kind = CommitType::parse(&s[..pos])?;

    let scope = if pos < bytes.len() && bytes[pos] == b'(' {
        let rest = &s[pos + 1..];
        let close = rest.find(')')?;
        let sc = &rest[..close];
        if !is_valid_scope(sc) {
            return None;
        }
        pos = pos + 1 + close + 1;
        Some(sc.to_string())
    } else {
        None
    };

    let breaking = if pos < bytes.len() && bytes[pos] == b'!' {
        pos += 1;
        true
    } else {
        false
    };

    if pos + 2 > bytes.len() || bytes[pos] != b':' || bytes[pos + 1] != b' ' {
        return None;
    }
    pos += 2;

    let desc = &s[pos..];
    let first = desc.chars().next()?;
    if first.is_whitespace() || desc.as_bytes().contains(&b'\n') {
        return None;
    }

    Some(CommitMessage {
        kind,
        scope,
        description: desc.to_string(),
        body: None,
        breaking,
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
    let scope_len = message
        .scope
        .as_deref()
        .map_or(0, |s| (if s.is_ascii() { s.len() } else { s.chars().count() }) + 2);
    let desc_len = if message.description.is_ascii() {
        message.description.len()
    } else {
        message.description.chars().count()
    };
    let length = message.kind.as_str().len()
        + scope_len
        + usize::from(message.breaking)
        + 2
        + desc_len;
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

pub fn validate_co_author_email(email: &str, allowed_domains: &[String]) -> Result<(), String> {
    let trimmed = email.trim();
    if trimmed.is_empty() {
        return Err("El correo de coautoría no es válido.".to_string());
    }
    let has_bad_char = if trimmed.is_ascii() {
        trimmed
            .as_bytes()
            .iter()
            .any(|b| b.is_ascii_whitespace() || matches!(b, b'<' | b'>' | b'\r' | b'\n'))
    } else {
        trimmed.chars().any(char::is_whitespace)
            || trimmed
                .as_bytes()
                .iter()
                .any(|b| matches!(b, b'<' | b'>' | b'\r' | b'\n'))
    };
    if has_bad_char {
        return Err("El correo de coautoría no es válido.".to_string());
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return Err("El correo de coautoría debe incluir `@`.".to_string());
    };
    if local.is_empty()
        || domain.is_empty()
        || domain.as_bytes().contains(&b'@')
        || !domain.as_bytes().contains(&b'.')
    {
        return Err("El correo de coautoría no tiene un formato válido.".to_string());
    }
    if domain.eq_ignore_ascii_case(&GITHUB_NOREPLY_SUFFIX[1..]) {
        return Ok(());
    }
    let domain_allowed = allowed_domains.iter().any(|allowed| {
        let normalized = allowed.trim().trim_start_matches('@');
        !normalized.is_empty() && normalized.eq_ignore_ascii_case(domain)
    });
    if domain_allowed {
        return Ok(());
    }
    Err(format!(
        "Correo de coautoría no permitido: usa {GITHUB_NOREPLY_SUFFIX} o un dominio en allowedDomains."
    ))
}

/// Parsea una especificación de coautor con formato `Nombre <correo>`.
pub fn parse_co_author_spec(raw: &str) -> Result<(String, String), String> {
    let trimmed = raw.trim();
    if !trimmed.ends_with('>') {
        return Err("Formato de coautor no válido. Usa `Nombre <correo>`.".to_string());
    }
    let Some(open) = trimmed.rfind('<') else {
        return Err("Formato de coautor no válido. Usa `Nombre <correo>`.".to_string());
    };
    let name = trimmed[..open].trim();
    let email = trimmed[open + 1..trimmed.len() - 1].trim();
    if name.is_empty()
        || name
            .as_bytes()
            .iter()
            .any(|b| matches!(b, b'<' | b'>' | b'\r' | b'\n'))
    {
        return Err("El nombre del coautor no es válido.".to_string());
    }
    if email.is_empty() {
        return Err("Falta el correo del coautor.".to_string());
    }
    Ok((name.to_string(), email.to_string()))
}

pub fn format_co_author_trailer(
    name: &str,
    email: &str,
    allowed_domains: &[String],
) -> Result<String, String> {
    let clean_name = name.trim();
    if clean_name.is_empty() || clean_name.contains(['<', '>', '\r', '\n']) {
        return Err("El nombre del coautor no es válido.".to_string());
    }
    let clean_email = email.trim();
    validate_co_author_email(clean_email, allowed_domains)?;
    Ok(format!("Co-authored-by: {clean_name} <{clean_email}>"))
}

fn is_trailer_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Some((key, value)) = trimmed.split_once(':') else {
        return false;
    };
    if value.trim().is_empty() {
        return false;
    }
    key == "BREAKING CHANGE"
        || (!key.is_empty()
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

fn has_co_author_trailer(message: &str, trailer: &str, email: &str) -> bool {
    let email_token = format!("<{}>", email.trim()).to_ascii_lowercase();
    message.lines().any(|line| {
        let trimmed = line.trim();
        if trimmed.eq_ignore_ascii_case(trailer) {
            return true;
        }
        let lower = trimmed.to_ascii_lowercase();
        lower.starts_with("co-authored-by:") && lower.contains(&email_token)
    })
}

/// Anexa `Co-authored-by: Nombre <correo>` respetando línea en blanco previa,
/// deduplicando trailers existentes (case-insensitive) y sin alterar la cabecera.
pub fn append_co_author(
    formatted_message: &str,
    name: &str,
    email: &str,
    allowed_domains: &[String],
) -> Result<String, String> {
    let trailer = format_co_author_trailer(name, email, allowed_domains)?;
    let normalized = formatted_message.replace("\r\n", "\n");
    let body = normalized.trim_end_matches('\n');
    if has_co_author_trailer(body, &trailer, email) {
        return Ok(format!("{body}\n"));
    }
    let paragraphs: Vec<&str> = body.split("\n\n").collect();
    let ends_with_trailers = paragraphs.len() >= 2
        && paragraphs
            .last()
            .is_some_and(|last| !last.is_empty() && last.lines().all(is_trailer_line));
    if ends_with_trailers {
        Ok(format!("{body}\n{trailer}\n"))
    } else {
        Ok(format!("{body}\n\n{trailer}\n"))
    }
}
