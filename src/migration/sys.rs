//! Accès au système : fichiers ouverts en mode sauvegarde, droits, partages, comptes.
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

pub const ATTR_DIR: u32 = 0x10;
pub const ATTR_ENCRYPTED: u32 = 0x4000;
/// Attributs reproduits : lecture seule, caché, système, archive, non indexé.
pub const ATTR_KEEP: u32 = 0x1 | 0x2 | 0x4 | 0x20 | 0x2000;

/// Élément d'un dossier. Dates au format Windows (centaines de nanosecondes).
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: OsString,
    pub attrs: u32,
    pub size: u64,
    pub created: i64,
    pub accessed: i64,
    pub modified: i64,
    /// Dernier changement de toute nature, droits compris (ChangeTime de NTFS). i64::MAX : inconnu.
    pub changed: i64,
    /// Lien symbolique ou jonction : jamais suivi.
    pub link: bool,
}
impl Entry {
    pub fn is_dir(&self) -> bool {
        self.attrs & ATTR_DIR != 0
    }
}

/// Droits et flux secondaires d'un fichier ou d'un dossier.
#[derive(Clone, Debug, Default)]
pub struct Meta {
    pub sd: Vec<u8>,
    /// L'audit (SACL) a pu être lu.
    pub sacl: bool,
    /// Flux NTFS secondaires : (« :nom:$DATA », taille).
    pub streams: Vec<(String, u64)>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Share {
    pub name: String,
    /// Chemin local sur le serveur, ex. E:\Compta.
    pub path: String,
    pub remark: String,
    pub max_uses: u32,
    /// Mise en cache hors connexion, énumération selon les droits…
    pub flags: u32,
    /// Droits du partage (vide = valeur par défaut de Windows).
    pub sd: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountKind {
    User,
    /// Compte supprimé ou introuvable.
    Unknown,
    Other,
}
#[derive(Clone, Debug)]
pub struct Account {
    pub name: String,
    pub kind: AccountKind,
}

/// Serveur d'un chemin réseau « \\?\UNC\serveur\… » ; vide pour un chemin de ce PC.
pub fn host_of(p: &Path) -> String {
    p.to_str().and_then(|s| s.strip_prefix(r"\\?\UNC\")).and_then(|s| s.split('\\').next()).unwrap_or("").to_string()
}

/// Comptes choisis, par nom de serveur : la source et la cible peuvent avoir chacune le leur.
/// Un serveur absent de la liste est joint avec la session Windows.
static LOGINS: std::sync::RwLock<Vec<(String, Login)>> = std::sync::RwLock::new(Vec::new());
pub fn bind(l: Vec<(String, Login)>) {
    *LOGINS.write().unwrap() = l;
}
fn login_for(host: &str) -> Option<Login> {
    if host.is_empty() {
        return None;
    }
    LOGINS.read().unwrap().iter().find(|(h, _)| h.eq_ignore_ascii_case(host.trim_start_matches('\\'))).map(|(_, l)| l.clone())
}
/// Compte utilisé pour un serveur (aucun = session Windows).
pub fn who(host: &str) -> Option<String> {
    login_for(host).map(|l| l.user().to_string())
}

#[cfg(windows)]
#[path = "sys_win.rs"]
mod imp;
#[cfg(not(windows))]
#[path = "sys_unix.rs"]
mod imp;
pub use imp::*;
