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

#[derive(Clone, Copy, PartialEq, Eq)]
enum DebugLang {
    None,
    Js,
    Py,
    Rs,
    Cpp,
}

#[inline]
fn is_ascii_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// `\w` de `regex` en modo Unicode (lo que usaba el original). Solo se consulta con
/// vecinos no ASCII; la tabla de `regex` evita reimplementar categorías Unicode.
fn is_word_char(c: char) -> bool {
    static WORD: OnceLock<Regex> = OnceLock::new();
    let mut buf = [0u8; 4];
    WORD.get_or_init(|| Regex::new(r"\A\w\z").unwrap())
        .is_match(c.encode_utf8(&mut buf))
}

fn char_before(bytes: &[u8], pos: usize) -> Option<char> {
    let mut start = pos.checked_sub(1)?;
    while start > 0 && pos - start < 4 && bytes[start] & 0xC0 == 0x80 {
        start -= 1;
    }
    std::str::from_utf8(&bytes[start..pos]).ok()?.chars().next_back()
}

fn char_at(bytes: &[u8], pos: usize) -> Option<char> {
    let end = (pos + 4).min(bytes.len());
    (pos + 1..=end).find_map(|e| std::str::from_utf8(&bytes[pos..e]).ok()?.chars().next())
}

#[inline]
fn word_boundary_before(bytes: &[u8], pos: usize) -> bool {
    match pos.checked_sub(1).map(|p| bytes[p]) {
        None => true,
        Some(b) if b.is_ascii() => !is_ascii_word(b),
        Some(_) => !char_before(bytes, pos).is_some_and(is_word_char),
    }
}

#[inline]
fn word_boundary_after(bytes: &[u8], pos: usize) -> bool {
    match bytes.get(pos) {
        None => true,
        Some(&b) if b.is_ascii() => !is_ascii_word(b),
        Some(_) => !char_at(bytes, pos).is_some_and(is_word_char),
    }
}

#[inline]
fn is_conflict_marker(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() >= 7
        && (b.starts_with(b"<<<<<<<") || b.starts_with(b">>>>>>>"))
        && (b.len() == 7 || b[7] == b' ')
}

fn debug_lang_for_file(file: &str) -> DebugLang {
    let Some((_, ext)) = file.rsplit_once('.') else {
        return DebugLang::None;
    };
    match ext {
        "rs" => DebugLang::Rs,
        "py" => DebugLang::Py,
        "js" | "ts" | "jsx" | "tsx" | "mjs" | "cjs" | "mts" | "cts" | "mjsx" | "cjsx"
        | "mtsx" | "ctsx" | "vue" | "svelte" => DebugLang::Js,
        "c" | "cc" | "cpp" | "cxx" | "h" | "hh" | "hpp" => DebugLang::Cpp,
        _ => DebugLang::None,
    }
}

fn match_debug(lang: DebugLang, text: &str) -> Option<&'static str> {
    let bytes = text.as_bytes();
    match lang {
        DebugLang::None => None,
        DebugLang::Rs => {
            let mut pos = 0;
            while let Some(rel) = text[pos..].find("dbg!(") {
                let idx = pos + rel;
                if word_boundary_before(bytes, idx) {
                    return Some("`dbg!`");
                }
                pos = idx + 1;
            }
            None
        }
        DebugLang::Js => {
            let mut pos = 0;
            while let Some(rel) = text[pos..].find("console.") {
                let idx = pos + rel;
                if word_boundary_before(bytes, idx) {
                    let rest = &text[idx + 8..];
                    if rest.starts_with("log(") || rest.starts_with("debug(") {
                        return Some("`console.log` o `debugger`");
                    }
                }
                pos = idx + 1;
            }
            pos = 0;
            while let Some(rel) = text[pos..].find("debugger") {
                let idx = pos + rel;
                if word_boundary_before(bytes, idx) && word_boundary_after(bytes, idx + 8) {
                    return Some("`console.log` o `debugger`");
                }
                pos = idx + 1;
            }
            None
        }
        DebugLang::Py => {
            let mut pos = 0;
            while let Some(rel) = text[pos..].find("breakpoint()") {
                let idx = pos + rel;
                if word_boundary_before(bytes, idx) {
                    return Some("`breakpoint()` o `pdb`");
                }
                pos = idx + 1;
            }
            pos = 0;
            while let Some(rel) = text[pos..].find("pdb.set_trace(") {
                let idx = pos + rel;
                if word_boundary_before(bytes, idx) {
                    return Some("`breakpoint()` o `pdb`");
                }
                pos = idx + 1;
            }
            let rest = text.trim_start();
            if (rest.starts_with("import pdb") && word_boundary_after(rest.as_bytes(), 10))
                || (rest.starts_with("import ipdb") && word_boundary_after(rest.as_bytes(), 11))
            {
                return Some("`breakpoint()` o `pdb`");
            }
            None
        }
        DebugLang::Cpp => {
            if !text.contains("\"DEBUG") {
                return None;
            }
            let mut pos = 0;
            while let Some(rel) = text[pos..].find("std::cerr") {
                let idx = pos + rel;
                let rest = text[idx + 9..].trim_start();
                if let Some(after_op) = rest.strip_prefix("<<") {
                    if after_op.trim_start().starts_with("\"DEBUG") {
                        return Some("salida de depuración");
                    }
                }
                pos = idx + 1;
            }
            pos = 0;
            while let Some(rel) = text[pos..].find("printf(") {
                let idx = pos + rel;
                if text[idx + 7..].trim_start().starts_with("\"DEBUG") {
                    return Some("salida de depuración");
                }
                pos = idx + 1;
            }
            None
        }
    }
}

fn is_doc_extension(file: &str) -> bool {
    let Some((_, ext)) = file.rsplit_once('.') else {
        return false;
    };
    ext.eq_ignore_ascii_case("md")
        || ext.eq_ignore_ascii_case("mdx")
        || ext.eq_ignore_ascii_case("txt")
}

fn basename(file: &str) -> &str {
    file.rsplit(['/', '\\']).next().unwrap_or(file)
}

fn scan_line_into(file: &str, lang: DebugLang, added: &AddedLine, findings: &mut Vec<Finding>) {
    if let Some(name) = parlamento_guard::secret_kind(&added.text) {
        findings.push(Finding {
            severity: Severity::Error,
            rule: Rule::Secreto,
            file: file.to_string(),
            line: Some(added.line),
            message: format!("Posible {name}."),
        });
    }
    if is_conflict_marker(&added.text) {
        findings.push(Finding {
            severity: Severity::Error,
            rule: Rule::Conflicto,
            file: file.to_string(),
            line: Some(added.line),
            message: "Marcador de conflicto de merge.".to_string(),
        });
    }
    if let Some(debug_name) = match_debug(lang, &added.text) {
        findings.push(Finding {
            severity: Severity::Aviso,
            rule: Rule::Depuracion,
            file: file.to_string(),
            line: Some(added.line),
            message: format!("Código de depuración: {debug_name}."),
        });
    }
}

pub fn scan_line(file: &str, added: &AddedLine) -> Vec<Finding> {
    let mut findings = Vec::new();
    scan_line_into(file, debug_lang_for_file(file), added, &mut findings);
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

fn ends_with_icase(s: &str, suffix: &str) -> bool {
    s.len() >= suffix.len()
        && s.as_bytes()[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
}

fn is_key_or_cert(name: &str) -> bool {
    ends_with_icase(name, ".pem")
        || ends_with_icase(name, ".key")
        || ends_with_icase(name, ".p12")
        || ends_with_icase(name, ".pfx")
        || ends_with_icase(name, ".keystore")
        || ends_with_icase(name, ".jks")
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
    let mut changes_code = false;
    let mut has_logs_entry = false;
    for f in files {
        if !is_doc_extension(f) {
            changes_code = true;
        }
        if f == "logs.md" {
            has_logs_entry = true;
        }
    }
    if changes_code && !has_logs_entry {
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

#[inline]
fn parse_usize_digits(bytes: &[u8], pos: &mut usize) -> Option<Option<usize>> {
    let start = *pos;
    let mut val: usize = 0;
    let mut overflow = false;
    while *pos < bytes.len() && bytes[*pos].is_ascii_digit() {
        let d = (bytes[*pos] - b'0') as usize;
        match val.checked_mul(10).and_then(|v| v.checked_add(d)) {
            Some(v) => val = v,
            None => overflow = true,
        }
        *pos += 1;
    }
    if *pos == start {
        None
    } else if overflow {
        Some(None)
    } else {
        Some(Some(val))
    }
}

#[inline]
fn parse_hunk_header(text: &str) -> Option<(usize, usize, usize)> {
    let bytes = text.as_bytes();
    if !bytes.starts_with(b"@@ -") {
        return None;
    }
    let mut pos = 4;
    parse_usize_digits(bytes, &mut pos)?;

    let removed_left = if pos < bytes.len() && bytes[pos] == b',' {
        pos += 1;
        parse_usize_digits(bytes, &mut pos)?.unwrap_or(1)
    } else {
        1
    };

    if pos + 2 > bytes.len() || bytes[pos] != b' ' || bytes[pos + 1] != b'+' {
        return None;
    }
    pos += 2;

    let line = parse_usize_digits(bytes, &mut pos)?.unwrap_or(0);

    let added_left = if pos < bytes.len() && bytes[pos] == b',' {
        pos += 1;
        parse_usize_digits(bytes, &mut pos)?.unwrap_or(1)
    } else {
        1
    };

    if pos + 3 > bytes.len()
        || bytes[pos] != b' '
        || bytes[pos + 1] != b'@'
        || bytes[pos + 2] != b'@'
    {
        return None;
    }

    Some((removed_left, line, added_left))
}

/// Diff con `-U0`. Los totales de "@@ -a,b +c,d @@" separan contenido y cabeceras:
/// dentro de un bloque, una línea "+++ x" es contenido agregado.
pub fn parse_added_lines(diff: &str) -> BTreeMap<String, Vec<AddedLine>> {
    let mut result: BTreeMap<String, Vec<AddedLine>> = BTreeMap::new();
    let mut current_file: Option<String> = None;
    let mut current_lines: Vec<AddedLine> = Vec::new();
    let mut line: usize = 0;
    let (mut removed_left, mut added_left) = (0usize, 0usize);

    let flush = |result: &mut BTreeMap<String, Vec<AddedLine>>,
                 current_file: &mut Option<String>,
                 current_lines: &mut Vec<AddedLine>| {
        if let Some(path) = current_file.take() {
            let entry = result.entry(path).or_default();
            if entry.is_empty() {
                *entry = std::mem::take(current_lines);
            } else {
                entry.append(current_lines);
            }
        } else {
            current_lines.clear();
        }
    };

    for raw in diff.split('\n') {
        let text = raw.strip_suffix('\r').unwrap_or(raw);
        let first = text.as_bytes().first().copied();
        if removed_left > 0 && first == Some(b'-') {
            removed_left -= 1;
        } else if added_left > 0 && first == Some(b'+') {
            added_left -= 1;
            if current_file.is_some() {
                let payload = &text[1..];
                // UTF-16 llega con bytes nulos intercalados.
                let cleaned = if payload.as_bytes().contains(&0) {
                    payload.replace('\0', "")
                } else {
                    payload.to_owned()
                };
                current_lines.push(AddedLine {
                    line,
                    text: cleaned,
                });
            }
            line += 1;
        } else if let Some(target) = text.strip_prefix("+++ ") {
            flush(&mut result, &mut current_file, &mut current_lines);
            // Git agrega un tabulador tras una ruta con espacios.
            let target = target.strip_suffix('\t').unwrap_or(target);
            current_file = (target != "/dev/null")
                .then(|| target.strip_prefix("b/").unwrap_or(target).to_string());
        } else if let Some((rem, ln, add)) = parse_hunk_header(text) {
            removed_left = rem;
            line = ln;
            added_left = add;
            if current_file.is_some() && added_left > 0 {
                current_lines.reserve(added_left.min(4096));
            }
        }
    }

    flush(&mut result, &mut current_file, &mut current_lines);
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
        let lang = debug_lang_for_file(&entry.path);
        for line in &entry.added_lines {
            scan_line_into(&entry.path, lang, line, &mut findings);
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
