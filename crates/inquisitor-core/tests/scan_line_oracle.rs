//! Oráculo: `scan_line` sin regex frente a la copia literal del original (`xlang/base`),
//! con fronteras `\b` Unicode, espacios Unicode y líneas aleatorias adversarias.

use std::sync::OnceLock;

use inquisitor_core::validate::{scan_line, AddedLine, Finding, Rule, Severity};
use regex::Regex;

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

fn oracle_scan_line(file: &str, added: &AddedLine) -> Vec<Finding> {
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

const FILES: &[&str] = &[
    "a.js", "b.mjs", "c.tsx", "d.ctsx", "e.vue", "f.svelte", "g.py", "h.rs", "i.cpp", "j.h",
    "k.hpp", "l.md", "m.txt", "noext", "dir.js/x", "x.d.ts", "y.JS", "z.pyc",
];

const TOKENS: &[&str] = &[
    "console.log(", "console.debug(", "console.", "log(", "debugger", "breakpoint()",
    "pdb.set_trace(", "import pdb", "import ipdb", "import", "pdb", "dbg!(", "std::cerr",
    "<<", "\"DEBUG", "printf(", " ", "\t", "\u{a0}", "\u{2003}", "\u{3000}", "ñ", "é", "🦀",
    "\u{301}", "\u{903}", "\u{200d}", "\u{200c}", "_", "a", "Z", "7", "٣", "²", "Ⅳ", "‿", "·",
    ".", "(", ")", "!", "<<<<<<<", ">>>>>>>", "=", "x", "AKIA", "ghp_", "sk-",
];

fn xorshift(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

#[test]
fn scan_line_matches_regex_oracle_on_unicode_adversarial_lines() {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut debug_hits = 0usize;
    for case in 0..300_000usize {
        let n = (xorshift(&mut state) % 9) as usize;
        let mut text = String::new();
        for _ in 0..n {
            text.push_str(TOKENS[(xorshift(&mut state) % TOKENS.len() as u64) as usize]);
        }
        let file = FILES[(xorshift(&mut state) % FILES.len() as u64) as usize];
        let added = AddedLine {
            line: case,
            text,
        };
        let expected = oracle_scan_line(file, &added);
        debug_hits += expected
            .iter()
            .filter(|f| f.rule == Rule::Depuracion)
            .count();
        assert_eq!(
            scan_line(file, &added),
            expected,
            "file={file:?} text={:?}",
            added.text
        );
    }
    assert!(debug_hits > 10_000, "cobertura insuficiente: {debug_hits}");
}
