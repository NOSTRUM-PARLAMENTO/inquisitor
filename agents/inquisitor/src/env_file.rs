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

const ALLOWED: [&str; 3] = [
    "ANTHROPIC_API_KEY",
    "INQUISITOR_MODEL",
    "INQUISITOR_GITHUB_ACCOUNT",
];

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

        let preset = "INQUISITOR_MODEL";
        let loaded = "INQUISITOR_GITHUB_ACCOUNT";
        let path = std::env::temp_dir().join(format!(
            "inquisitor-test-19-{}.env",
            std::process::id()
        ));
        let mut restore = EnvRestore::new(&[preset, loaded]);
        restore.file = Some(path.clone());

        std::env::set_var(preset, "del-entorno");
        std::env::remove_var(loaded);
        std::fs::write(
            &path,
            format!("{preset}=del-archivo\n{loaded}='desde-archivo'\n"),
        )
        .unwrap();

        load_env_file(&path);

        assert_eq!(std::env::var(preset).as_deref(), Ok("del-entorno"));
        assert_eq!(std::env::var(loaded).as_deref(), Ok("desde-archivo"));
    }

    #[test]
    fn load_env_file_loads_only_allowed_keys_and_skips_nul_without_panic() {
        let _lock = ENV_LOCK.lock().unwrap();
        let forbidden = [
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GIT_SSH_COMMAND",
            "GIT_CONFIG_COUNT",
            "LD_PRELOAD",
            "PATH2",
        ];
        let allowed = [
            "ANTHROPIC_API_KEY",
            "INQUISITOR_MODEL",
            "INQUISITOR_GITHUB_ACCOUNT",
        ];
        let mut keys: Vec<&str> = allowed.to_vec();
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
        let mut body = String::from(
            "ANTHROPIC_API_KEY=clave-a\nINQUISITOR_GITHUB_ACCOUNT=cuenta-c\nGH_TOKEN=falso-gh\nGITHUB_TOKEN=falso-github\nGIT_SSH_COMMAND=falso-ssh\nGIT_CONFIG_COUNT=1\nLD_PRELOAD=falso-so\nPATH2=falso-path\n",
        );
        body.push_str("INQUISITOR_MODEL=ab");
        body.push('\0');
        body.push_str("cd\n");
        std::fs::write(&path, body).unwrap();

        load_env_file(&path);

        assert_eq!(std::env::var("ANTHROPIC_API_KEY").as_deref(), Ok("clave-a"));
        assert!(
            std::env::var_os("INQUISITOR_MODEL").is_none(),
            "un valor con NUL no debe cargarse"
        );
        assert_eq!(
            std::env::var("INQUISITOR_GITHUB_ACCOUNT").as_deref(),
            Ok("cuenta-c")
        );
        for key in forbidden {
            assert!(
                std::env::var_os(key).is_none(),
                "{key} no debio cargarse"
            );
        }
    }
}
