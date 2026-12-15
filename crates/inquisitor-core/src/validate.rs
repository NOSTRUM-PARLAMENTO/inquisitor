use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Aviso,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Aviso => "aviso",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "kebab-case")]
pub enum Rule {
    Secreto,
    ArchivoProhibido,
    ArchivoGrande,
    Conflicto,
    Depuracion,
    Documentacion,
}

impl Rule {
    pub fn as_str(self) -> &'static str {
        match self {
            Rule::Secreto => "secreto",
            Rule::ArchivoProhibido => "archivo-prohibido",
            Rule::ArchivoGrande => "archivo-grande",
            Rule::Conflicto => "conflicto",
            Rule::Depuracion => "depuracion",
            Rule::Documentacion => "documentacion",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    pub severity: Severity,
    pub rule: Rule,
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    pub message: String,
}

/// `Commits`: cambios de los commits entre `base` y HEAD, por ejemplo antes de un push.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum ValidationScope {
    Staged,
    All,
    Commits,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ValidationReport {
    pub ok: bool,
    pub scope: ValidationScope,
    pub files: Vec<String>,
    pub findings: Vec<Finding>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AddedLine {
    pub line: usize,
    pub text: String,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FileSnapshot {
    pub path: String,
    pub size_bytes: u64,
    pub added_lines: Vec<AddedLine>,
}

struct DebugRule {
    files: Regex,
    pattern: Regex,
    name: &'static str,
}

fn debug_rules() -> &'static [DebugRule] {
    static RULES: OnceLock<Vec<DebugRule>> = OnceLock::new();
    RULES.get_or_init(|| {
        vec![
            DebugRule {
                files: Regex::new(r"\.(?:[cm]?[jt]sx?|vue|svelte)$").unwrap(),
                pattern: Regex::new(r"\bconsole\.(?:log|debug)\(|\bdebugger\b").unwrap(),
                name: "`console.log` o `debugger`",
            },
            DebugRule {
                files: Regex::new(r"\.py$").unwrap(),
                pattern: Regex::new(r"\bbreakpoint\(\)|\bpdb\.set_trace\(|^\s*import i?pdb\b")
                    .unwrap(),
                name: "`breakpoint()` o `pdb`",
            },
            DebugRule {
                files: Regex::new(r"\.rs$").unwrap(),
                pattern: Regex::new(r"\bdbg!\(").unwrap(),
                name: "`dbg!`",
            },
            DebugRule {
                files: Regex::new(r"\.(?:c|cc|cpp|cxx|h|hh|hpp)$").unwrap(),
                pattern: Regex::new(r#"std::cerr\s*<<\s*"DEBUG|printf\(\s*"DEBUG"#).unwrap(),
                name: "salida de depuración",
            },
        ]
    })
}

fn conflict_marker() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:<{7}|>{7})(?: |$)").unwrap())
}

fn hunk_header() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^@@ -\d+(?:,(\d+))? \+(\d+)(?:,(\d+))? @@").unwrap())
}

fn doc_extension() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\.(md|mdx|txt)$").unwrap())
}

fn basename(file: &str) -> &str {
    file.rsplit(['/', '\\']).next().unwrap_or(file)
}

pub fn scan_line(file: &str, added: &AddedLine) -> Vec<Finding> {
    let mut findings = Vec::new();
    if let Some(name) = parlamento_guard::secret_kind(&added.text) {
        findings.push(Finding {
            severity: Severity::Error,
            rule: Rule::Secreto,
            file: file.to_string(),
            line: Some(added.line),
            message: format!("Posible {name}."),
        });
    }
    if conflict_marker().is_match(&added.text) {
        findings.push(Finding {
            severity: Severity::Error,
            rule: Rule::Conflicto,
            file: file.to_string(),
            line: Some(added.line),
            message: "Marcador de conflicto de merge.".to_string(),
        });
    }
    if let Some(debug) = debug_rules()
        .iter()
        .find(|rule| rule.files.is_match(file) && rule.pattern.is_match(&added.text))
    {
        findings.push(Finding {
            severity: Severity::Aviso,
            rule: Rule::Depuracion,
            file: file.to_string(),
            line: Some(added.line),
            message: format!("Código de depuración: {}.", debug.name),
        });
    }
    findings
}

pub fn check_file_name(file: &str) -> Option<Finding> {
    let name = basename(file);
    let reason = if is_forbidden_env(name) {
        Some("archivo de variables de entorno")
    } else if is_key_or_cert(name) {
        Some("clave o certificado")
    } else if matches!(name, "id_rsa" | "id_ed25519" | "id_ecdsa" | "id_dsa") {
        Some("clave SSH privada")
    } else {
        None
    };
    reason.map(|why| Finding {
        severity: Severity::Error,
        rule: Rule::ArchivoProhibido,
        file: file.to_string(),
        line: None,
        message: format!("Git no debe guardar este {why}."),
    })
}

fn is_forbidden_env(name: &str) -> bool {
    let is_env = name == ".env" || (name.starts_with(".env.") && name.len() > 5);
    if !is_env {
        return false;
    }
    !(name.ends_with(".example") || name.ends_with(".sample") || name.ends_with(".template"))
}

fn is_key_or_cert(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".pem", ".key", ".p12", ".pfx", ".keystore", ".jks"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

pub fn check_file_size(file: &str, size_bytes: u64, max_file_size_mb: f64) -> Option<Finding> {
    let max_bytes = max_file_size_mb * 1024.0 * 1024.0;
    if (size_bytes as f64) <= max_bytes {
        return None;
    }
    let mb = format!("{:.1}", (size_bytes as f64) / 1024.0 / 1024.0);
    Some(Finding {
        severity: Severity::Error,
        rule: Rule::ArchivoGrande,
        file: file.to_string(),
        line: None,
        message: format!("Ocupa {mb} MB. Máximo: {max_file_size_mb} MB."),
    })
}

pub fn check_documentation(files: &[String], has_logs_md: bool) -> Option<Finding> {
    if !has_logs_md {
        return None;
    }
    let changes_code = files.iter().any(|f| !doc_extension().is_match(f));
    if changes_code && !files.iter().any(|f| f == "logs.md") {
        Some(Finding {
            severity: Severity::Aviso,
            rule: Rule::Documentacion,
            file: "logs.md".to_string(),
            line: None,
            message: "El cambio modifica código y `logs.md` no tiene una entrada nueva.".to_string(),
        })
    } else {
        None
    }
}

/// Diff con `-U0`. Los totales de "@@ -a,b +c,d @@" separan contenido y cabeceras:
/// dentro de un bloque, una línea "+++ x" es contenido agregado.
pub fn parse_added_lines(diff: &str) -> BTreeMap<String, Vec<AddedLine>> {
    let mut result: BTreeMap<String, Vec<AddedLine>> = BTreeMap::new();
    let mut current_file: Option<String> = None;
    let mut line: usize = 0;
    let (mut removed_left, mut added_left) = (0usize, 0usize);

    for raw in diff.split('\n') {
        let text = raw.strip_suffix('\r').unwrap_or(raw);
        if removed_left > 0 && text.starts_with('-') {
            removed_left -= 1;
        } else if added_left > 0 && text.starts_with('+') {
            added_left -= 1;
            if let Some(path) = &current_file {
                result.entry(path.clone()).or_default().push(AddedLine {
                    line,
                    // UTF-16 llega con bytes nulos intercalados.
                    text: text[1..].replace('\0', ""),
                });
            }
            line += 1;
        } else if let Some(target) = text.strip_prefix("+++ ") {
            // Git agrega un tabulador tras una ruta con espacios.
            let target = target.strip_suffix('\t').unwrap_or(target);
            current_file = (target != "/dev/null")
                .then(|| target.strip_prefix("b/").unwrap_or(target).to_string());
            if let Some(path) = &current_file {
                result.entry(path.clone()).or_default();
            }
        } else if let Some(caps) = hunk_header().captures(text) {
            let number = |index: usize, default: usize| {
                caps.get(index)
                    .and_then(|m| m.as_str().parse().ok())
                    .unwrap_or(default)
            };
            removed_left = number(1, 1);
            line = number(2, 0);
            added_left = number(3, 1);
        }
    }

    result
}

pub fn is_binary(bytes: &[u8]) -> bool {
    let limit = bytes.len().min(8000);
    bytes[..limit].contains(&0)
}

pub fn lines_from_text(text: &str) -> Vec<AddedLine> {
    text.split('\n')
        .enumerate()
        .map(|(index, raw)| AddedLine {
            line: index + 1,
            text: raw.strip_suffix('\r').unwrap_or(raw).to_string(),
        })
        .collect()
}

pub fn validate_snapshot(
    scope: ValidationScope,
    entries: &[FileSnapshot],
    max_file_size_mb: f64,
    has_logs_md: bool,
) -> ValidationReport {
    let files: Vec<String> = entries.iter().map(|entry| entry.path.clone()).collect();
    let mut findings = Vec::new();

    for entry in entries {
        if let Some(name_finding) = check_file_name(&entry.path) {
            findings.push(name_finding);
        }
        if let Some(size_finding) = check_file_size(&entry.path, entry.size_bytes, max_file_size_mb)
        {
            findings.push(size_finding);
            continue;
        }
        for line in &entry.added_lines {
            findings.extend(scan_line(&entry.path, line));
        }
    }

    if let Some(doc_finding) = check_documentation(&files, has_logs_md) {
        findings.push(doc_finding);
    }

    let ok = !findings.iter().any(|f| f.severity == Severity::Error);
    ValidationReport {
        ok,
        scope,
        files,
        findings,
    }
}

pub const MAX_FINDINGS_LISTED: usize = 20;

pub fn format_findings(report: &ValidationReport) -> String {
    if report.findings.is_empty() {
        return format!("Validación sin hallazgos en {} archivos.", report.files.len());
    }
    let total = report.findings.len();
    let errors = report
        .findings
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .count();
    let warnings = total - errors;
    let shown = total.min(MAX_FINDINGS_LISTED);
    let mut lines = Vec::with_capacity(shown + 2);
    lines.push(format!(
        "{errors} errores y {warnings} avisos en {} archivos.",
        report.files.len()
    ));

    // Preserva el orden original sin truncar; al truncar, prioriza errores sobre avisos.
    let listed: Vec<&Finding> = if total <= MAX_FINDINGS_LISTED {
        report.findings.iter().collect()
    } else {
        report
            .findings
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .chain(
                report
                    .findings
                    .iter()
                    .filter(|f| f.severity != Severity::Error),
            )
            .take(MAX_FINDINGS_LISTED)
            .collect()
    };

    for finding in listed {
        let line_suffix = finding
            .line
            .map(|n| format!(":{n}"))
            .unwrap_or_default();
        lines.push(format!(
            "- [{}] {}: {}{}. {}",
            finding.severity.as_str(),
            finding.rule.as_str(),
            finding.file,
            line_suffix,
            finding.message
        ));
    }
    if total > MAX_FINDINGS_LISTED {
        lines.push(format!(
            "... (total: {total}, omitidos: {})",
            total - MAX_FINDINGS_LISTED
        ));
    }
    lines.join("\n")
}
