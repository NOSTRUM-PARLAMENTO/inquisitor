use std::fs;

use inquisitor_core::config::{load_config, CoAuthorMode, ENV_CO_AUTHOR, ENV_CO_AUTHOR_MODE};

// Un solo test por binario: las variables de entorno son globales al proceso.
#[test]
fn env_mode_sets_global_author_and_overrides_project_mode() {
    let empty = std::env::temp_dir().join(format!("inq-env-co-{}", std::process::id()));
    fs::create_dir_all(&empty).unwrap();
    let parlamento = "Parlamento <369538350+parlamentoagent@users.noreply.github.com>";

    std::env::set_var(ENV_CO_AUTHOR, parlamento);
    std::env::set_var(ENV_CO_AUTHOR_MODE, "Author");
    let co = load_config(&[&empty]).unwrap().co_author.unwrap();
    assert_eq!(co.mode, CoAuthorMode::Author);
    assert_eq!(co.name, "Parlamento");

    // Sin modo, la identidad global conserva el trailer de siempre.
    std::env::remove_var(ENV_CO_AUTHOR_MODE);
    let co = load_config(&[&empty]).unwrap().co_author.unwrap();
    assert_eq!(co.mode, CoAuthorMode::Explicit);

    // Solo el modo: cambia el modo de la identidad del proyecto.
    std::env::remove_var(ENV_CO_AUTHOR);
    std::env::set_var(ENV_CO_AUTHOR_MODE, "author");
    let project = empty.join("proyecto");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join(".inquisitor.json"),
        r#"{"coAuthor":{"name":"Parlamento","email":"369538350+parlamentoagent@users.noreply.github.com"}}"#,
    )
    .unwrap();
    let co = load_config(&[&project]).unwrap().co_author.unwrap();
    assert_eq!(co.mode, CoAuthorMode::Author);

    std::env::set_var(ENV_CO_AUTHOR_MODE, "siempre");
    assert!(load_config(&[&project]).is_err());

    std::env::remove_var(ENV_CO_AUTHOR_MODE);
    let _ = fs::remove_dir_all(&empty);
}
