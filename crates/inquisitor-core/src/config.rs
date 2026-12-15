use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const CONFIG_FILE: &str = ".inquisitor.json";

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum DeciderMode {
    #[default]
    Auto,
    Baml,
    Reglas,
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

    if config.github_account.is_none() {
        if let Ok(account) = std::env::var("INQUISITOR_GITHUB_ACCOUNT") {
            let trimmed = account.trim();
            if !trimmed.is_empty() {
                config.github_account = Some(trimmed.to_string());
            }
        }
    }

    Ok(config)
}
