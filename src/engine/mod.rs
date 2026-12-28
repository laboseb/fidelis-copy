//! Moteur de copie Fidelis : analyse, copie multi-thread, vérification, journal.
pub mod acl;
pub mod copy;
pub mod fsutil;
pub mod hash;
pub mod multi;
pub mod pack;
pub mod remote_copy;
pub mod report;
pub mod scan;
pub mod space;
pub mod speed;
pub mod vss;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub use hash::HashAlgo;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Copie tout, en remplaçant les fichiers existants.
    All,
    /// Ignore les fichiers déjà identiques (même taille et même date).
    Differential,
    /// Différentielle + supprime de la destination ce qui n'existe plus dans la source.
    Mirror,
    /// Copie puis supprime la source, uniquement après vérification réussie.
    Move,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::All => "Tout copier",
            Mode::Differential => "Différentielle",
            Mode::Mirror => "Synchroniser",
            Mode::Move => "Déplacer",
        }
    }
    pub fn parse(s: &str) -> Option<Mode> {
        match s.to_ascii_lowercase().as_str() {
            "all" | "tout" => Some(Mode::All),
            "diff" | "differential" | "differentielle" => Some(Mode::Differential),
            "sync" | "mirror" | "synchroniser" => Some(Mode::Mirror),
            "move" | "deplacer" => Some(Mode::Move),
            _ => None,
        }
    }
    pub fn all() -> [Mode; 4] {
        [Mode::All, Mode::Differential, Mode::Mirror, Mode::Move]
    }
}

/// Part du processeur que la copie peut s'approprier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CpuLevel {
    /// Priorité basse (processeur et disque) : le poste reste fluide.
    Discret,
    /// Priorité normale, environ la moitié des cœurs.
    #[default]
    Equilibre,
    /// Priorité haute, tous les cœurs : monopolise la machine pour finir au plus vite.
    Maximal,
}

impl CpuLevel {
    pub fn label(self) -> &'static str {
        match self {
            CpuLevel::Discret => "Discret",
            CpuLevel::Equilibre => "Équilibré",
            CpuLevel::Maximal => "Maximal",
        }
    }
    pub fn parse(s: &str) -> Option<CpuLevel> {
        match s.to_ascii_lowercase().as_str() {
            "discret" | "low" | "bas" => Some(CpuLevel::Discret),
            "equilibre" | "équilibré" | "normal" | "balanced" => Some(CpuLevel::Equilibre),
            "maximal" | "max" | "high" => Some(CpuLevel::Maximal),
            _ => None,
        }
    }
    pub fn all() -> [CpuLevel; 3] {
        [CpuLevel::Discret, CpuLevel::Equilibre, CpuLevel::Maximal]
    }
}

/// Description complète d'une tâche de copie (enregistrable).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskSpec {
    pub name: String,
    pub sources: Vec<PathBuf>,
    pub dest: PathBuf,
    pub mode: Mode,
    pub algo: HashAlgo,
    /// 0 = automatique selon les disques.
    pub threads: usize,
    pub verify: bool,
    pub preserve_times: bool,
    pub preserve_attrs: bool,
    pub copy_acl: bool,
    pub flush: bool,
    pub dry_run: bool,
    /// Limite de débit en Mo/s, 0 = illimité.
    pub bandwidth_mbs: u32,
    /// Motifs exclus, ex. « *.tmp », « Thumbs.db ».
    pub excludes: Vec<String>,
    pub retries: u32,
    pub archive: bool,
    #[serde(default)]
    pub cpu: CpuLevel,
    /// Plafond imposé par stratégie de groupe (0 = aucun).
    #[serde(default)]
    pub max_threads: usize,
    /// Nom de la connexion distante (SFTP, WebDAV, FTPS, FTP). Vide = destination locale ou réseau Windows.
    /// `dest` est alors le dossier sur le serveur, ex. /Sauvegardes/Projets.
    #[serde(default)]
    pub remote: String,
    /// Envoi du rapport par email à la fin de l'exécution (version 1.3).
    #[serde(default)]
    pub mail: crate::mail::MailOptions,
    /// Ligne inscrite au journal avant la copie (ex. effacement de la clé USB fait juste avant). Jamais enregistrée dans les tâches.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pre_note: String,
    /// Copie dans une archive .zip / .7z / .rar (version 1.6). None = copie fichier par fichier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<pack::PackOptions>,
    /// Destinations supplémentaires, copiées en même temps que `dest` (version 1.7).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub more_dests: Vec<DestTarget>,
    /// Origine de l'exécution (version 1.7.1) : vide = lancée à la main, « file », « planifiee », « commande ».
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub origin: String,
    /// Listes d'exclusion enregistrées (Paramètres) appliquées à la tâche, en plus de `excludes` (version 1.7).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_lists: Vec<String>,
    /// Copier les fichiers ouverts depuis un cliché instantané Windows (version 1.8).
    #[serde(default = "yes")]
    pub open_files: bool,
    /// Clichés de l'exécution en cours, partagés entre les destinations. Jamais enregistré.
    #[serde(skip)]
    pub vss: Option<Arc<vss::Session>>,
}

fn yes() -> bool {
    true
}

/// Une destination : dossier local / réseau, ou dossier sur un serveur (`remote` = nom de la connexion).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DestTarget {
    pub dest: PathBuf,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub remote: String,
}

impl DestTarget {
    pub fn display(&self) -> String {
        if self.remote.is_empty() {
            fsutil::display(&self.dest)
        } else {
            crate::remote::display(&self.remote, &self.dest.to_string_lossy())
        }
    }
}

impl TaskSpec {
    /// Destination lisible (journal, rapport, IHM).
    pub fn dest_display(&self) -> String {
        if self.remote.is_empty() {
            fsutil::display(&self.dest)
        } else {
            crate::remote::display(&self.remote, &self.dest.to_string_lossy())
        }
    }
}

impl Default for TaskSpec {
    fn default() -> Self {
        TaskSpec {
            name: String::new(),
            sources: vec![],
            dest: PathBuf::new(),
            mode: Mode::Differential,
            algo: HashAlgo::Sha256,
            threads: 0,
            verify: true,
            preserve_times: true,
            preserve_attrs: true,
            copy_acl: false,
            flush: true,
            dry_run: false,
            bandwidth_mbs: 0,
            excludes: vec![],
            retries: 3,
            archive: true,
            cpu: CpuLevel::Equilibre,
            max_threads: 0,
            remote: String::new(),
            mail: Default::default(),
            pre_note: String::new(),
            pack: None,
            more_dests: vec![],
            origin: String::new(),
            exclude_lists: vec![],
            open_files: true,
            vss: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    /// Copié et empreinte vérifiée identique.
    Ok,
    /// Copié sans vérification (option désactivée).
    Copied,
    /// Déjà identique, ignoré.
    Same,
    /// Déplacé : copié, vérifié, source supprimée.
    Moved,
    /// Supprimé de la destination (synchronisation).
    Deleted,
    /// Simulation : action qui aurait été faite.
    Planned(String),
    /// Copié puis effacé à la demande après un arrêt d'urgence.
    RolledBack,
    /// Échec avec message.
    Error(String),
}

impl Status {
    pub fn code(&self) -> &'static str {
        match self {
            Status::Ok => "OK",
            Status::Copied => "COPIE",
            Status::Same => "IDEM",
            Status::Moved => "DEPLACE",
            Status::Deleted => "SUPPR",
            Status::Planned(_) => "SIMUL",
            Status::RolledBack => "EFFACE",
            Status::Error(_) => "ERREUR",
        }
    }
    pub fn is_error(&self) -> bool {
        matches!(self, Status::Error(_))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileRecord {
    pub src: String,
    pub dst: String,
    pub size: u64,
    pub hash: String,
    pub status: Status,
    pub retries: u32,
    /// Le fichier n'existait pas avant cette copie (il peut donc être effacé sans perte après un arrêt d'urgence).
    #[serde(default)]
    pub created: bool,
    /// Heure du cliché instantané si le fichier, ouvert ailleurs, a été lu dedans (« 22:41:07 »).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub snapshot: String,
}

impl FileRecord {
    /// « copié depuis le cliché de 22:41:07 », ou vide.
    pub fn snapshot_note(&self) -> String {
        if self.snapshot.is_empty() {
            String::new()
        } else {
            format!("copié depuis le cliché de {}", self.snapshot)
        }
    }
}

/// Compteurs partagés en temps réel entre le moteur et l'IHM.
#[derive(Default)]
pub struct Progress {
    pub total_files: AtomicU64,
    pub total_bytes: AtomicU64,
    pub done_files: AtomicU64,
    pub copied_bytes: AtomicU64,
    pub verified_bytes: AtomicU64,
    pub skipped_files: AtomicU64,
    pub errors: AtomicU64,
    pub scanning: AtomicBool,
    pub finished: AtomicBool,
    pub cancel: AtomicBool,
    /// Après l'arrêt, effacer de la destination ce que cette copie a créé.
    pub rollback: AtomicBool,
    pub pause: AtomicBool,
    /// Activité de chaque thread : (fichier, étape, pourcentage).
    pub slots: Mutex<Vec<Slot>>,
    pub messages: Mutex<Vec<String>>,
}

#[derive(Clone, Debug, Default)]
pub struct Slot {
    pub file: String,
    pub step: String,
    pub pct: f32,
}

impl Progress {
    pub fn new() -> Arc<Progress> {
        Arc::new(Progress::default())
    }
    pub fn set_slot(&self, i: usize, file: &str, step: &str, pct: f32) {
        if let Ok(mut s) = self.slots.lock() {
            if i < s.len() {
                s[i] = Slot { file: file.to_string(), step: step.to_string(), pct };
            }
        }
    }
    pub fn log(&self, msg: String) {
        if let Ok(mut m) = self.messages.lock() {
            m.push(msg);
            let len = m.len();
            if len > 500 {
                m.drain(0..len - 500);
            }
        }
    }
    pub fn wait_if_paused(&self) {
        while self.pause.load(Ordering::Relaxed) && !self.cancel.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Résumé d'une exécution, enregistré dans l'historique.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunSummary {
    pub id: String,
    pub task: TaskSpec,
    pub started: String,
    pub ended: String,
    pub seconds: f64,
    pub files_total: u64,
    pub files_ok: u64,
    pub files_same: u64,
    pub files_deleted: u64,
    pub errors: u64,
    pub bytes: u64,
    pub threads: usize,
    pub cancelled: bool,
    /// Fichiers effacés de la destination après un arrêt d'urgence.
    #[serde(default)]
    pub rolled_back: u64,
    pub run_dir: PathBuf,
    pub archive: Option<PathBuf>,
    pub log_seal: String,
    /// Résultat de l'envoi du rapport par email (vide = aucun envoi demandé).
    #[serde(default)]
    pub mail_status: String,
    /// Contrôle de la place disponible sur la destination, fait avant toute écriture.
    #[serde(default)]
    pub space: Option<space::SpaceCheck>,
    /// Simulation : test de vitesse des supports et durée estimée de la vraie copie.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate: Option<speed::Estimate>,
    /// Fichiers ouverts dans un autre programme, copiés depuis un cliché instantané.
    #[serde(default)]
    pub files_snapshot: u64,
}

impl RunSummary {
    pub fn success(&self) -> bool {
        self.errors == 0 && !self.cancelled && self.space_ok()
    }
    /// Faux si la copie n'a pas été faite (ou ne tiendrait pas, en simulation) faute de place.
    pub fn space_ok(&self) -> bool {
        self.space.as_ref().map_or(true, |s| s.ok())
    }
    pub fn speed_mbs(&self) -> f64 {
        if self.seconds > 0.0 {
            self.bytes as f64 / 1_048_576.0 / self.seconds
        } else {
            0.0
        }
    }
}

pub use copy::run_task;
pub use multi::run_all;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_multi;
#[cfg(test)]
mod tests_open;
#[cfg(test)]
mod tests_remote;
