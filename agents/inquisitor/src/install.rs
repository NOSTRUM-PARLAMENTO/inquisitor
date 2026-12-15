use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use inquisitor_core::exec::{exec, ExecOptions};
use serde_json::{json, Map, Value};
use toml_edit::{value, Array, DocumentMut, Item, Table};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Client {
    Claude,
    Cursor,
    Codex,
    Antigravity,
}

const SERVER_NAME: &str = "inquisitor";

fn slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn home_dir() -> Result<PathBuf, String> {
    #[cfg(windows)]
    let key = "USERPROFILE";
    #[cfg(not(windows))]
    let key = "HOME";
    std::env::var(key)
        .map(PathBuf::from)
        .map_err(|_| format!("No se pudo leer la variable de entorno {key}."))
}

/// Only a missing file counts as empty: the callers write the file back.
fn read_text(file: &Path) -> Result<String, String> {
    match fs::read_to_string(file) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!(
            "No pude leer {}; no lo modifiqué. {error}",
            file.display()
        )),
    }
}

fn read_json(file: &Path) -> Result<Map<String, Value>, String> {
    let text = read_text(file)?;
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    serde_json::from_str(text).map_err(|error| {
        format!(
            "{} no es un objeto JSON válido; no lo modifiqué. {error}",
            file.display()
        )
    })
}

fn wrong_type(file: &Path, key: &str) -> String {
    format!(
        "`{key}` tiene un tipo inesperado en {}; no lo modifiqué.",
        file.display()
    )
}

fn write_json(file: &Path, value: &Map<String, Value>) -> Result<(), String> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    fs::write(file, format!("{text}\n")).map_err(|e| e.to_string())
}

fn register_claude(bin_path: &Path, agent_dir: Option<&Path>) -> Result<Vec<String>, String> {
    let home = home_dir()?;
    let mut messages = Vec::new();
    let claude = |line: &str| {
        exec(
            &format!("claude {line}"),
            &[],
            ExecOptions {
                cwd: &home,
                input: None,
                timeout_ms: None,
                shell: true,
                envs: &[],
            },
        )
    };

    let existing = claude(&format!("mcp get {SERVER_NAME}"));
    let bin = slash(bin_path);
    if existing.code == 0 && claude_entry_is_current(&existing.stdout, &bin) {
        messages.push("Claude Code: el servidor inquisitor ya estaba registrado.".to_string());
    } else {
        let replaces = existing.code == 0 && existing.stdout.contains("Scope: User config");
        if replaces {
            let removed = claude(&format!("mcp remove --scope user {SERVER_NAME}"));
            if removed.code != 0 {
                return Err(format!(
                    "Claude Code: no pude quitar la entrada anterior. {}",
                    removed.stderr.trim()
                ));
            }
        }
        let added = claude(&format!("mcp add --scope user {SERVER_NAME} -- \"{bin}\" mcp"));
        if added.code != 0 {
            let lost = if replaces {
                format!(" La entrada anterior se quitó; era:\n{}", existing.stdout.trim())
            } else {
                String::new()
            };
            return Err(format!(
                "Claude Code: error al registrar. {}{lost}",
                added.stderr.trim()
            ));
        }
        messages.push("Claude Code: registré inquisitor con alcance user.".to_string());
    }

    if let Some(dir) = agent_dir {
        let source = dir.join("integrations").join("inquisitor.md");
        if source.exists() {
            let target = home.join(".claude").join("agents").join("inquisitor.md");
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let backup = PathBuf::from(format!("{}.bak", target.display()));
            if target.exists()
                && fs::read_to_string(&target).ok() != fs::read_to_string(&source).ok()
                && !backup.exists()
            {
                fs::copy(&target, &backup).map_err(|e| e.to_string())?;
                messages.push(format!(
                    "Claude Code: copia de la versión anterior de inquisitor en {}.",
                    backup.display()
                ));
            }
            fs::copy(&source, &target).map_err(|e| e.to_string())?;
            messages.push(format!(
                "Claude Code: instalé el agente inquisitor en {}.",
                target.display()
            ));
        }
    }

    Ok(messages)
}

fn register_json_mcp(
    file: &Path,
    client_label: &str,
    bin_path: &Path,
) -> Result<Vec<String>, String> {
    let mut config = read_json(file)?;
    let bin = slash(bin_path);
    let expected = json!({ "command": bin, "args": ["mcp"] });
    let servers = config
        .entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| wrong_type(file, "mcpServers"))?;
    if servers.get(SERVER_NAME) == Some(&expected) {
        return Ok(vec![format!(
            "{client_label}: inquisitor ya estaba en {}.",
            file.display()
        )]);
    }
    servers.insert(SERVER_NAME.to_string(), expected);
    write_json(file, &config)?;
    Ok(vec![format!(
        "{client_label}: registré inquisitor en {}.",
        file.display()
    )])
}

fn register_cursor(bin_path: &Path) -> Result<Vec<String>, String> {
    let file = home_dir()?.join(".cursor").join("mcp.json");
    register_json_mcp(&file, "Cursor", bin_path)
}

fn register_antigravity(bin_path: &Path) -> Result<Vec<String>, String> {
    let file = home_dir()?
        .join(".gemini")
        .join("config")
        .join("mcp_config.json");
    register_json_mcp(&file, "Antigravity", bin_path)
}

fn register_codex(bin_path: &Path) -> Result<Vec<String>, String> {
    let file = home_dir()?.join(".codex").join("config.toml");
    let current = read_text(&file)?;
    let next = codex_config(&current, &slash(bin_path))?;
    if next == current {
        return Ok(vec![format!(
            "Codex: inquisitor ya estaba en {}.",
            file.display()
        )]);
    }
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&file, next).map_err(|e| e.to_string())?;
    Ok(vec![format!(
        "Codex: registré inquisitor en {}.",
        file.display()
    )])
}

fn claude_entry_is_current(stdout: &str, bin: &str) -> bool {
    stdout.lines().any(|line| {
        line.trim()
            .strip_prefix("Command:")
            .is_some_and(|command| command.trim().replace('\\', "/") == bin)
    })
}

/// What each client answered. One failed client does not stop the others.
pub struct Registration {
    pub messages: Vec<String>,
    pub errors: Vec<String>,
}

/// Sets `command` and `args` of the server table and keeps everything else as it was.
fn codex_config(current: &str, bin: &str) -> Result<String, String> {
    let mut doc: DocumentMut = current
        .parse()
        .map_err(|error| format!("config.toml no es TOML válido; no lo modifiqué. {error}"))?;
    let unexpected =
        || format!("`mcp_servers.{SERVER_NAME}` tiene un tipo inesperado; no lo modifiqué.");
    let servers = doc
        .entry("mcp_servers")
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_like_mut()
        .ok_or_else(unexpected)?;
    let server = servers
        .entry(SERVER_NAME)
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or_else(unexpected)?;

    let is_current = server.get("command").and_then(Item::as_str) == Some(bin)
        && server.get("args").and_then(Item::as_array).is_some_and(|args| {
            args.iter().map(|arg| arg.as_str()).eq([Some("mcp")])
        });
    if is_current {
        return Ok(current.to_string());
    }
    server.insert("command", value(bin));
    server.insert("args", value(Array::from_iter(["mcp"])));
    Ok(doc.to_string())
}

pub fn register_clients(
    clients: &[Client],
    bin_path: &Path,
    agent_dir: Option<&Path>,
) -> Registration {
    let mut result = Registration {
        messages: Vec::new(),
        errors: Vec::new(),
    };
    for client in clients {
        let outcome = match client {
            Client::Claude => register_claude(bin_path, agent_dir),
            Client::Cursor => register_cursor(bin_path),
            Client::Codex => register_codex(bin_path),
            Client::Antigravity => register_antigravity(bin_path),
        };
        match outcome {
            Ok(messages) => result.messages.extend(messages),
            Err(error) => result.errors.push(error),
        }
    }
    result
}

const AGENTS_SECTION: &str = "\n## Git agent\n\n- Usa las herramientas MCP `git_*` del servidor `inquisitor` para ramas, worktrees, commits, push y pull requests.\n- Haz commit, push o PR solo si el usuario lo pide. No hagas commit en `main` ni en `master`: usa `git_start_task`.\n";

fn cursor_rule() -> String {
    format!(
        "---\ndescription: Flujo de Git con inquisitor\nalwaysApply: true\n---\n\n{}\n",
        AGENTS_SECTION.trim()
    )
}

pub fn init_project(root: &Path, agents_md: bool) -> Result<Vec<String>, String> {
    let mut messages = Vec::new();
    let rule = root.join(".cursor").join("rules").join("inquisitor.mdc");
    if let Some(parent) = rule.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&rule, cursor_rule()).map_err(|e| e.to_string())?;
    messages.push(format!("Cursor: escribí la regla {}.", rule.display()));

    let agents = root.join("AGENTS.md");
    if agents_md {
        let current = read_text(&agents)?;
        if current.contains("## Git agent") {
            messages.push("Codex: AGENTS.md ya tenía la sección \"Git agent\".".to_string());
        } else {
            let next = if current.trim().is_empty() {
                AGENTS_SECTION.trim_start().to_string()
            } else {
                format!("{}\n{}", current.trim_end(), AGENTS_SECTION)
            };
            fs::write(&agents, next).map_err(|e| e.to_string())?;
            messages.push("Codex: agregué la sección \"Git agent\" a AGENTS.md.".to_string());
        }
    } else {
        messages.push(
            "Codex: ejecuta `inquisitor init --agents-md` para agregar la sección \"Git agent\" a AGENTS.md."
                .to_string(),
        );
    }

    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIN: &str = "C:/proyectos/inquisitor.exe";

    #[test]
    fn codex_replaces_a_stale_entry_and_keeps_the_rest() {
        let stale = "model = \"x\"\n\n[mcp_servers.inquisitor]\ncommand = \"node\"\nargs = [\n  \"cli.js\",\n  \"mcp\"\n]\nenabled = true\n\n[mcp_servers.inquisitor.env]\ncommand = \"propio\"\n\n[mcp_servers.otro]\ncommand = \"node\"\n";
        let fresh = "model = \"x\"\n\n[mcp_servers.inquisitor]\ncommand = \"C:/proyectos/inquisitor.exe\"\nargs = [\"mcp\"]\nenabled = true\n\n[mcp_servers.inquisitor.env]\ncommand = \"propio\"\n\n[mcp_servers.otro]\ncommand = \"node\"\n";
        assert_eq!(codex_config(stale, BIN).unwrap(), fresh);
        assert_eq!(codex_config(fresh, BIN).unwrap(), fresh);
    }

    #[test]
    fn codex_survives_comments_brackets_and_inline_tables() {
        for (before, kept) in [
            ("[mcp_servers.inquisitor]\nargs = [\"mcp\"] # nota\nenabled = true\n\n[mcp_servers.otro]\ncommand = \"node\"\n", "[mcp_servers.otro]\ncommand = \"node\""),
            ("[mcp_servers.inquisitor] # nota\nargs = [\n  \"a]\", # ]\n  \"b\"\n]\n[otro]\nx = 1\n", "[otro]\nx = 1"),
            ("[mcp_servers]\ninquisitor = { command = \"node\", enabled = true }\notro = { command = \"x\" }\n", "otro = { command = \"x\" }"),
        ] {
            let after = codex_config(before, BIN).unwrap();
            assert!(after.contains(kept) && after.contains(BIN), "{after}");
            assert_eq!(after.contains("enabled = true"), before.contains("enabled = true"));
            assert!(!after.contains("\"b\"") && after.contains("\"mcp\""), "{after}");
            assert_eq!(codex_config(&after, BIN).unwrap(), after);
        }
        for invalid in ["[mcp_servers.inquisitor\n", "mcp_servers = 1\n"] {
            assert!(codex_config(invalid, BIN).is_err());
        }
    }

    #[test]
    fn codex_adds_a_missing_entry_once() {
        let added = codex_config("model = \"x\"\n", BIN).unwrap();
        assert!(added.contains("[mcp_servers.inquisitor]\ncommand = \"C:/proyectos/inquisitor.exe\""));
        assert_eq!(codex_config(&added, BIN).unwrap(), added);
    }

    #[test]
    fn claude_entry_with_another_command_is_not_current() {
        assert!(!claude_entry_is_current("  Command: node\n  Args: cli.js mcp\n", BIN));
        assert!(claude_entry_is_current("  Command: C:\\proyectos\\inquisitor.exe\n", BIN));
    }

    #[test]
    fn json_mcp_registration_is_idempotent_and_preserves_other_servers() {
        let dir = std::env::temp_dir().join(format!(
            "inquisitor-json-mcp-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let file = dir.join("mcp_config.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            &file,
            r#"{"mcpServers":{"deska_tasks":{"command":"Deska.exe","args":[]}}}"#,
        )
        .unwrap();

        let first = register_json_mcp(&file, "Antigravity", Path::new(BIN)).unwrap();
        assert!(first[0].contains("registré inquisitor"));

        let saved = read_json(&file).unwrap();
        let servers = saved["mcpServers"].as_object().unwrap();
        assert!(servers.contains_key("deska_tasks"));
        assert_eq!(
            servers["inquisitor"],
            json!({ "command": BIN, "args": ["mcp"] })
        );

        let second = register_json_mcp(&file, "Antigravity", Path::new(BIN)).unwrap();
        assert!(second[0].contains("ya estaba"));

        let _ = fs::remove_dir_all(&dir);
    }
}
