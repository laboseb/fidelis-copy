//! Fidelis Copy : copie de fichiers rapide, multi-thread et vérifiée par empreinte.
pub mod cli;
pub mod elevate;
pub mod engine;
pub mod find;
pub mod mail;
pub mod migration;
pub mod portable;
pub mod update;
pub mod remote;
pub mod schedule;
pub mod settings;
pub mod shell;

/// Dossier FIDELIS_HOME commun à tous les tests du processus (la variable d'environnement est globale).
#[cfg(test)]
pub(crate) fn test_home() -> std::path::PathBuf {
    static INIT: std::sync::Once = std::sync::Once::new();
    let h = std::env::temp_dir().join(format!("fidelis-test-home-{}", std::process::id()));
    INIT.call_once(|| {
        let _ = std::fs::remove_dir_all(&h);
        std::fs::create_dir_all(&h).unwrap();
        std::env::set_var("FIDELIS_HOME", &h);
    });
    h
}
