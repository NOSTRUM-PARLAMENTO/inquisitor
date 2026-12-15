use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Baja,
    Media,
    Alta,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Action {
    CrearWorktreeYRama,
    UsarWorktreeExistente,
    HacerCommit,
    AbrirOActualizarPr,
    CerrarYLimpiar,
    SoloValidar,
    CorrerTests,
    Esperar,
}

impl Action {
    pub const ALL: [Action; 8] = [
        Action::CrearWorktreeYRama,
        Action::UsarWorktreeExistente,
        Action::HacerCommit,
        Action::AbrirOActualizarPr,
        Action::CerrarYLimpiar,
        Action::SoloValidar,
        Action::CorrerTests,
        Action::Esperar,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Action::CrearWorktreeYRama => "CREAR_WORKTREE_Y_RAMA",
            Action::UsarWorktreeExistente => "USAR_WORKTREE_EXISTENTE",
            Action::HacerCommit => "HACER_COMMIT",
            Action::AbrirOActualizarPr => "ABRIR_O_ACTUALIZAR_PR",
            Action::CerrarYLimpiar => "CERRAR_Y_LIMPIAR",
            Action::SoloValidar => "SOLO_VALIDAR",
            Action::CorrerTests => "CORRER_TESTS",
            Action::Esperar => "ESPERAR",
        }
    }

    pub fn risk(self) -> Risk {
        match self {
            Action::CrearWorktreeYRama | Action::HacerCommit => Risk::Media,
            Action::AbrirOActualizarPr | Action::CerrarYLimpiar => Risk::Alta,
            Action::UsarWorktreeExistente
            | Action::SoloValidar
            | Action::CorrerTests
            | Action::Esperar => Risk::Baja,
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Action::CrearWorktreeYRama => "Crea una rama y un worktree para una tarea nueva.",
            Action::UsarWorktreeExistente => "Indica el worktree que ya existe para la tarea.",
            Action::HacerCommit => "Valida, ejecuta las pruebas y crea un commit convencional.",
            Action::AbrirOActualizarPr => "Hace push de la rama y abre o actualiza el pull request.",
            Action::CerrarYLimpiar => {
                "Elimina el worktree y la rama de una tarea mergeada o abandonada."
            }
            Action::SoloValidar => {
                "Informa el estado y busca secretos, depuración y archivos prohibidos."
            }
            Action::CorrerTests => "Ejecuta las pruebas de cada stack detectado.",
            Action::Esperar => "No hay nada que hacer.",
        }
    }
}
