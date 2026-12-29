//! Migration d'un serveur de fichiers vers un autre : partages, fichiers, dossiers et droits à l'identique.
//!
//! Règles de sécurité, appliquées ici et non dans l'interface :
//! - la source n'est jamais modifiée : elle n'est ouverte qu'en lecture ;
//! - rien n'est repris du disque C: de la source, et rien n'est écrit sur le disque C: de la cible ;
//! - un dossier déjà présent sur la cible et non créé par cette migration n'est jamais touché ;
//! - une étape ne s'ouvre que si la précédente a été validée.
pub mod compare;
pub mod connect;
pub mod inventory;
pub mod pass;
pub mod points;
pub mod report;
pub mod sd;
pub mod sys;
#[cfg(test)]
mod tests;

use crate::settings::config_dir;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant};
pub use sys::Share;

/// Nom de la planification nocturne ; `fidelisc run` le reconnaît.
pub const TASK: &str = "Migration de serveur";

/// Le volet est masqué. Ce code évite un lancement par erreur ; ce n'est pas une protection contre un attaquant.
const CODE_SHA256: &str = "71642b4c0106a52eb151f689d256d51582995025d71b98f9ee54e50b1e1e374d";
pub fn check_code(code: &str) -> bool {
    let mut h = crate::engine::HashAlgo::Sha256.hasher();
    h.update(code.trim().as_bytes());
    h.finish_hex() == CODE_SHA256
}

/// Correspondance d'un disque : « E » de la source vers un dossier ou un disque de la cible.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VolMap {
    pub letter: String,
    /// Chemin local sur la cible, ex. « E:\ » ou « E:\Disque-F ».
    pub dest: String,
}

/// « F:\Data » de la source devient « E:\LIS3\Data-F » sur la cible.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rename {
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub source: String,
    pub target: String,
    /// Noms après la bascule.
    pub source_after: String,
    pub target_after: String,
    /// Dossier d'entrée sur la cible, ex. « E:\LIS3 » : le contenu de tous les disques de la source y est réuni.
    /// Vide : une destination par disque.
    pub entry: String,
    /// Dossiers renommés parce qu'un autre disque a déjà le même dans le dossier d'entrée.
    pub renames: Vec<Rename>,
    pub volumes: Vec<VolMap>,
    /// Partages choisis pour le test.
    pub test: Vec<String>,
    /// Débit en Mo/s hors des créneaux : 0 = sans limite, -1 = pause.
    pub rest_mbs: i64,
    /// Créneaux horaires où le débit est différent. S'ils se chevauchent, le premier de la liste l'emporte.
    pub slots: Vec<Slot>,
    /// Comptes utilisés pour joindre la source et la cible (vide = session Windows). Jamais les mots de passe.
    pub accounts: [String; 2],
    /// Heure de la passe de nuit.
    pub nightly: String,
    /// Tests seulement : dossiers qui remplacent les accès réseau, et suffixe des partages créés.
    #[serde(skip)]
    pub test_roots: Option<(PathBuf, PathBuf)>,
    #[serde(skip)]
    pub share_suffix: String,
    #[serde(skip)]
    pub test_ids: Option<Vec<(String, String, String)>>,
}
impl Default for Config {
    fn default() -> Self {
        Config {
            source: String::new(),
            target: sys::computer_name(),
            source_after: String::new(),
            target_after: String::new(),
            entry: String::new(),
            renames: vec![],
            volumes: vec![],
            test: vec![],
            rest_mbs: 40,
            slots: vec![Slot { from: "23:00".into(), to: "05:00".into(), mbs: 80 }],
            accounts: Default::default(),
            nightly: "22:00".into(),
            test_roots: None,
            share_suffix: String::new(),
            test_ids: None,
        }
    }
}

/// Créneau horaire, qui peut passer minuit, avec son débit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    pub from: String,
    pub to: String,
    pub mbs: i64,
}
impl Slot {
    pub fn check(&self) -> Result<(), String> {
        match (crate::schedule::parse_time(&self.from), crate::schedule::parse_time(&self.to)) {
            (Some(a), Some(b)) if a != b => Ok(()),
            (Some(_), Some(_)) => Err("Le début et la fin d'un créneau doivent être différents.".into()),
            _ => Err(format!("Heure invalide dans le créneau « {} – {} » : écrivez par exemple 23:00.", self.from, self.to)),
        }
    }
    fn covers(&self, t: chrono::NaiveTime) -> bool {
        use chrono::Timelike;
        let m = |s: &str| crate::schedule::parse_time(s).map(|(h, m)| h * 60 + m);
        let (Some(a), Some(b)) = (m(&self.from), m(&self.to)) else { return false };
        let t = t.hour() * 60 + t.minute();
        if a < b { (a..b).contains(&t) } else { a != b && (t >= a || t < b) }
    }
}

/// Étapes du volet, dans l'ordre.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Stage {
    #[default]
    Inventaire,
    Test,
    Copie,
    Bascule,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trial {
    pub user: String,
    pub share: String,
    pub result: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Étape ouverte ; les précédentes ont été validées.
    pub stage: Stage,
    pub inventory: Option<inventory::Inventory>,
    /// Inventaire d'une autre source, gardé si son nom est ressaisi (une faute de frappe ne coûte pas des heures).
    pub kept: Option<inventory::Inventory>,
    pub last_test: Option<compare::Comparison>,
    pub last_full: Option<compare::Comparison>,
    pub passes: Vec<pass::PassResult>,
    pub trials: Vec<Trial>,
    /// Dossiers de la cible créés par cette migration (chemins en minuscules).
    pub owned: Vec<String>,
    /// Source d'où viennent ces dossiers : avec une autre source, ils redeviennent étrangers et ne sont plus touchés.
    pub owned_source: String,
    /// Dernier contrôle complet : ce qui n'a pas changé depuis n'est pas rouvert.
    pub mark: Option<Mark>,
    /// Éléments à recopier à la prochaine passe, même s'ils paraissent identiques : ouverts pendant la copie,
    /// ou trouvés différents par une comparaison. Chemins de la source, en minuscules.
    pub again: std::collections::HashSet<String>,
    /// Étapes de la bascule validées.
    pub cutover: u8,
    pub cutover_start: String,
    /// lis3 a été renommé : la source répond désormais sous son nouveau nom.
    pub source_renamed: bool,
    pub target_renamed: bool,
}

/// Repère laissé par une passe sans erreur. Windows date chaque changement d'un fichier ou d'un dossier, droits compris :
/// un élément resté inchangé des deux côtés depuis ce repère a déjà été contrôlé, il est inutile de le rouvrir.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mark {
    /// Serveurs et dossiers contrôlés : le repère ne vaut que pour eux.
    pub scope: String,
    /// Horloge de la source au début de la passe, et de la cible à la fin.
    pub source: i64,
    pub target: i64,
    pub date: String,
    /// Comptes locaux rattachés lors de ce contrôle.
    pub ids: String,
}
/// Au-delà, retenir chaque élément à revoir n'a plus de sens : la passe suivante contrôle tout.
const AGAIN: usize = 50_000;
fn again_key(p: &Path) -> String {
    crate::engine::fsutil::display(p).to_lowercase()
}
/// Marge si l'horloge de la source a été corrigée entre-temps.
const MARGIN: i64 = if cfg!(test) { 0 } else { 600 * 10_000_000 };
impl Mark {
    pub fn scope(cfg: &Config, shares: &[Share]) -> String {
        let mut v: Vec<String> = plan(cfg, shares).iter().map(|r| format!("{}>{}", r.src_local, r.dst_local)).collect();
        v.sort();
        format!("{}>{}|{}", cfg.source, cfg.target, v.join("|")).to_lowercase()
    }
    /// Rien n'a changé depuis le repère, ni sur la source ni sur la cible.
    fn unchanged(&self, a: &sys::Entry, b: &sys::Entry) -> bool {
        a.changed > 0 && b.changed > 0 && a.changed < self.source - MARGIN && b.changed <= self.target && a.is_dir() == b.is_dir() && !a.link && !b.link
            && (a.is_dir() || pass::same_data(a, b)) && a.created == b.created && (a.attrs ^ b.attrs) & sys::ATTR_KEEP == 0
    }
}

/// Parcourt une arborescence à plusieurs : `f` traite un dossier et ajoute ses sous-dossiers à la liste.
/// Sur un réseau, c'est l'attente de chaque réponse qui coûte : plusieurs demandes à la fois vont bien plus vite.
fn crawl<T: Send>(threads: usize, first: Vec<T>, prog: &Prog, f: impl Fn(T, &mut Vec<T>) + Sync) {
    let state = Mutex::new((first, 0usize));
    let wake = std::sync::Condvar::new();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                let mut subs = vec![];
                while prog.go() {
                    let mut g = state.lock().unwrap();
                    let Some(t) = g.0.pop() else {
                        // Terminé seulement quand la liste est vide et que personne ne peut la remplir.
                        if g.1 == 0 {
                            wake.notify_all();
                            break;
                        }
                        drop(wake.wait_timeout(g, Duration::from_millis(50)).unwrap());
                        continue;
                    };
                    g.1 += 1;
                    drop(g);
                    f(t, &mut subs);
                    let mut g = state.lock().unwrap();
                    g.1 -= 1;
                    // Dernier ajouté, premier servi : un disque est parcouru branche par branche, sans tout garder en mémoire.
                    g.0.extend(subs.drain(..).rev());
                    drop(g);
                    wake.notify_all();
                }
            });
        }
    });
}

impl State {
    /// Un nom de serveur a changé : garde l'inventaire s'il décrit toujours la source.
    pub fn renamed_servers(&mut self, before: &str, source: &str) {
        if !before.eq_ignore_ascii_case(source) {
            if let Some(mut i) = self.inventory.take() {
                if i.source.is_empty() {
                    i.source = before.to_string();
                }
                self.kept = Some(i);
            }
            if self.kept.as_ref().is_some_and(|k| k.source.eq_ignore_ascii_case(source)) {
                self.inventory = self.kept.take();
            }
        }
        self.target_changed();
    }
    pub fn target_changed(&mut self) {
        if let Some(i) = &mut self.inventory {
            i.stale = true;
        }
    }
    fn must_redo(&self, src: &Path) -> bool {
        !self.again.is_empty() && self.again.contains(&again_key(src))
    }
    /// Retient les écarts d'une comparaison : la prochaine passe les corrigera tous, même invisibles par la taille et la date.
    pub fn redo(&mut self, c: &mut compare::Comparison) {
        if self.again.len() + c.redo.len() > AGAIN {
            self.mark = None;
        }
        let room = AGAIN.saturating_sub(self.again.len());
        self.again.extend(std::mem::take(&mut c.redo).into_iter().take(room));
    }
}

pub fn dir() -> PathBuf {
    config_dir().join("migration")
}
fn save<T: Serialize>(name: &str, v: &T) -> Result<(), String> {
    let d = dir();
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let tmp = d.join(format!("{name}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(tmp, d.join(name)).map_err(|e| e.to_string())
}
/// Lit un fichier ; s'il existe mais est illisible, renvoie une erreur plutôt que de repartir de zéro.
fn load<T: Default + for<'a> Deserialize<'a>>(name: &str) -> Result<T, String> {
    match std::fs::read(dir().join(name)) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{} est illisible ({e}).", dir().join(name).display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.to_string()),
    }
}
pub fn load_config() -> Result<Config, String> {
    let mut c: Config = load("config.json")?;
    c.source = connect::clean_host(&c.source);
    c.target = connect::clean_host(&c.target);
    // Hors Windows : dossiers d'exemple, pour essayer le volet et préparer les captures.
    #[cfg(not(windows))]
    if let Some(d) = std::env::var_os("FIDELIS_DEMO_MIGRATION") {
        c.test_roots = Some((Path::new(&d).join("source"), Path::new(&d).join("cible")));
    }
    Ok(c)
}
pub fn save_config(c: &Config) -> Result<(), String> {
    save("config.json", c)
}
pub fn load_state() -> Result<State, String> {
    let mut s: State = load("etat.json")?;
    // Les premiers essais n'écrivaient pas le nom de la source dans l'inventaire.
    if let Some(i) = s.inventory.as_mut().filter(|i| i.source.is_empty()) {
        i.source = load_config()?.source;
    }
    Ok(s)
}
pub fn save_state(s: &State) -> Result<(), String> {
    save("etat.json", s)
}

fn same_host(a: &str, b: &str) -> bool {
    let short = |s: &str| s.trim().trim_start_matches('\\').split('.').next().unwrap_or("").to_lowercase();
    // Une adresse IP se compare en entier.
    if a.parse::<std::net::IpAddr>().is_ok() || b.parse::<std::net::IpAddr>().is_ok() {
        return a.trim().eq_ignore_ascii_case(b.trim());
    }
    short(a) == short(b)
}

/// Fichier ou dossier disparu. Un serveur injoignable donne d'autres codes, qui restent des erreurs.
fn gone(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(2 | 3))
}

/// Ce serveur est-il cet ordinateur, désigné par son nom ou par l'une de ses adresses ?
fn is_here(host: &str) -> bool {
    match host.trim().parse::<std::net::IpAddr>() {
        // Seule une adresse de cet ordinateur peut être réservée ; rien n'est envoyé.
        Ok(ip) => !ip.is_loopback() && !ip.is_unspecified() && std::net::UdpSocket::bind((ip, 0)).is_ok(),
        Err(_) => same_host(host, &sys::computer_name()),
    }
}

/// Lettre du disque d'un chemin local (« E:\Compta » → « E »).
pub fn letter(path: &str) -> Option<String> {
    let mut c = path.chars();
    let l = c.next().filter(|c| c.is_ascii_alphabetic())?;
    (c.next() == Some(':')).then(|| l.to_ascii_uppercase().to_string())
}
/// Disque du système, exclu des deux côtés.
pub fn is_system(path: &str) -> bool {
    letter(path).as_deref() == Some("C")
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        for (s, what) in [(&self.source, "source"), (&self.target, "cible")] {
            if s.trim().is_empty() {
                return Err(format!("Indiquez le nom d'hôte ou l'adresse IP du serveur {what}, par exemple SRV-FICHIERS ou 192.168.1.10."));
            }
            if s.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|', ' ', ',', ';']) {
                return Err(format!("Le nom du serveur {what} « {s} » n'est pas valide : écrivez seulement son nom d'hôte ou son adresse IP, par exemple SRV-FICHIERS ou 192.168.1.10."));
            }
        }
        if self.share_suffix.is_empty() && same_host(&self.source, &self.target) {
            return Err("La source et la cible sont le même serveur.".into());
        }
        self.check_entry()?;
        for v in &self.volumes {
            if is_system(&v.letter) || is_system(&v.dest) || (v.letter.len() == 1 && v.letter.eq_ignore_ascii_case("C")) {
                return Err("Le disque C: est exclu : rien n'est repris du C: de la source, rien n'est écrit sur le C: de la cible.".into());
            }
            if !v.dest.is_empty() && (letter(&v.dest).is_none() || v.dest.get(2..3) != Some("\\") || v.dest.contains("..")) {
                return Err(format!("Destination du disque {}: : écrivez un disque ou un dossier de la cible, par exemple E:\\ ou E:\\Disque-{}.", v.letter, v.letter));
            }
        }
        for (i, a) in self.volumes.iter().enumerate() {
            for b in &self.volumes[i + 1..] {
                if self.entry.is_empty() && !a.dest.is_empty() && !b.dest.is_empty() && (under(&a.dest, &b.dest) || under(&b.dest, &a.dest)) {
                    return Err(format!("Les disques {}: et {}: iraient au même endroit de la cible. Donnez à chacun son disque ou son dossier.", a.letter, b.letter));
                }
            }
        }
        Ok(())
    }
    /// Change le dossier d'entrée : tous les disques de la source y sont réunis.
    pub fn set_entry(&mut self, text: &str) {
        let t = text.trim().replace('/', "\\");
        let t = t.trim_end_matches('\\');
        self.renames.clear();
        self.entry = if t.len() == 2 && t.ends_with(':') { format!("{t}\\") } else { t.to_string() };
        if !self.entry.is_empty() {
            for v in &mut self.volumes {
                v.dest = self.entry.clone();
            }
        }
    }
    /// Sous-dossier conseillé quand le dossier d'entrée est la racine d'un disque.
    pub fn better_entry(&self) -> Option<String> {
        let e = self.entry.trim_end_matches('\\');
        (e.len() == 2 && !is_system(e) && letter(e).is_some()).then(|| self.entry_on(&e[..1]))
    }
    /// Dossier d'entrée proposé sur ce disque de la cible.
    pub fn entry_on(&self, disk: &str) -> String {
        let name = if self.source.parse::<std::net::IpAddr>().is_ok() { "Serveur".into() } else { self.source.split('.').next().unwrap_or("").to_uppercase() };
        format!("{}:\\{}", disk.to_uppercase(), if name.is_empty() { "Serveur" } else { &name })
    }
    pub fn check_entry(&self) -> Result<(), String> {
        let e = &self.entry;
        if e.is_empty() {
            return Ok(());
        }
        if is_system(e) {
            return Err("Le disque C: de la cible est exclu : choisissez un dossier sur un autre disque.".into());
        }
        let rest = e.get(2..).unwrap_or("");
        let named = |n: &str| !n.is_empty() && !n.ends_with(['.', ' ']) && !n.contains([':', '*', '?', '"', '<', '>', '|']);
        if letter(e).is_none() || !rest.starts_with('\\') || (rest.len() > 1 && !rest[1..].split('\\').all(named)) {
            return Err("Dossier d'entrée : écrivez un disque puis un nom de dossier, par exemple E:\\Serveur.".into());
        }
        Ok(())
    }
    /// Nom de serveur à passer aux fonctions réseau (vide = ce PC).
    pub fn source_host(&self, s: &State) -> String {
        let h = if s.source_renamed { &self.source_after } else { &self.source };
        if is_here(h) { String::new() } else { h.trim().to_string() }
    }
    pub fn target_host(&self, s: &State) -> String {
        let h = if s.target_renamed { &self.target_after } else { &self.target };
        if is_here(h) { String::new() } else { h.trim().to_string() }
    }
    fn full(&self, host: &str, local: &str, target: bool) -> PathBuf {
        if let Some((a, b)) = &self.test_roots {
            let rel = local.replace(':', "").replace('\\', "/");
            return if target { b } else { a }.join(rel.trim_end_matches('/'));
        }
        unc(host, local)
    }
    pub fn source_path(&self, s: &State, local: &str) -> PathBuf {
        self.full(&self.source_host(s), local, false)
    }
    pub fn target_path(&self, s: &State, local: &str) -> PathBuf {
        self.full(&self.target_host(s), local, true)
    }
    /// Emplacement sur la cible d'un chemin local de la source. None si son disque n'a pas de destination.
    pub fn map(&self, local: &str) -> Option<String> {
        let l = letter(local)?;
        if l == "C" {
            return None;
        }
        let v = self.volumes.iter().find(|v| v.letter.eq_ignore_ascii_case(&l) && !v.dest.trim().is_empty())?;
        let (from, to) = self.renames.iter().filter(|r| under(local, &r.from)).max_by_key(|r| r.from.len()).map_or((&local[..2], &v.dest), |r| (r.from.trim_end_matches('\\'), &r.to));
        let base = to.trim_end_matches('\\');
        let rest = local.get(from.len()..).unwrap_or("").trim_matches('\\');
        let r = if rest.is_empty() { to.clone() } else { format!("{base}\\{rest}") };
        let r = if r.len() == 2 { format!("{r}\\") } else { r };
        (!is_system(&r)).then_some(r)
    }
    pub fn rate_now(&self) -> i64 {
        self.rate_at(chrono::Local::now().time()).0
    }
    /// Débit à cette heure, et heure de fin du créneau en cours.
    pub fn rate_at(&self, t: chrono::NaiveTime) -> (i64, Option<&str>) {
        self.slots.iter().find(|s| s.covers(t)).map_or((self.rest_mbs, None), |s| (s.mbs, Some(&s.to)))
    }
}

/// Chemin complet, sans limite de longueur : par le partage d'administration « E$ » pour un autre serveur.
fn unc(host: &str, local: &str) -> PathBuf {
    let local = local.trim_end_matches('\\');
    if host.is_empty() {
        return PathBuf::from(if local.len() == 2 { format!(r"\\?\{local}\") } else { format!(r"\\?\{local}") });
    }
    let l = local.chars().next().unwrap_or('X');
    let rest = local.get(2..).unwrap_or("").trim_start_matches('\\');
    PathBuf::from(if rest.is_empty() { format!(r"\\?\UNC\{host}\{l}$\") } else { format!(r"\\?\UNC\{host}\{l}$\{rest}") })
}

/// `path` est-il `base` ou l'un de ses sous-dossiers ? (sans tenir compte des majuscules)
pub fn under(path: &str, base: &str) -> bool {
    let n = |s: &str| s.trim_end_matches('\\').to_lowercase();
    let (p, b) = (n(path), n(base));
    p == b || p.strip_prefix(&b).is_some_and(|r| r.starts_with('\\'))
}

/// Nom de la règle de pare-feu proposée pour couper les accès pendant la bascule.
pub const FIREWALL_RULE: &str = "Fidelis-bascule";

/// Commande à taper sur la source : ferme le partage de fichiers à tout le monde, sauf à l'adresse de ce serveur.
/// Une règle de blocage l'emporte sur toutes les autorisations du pare-feu Windows.
pub fn block_command(me: std::net::Ipv4Addr) -> String {
    let n = u32::from(me);
    let ip = |n: u32| std::net::Ipv4Addr::from(n).to_string();
    format!("netsh advfirewall firewall add rule name={FIREWALL_RULE} dir=in action=block protocol=TCP localport=139,445 remoteip=1.0.0.0-{},{}-255.255.255.255,2000::/3,fc00::/7,fe80::/10", ip(n - 1), ip(n + 1))
}
pub fn unblock_command() -> String {
    format!("netsh advfirewall firewall delete rule name={FIREWALL_RULE}")
}
/// Adresse par laquelle ce serveur joint l'autre.
pub fn my_address(host: &str) -> Option<std::net::Ipv4Addr> {
    use std::net::{IpAddr, ToSocketAddrs, UdpSocket};
    let to = (host, 445).to_socket_addrs().ok()?.find(|a| a.is_ipv4())?;
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    // Aucun paquet n'est envoyé : Windows choisit seulement la carte réseau.
    s.connect(to).ok()?;
    match s.local_addr().ok()?.ip() {
        IpAddr::V4(a) if !a.is_unspecified() => Some(a),
        _ => None,
    }
}

/// Dossiers de Windows à la racine d'un disque, jamais copiés ni supprimés.
pub fn system_entry(name: &str) -> bool {
    ["$recycle.bin", "system volume information", "recycler", "recycled", "pagefile.sys", "hiberfil.sys", "swapfile.sys", "$windows.~bt", "$windows.~ws", "dfsrprivate"].contains(&name.to_lowercase().as_str())
}

/// Dossier de Fidelis lui-même quand il est installé sur un disque de la cible : jamais touché.
fn own_dirs() -> Vec<String> {
    let mut v = vec![];
    if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        v.push(crate::engine::fsutil::display(&d));
    }
    v.push(crate::engine::fsutil::display(&config_dir()));
    v.push(crate::engine::fsutil::display(&crate::settings::data_dir()));
    v
}
pub(crate) fn protected(p: &Path) -> bool {
    let d = crate::engine::fsutil::display(p);
    own_dirs().iter().any(|o| under(o, &d) || under(&d, o))
}

/// Fidelis écrit-il ses réglages et rapports sur C: ? (à éviter : on ne touche pas au C: de la cible)
pub fn runs_on_system_disk() -> bool {
    cfg!(windows) && is_system(&config_dir().to_string_lossy())
}

/// Un dossier à copier : le plus haut dossier partagé d'une branche.
#[derive(Clone, Debug)]
pub struct Root {
    pub src_local: String,
    pub dst_local: String,
    /// Partages contenus : (index dans la liste, chemin local sur la source).
    pub shares: Vec<(usize, String)>,
}

impl Root {
    /// Le partage est la racine d'un disque.
    pub fn on_disk(&self) -> bool {
        self.src_local.trim_end_matches('\\').len() <= 2
    }
}

/// Comptes locaux de la source retrouvés sous le même nom sur la cible. Une erreur arrête l'action :
/// continuer sans eux redonnerait aux fichiers des droits sans effet.
pub fn matching(cfg: &Config, st: &State) -> Result<sd::SidMap, String> {
    if let Some(t) = &cfg.test_ids {
        return Ok(sd::SidMap::new(t.clone()));
    }
    let read = |h: &str, n: &str| sys::local_accounts(h).map_err(|e| format!("Comptes locaux de {n} : {}", connect::why(&e, n)));
    let (a, b) = (read(&cfg.source_host(st), &cfg.source)?, read(&cfg.target_host(st), &cfg.target)?);
    Ok(sd::SidMap::new(a.into_iter().filter_map(|(n, s)| b.iter().find(|x| x.0.to_lowercase() == n.to_lowercase()).map(|x| (s, x.1.clone(), n))).collect()))
}

/// Regroupe les partages : un dossier partagé situé dans un autre n'est copié qu'une fois.
pub fn plan(cfg: &Config, shares: &[Share]) -> Vec<Root> {
    let mut idx: Vec<usize> = (0..shares.len()).filter(|i| cfg.map(&shares[*i].path).is_some()).collect();
    idx.sort_by_key(|i| shares[*i].path.trim_end_matches('\\').to_lowercase());
    // Tri du plus court au plus long, pour qu'un parent précède toujours ses sous-dossiers.
    idx.sort_by_key(|i| shares[*i].path.trim_end_matches('\\').len());
    let mut roots: Vec<Root> = vec![];
    for i in idx {
        let p = &shares[i].path;
        if let Some(r) = roots.iter_mut().find(|r| under(p, &r.src_local)) {
            r.shares.push((i, p.clone()));
        } else {
            roots.push(Root { src_local: p.clone(), dst_local: cfg.map(p).unwrap(), shares: vec![(i, p.clone())] });
        }
    }
    // Quand deux disques partagent un dossier parent sur la cible, le premier dans cet ordre lui donne ses droits.
    roots.sort_by_key(|r| r.src_local.to_lowercase());
    roots
}

/// Deux dossiers partagés de disques différents qui iraient au même endroit de la cible.
fn overlap(roots: &[Root]) -> Option<(&Root, &Root)> {
    roots.iter().enumerate().find_map(|(i, a)| roots[i + 1..].iter().find(|b| under(&a.dst_local, &b.dst_local) || under(&b.dst_local, &a.dst_local)).map(|b| (a, b)))
}
/// Dernier garde-fou avant toute copie : deux dossiers ne sont jamais mélangés.
pub fn check_overlap(cfg: &Config, shares: &[Share]) -> Result<(), String> {
    match overlap(&plan(cfg, shares)) {
        None => Ok(()),
        Some((a, b)) => Err(format!("{} et {} iraient au même endroit de la cible ({}). Rouvrez l'inventaire et cliquez sur « Vérifier la cible… ».", a.src_local, b.src_local, b.dst_local)),
    }
}

/// Réunit les disques dans le dossier d'entrée sans rien mélanger : un dossier partagé qui en rencontrerait un autre
/// reçoit la lettre de son disque, « Data-F ». Ce qui est déjà copié garde sa place.
pub fn separate(cfg: &mut Config, st: &State, shares: &[Share]) {
    if cfg.entry.is_empty() {
        cfg.renames.clear();
        return;
    }
    let owned = |p: &str| st.owned.iter().any(|o| under(p, o));
    cfg.renames.retain(|r| st.owned.iter().any(|o| under(o, &r.to)));
    let entry = cfg.entry.trim_end_matches('\\').to_string();
    let depth = |p: &str| p.trim_end_matches('\\').matches('\\').count();
    let mut roots = plan(cfg, shares);
    let of = |r: &Root| letter(&r.src_local).unwrap_or_default();
    // Un disque partagé en entier occuperait tout le dossier d'entrée : lui seul a besoin de son propre sous-dossier.
    let several = roots.iter().any(|r| of(r) != of(&roots[0]));
    for r in roots.iter().filter(|r| several && r.on_disk()) {
        let l = of(r);
        if !cfg.renames.iter().any(|x| x.from.trim_end_matches('\\').len() == 2 && under(&r.src_local, &x.from)) {
            let name = |n: &str| format!("{entry}\\{n}");
            let free = |p: &str| !roots.iter().any(|o| of(o) != l && !o.on_disk() && under(&o.dst_local, p));
            let to = [name(&l), name(&format!("Disque-{l}"))].into_iter().find(|p| free(p)).unwrap_or_else(|| name(&format!("Disque-{l}-complet")));
            cfg.renames.push(Rename { from: format!("{l}:\\"), to });
        }
    }
    roots.sort_by_key(|r| (!owned(&r.dst_local), r.src_local.to_lowercase()));
    let mut placed: Vec<String> = vec![];
    for r in &roots {
        let Some(mut dst) = cfg.map(&r.src_local) else { continue };
        let hit = |p: &str| placed.iter().find(|d| under(p, d) || under(d, p)).cloned();
        if let (Some(o), false) = (hit(&dst), r.on_disk()) {
            // Le nom à changer est celui du plus haut des deux dossiers.
            let up = depth(&dst).saturating_sub(depth(&dst).min(depth(&o)));
            let cut = |p: &str| p.trim_end_matches('\\').rsplitn(up + 1, '\\').last().unwrap_or("").to_string();
            let (from, to) = (cut(&r.src_local), cut(&dst));
            let l = of(r);
            for n in 1..1000 {
                let to = if n == 1 { format!("{to}-{l}") } else { format!("{to}-{l}{n}") };
                let taken = roots.iter().any(|x| !under(&x.src_local, &from) && cfg.map(&x.src_local).is_some_and(|d| under(&d, &to) || under(&to, &d)));
                if !taken {
                    cfg.renames.push(Rename { from, to });
                    break;
                }
            }
            dst = cfg.map(&r.src_local).unwrap_or(dst);
        }
        placed.push(dst);
    }
}

/// L'essai 6 rangeait chaque disque dans son sous-dossier. Le nouveau rangement demande de revérifier la cible.
pub fn upgrade(cfg: &mut Config, st: &mut State) -> Result<bool, String> {
    if cfg.entry.is_empty() || st.stage == Stage::Bascule || cfg.volumes.iter().all(|v| v.dest == cfg.entry) {
        return Ok(false);
    }
    let entry = cfg.entry.clone();
    cfg.set_entry(&entry);
    st.target_changed();
    if st.stage == Stage::Copie {
        crate::schedule::remove(TASK).map_err(|e| format!("Le rattrapage de nuit n'a pas pu être déprogrammé : {e}"))?;
    }
    st.stage = Stage::Inventaire;
    st.last_test = None;
    st.last_full = None;
    save_state(st)?;
    save_config(cfg)?;
    Ok(true)
}

/// Partages repris : ceux qui ne sont pas sur C: et dont le dossier existe.
pub fn migrated_shares(cfg: &Config, st: &State) -> Vec<Share> {
    let missing: Vec<String> = st.inventory.as_ref().map(|i| i.missing.clone()).unwrap_or_default();
    st.inventory.as_ref().map(|i| i.shares.iter().filter(|s| cfg.map(&s.path).is_some() && !missing.contains(&s.name)).cloned().collect()).unwrap_or_default()
}

/// Avancement partagé avec l'interface.
#[derive(Default)]
pub struct Prog {
    pub total_bytes: AtomicU64,
    pub done_bytes: AtomicU64,
    pub files: AtomicU64,
    pub errors: AtomicU64,
    pub paused: AtomicBool,
    pub cancelled: AtomicBool,
    /// Débit autorisé en Mo/s (0 = sans limite, -1 = pause).
    pub rate: AtomicI64,
    pub current: Mutex<String>,
    pub phase: Mutex<String>,
    /// Octets traités par disque de la source.
    pub by_volume: Mutex<BTreeMap<String, u64>>,
    next: Mutex<Option<Instant>>,
}
impl Prog {
    pub fn set_phase(&self, s: &str) {
        *self.phase.lock().unwrap() = s.to_string();
    }
    pub fn set_current(&self, s: String) {
        *self.current.lock().unwrap() = s;
    }
    pub fn stopped(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
    /// Attend la fin d'une pause (bouton ou plage horaire). Faux si la passe est arrêtée.
    pub fn go(&self) -> bool {
        while (self.paused.load(Relaxed) || self.rate.load(Relaxed) < 0) && !self.stopped() {
            std::thread::sleep(Duration::from_millis(100));
        }
        !self.stopped()
    }
    /// Débit limité, commun à tous les fils de copie.
    pub fn throttle(&self, n: usize) {
        let r = self.rate.load(Relaxed);
        if r <= 0 {
            return;
        }
        let cost = Duration::from_secs_f64(n as f64 / (r as f64 * 1_048_576.0));
        let at = {
            let mut g = self.next.lock().unwrap();
            let now = Instant::now();
            let start = g.map_or(now, |t| t.max(now));
            *g = Some(start + cost);
            start + cost
        };
        while !self.stopped() {
            let left = at.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(Duration::from_millis(100)));
        }
    }
    fn add_volume(&self, letter: &str, n: u64) {
        *self.by_volume.lock().unwrap().entry(letter.to_string()).or_default() += n;
    }
}

/// Une seule opération de migration à la fois, application et passe de nuit comprises.
pub struct Lock(PathBuf);
pub fn lock() -> Result<Lock, String> {
    let d = dir();
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let p = d.join("en-cours.lock");
    if let Ok(t) = std::fs::read_to_string(&p) {
        if t.trim().parse::<u32>().is_ok_and(process_alive) {
            return Err("Une autre opération de migration est déjà en cours.".into());
        }
        let _ = std::fs::remove_file(&p);
    }
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&p).map_err(|_| "Une autre opération de migration est déjà en cours.".to_string())?;
    let _ = write!(f, "{}", std::process::id());
    Ok(Lock(p))
}
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::*;
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut c = 0;
        GetExitCodeProcess(h, &mut c);
        CloseHandle(h);
        c == 259 // STILL_ACTIVE
    }
}
#[cfg(not(windows))]
fn process_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// Passe de nuit lancée par le Planificateur de tâches. Code de retour de fidelisc.
pub fn nightly() -> i32 {
    let run = || -> Result<bool, String> {
        let _l = lock()?;
        let (cfg, mut st) = (load_config()?, load_state()?);
        connect::resume(&cfg, &st)?;
        if st.stage != Stage::Copie {
            return Err("La copie complète n'est pas ouverte : la passe de nuit ne fait rien.".into());
        }
        if !st.passes.iter().any(|p| p.kind == pass::Kind::Complete && !p.cancelled) {
            return Err("La copie complète n'a pas encore été faite : lancez-la d'abord depuis Fidelis.".into());
        }
        let prog = Prog::default();
        let end = AtomicBool::new(false);
        let r = std::thread::scope(|s| {
            s.spawn(|| {
                let mut now = cfg.clone();
                let mut n = 0;
                while !end.load(Relaxed) {
                    // Des créneaux modifiés dans la fenêtre pendant la passe sont pris en compte.
                    n += 1;
                    if n % 20 == 0 {
                        now = load_config().unwrap_or(now);
                    }
                    prog.rate.store(now.rate_now(), Relaxed);
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
            prog.rate.store(cfg.rate_now(), Relaxed);
            let shares = migrated_shares(&cfg, &st);
            let r = pass::run(&cfg, &mut st, &shares, pass::Kind::Nuit, &prog);
            end.store(true, Relaxed);
            r
        })?;
        println!("{}", r.summary());
        Ok(r.clean())
    };
    match run() {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}
