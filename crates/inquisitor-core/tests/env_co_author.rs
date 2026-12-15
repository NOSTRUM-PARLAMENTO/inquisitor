use std::fs;

use inquisitor_core::config::{
    load_config, CoAuthorMode, ENV_CO_AUTHOR, ENV_CO_AUTHOR_MODE, PARLAMENTO_DIR, PARLAMENTO_EMAIL,
};

// Un solo test por binario: las variables de entorno son globales al proceso.
#[test]
fn parlamento_default_env_mode_and_project_opt_out() {
    std::env::remove_var(ENV_CO_AUTHOR);
    std::env::remove_var(ENV_CO_AUTHOR_MODE);
    let base = std::env::temp_dir().join(format!("inq-env-co-{}", std::process::id()));
    let plain = base.join("sin-parlamento");
    let with_parlamento = base.join("con-parlamento");
    fs::create_dir_all(&plain).unwrap();
    fs::create_dir_all(with_parlamento.join(PARLAMENTO_DIR)).unwrap();

    // Sin `.parlamento/` ni configuración: sin coautor.
    assert!(load_config(&[&plain]).unwrap().co_author.is_none());

    // Con `.parlamento/`: Parlamento como coautor por defecto.
    let co = load_config(&[&with_parlamento]).unwrap().co_author.unwrap();
    assert_eq!((co.mode, co.email.as_str()), (CoAuthorMode::Explicit, PARLAMENTO_EMAIL));

    // `INQUISITOR_CO_AUTHOR_MODE=off` lo desactiva en todos los proyectos.
    std::env::set_var(ENV_CO_AUTHOR_MODE, "OFF");
    let co = load_config(&[&with_parlamento]).unwrap().co_author.unwrap();
    assert_eq!(co.mode, CoAuthorMode::Off);
    std::env::set_var(ENV_CO_AUTHOR_MODE, "author");
    assert!(load_config(&[&with_parlamento]).is_err());
    std::env::remove_var(ENV_CO_AUTHOR_MODE);

    // `coAuthor` del proyecto tiene prioridad sobre el valor por defecto.
    fs::write(
        with_parlamento.join(".inquisitor.json"),
        format!(r#"{{"coAuthor":{{"name":"Parlamento","email":"{PARLAMENTO_EMAIL}","mode":"off"}}}}"#),
    )
    .unwrap();
    let co = load_config(&[&with_parlamento]).unwrap().co_author.unwrap();
    assert_eq!(co.mode, CoAuthorMode::Off);

    // La identidad global aplica también sin `.parlamento/`.
    std::env::set_var(ENV_CO_AUTHOR, format!("Parlamento <{PARLAMENTO_EMAIL}>"));
    let co = load_config(&[&plain]).unwrap().co_author.unwrap();
    assert_eq!(co.mode, CoAuthorMode::Explicit);
    std::env::remove_var(ENV_CO_AUTHOR);

    let _ = fs::remove_dir_all(&base);
}
