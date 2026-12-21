//! Destinations distantes : SFTP, WebDAV (HTTPS), FTPS et FTP.
//!
//! Une « connexion » est enregistrée sous un nom (ex. « NAS bureau ») dans connections.json.
//! Son mot de passe n'y figure jamais : il est rangé dans le Gestionnaire d'identification
//! de Windows (voir `secrets`).
pub mod ftp;
pub mod secrets;
pub mod sftp;
pub mod tls;
pub mod webdav;

use serde::{Deserialize, Serialize};
use std::io::{self, Read};
use std::path::PathBuf;

/// Préfixe des chemins distants dans les journaux et rapports : `distant://<connexion>/<chemin>`.
pub const SCHEME: &str = "distant://";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Kind {
    #[default]
    Sftp,
    WebDav,
    Ftps,
    /// FTP non chiffré : mot de passe et données circulent en clair.
    Ftp,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Sftp => "SFTP",
            Kind::WebDav => "WebDAV",
            Kind::Ftps => "FTPS",
            Kind::Ftp => "FTP (non chiffré)",
        }
    }
    pub fn default_port(self) -> u16 {
        match self {
            Kind::Sftp => 22,
            Kind::WebDav => 443,
            Kind::Ftps | Kind::Ftp => 21,
        }
    }
    pub fn all() -> [Kind; 4] {
        [Kind::Sftp, Kind::WebDav, Kind::Ftps, Kind::Ftp]
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct Connection {
    pub name: String,
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Dossier de base sur le serveur (WebDAV : chemin de l'URL, ex. /remote.php/dav/files/moi).
    #[serde(default)]
    pub base: String,
    /// SFTP : clé privée (fichier) au lieu d'un mot de passe. La phrase de passe éventuelle est un secret.
    #[serde(default)]
    pub key_file: String,
    /// SFTP : empreinte SHA-256 de la clé du serveur, mémorisée à la première connexion.
    #[serde(default)]
    pub host_key: String,
    /// WebDAV / FTPS : empreinte SHA-256 d'un certificat auto-signé accepté par l'utilisateur.
    #[serde(default)]
    pub cert_pin: String,
    /// WebDAV : http au lieu de https (réseau local uniquement, déconseillé).
    #[serde(default)]
    pub insecure_http: bool,
}

impl Connection {
    pub fn port(&self) -> u16 {
        if self.port == 0 {
            self.kind.default_port()
        } else {
            self.port
        }
    }
    pub fn describe(&self) -> String {
        let base = if self.base.is_empty() { String::new() } else { norm_path(&self.base) };
        format!("{} · {}@{}:{}{}", self.kind.label(), self.user, self.host, self.port(), base)
    }
    pub fn secret_key(&self) -> String {
        format!("Fidelis Copy/{}", self.name)
    }
}

/// Entrée d'un dossier distant.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// Date de modification (secondes Unix), 0 si inconnue.
    pub mtime: i64,
}

/// Opérations nécessaires au moteur. Chemins absolus côté serveur, séparés par « / ».
pub trait Remote: Send {
    fn stat(&mut self, path: &str) -> io::Result<Option<Entry>>;
    fn list(&mut self, dir: &str) -> io::Result<Vec<Entry>>;
    fn mkdir(&mut self, path: &str) -> io::Result<()>;
    /// Envoie `len` octets lus dans `src` vers `path` (fichier créé ou remplacé).
    fn put(&mut self, path: &str, src: &mut dyn Read, len: u64) -> io::Result<()>;
    /// Ouvre le fichier en lecture. Le lecteur doit être lu jusqu'au bout puis abandonné.
    fn get(&mut self, path: &str, sink: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()>;
    fn rename(&mut self, from: &str, to: &str) -> io::Result<()>;
    fn remove_file(&mut self, path: &str) -> io::Result<()>;
    fn remove_dir(&mut self, path: &str) -> io::Result<()>;
    /// Fixe la date de modification si le protocole le permet.
    fn set_mtime(&mut self, _path: &str, _mtime: i64) -> io::Result<()> {
        Ok(())
    }
    /// Empreinte SHA-256 calculée par le serveur lui-même, si possible (SFTP avec accès SSH).
    fn server_sha256(&mut self, _path: &str) -> Option<String> {
        None
    }
    /// Place libre et taille totale (octets) du stockage qui porte `path`, si le serveur sait les donner.
    fn space(&mut self, _path: &str) -> Option<(u64, Option<u64>)> {
        None
    }
}

/// Connecte une session. `secret` = mot de passe ou phrase de passe de la clé.
pub fn connect(c: &Connection, secret: &str) -> io::Result<Box<dyn Remote>> {
    Ok(match c.kind {
        Kind::Sftp => Box::new(sftp::Sftp::connect(c, secret)?),
        Kind::WebDav => Box::new(webdav::WebDav::connect(c, secret)?),
        Kind::Ftps | Kind::Ftp => Box::new(ftp::Ftp::connect(c, secret)?),
    })
}

/// Connecte avec le secret enregistré.
pub fn open(c: &Connection) -> io::Result<Box<dyn Remote>> {
    let secret = secrets::get(&c.secret_key()).unwrap_or_default();
    connect(c, &secret)
}

/// Normalise un chemin distant : « / » en tête, pas de « / » final, séparateurs « / ».
pub fn norm_path(p: &str) -> String {
    let parts: Vec<&str> = p.split(['/', '\\']).filter(|s| !s.is_empty() && *s != ".").collect();
    format!("/{}", parts.join("/"))
}

pub fn join(dir: &str, name: &str) -> String {
    let d = norm_path(dir);
    if d == "/" {
        format!("/{name}")
    } else {
        format!("{d}/{name}")
    }
}

pub fn parent(p: &str) -> Option<String> {
    let p = norm_path(p);
    if p == "/" {
        return None;
    }
    Some(match p.rfind('/') {
        Some(0) => "/".into(),
        Some(i) => p[..i].to_string(),
        None => "/".into(),
    })
}

/// `distant://NAS bureau/Sauvegardes/x.txt`
pub fn display(conn: &str, path: &str) -> String {
    format!("{SCHEME}{conn}{}", norm_path(path))
}

/// Inverse de `display`.
pub fn parse_display(s: &str) -> Option<(String, String)> {
    let rest = s.strip_prefix(SCHEME)?;
    let i = rest.find('/')?;
    Some((rest[..i].to_string(), rest[i..].to_string()))
}

/// Crée `path` et ses parents absents. Renvoie les dossiers effectivement créés (parent d'abord).
pub fn mkdir_all(r: &mut dyn Remote, path: &str) -> io::Result<Vec<String>> {
    let p = norm_path(path);
    let mut missing = vec![];
    let mut cur = Some(p);
    while let Some(c) = cur {
        if c == "/" {
            break;
        }
        match r.stat(&c)? {
            Some(e) if e.is_dir => break,
            Some(_) => return Err(io::Error::other(format!("{c} existe déjà et n'est pas un dossier"))),
            None => {
                cur = parent(&c);
                missing.push(c);
            }
        }
    }
    missing.reverse();
    for d in &missing {
        if let Err(e) = r.mkdir(d) {
            // Un autre thread a pu le créer entre-temps.
            if !matches!(r.stat(d), Ok(Some(ref x)) if x.is_dir) {
                return Err(e);
            }
        }
    }
    Ok(missing)
}

// ----- Enregistrement des connexions -----

fn store_path() -> PathBuf {
    crate::settings::config_dir().join("connections.json")
}

pub fn load_all() -> Vec<Connection> {
    std::fs::read_to_string(store_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Sérialise les modifications du fichier des connexions (plusieurs fenêtres ou threads).
static STORE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn save_all(list: &[Connection]) -> io::Result<()> {
    let p = store_path();
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    // Écriture atomique : fichier temporaire puis renommage.
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(list).map_err(io::Error::other)?)?;
    std::fs::rename(tmp, p)
}

pub fn find(name: &str) -> Option<Connection> {
    load_all().into_iter().find(|c| c.name.eq_ignore_ascii_case(name))
}

/// Enregistre (ou remplace) une connexion et son secret. Un secret vide garde l'ancien.
pub fn upsert(c: &Connection, secret: Option<&str>) -> io::Result<()> {
    if c.name.trim().is_empty() {
        return Err(io::Error::other("donnez un nom à la connexion"));
    }
    if c.name.contains('/') || c.name.contains('\\') {
        return Err(io::Error::other("le nom de la connexion ne peut pas contenir / ou \\"));
    }
    let _g = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = load_all();
    all.retain(|x| !x.name.eq_ignore_ascii_case(&c.name));
    all.push(c.clone());
    all.sort_by_key(|a| a.name.to_lowercase());
    save_all(&all)?;
    if let Some(s) = secret {
        if !s.is_empty() {
            secrets::set(&c.secret_key(), &c.user, s)?;
        }
    }
    Ok(())
}

pub fn remove(name: &str) -> io::Result<()> {
    let _g = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = load_all();
    if let Some(c) = all.iter().find(|x| x.name.eq_ignore_ascii_case(name)) {
        let _ = secrets::delete(&c.secret_key());
    }
    all.retain(|x| !x.name.eq_ignore_ascii_case(name));
    save_all(&all)
}

/// Erreur dont le message est destiné à l'utilisateur.
pub fn err(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths() {
        assert_eq!(norm_path("Sauvegardes\\Projets/"), "/Sauvegardes/Projets");
        assert_eq!(norm_path("/"), "/");
        assert_eq!(join("/", "a"), "/a");
        assert_eq!(join("/x/", "a"), "/x/a");
        assert_eq!(parent("/x/a").as_deref(), Some("/x"));
        assert_eq!(parent("/x").as_deref(), Some("/"));
        assert_eq!(parent("/"), None);
        let d = display("NAS bureau", "/S/a b.txt");
        assert_eq!(d, "distant://NAS bureau/S/a b.txt");
        assert_eq!(parse_display(&d), Some(("NAS bureau".into(), "/S/a b.txt".into())));
    }
}

#[cfg(test)]
mod tests_real;
