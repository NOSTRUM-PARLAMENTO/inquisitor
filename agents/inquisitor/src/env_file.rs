use std::path::Path;

pub fn parse_env(content: &str) -> Vec<(String, String)> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut entries = Vec::new();
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = match line.strip_prefix("export") {
            Some(rest) if rest.starts_with(|c: char| c.is_ascii_whitespace()) => rest.trim_start(),
            _ => line,
        };
        let Some((raw_key, raw_val)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            continue;
        }
        let raw_val = raw_val.trim();
        let value = if raw_val.len() >= 2
            && ((raw_val.starts_with('"') && raw_val.ends_with('"'))
                || (raw_val.starts_with('\'') && raw_val.ends_with('\'')))
        {
            &raw_val[1..raw_val.len() - 1]
        } else {
            raw_val
        };
        entries.push((key.to_string(), value.to_string()));
    }
    entries
}

/// Inquisitor decide con reglas y no llama a modelos: no hay clave de API que cargar.
const ALLOWED: [&str; 1] = ["INQUISITOR_GITHUB_ACCOUNT"];

pub fn load_env_file(path: &Path) {
    let Ok(content) = std::fs::read_to_string(path) else {
        return;
    };
    for (key, value) in parse_env(&content) {
        if !ALLOWED.contains(&key.as_str()) || value.contains('\0') {
            continue;
        }
        if std::env::var_os(&key).is_none() {
            std::env::set_var(&key, &value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvRestore {
        saved: Vec<(&'static str, Option<OsString>)>,
        file: Option<std::path::PathBuf>,
    }

    impl EnvRestore {
        fn new(keys: &[&'static str]) -> Self {
            Self {
                saved: keys
                    .iter()
                    .map(|key| (*key, std::env::var_os(key)))
                    .collect(),
                file: None,
            }
        }
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            for (key, value) in &self.saved {
                match value {
                    Some(val) => std::env::set_var(key, val),
                    None => std::env::remove_var(key),
                }
            }
            if let Some(path) = &self.file {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    #[test]
    fn parses_comments_quotes_export_and_ignores_malformed_lines() {
        let input = "\u{feff}\n   \n# comentario\n  # otro comentario\nCLAVE_A=valor_uno\nexport CLAVE_B = \"dos palabras\"\nCLAVE_C='tres palabras'\nVACIA_DOBLE=\"\"\nVACIA_SIMPLE=''\nCON_IGUAL=a=b=c\nSIN_IGUAL\n=sin_clave\nMALA-CLAVE=valor\nABIERTA=\"sin_cerrar\n";
        let parsed = parse_env(input);
        assert_eq!(
            parsed,
            vec![
                ("CLAVE_A".to_string(), "valor_uno".to_string()),
                ("CLAVE_B".to_string(), "dos palabras".to_string()),
                ("CLAVE_C".to_string(), "tres palabras".to_string()),
                ("VACIA_DOBLE".to_string(), "".to_string()),
                ("VACIA_SIMPLE".to_string(), "".to_string()),
                ("CON_IGUAL".to_string(), "a=b=c".to_string()),
                ("ABIERTA".to_string(), "\"sin_cerrar".to_string()),
            ]
        );
    }

    #[test]
    fn load_env_file_ignores_missing_file_and_does_not_overwrite_existing_env() {
        let _lock = ENV_LOCK.lock().unwrap();
        let missing = std::env::temp_dir().join(format!(
            "inquisitor-missing-{}.env",
            std::process::id()
        ));
        load_env_file(&missing);

        let key = "INQUISITOR_GITHUB_ACCOUNT";
        let path = std::env::temp_dir().join(format!(
            "inquisitor-test-19-{}.env",
            std::process::id()
        ));
        let mut restore = EnvRestore::new(&[key]);
        restore.file = Some(path.clone());
        std::fs::write(&path, format!("{key}='desde-archivo'\n")).unwrap();

        std::env::remove_var(key);
        load_env_file(&path);
        assert_eq!(std::env::var(key).as_deref(), Ok("desde-archivo"));

        std::env::set_var(key, "del-entorno");
        load_env_file(&path);
        assert_eq!(std::env::var(key).as_deref(), Ok("del-entorno"));
    }

    #[test]
    fn load_env_file_loads_only_allowed_keys_and_skips_nul_without_panic() {
        let _lock = ENV_LOCK.lock().unwrap();
        let allowed = "INQUISITOR_GITHUB_ACCOUNT";
        let forbidden = [
            "ANTHROPIC_API_KEY",
            "INQUISITOR_MODEL",
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GIT_SSH_COMMAND",
            "GIT_CONFIG_COUNT",
            "LD_PRELOAD",
            "PATH2",
        ];
        let mut keys = vec![allowed];
        keys.extend(forbidden);
        let path = std::env::temp_dir().join(format!(
            "inquisitor-test-allow-{}.env",
            std::process::id()
        ));
        let mut restore = EnvRestore::new(&keys);
        restore.file = Some(path.clone());

        for key in keys.iter() {
            std::env::remove_var(key);
        }
        let body: String = keys.iter().map(|key| format!("{key}=valor\n")).collect();
        std::fs::write(&path, body).unwrap();
        load_env_file(&path);

        assert_eq!(std::env::var(allowed).as_deref(), Ok("valor"));
        for key in forbidden {
            assert!(
                std::env::var_os(key).is_none(),
                "{key} no debio cargarse"
            );
        }

        std::env::remove_var(allowed);
        std::fs::write(&path, format!("{allowed}=ab\0cd\n")).unwrap();
        load_env_file(&path);
        assert!(
            std::env::var_os(allowed).is_none(),
            "un valor con NUL no debe cargarse"
        );
    }
}
