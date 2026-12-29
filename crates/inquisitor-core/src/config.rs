use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::commit::{parse_co_author_spec, validate_co_author_email};
use crate::lane::PublishConfig;

pub const CONFIG_FILE: &str = ".inquisitor.json";
pub const ENV_CO_AUTHOR: &str = "INQUISITOR_CO_AUTHOR";
pub const ENV_CO_AUTHOR_MODE: &str = "INQUISITOR_CO_AUTHOR_MODE";

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum DeciderMode {
    #[default]
    Auto,
    Baml,
    Reglas,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum CoAuthorMode {
    #[default]
    Off,
    Explicit,
}

/// Coautor por defecto en proyectos con `.parlamento/` (`ADR-0019`).
pub const PARLAMENTO_DIR: &str = ".parlamento";
pub const PARLAMENTO_NAME: &str = "Parlamento";
pub const PARLAMENTO_EMAIL: &str = "369538350+parlamentoagent@users.noreply.github.com";

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CoAuthorConfig {
    pub name: String,
    pub email: String,
    #[serde(default)]
    pub mode: CoAuthorMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_domains: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TestCommandConfig {
    pub name: String,
    pub command: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfig {
    #[serde(default = "default_branches")]
    pub protected_branches: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_root: Option<String>,
    #[serde(default = "default_max_file_size_mb")]
    pub max_file_size_mb: f64,
    #[serde(default = "default_test_timeout_ms")]
    pub test_timeout_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests: Option<Vec<TestCommandConfig>>,
    #[serde(default)]
    pub decider: DeciderMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub co_author: Option<CoAuthorConfig>,
    #[serde(default)]
    pub publish: PublishConfig,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            protected_branches: default_branches(),
            github_account: None,
            worktree_root: None,
            max_file_size_mb: default_max_file_size_mb(),
            test_timeout_ms: default_test_timeout_ms(),
            tests: None,
            decider: DeciderMode::default(),
            co_author: None,
            publish: PublishConfig::default(),
        }
    }
}

fn default_branches() -> Vec<String> {
    vec!["main".to_string(), "master".to_string()]
}

fn default_max_file_size_mb() -> f64 {
    5.0
}

fn default_test_timeout_ms() -> u64 {
    600_000
}

pub fn parse_config(raw: &str) -> Result<AgentConfig, String> {
    let config: AgentConfig =
        serde_json::from_str(raw).map_err(|error| error.to_string())?;
    validate_config(&config)?;
    Ok(config)
}

fn validate_config(config: &AgentConfig) -> Result<(), String> {
    if !config.max_file_size_mb.is_finite() || config.max_file_size_mb <= 0.0 {
        return Err("maxFileSizeMb debe ser un número positivo.".to_string());
    }
    if config.test_timeout_ms == 0 {
        return Err("testTimeoutMs debe ser un entero positivo.".to_string());
    }
    if let Some(co) = &config.co_author {
        if co.name.trim().is_empty() || co.name.contains(['<', '>', '\r', '\n']) {
            return Err("coAuthor.name no es válido.".to_string());
        }
        validate_co_author_email(&co.email, &co.allowed_domains)?;
    }
    Ok(())
}

/// Busca `.inquisitor.json` en el worktree y después en el worktree principal.
pub fn load_config(roots: &[&Path]) -> Result<AgentConfig, String> {
    let file = roots
        .iter()
        .map(|root| root.join(CONFIG_FILE))
        .find(|candidate| candidate.exists());

    let mut config = match &file {
        Some(path) => {
            let content = fs::read_to_string(path).map_err(|error| {
                format!("Configuración no válida en {}: {error}", path.display())
            })?;
            parse_config(&content).map_err(|error| {
                format!("Configuración no válida en {}: {error}", path.display())
            })?
        }
        None => AgentConfig::default(),
    };

    // Como Claude Code o Cursor: Parlamento firma `Co-authored-by` en los proyectos donde se usó.
    // `coAuthor` en `.inquisitor.json` (por ejemplo `mode: "off"`) tiene prioridad.
    if config.co_author.is_none() && roots.iter().any(|root| root.join(PARLAMENTO_DIR).is_dir()) {
        config.co_author = Some(CoAuthorConfig {
            name: PARLAMENTO_NAME.to_string(),
            email: PARLAMENTO_EMAIL.to_string(),
            mode: CoAuthorMode::Explicit,
            allowed_domains: Vec::new(),
        });
    }

    if config.github_account.is_none() {
        if let Ok(account) = std::env::var("INQUISITOR_GITHUB_ACCOUNT") {
            let trimmed = account.trim();
            if !trimmed.is_empty() {
                config.github_account = Some(trimmed.to_string());
            }
        }
    }

    let env_mode = match std::env::var(ENV_CO_AUTHOR_MODE) {
        Ok(raw) if !raw.trim().is_empty() => Some(
            serde_json::from_value::<CoAuthorMode>(serde_json::Value::String(
                raw.trim().to_ascii_lowercase(),
            ))
            .map_err(|_| format!("{ENV_CO_AUTHOR_MODE} admite off o explicit."))?,
        ),
        _ => None,
    };

    if let Ok(raw_co_author) = std::env::var(ENV_CO_AUTHOR) {
        let trimmed = raw_co_author.trim();
        if !trimmed.is_empty() {
            let (name, email) = parse_co_author_spec(trimmed)
                .map_err(|e| format!("{ENV_CO_AUTHOR} no válido: {e}"))?;
            let allowed_domains = config
                .co_author
                .as_ref()
                .map(|c| c.allowed_domains.clone())
                .unwrap_or_default();
            validate_co_author_email(&email, &allowed_domains)
                .map_err(|e| format!("{ENV_CO_AUTHOR} no válido: {e}"))?;
            config.co_author = Some(CoAuthorConfig {
                name,
                email,
                mode: env_mode.unwrap_or(CoAuthorMode::Explicit),
                allowed_domains,
            });
            return Ok(config);
        }
    }

    if let (Some(mode), Some(co)) = (env_mode, config.co_author.as_mut()) {
        co.mode = mode;
    }

    Ok(config)
}
