//! Planification des tâches.
//!
//! Fidelis Copy décrit la planification (fréquence, heure, jours, activation) et la garde dans
//! `schedules.json`. Il la transmet au Planificateur de tâches de Windows sous forme d'une
//! définition XML complète (`schtasks /Create /XML`), indépendante de la langue de Windows.
//! C'est Windows qui exécute ensuite `fidelisc run "<tâche>"` à l'heure prévue.
//! Après chaque action, l'état réel est relu dans Windows pour confirmer qu'elle a bien été appliquée.
//! Les entrées sont rangées dans le dossier « \Fidelis Copy\ » du Planificateur.
use crate::settings::config_dir;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FOLDER: &str = "\\Fidelis Copy\\";
pub const DAY_NAMES: [&str; 7] = ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"];
const XML_DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const XML_MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Freq {
    #[default]
    Daily,
    Weekly,
    Monthly,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub task: String,
    pub freq: Freq,
    /// Heure de départ, « HH:MM ».
    pub time: String,
    /// Jours de la semaine (lundi … dimanche) pour la fréquence hebdomadaire.
    pub days: [bool; 7],
    /// Jour du mois (1 à 28) pour la fréquence mensuelle.
    pub day_of_month: u8,
    pub enabled: bool,
    /// Rattraper l'exécution si le PC était éteint à l'heure prévue.
    pub catch_up: bool,
    /// Exécuter avec les droits administrateur, nécessaires pour copier les fichiers ouverts (version 1.8).
    #[serde(default)]
    pub admin: bool,
}

impl Schedule {
    pub fn new(task: &str) -> Self {
        Schedule {
            task: task.to_string(),
            freq: Freq::Daily,
            time: "20:00".into(),
            days: [true, true, true, true, true, false, false],
            day_of_month: 1,
            enabled: true,
            catch_up: true,
            admin: false,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.task.trim().is_empty() {
            return Err("nom de tâche vide".into());
        }
        parse_time(&self.time).ok_or("Heure invalide : utilisez le format HH:MM, par exemple 20:00.")?;
        if self.freq == Freq::Weekly && !self.days.iter().any(|d| *d) {
            return Err("Cochez au moins un jour de la semaine.".into());
        }
        if self.freq == Freq::Monthly && !(1..=28).contains(&self.day_of_month) {
            return Err("Jour du mois invalide : choisissez entre 1 et 28 (pour exister dans tous les mois).".into());
        }
        Ok(())
    }

    /// Description en clair : « Chaque jour à 20:00 », « Le lundi et le jeudi à 07:30 »…
    pub fn describe(&self) -> String {
        if self.enabled {
            self.describe_base()
        } else {
            format!("{} (désactivée)", self.describe_base())
        }
    }

    /// Description sans la mention « désactivée ».
    pub fn describe_base(&self) -> String {
        match self.freq {
            Freq::Daily => format!("Chaque jour à {}", self.time),
            Freq::Weekly => {
                let names: Vec<&str> = DAY_NAMES.iter().zip(self.days).filter(|(_, on)| *on).map(|(n, _)| *n).collect();
                if names.len() == 7 {
                    format!("Chaque jour à {}", self.time)
                } else if names == ["lundi", "mardi", "mercredi", "jeudi", "vendredi"] {
                    format!("Du lundi au vendredi à {}", self.time)
                } else {
                    format!("Chaque {} à {}", join_fr(&names), self.time)
                }
            }
            Freq::Monthly => format!("Le {} de chaque mois à {}", self.day_of_month, self.time),
        }
    }

    /// Définition XML complète pour le Planificateur de tâches Windows (schéma 1.2).
    pub fn to_xml(&self, cli: &Path, user: Option<&str>, sid: Option<&str>, today: &str) -> String {
        let (h, m) = parse_time(&self.time).unwrap_or((20, 0));
        let start = format!("{today}T{h:02}:{m:02}:00");
        let sched = match self.freq {
            Freq::Daily => "<ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay>".to_string(),
            Freq::Weekly => {
                let days: String = XML_DAYS.iter().zip(self.days).filter(|(_, on)| *on).map(|(d, _)| format!("<{d} />")).collect();
                format!("<ScheduleByWeek><DaysOfWeek>{days}</DaysOfWeek><WeeksInterval>1</WeeksInterval></ScheduleByWeek>")
            }
            Freq::Monthly => {
                let months: String = XML_MONTHS.iter().map(|m| format!("<{m} />")).collect();
                format!("<ScheduleByMonth><DaysOfMonth><Day>{}</Day></DaysOfMonth><Months>{months}</Months></ScheduleByMonth>", self.day_of_month)
            }
        };
        let user_id = user.map(|u| format!("<UserId>{}</UserId>", esc(u))).unwrap_or_default();
        // Tâche administrateur : l'utilisateur peut la voir et la lancer, mais seul un administrateur peut la modifier.
        let sd = match sid {
            Some(sid) if self.admin => format!("\n    <SecurityDescriptor>O:BAG:BAD:(A;;FA;;;BA)(A;;FA;;;SY)(A;;FRFX;;;{sid})</SecurityDescriptor>"),
            _ => String::new(),
        };
        let args = format!("run \"{}\" --planifiee", self.task.replace('"', ""));
        format!(
            r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>Fidelis Copy</Author>
    <Description>{desc}</Description>{sd}
  </RegistrationInfo>
  <Triggers>
    <CalendarTrigger>
      <StartBoundary>{start}</StartBoundary>
      <Enabled>true</Enabled>
      {sched}
    </CalendarTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      {user_id}
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>{level}</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>{catch_up}</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>{enabled}</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{cmd}</Command>
      <Arguments>{args}</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
            desc = esc(&format!("Fidelis Copy : tâche « {} » – {}. Gérée depuis Fidelis Copy.", self.task, self.describe())),
            level = if self.admin { "HighestAvailable" } else { "LeastPrivilege" },
            sd = sd,
            catch_up = self.catch_up,
            enabled = self.enabled,
            cmd = esc(&cli.display().to_string()),
            args = esc(&args),
        )
    }
}

fn join_fr(v: &[&str]) -> String {
    match v.len() {
        0 => String::new(),
        1 => v[0].to_string(),
        n => format!("{} et {}", v[..n - 1].join(", "), v[n - 1]),
    }
}

pub fn parse_time(t: &str) -> Option<(u32, u32)> {
    let (h, m) = t.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60 && t.trim().len() <= 5).then_some((h, m))
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Nom de l'entrée dans le Planificateur de tâches Windows.
pub fn entry_name(task: &str) -> String {
    format!("{FOLDER}{}", task.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "-").trim())
}

// ── Réglages enregistrés dans Fidelis Copy ──

fn store_path() -> PathBuf {
    config_dir().join("schedules.json")
}

pub fn load_all() -> Vec<Schedule> {
    std::fs::read(store_path()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()
}

fn save_all(v: &[Schedule]) -> Result<(), String> {
    let p = store_path();
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(tmp, p).map_err(|e| e.to_string())
}

pub fn find(task: &str) -> Option<Schedule> {
    load_all().into_iter().find(|s| s.task.eq_ignore_ascii_case(task))
}

fn store(s: &Schedule) -> Result<(), String> {
    let mut v = load_all();
    v.retain(|x| !x.task.eq_ignore_ascii_case(&s.task));
    v.push(s.clone());
    v.sort_by_key(|x| x.task.to_lowercase());
    save_all(&v)
}

fn forget(task: &str) -> Result<(), String> {
    let mut v = load_all();
    v.retain(|x| !x.task.eq_ignore_ascii_case(task));
    save_all(&v)
}

// ── État réel dans le Planificateur de tâches Windows ──

#[derive(Clone, Debug, Default)]
pub struct WinState {
    pub next_run: String,
    pub last_run: String,
    pub last_result: String,
    pub last_ok: Option<bool>,
}

/// Situation d'une tâche, comparée entre Fidelis Copy et Windows.
#[derive(Clone, Debug)]
pub enum Status {
    /// Pas de planification.
    None,
    /// Planifiée et présente dans Windows.
    Active(Schedule, WinState),
    /// Enregistrée dans Fidelis Copy mais absente de Windows (supprimée à la main, autre PC…).
    Missing(Schedule),
    /// Présente dans Windows mais inconnue de Fidelis Copy (version précédente).
    Orphan(WinState),
}

pub fn status(task: &str) -> Status {
    match (find(task), backend::query(task)) {
        (Some(s), Some(w)) => Status::Active(s, w),
        (Some(s), None) => Status::Missing(s),
        (None, Some(w)) => Status::Orphan(w),
        (None, None) => Status::None,
    }
}

/// Crée ou met à jour la planification dans Windows, vérifie qu'elle y est, puis l'enregistre.
pub fn apply(s: &Schedule) -> Result<WinState, String> {
    s.validate()?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let cli = exe.with_file_name(if cfg!(windows) { "fidelisc.exe" } else { "fidelisc" });
    if cfg!(windows) && !cfg!(test) && !cli.exists() {
        return Err(format!("fidelisc.exe est introuvable à côté de {} : réinstallez Fidelis Copy.", exe.display()));
    }
    let user = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
        (Ok(d), Ok(u)) if !d.is_empty() && !u.is_empty() => Some(format!("{d}\\{u}")),
        (_, Ok(u)) if !u.is_empty() => Some(u),
        _ => None,
    };
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let xml = s.to_xml(&cli, user.as_deref(), crate::elevate::user_sid().as_deref(), &today);
    // Créer ou remplacer une tâche administrateur demande la confirmation de Windows.
    let admin = s.admin || find(&s.task).is_some_and(|o| o.admin);
    backend::create(&s.task, &xml, s, admin)?;
    let state = backend::query(&s.task).ok_or("Windows n'a pas enregistré la planification (vérification après création échouée).")?;
    store(s)?;
    Ok(state)
}

/// Supprime la planification de Windows (et vérifie), puis l'oublie. Ok(false) si rien n'existait.
pub fn remove(task: &str) -> Result<bool, String> {
    let existed = backend::query(task).is_some();
    if existed {
        backend::delete(task, find(task).is_some_and(|o| o.admin))?;
        if backend::query(task).is_some() {
            return Err("l'entrée existe toujours dans le Planificateur de tâches Windows (droits insuffisants ?)".into());
        }
    }
    let known = find(task).is_some();
    forget(task)?;
    Ok(existed || known)
}

/// Demande à Windows d'exécuter la tâche planifiée tout de suite (test de la planification).
pub fn run_now(task: &str) -> Result<(), String> {
    if backend::query(task).is_none() {
        return Err("la tâche n'est pas dans le Planificateur de tâches Windows : enregistrez d'abord la planification".into());
    }
    backend::run(task)
}

/// Libellé d'un code de retour de fidelisc / du Planificateur.
pub fn result_label(code: &str) -> (String, Option<bool>) {
    match code.trim() {
        "0" => ("réussie".into(), Some(true)),
        "1" => ("terminée avec erreurs (voir l'historique)".into(), Some(false)),
        "2" => ("tâche invalide (supprimée ou renommée ?)".into(), Some(false)),
        "3" => ("annulée".into(), Some(false)),
        "267011" => ("jamais exécutée".into(), None),
        "267009" => ("en cours".into(), None),
        "267014" | "-1073741510" => ("arrêtée".into(), Some(false)),
        "" => ("—".into(), None),
        c => (format!("code {c}"), Some(false)),
    }
}

#[cfg(windows)]
mod backend {
    use super::*;

    fn schtasks(args: &[&str]) -> Result<String, String> {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("schtasks")
            .args(args)
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .output()
            .map_err(|e| format!("Planificateur de tâches Windows inaccessible : {e}"))?;
        let text = |b: &[u8]| crate::shell::oem_to_string(b).trim().to_string();
        if out.status.success() {
            Ok(text(&out.stdout))
        } else {
            let e = text(&out.stderr);
            Err(if e.is_empty() { text(&out.stdout) } else { e })
        }
    }

    /// Exécute schtasks en administrateur (Windows demande la confirmation). Son texte n'est pas récupérable.
    fn schtasks_admin(args: &[&str]) -> Result<(), String> {
        let dir = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let exe = PathBuf::from(dir).join("System32").join("schtasks.exe");
        let p = crate::elevate::run_as_admin(&exe, args)?;
        match p.exited(60_000) {
            Some(0) => Ok(()),
            Some(c) => Err(format!("le Planificateur de tâches Windows a refusé (code {c})")),
            None => Err("le Planificateur de tâches Windows ne répond pas".into()),
        }
    }

    fn call(args: &[&str], admin: bool) -> Result<(), String> {
        if admin && !crate::elevate::is_elevated() {
            schtasks_admin(args)
        } else {
            schtasks(args).map(|_| ())
        }
    }

    pub fn create(task: &str, xml: &str, _s: &Schedule, admin: bool) -> Result<(), String> {
        // Fichier XML en UTF-16 avec BOM, comme l'attend schtasks.
        let f = std::env::temp_dir().join(format!("fidelis-plan-{}.xml", std::process::id()));
        let mut bytes = vec![0xFF, 0xFE];
        for u in xml.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        std::fs::write(&f, bytes).map_err(|e| e.to_string())?;
        let r = call(&["/Create", "/TN", &entry_name(task), "/XML", &f.display().to_string(), "/F"], admin);
        let _ = std::fs::remove_file(&f);
        r
    }

    pub fn delete(task: &str, admin: bool) -> Result<(), String> {
        call(&["/Delete", "/TN", &entry_name(task), "/F"], admin)
    }

    pub fn run(task: &str) -> Result<(), String> {
        schtasks(&["/Run", "/TN", &entry_name(task)]).map(|_| ())
    }

    /// Colonnes de « /V /FO CSV » (même ordre dans toutes les langues) :
    /// 0 hôte, 1 nom, 2 prochaine exécution, 3 statut, 4 mode de session, 5 dernière exécution, 6 dernier résultat.
    pub fn query(task: &str) -> Option<WinState> {
        let out = schtasks(&["/Query", "/TN", &entry_name(task), "/V", "/FO", "CSV", "/NH"]).ok()?;
        let line = out.lines().find(|l| l.starts_with('"'))?;
        let f: Vec<String> = line.trim().trim_matches('"').split("\",\"").map(|x| x.to_string()).collect();
        let get = |i: usize| f.get(i).cloned().unwrap_or_default();
        let (label, ok) = result_label(&get(6));
        let never = get(6).trim() == "267011";
        Some(WinState {
            next_run: clean_date(&get(2)),
            last_run: if never { "—".into() } else { clean_date(&get(5)) },
            last_result: label,
            last_ok: ok,
        })
    }

    fn clean_date(s: &str) -> String {
        let s = s.trim();
        // « N/A », « 30/11/1999 00:00:00 » (jamais) : pas de date utile.
        if s.is_empty() || s.contains("1999") || !s.chars().any(|c| c.is_ascii_digit()) {
            "—".into()
        } else {
            s.trim_end_matches(":00").to_string()
        }
    }
}

/// Hors Windows (développement et tests) : le Planificateur est simulé dans un fichier JSON.
#[cfg(not(windows))]
mod backend {
    use super::*;

    fn path() -> PathBuf {
        config_dir().join("planificateur-simule.json")
    }
    fn all() -> Vec<Schedule> {
        std::fs::read(path()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()
    }
    fn save(v: &[Schedule]) -> Result<(), String> {
        let _ = std::fs::create_dir_all(config_dir());
        std::fs::write(path(), serde_json::to_vec(v).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
    }
    pub fn create(task: &str, _xml: &str, s: &Schedule, _admin: bool) -> Result<(), String> {
        let mut v = all();
        v.retain(|x| x.task != task);
        v.push(s.clone());
        save(&v)
    }
    pub fn delete(task: &str, _admin: bool) -> Result<(), String> {
        let mut v = all();
        v.retain(|x| x.task != task);
        save(&v)
    }
    pub fn run(_task: &str) -> Result<(), String> {
        Ok(())
    }
    pub fn query(task: &str) -> Option<WinState> {
        let s = all().into_iter().find(|x| x.task == task)?;
        let next = if s.enabled { next_run(&s) } else { "—".into() };
        Some(WinState { next_run: next, last_run: "—".into(), last_result: "jamais exécutée".into(), last_ok: None })
    }
    fn next_run(s: &Schedule) -> String {
        use chrono::{Datelike, Duration, Local, Timelike};
        let (h, m) = parse_time(&s.time).unwrap_or((20, 0));
        let now = Local::now();
        for d in 0..62 {
            let day = now.date_naive() + Duration::days(d);
            let ok = match s.freq {
                Freq::Daily => true,
                Freq::Weekly => s.days[day.weekday().num_days_from_monday() as usize],
                Freq::Monthly => day.day() == s.day_of_month as u32,
            };
            let later = d > 0 || (h, m) > (now.hour(), now.minute());
            if ok && later {
                return format!("{} {h:02}:{m:02}", day.format("%d/%m/%Y"));
            }
        }
        "—".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_and_text() {
        let mut s = Schedule::new("Sauvegarde");
        assert!(s.validate().is_ok());
        assert_eq!(s.describe(), "Chaque jour à 20:00");
        s.freq = Freq::Weekly;
        assert_eq!(s.describe(), "Du lundi au vendredi à 20:00");
        s.days = [true, false, false, true, false, false, false];
        assert_eq!(s.describe(), "Chaque lundi et jeudi à 20:00");
        s.days = [false; 7];
        assert!(s.validate().is_err());
        s.freq = Freq::Monthly;
        s.day_of_month = 31;
        assert!(s.validate().is_err());
        s.day_of_month = 15;
        assert_eq!(s.describe(), "Le 15 de chaque mois à 20:00");
        s.time = "25:00".into();
        assert!(s.validate().is_err());
        s.time = "7:5".into();
        assert!(s.validate().is_ok());
    }

    #[test]
    fn xml_is_complete_and_escaped() {
        let mut s = Schedule::new("Projets <A&B>");
        s.freq = Freq::Weekly;
        s.days = [true, false, true, false, false, false, true];
        s.enabled = false;
        let x = s.to_xml(Path::new("C:\\Program Files\\Fidelis Copy\\fidelisc.exe"), Some("PC\\Labo"), None, "2026-12-20");
        assert!(x.contains("<StartBoundary>2026-12-20T20:00:00</StartBoundary>"));
        assert!(x.contains("<Monday /><Wednesday /><Sunday />"));
        assert!(x.contains("<Enabled>false</Enabled>"));
        assert!(x.contains("<StartWhenAvailable>true</StartWhenAvailable>"));
        assert!(x.contains("<Arguments>run &quot;Projets &lt;A&amp;B&gt;&quot; --planifiee</Arguments>"));
        assert!(x.contains("<UserId>PC\\Labo</UserId>"));
        assert!(!x.contains("<A&B>"));
        s.freq = Freq::Monthly;
        s.day_of_month = 15;
        let x = s.to_xml(Path::new("f.exe"), None, Some("S-1-5-21-1"), "2026-12-20");
        assert!(x.contains("<RunLevel>LeastPrivilege</RunLevel>") && !x.contains("SecurityDescriptor"));
        s.admin = true;
        let x = s.to_xml(Path::new("f.exe"), None, Some("S-1-5-21-1"), "2026-12-20");
        assert!(x.contains("<RunLevel>HighestAvailable</RunLevel>") && x.contains("(A;;FRFX;;;S-1-5-21-1)"));
        assert!(x.contains("<Day>15</Day>") && x.contains("<December />"));
        assert!(!x.contains("<UserId>"));
    }

    #[test]
    fn apply_status_remove_cycle() {
        let _home = crate::test_home();
        let s = Schedule::new("Tâche test");
        assert!(matches!(status("Tâche test"), Status::None));
        apply(&s).unwrap();
        assert!(matches!(status("Tâche test"), Status::Active(..)));
        // Supprimée dans Windows à la main : détectée comme absente.
        backend::delete("Tâche test", false).unwrap();
        assert!(matches!(status("Tâche test"), Status::Missing(_)));
        apply(&s).unwrap();
        assert!(remove("Tâche test").unwrap());
        assert!(matches!(status("Tâche test"), Status::None));
        assert!(!remove("Tâche test").unwrap());
        // Sans droits administrateur, Windows afficherait une demande d'autorisation et le test attendrait la réponse.
        if cfg!(windows) && !crate::elevate::is_elevated() {
            println!("planification administrateur passée : terminal sans droits administrateur");
            return;
        }
        // Avec les droits administrateur : même cycle, et Windows doit avoir retenu les privilèges et les accès.
        let s = Schedule { admin: true, ..s };
        apply(&s).unwrap();
        assert!(matches!(status("Tâche test"), Status::Active(..)));
        #[cfg(windows)]
        {
            let q = std::process::Command::new("schtasks").args(["/Query", "/TN", &entry_name("Tâche test"), "/XML"]).output().unwrap();
            // La sortie peut être en UTF-16 : on ne garde que l'ASCII.
            let x: String = q.stdout.iter().filter(|b| b.is_ascii_graphic()).map(|b| *b as char).collect();
            assert!(x.contains("<RunLevel>HighestAvailable</RunLevel>"), "{x}");
            let sid = crate::elevate::user_sid().unwrap();
            assert!(x.contains(&sid) && x.contains("SecurityDescriptor"), "{x}");
        }
        assert!(remove("Tâche test").unwrap());
        assert!(matches!(status("Tâche test"), Status::None));
    }
}
