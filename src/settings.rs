//! Paramètres, stratégies de groupe (GPO), tâches enregistrées et historique.
use crate::engine::{CpuLevel, HashAlgo, Mode, RunSummary, TaskSpec};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const APP: &str = "FidelisCopy";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub dark_theme: bool,
    pub algo: HashAlgo,
    pub mode: Mode,
    pub cpu: CpuLevel,
    /// 0 = automatique.
    pub threads: usize,
    pub verify: bool,
    pub flush: bool,
    pub copy_acl: bool,
    /// Copier les fichiers ouverts depuis un cliché instantané Windows (version 1.8).
    pub open_files: bool,
    pub archive: bool,
    pub archive_dir: PathBuf,
    pub bandwidth_mbs: u32,
    pub excludes: Vec<String>,
    pub retries: u32,
    /// Domaines vers lesquels les rapports peuvent partir sans mot de passe interne (vide = pas de restriction).
    pub mail_domains: String,
    /// Empreinte SHA-256 du mot de passe interne (vide = mot de passe livré par défaut).
    pub mail_internal_sha256: String,
    /// Rechercher les mises à jour sur GitHub (au plus une fois par jour, au démarrage).
    pub check_updates: bool,
    /// Dernière recherche de mise à jour (secondes depuis 1970).
    pub last_update_check: u64,
    /// Listes d'exclusion enregistrées (version 1.7).
    pub excl_lists: Vec<ExclList>,
    /// Listes cochées par défaut pour une nouvelle copie.
    pub default_excl_lists: Vec<String>,
    /// File d'attente : 0 = une par une, 1 = en parallèle (disques différents).
    pub queue_parallel: u8,
    /// Fin de la file : 0 = rien, 1 = veille, 2 = arrêt du PC.
    pub queue_end: u8,
}

/// Liste d'exclusion enregistrée : un nom et des motifs (noms de fichiers ou de dossiers, * et ?).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExclList {
    pub name: String,
    pub patterns: Vec<String>,
    /// Fournie avec Fidelis : modifiable, mais ni renommée ni supprimée.
    #[serde(default)]
    pub builtin: bool,
}

pub fn builtin_excl_lists() -> Vec<ExclList> {
    let l = |name: &str, p: &[&str]| ExclList { name: name.into(), patterns: p.iter().map(|x| x.to_string()).collect(), builtin: true };
    vec![
        l("Système Windows", &["Thumbs.db", "desktop.ini", "~$*", "$RECYCLE.BIN", "System Volume Information", "pagefile.sys", "hiberfil.sys", "swapfile.sys", ".DS_Store"]),
        l("Temporaires", &["*.tmp", "*.temp", "*.bak", "*.part", "*.crdownload", "*.~*"]),
        l("Développement", &[".git", ".svn", "node_modules", "target", "bin", "obj", "__pycache__", ".vs", "*.pyc"]),
        l("Médias lourds", &["*.iso", "*.vhd", "*.vhdx", "*.vmdk", "*.mkv", "*.mp4", "*.mov", "*.avi"]),
    ]
}

/// Ajoute les listes fournies avec Fidelis qui manqueraient (anciens réglages).
fn ensure_builtin(s: &mut Settings) {
    for b in builtin_excl_lists().into_iter().rev() {
        if !s.excl_lists.iter().any(|x| x.builtin && x.name == b.name) {
            s.excl_lists.insert(0, b);
        }
    }
}

/// Motifs des listes nommées (les noms inconnus sont ignorés).
pub fn exclusion_patterns(names: &[String]) -> Vec<String> {
    let s = load_settings();
    let mut out: Vec<String> = vec![];
    for n in names {
        if let Some(l) = s.excl_lists.iter().find(|l| l.name.eq_ignore_ascii_case(n)) {
            for p in &l.patterns {
                if !p.trim().is_empty() && !out.iter().any(|x| x.eq_ignore_ascii_case(p.trim())) {
                    out.push(p.trim().to_string());
                }
            }
        }
    }
    out
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            dark_theme: true,
            algo: HashAlgo::Sha256,
            mode: Mode::Differential,
            cpu: CpuLevel::Equilibre,
            threads: 0,
            verify: true,
            flush: true,
            copy_acl: false,
            open_files: true,
            archive: true,
            archive_dir: default_archive_dir(),
            bandwidth_mbs: 0,
            excludes: vec![],
            retries: 3,
            mail_domains: String::new(),
            mail_internal_sha256: String::new(),
            check_updates: true,
            last_update_check: 0,
            excl_lists: builtin_excl_lists(),
            default_excl_lists: vec!["Système Windows".into()],
            queue_parallel: 0,
            queue_end: 0,
        }
    }
}

/// Valeurs imposées par l'administrateur (HKLM puis HKCU \Software\Policies\FidelisCopy).
#[derive(Clone, Debug, Default)]
pub struct Policy {
    pub force_verify: Option<bool>,
    pub algo: Option<HashAlgo>,
    pub cpu: Option<CpuLevel>,
    pub max_threads: Option<usize>,
    pub archive_dir: Option<PathBuf>,
    pub force_archive: Option<bool>,
    pub bandwidth_mbs: Option<u32>,
    pub disable_mirror: bool,
    pub disable_move: bool,
    pub dark_theme: Option<bool>,
    // Envoi du rapport par email (version 1.3)
    pub mail_host: Option<String>,
    pub mail_port: Option<u16>,
    pub mail_security: Option<crate::mail::Security>,
    pub mail_user: Option<String>,
    pub mail_from: Option<String>,
    /// Destinataires imposés (remplacent ceux des tâches).
    pub mail_recipients: Option<String>,
    /// Moment d'envoi imposé.
    pub mail_when: Option<crate::mail::When>,
    /// Domaines autorisés imposés.
    pub mail_domains: Option<String>,
    /// Empreinte SHA-256 (hexadécimal) du mot de passe interne imposé.
    pub mail_internal_sha256: Option<String>,
    /// Recherche des mises à jour désactivée par l'administrateur.
    pub disable_update_check: bool,
    /// Copie des fichiers ouverts imposée (vrai) ou interdite (faux).
    pub open_files: Option<bool>,
}

impl Policy {
    pub fn any(&self) -> bool {
        self.force_verify.is_some()
            || self.algo.is_some()
            || self.cpu.is_some()
            || self.max_threads.is_some()
            || self.archive_dir.is_some()
            || self.force_archive.is_some()
            || self.bandwidth_mbs.is_some()
            || self.disable_mirror
            || self.disable_move
            || self.dark_theme.is_some()
            || self.mail_host.is_some()
            || self.mail_recipients.is_some()
            || self.mail_when.is_some()
            || self.mail_domains.is_some()
            || self.mail_internal_sha256.is_some()
            || self.disable_update_check
            || self.open_files.is_some()
    }

    /// Compte d'envoi imposé par l'administrateur (serveur SMTP de l'entreprise).
    pub fn mail_account(&self) -> Option<crate::mail::Account> {
        let host = self.mail_host.clone()?;
        let security = self.mail_security.unwrap_or(crate::mail::Security::StartTls);
        Some(crate::mail::Account {
            name: crate::mail::POLICY_ACCOUNT.to_string(),
            preset: 5,
            host,
            port: self.mail_port.filter(|p| *p > 0).unwrap_or(match security {
                crate::mail::Security::SslTls => 465,
                crate::mail::Security::StartTls => 587,
                crate::mail::Security::None => 25,
            }),
            security,
            user: self.mail_user.clone().unwrap_or_default(),
            from: self.mail_from.clone().unwrap_or_default(),
            insecure_tls: false,
        })
    }

    #[cfg(windows)]
    pub fn load() -> Policy {
        #[cfg(test)]
        if let Some(p) = Self::from_test_env() {
            return p;
        }
        let dw = |n: &str| reg::get_dword(n);
        let sz = |n: &str| reg::get_string(n);
        Policy {
            force_verify: dw("ForceVerify").map(|v| v != 0),
            algo: sz("HashAlgorithm").and_then(|s| HashAlgo::parse(&s)),
            cpu: sz("CpuLevel").and_then(|s| CpuLevel::parse(&s)),
            max_threads: dw("MaxThreads").filter(|v| *v > 0).map(|v| v as usize),
            archive_dir: sz("ArchiveFolder").filter(|s| !s.trim().is_empty()).map(|s| PathBuf::from(expand_env(&s))),
            force_archive: dw("ForceArchive").map(|v| v != 0),
            bandwidth_mbs: dw("BandwidthLimitMBs"),
            disable_mirror: dw("DisableSyncMode").unwrap_or(0) != 0,
            disable_move: dw("DisableMoveMode").unwrap_or(0) != 0,
            dark_theme: sz("Theme").map(|s| !s.eq_ignore_ascii_case("clair") && !s.eq_ignore_ascii_case("light")),
            mail_host: sz("MailServer").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            mail_port: dw("MailPort").filter(|p| *p > 0 && *p < 65536).map(|p| p as u16),
            mail_security: sz("MailSecurity").and_then(|s| crate::mail::Security::parse(&s)),
            mail_user: sz("MailUser").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            mail_from: sz("MailFrom").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            mail_recipients: sz("MailRecipients").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            mail_when: sz("MailWhen").and_then(|s| crate::mail::When::parse(&s)),
            mail_domains: sz("MailAllowedDomains").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            mail_internal_sha256: sz("MailInternalPasswordSha256").map(|s| s.trim().to_lowercase()).filter(|s| s.len() == 64),
            disable_update_check: dw("DisableUpdateCheck").unwrap_or(0) != 0,
            open_files: dw("CopyOpenFiles").map(|v| v != 0),
        }
    }
    #[cfg(not(windows))]
    pub fn load() -> Policy {
        Self::from_test_env().unwrap_or_default()
    }

    /// Essais automatiques : stratégie simulée par FIDELIS_TEST_POLICY (JSON).
    /// Hors Windows elle remplace le registre ; sous Windows, seulement dans les tests.
    #[cfg_attr(all(windows, not(test)), allow(dead_code))]
    fn from_test_env() -> Option<Policy> {
        let j = std::env::var("FIDELIS_TEST_POLICY").ok()?;
        let v = serde_json::from_str::<serde_json::Value>(&j).ok()?;
        let g = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
        Some(Policy {
            mail_host: g("MailServer"),
            mail_port: v.get("MailPort").and_then(|x| x.as_u64()).map(|x| x as u16),
            mail_security: g("MailSecurity").and_then(|s| crate::mail::Security::parse(&s)),
            mail_user: g("MailUser"),
            mail_from: g("MailFrom"),
            mail_recipients: g("MailRecipients"),
            mail_when: g("MailWhen").and_then(|s| crate::mail::When::parse(&s)),
            mail_domains: g("MailAllowedDomains"),
            mail_internal_sha256: g("MailInternalPasswordSha256"),
            disable_update_check: v.get("DisableUpdateCheck").and_then(|x| x.as_u64()).unwrap_or(0) != 0,
            open_files: v.get("CopyOpenFiles").and_then(|x| x.as_u64()).map(|x| x != 0),
            ..Default::default()
        })
    }

    /// Applique les valeurs imposées à des paramètres.
    pub fn apply(&self, s: &mut Settings) {
        if let Some(v) = self.force_verify {
            s.verify = v;
        }
        if let Some(a) = self.algo {
            s.algo = a;
        }
        if let Some(c) = self.cpu {
            s.cpu = c;
        }
        if let Some(o) = self.open_files {
            s.open_files = o;
        }
        if let Some(d) = &self.archive_dir {
            s.archive_dir = d.clone();
        }
        if let Some(a) = self.force_archive {
            s.archive = a;
        }
        if let Some(b) = self.bandwidth_mbs {
            s.bandwidth_mbs = b;
        }
        if let Some(t) = self.dark_theme {
            s.dark_theme = t;
        }
        if (self.disable_mirror && s.mode == Mode::Mirror) || (self.disable_move && s.mode == Mode::Move) {
            s.mode = Mode::Differential;
        }
    }

    /// Applique les valeurs imposées à une tâche juste avant son exécution.
    pub fn apply_task(&self, t: &mut TaskSpec) -> Result<(), String> {
        if self.disable_mirror && t.mode == Mode::Mirror {
            return Err("Le mode Synchroniser est désactivé par votre administrateur.".into());
        }
        if self.disable_move && t.mode == Mode::Move {
            return Err("Le mode Déplacer est désactivé par votre administrateur.".into());
        }
        if let Some(v) = self.force_verify {
            t.verify = v;
        }
        if let Some(a) = self.algo {
            t.algo = a;
        }
        if let Some(c) = self.cpu {
            t.cpu = c;
        }
        if let Some(o) = self.open_files {
            t.open_files = o;
        }
        if let Some(m) = self.max_threads {
            t.max_threads = m;
        }
        if let Some(a) = self.force_archive {
            t.archive = a;
        }
        if let Some(b) = self.bandwidth_mbs {
            if b > 0 && (t.bandwidth_mbs == 0 || t.bandwidth_mbs > b) {
                t.bandwidth_mbs = b;
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        if let Some(j) = after.find('%') {
            let var = &after[..j];
            out.push_str(&std::env::var(var).unwrap_or_else(|_| format!("%{var}%")));
            rest = &after[j + 1..];
        } else {
            out.push_str(&rest[i..]);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

#[cfg(windows)]
mod reg {
    use windows_sys::Win32::System::Registry::*;
    const KEY: &str = r"SOFTWARE\Policies\FidelisCopy";

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    pub fn get_dword(name: &str) -> Option<u32> {
        for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
            let mut v: u32 = 0;
            let mut sz = 4u32;
            let r = unsafe { RegGetValueW(root, w(KEY).as_ptr(), w(name).as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), &mut v as *mut _ as *mut _, &mut sz) };
            if r == 0 {
                return Some(v);
            }
        }
        None
    }
    pub fn get_string(name: &str) -> Option<String> {
        for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
            let mut buf = vec![0u16; 1024];
            let mut sz = (buf.len() * 2) as u32;
            let r = unsafe { RegGetValueW(root, w(KEY).as_ptr(), w(name).as_ptr(), RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND, std::ptr::null_mut(), buf.as_mut_ptr() as *mut _, &mut sz) };
            if r == 0 {
                let n = (sz as usize / 2).saturating_sub(1);
                return Some(String::from_utf16_lossy(&buf[..n]));
            }
        }
        None
    }
}

fn default_archive_dir() -> PathBuf {
    dirs::document_dir().unwrap_or_else(std::env::temp_dir).join("Fidelis Copy").join("Archives")
}

/// Dossier des paramètres et tâches (%APPDATA%\FidelisCopy).
pub fn config_dir() -> PathBuf {
    if let Ok(p) = std::env::var("FIDELIS_HOME") {
        return PathBuf::from(p);
    }
    if let Some(p) = crate::portable::portable_home() {
        return p;
    }
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join(APP)
}

/// Dossier des exécutions et journaux (%LOCALAPPDATA%\FidelisCopy).
pub fn data_dir() -> PathBuf {
    if let Ok(p) = std::env::var("FIDELIS_HOME") {
        return PathBuf::from(p).join("data");
    }
    if let Some(p) = crate::portable::portable_home() {
        return p.join("data");
    }
    dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join(APP)
}

fn read_json<T: for<'a> Deserialize<'a>>(p: &Path) -> Option<T> {
    std::fs::read(p).ok().and_then(|d| serde_json::from_slice(&d).ok())
}

fn write_json<T: Serialize>(p: &Path, v: &T) -> std::io::Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(v)?)?;
    std::fs::rename(tmp, p)
}

pub fn load_settings() -> Settings {
    let mut s = load_user_settings();
    Policy::load().apply(&mut s);
    s
}

/// Paramètres tels que l'utilisateur les a enregistrés (sans les valeurs imposées).
pub fn load_user_settings() -> Settings {
    let mut s: Settings = read_json(&config_dir().join("settings.json")).unwrap_or_default();
    // Réglages d'avant la 1.7 : l'ancienne exclusion par défaut devient la liste « Système Windows ».
    let old = ["Thumbs.db", "~$*", "desktop.ini"];
    if s.excludes.len() == 3 && old.iter().all(|o| s.excludes.iter().any(|e| e == o)) {
        s.excludes.clear();
    }
    ensure_builtin(&mut s);
    s
}

/// Enregistre les paramètres. Les réglages de sécurité des envois (domaines, mot de passe interne)
/// ne changent que par `save_mail_security`, qui exige le mot de passe interne.
pub fn save_settings(s: &Settings) -> std::io::Result<()> {
    let disk = load_user_settings();
    let mut s = s.clone();
    s.mail_domains = disk.mail_domains;
    s.mail_internal_sha256 = disk.mail_internal_sha256;
    write_json(&config_dir().join("settings.json"), &s)
}

pub(crate) fn save_mail_security(domains: Option<String>, internal_sha256: Option<String>) -> std::io::Result<()> {
    let mut s = load_user_settings();
    if let Some(d) = domains {
        s.mail_domains = d;
    }
    if let Some(h) = internal_sha256 {
        s.mail_internal_sha256 = h;
    }
    write_json(&config_dir().join("settings.json"), &s)
}

pub fn load_tasks() -> Vec<TaskSpec> {
    read_json(&config_dir().join("tasks.json")).unwrap_or_default()
}

pub fn save_task(t: &TaskSpec) -> std::io::Result<()> {
    let mut v = load_tasks();
    if let Some(e) = v.iter_mut().find(|x| x.name.eq_ignore_ascii_case(&t.name)) {
        *e = t.clone();
    } else {
        v.push(t.clone());
    }
    v.sort_by_key(|a| a.name.to_lowercase());
    write_json(&config_dir().join("tasks.json"), &v)
}

pub fn delete_task(name: &str) -> std::io::Result<()> {
    let mut v = load_tasks();
    v.retain(|x| !x.name.eq_ignore_ascii_case(name));
    write_json(&config_dir().join("tasks.json"), &v)
}

pub fn find_task(name: &str) -> Option<TaskSpec> {
    load_tasks().into_iter().find(|x| x.name.eq_ignore_ascii_case(name))
}

/// Historique des exécutions, la plus récente d'abord.
pub fn history() -> Vec<RunSummary> {
    let dir = data_dir().join("runs");
    let mut v: Vec<RunSummary> = std::fs::read_dir(&dir)
        .map(|rd| rd.flatten().filter_map(|e| crate::engine::report::load_summary(&e.path()).ok()).collect())
        .unwrap_or_default();
    v.sort_by(|a, b| b.id.cmp(&a.id));
    v
}

/// Construit une tâche à partir des paramètres par défaut.
/// Une destination `distant://<connexion>/<dossier>` désigne un serveur distant.
pub fn task_from_settings(s: &Settings, name: &str, sources: Vec<PathBuf>, dest: PathBuf) -> TaskSpec {
    let (remote, dest) = match crate::remote::parse_display(&dest.to_string_lossy().replace('\\', "/")) {
        Some((c, p)) => (c, PathBuf::from(p)),
        None => (String::new(), dest),
    };
    TaskSpec {
        name: name.to_string(),
        sources,
        dest,
        mode: s.mode,
        algo: s.algo,
        threads: s.threads,
        verify: s.verify,
        preserve_times: true,
        preserve_attrs: true,
        copy_acl: s.copy_acl,
        open_files: s.open_files,
        vss: None,
        flush: s.flush,
        dry_run: false,
        bandwidth_mbs: s.bandwidth_mbs,
        excludes: s.excludes.clone(),
        exclude_lists: s.default_excl_lists.clone(),
        more_dests: vec![],
        origin: String::new(),
        retries: s.retries,
        archive: s.archive,
        cpu: s.cpu,
        max_threads: 0,
        remote,
        mail: Default::default(),
        pre_note: String::new(),
        pack: None,
    }
}
