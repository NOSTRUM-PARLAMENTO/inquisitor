//! Carril de publicación: decide si un cambio va directo a la rama principal, a un PR desde la
//! rama actual o a un worktree nuevo con PR. Reglas deterministas; ningún LLM las puede saltar.

use serde::{Deserialize, Serialize};

use crate::repo::RepoState;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Lane {
    /// Solo documentación: commit y push directo a la rama principal, sin `--force`.
    DirectoAMain,
    /// La rama actual ya es de tarea: commit y PR desde ella.
    PrEnRama,
    /// Hay código en la rama principal: mueve solo esos archivos a un worktree nuevo y abre PR.
    WorktreeYPr,
    /// No hay nada que publicar.
    Nada,
}

impl Lane {
    pub fn name(self) -> &'static str {
        match self {
            Lane::DirectoAMain => "DIRECTO_A_MAIN",
            Lane::PrEnRama => "PR_EN_RAMA",
            Lane::WorktreeYPr => "WORKTREE_Y_PR",
            Lane::Nada => "NADA",
        }
    }
}

/// Sección `publish` de `.inquisitor.json`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct PublishConfig {
    /// `false` desactiva el carril directo: todo va por PR.
    pub direct_main: bool,
    /// Rutas que pueden ir directo a main. `*` no cruza `/`; `**` sí.
    pub direct_main_paths: Vec<String>,
    /// Rutas que nunca van directo a main, aunque coincidan con `directMainPaths`.
    pub locked_paths: Vec<String>,
    /// Máximo de archivos en el carril directo; por encima, PR.
    pub max_direct_files: usize,
    /// Correos de autor aceptados en un push directo, además de `@users.noreply.github.com`.
    /// Vacío: no se comprueba.
    pub allowed_author_emails: Vec<String>,
    /// `true`: `ship` publica sin pedir `confirm` (directo a main y abrir PR; nunca merge).
    pub auto_ship: bool,
}

impl Default for PublishConfig {
    fn default() -> Self {
        Self {
            direct_main: true,
            direct_main_paths: ["docs/**", "*.md", "*.txt"].map(String::from).to_vec(),
            locked_paths: [
                ".github/**",
                ".parlamento/**",
                "crates/**",
                "agents/**",
                "export/**",
                "src/**",
                "test/**",
                "tests/**",
                "scripts/**",
                ".env*",
                ".inquisitor.json",
                "Cargo.toml",
                "Cargo.lock",
                "package.json",
                "package-lock.json",
            ]
            .map(String::from)
            .to_vec(),
            max_direct_files: 20,
            allowed_author_emails: Vec::new(),
            auto_ship: false,
        }
    }
}

/// Coincidencia de glob mínima: `**` cualquier cosa (incluida `/`), `*` cualquier cosa salvo `/`.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    fn go(p: &[u8], s: &[u8]) -> bool {
        match p {
            [] => s.is_empty(),
            [b'*', b'*', rest @ ..] => {
                let rest = rest.strip_prefix(b"/").unwrap_or(rest);
                (0..=s.len()).any(|i| go(rest, &s[i..]))
            }
            [b'*', rest @ ..] => (0..=s.len())
                .take_while(|&i| i == 0 || s[i - 1] != b'/')
                .any(|i| go(rest, &s[i..])),
            [c, rest @ ..] => s.first() == Some(c) && go(rest, &s[1..]),
        }
    }
    go(pattern.as_bytes(), path.as_bytes())
}

/// `true` si la ruta puede ir directo a la rama principal.
pub fn is_direct_path(path: &str, config: &PublishConfig) -> bool {
    let path = path.trim_start_matches("./");
    !config.locked_paths.iter().any(|p| glob_match(p, path))
        && config.direct_main_paths.iter().any(|p| glob_match(p, path))
}

pub struct LaneInput<'a> {
    pub state: &'a RepoState,
    /// Archivos sin commit que entran en esta publicación.
    pub files: &'a [String],
    /// Archivos que tocan los commits locales sin push de la rama protegida.
    pub pending_commit_paths: &'a [String],
    pub config: &'a PublishConfig,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LanePlan {
    pub lane: Lane,
    pub reason: String,
    /// Rutas que obligan a PR (vacío en el carril directo).
    pub code_paths: Vec<String>,
}

pub fn decide_lane(input: &LaneInput) -> LanePlan {
    let state = input.state;
    let plan = |lane, reason: String, code_paths| LanePlan {
        lane,
        reason,
        code_paths,
    };
    let pending_commits = if state.on_protected_branch { state.ahead } else { 0 };
    if input.files.is_empty() && pending_commits == 0 && (state.on_protected_branch || state.commits_ahead_of_default == 0) {
        return plan(Lane::Nada, "No hay archivos ni commits que publicar.".into(), vec![]);
    }
    let branch = state.branch_label();
    if !state.protected_or_detached() {
        return plan(
            Lane::PrEnRama,
            format!("{branch} es una rama de tarea: commit y PR desde ella."),
            vec![],
        );
    }

    let mut all: Vec<&String> = input.files.iter().chain(input.pending_commit_paths).collect();
    all.sort();
    all.dedup();
    let code: Vec<String> = all
        .iter()
        .filter(|p| !is_direct_path(p, input.config))
        .map(|p| p.to_string())
        .collect();

    if state.branch.is_none() {
        return plan(Lane::WorktreeYPr, "HEAD está desacoplado: los cambios necesitan una rama.".into(), code);
    }
    if !code.is_empty() {
        let shown = code.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
        return plan(
            Lane::WorktreeYPr,
            format!("{} ruta(s) de código o configuración ({shown}): van a un worktree nuevo con PR.", code.len()),
            code,
        );
    }
    if !input.config.direct_main {
        return plan(Lane::WorktreeYPr, "`publish.directMain` está desactivado: todo va por PR.".into(), code);
    }
    if all.len() > input.config.max_direct_files {
        return plan(
            Lane::WorktreeYPr,
            format!("{} archivos superan `publish.maxDirectFiles` ({}): van por PR.", all.len(), input.config.max_direct_files),
            code,
        );
    }
    plan(
        Lane::DirectoAMain,
        format!("{} archivo(s) solo de documentación: commit y push directo a {branch}.", all.len()),
        code,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matches_single_and_double_stars() {
        assert!(glob_match("docs/**", "docs/a/b.md"));
        assert!(glob_match("*.md", "README.md"));
        assert!(!glob_match("*.md", "agents/x/README.md"));
        assert!(glob_match("**/*.md", "agents/x/README.md"));
        assert!(glob_match(".env*", ".env.local"));
        assert!(!glob_match("docs/**", "docsx/a.md"));
    }

    #[test]
    fn locked_paths_win_over_docs_patterns() {
        let cfg = PublishConfig::default();
        assert!(is_direct_path("docs/plans/039.md", &cfg));
        assert!(is_direct_path("MEMORY.md", &cfg));
        assert!(!is_direct_path("agents/parlamento/README.md", &cfg));
        assert!(!is_direct_path(".parlamento/graph/nodes/decisions/a.md", &cfg));
        assert!(!is_direct_path("crates/x/src/lib.rs", &cfg));
        assert!(!is_direct_path("unknown.rs", &cfg));
    }
}
