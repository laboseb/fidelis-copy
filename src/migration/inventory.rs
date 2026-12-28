//! Inventaire de la source, en lecture seule : partages, volumes, droits et points à traiter.
use super::sys::{self, AccountKind};
use super::*;
use crate::engine::fsutil::display;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Level {
    /// Empêche de continuer.
    Bloquant,
    AVoir,
    Info,
    Ok,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Point {
    pub level: Level,
    pub text: String,
    pub list: Vec<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Volume {
    pub letter: String,
    pub shares: u64,
    pub files: u64,
    pub bytes: u64,
    pub target_free: Option<u64>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Inventory {
    pub date: String,
    pub source_os: String,
    pub target_os: String,
    pub shares: Vec<Share>,
    /// Partages dont le dossier n'existe plus : non repris.
    pub missing: Vec<String>,
    pub volumes: Vec<Volume>,
    pub files: u64,
    pub bytes: u64,
    pub points: Vec<Point>,
}
impl Inventory {
    pub fn blocking(&self) -> usize {
        self.points.iter().filter(|p| p.level == Level::Bloquant).count()
    }
}

/// Nom usuel de Windows d'après sa version réseau.
pub(super) fn os_name(v: (u32, u32)) -> String {
    match v {
        (5, 2) => "Windows Server 2003".into(),
        (6, 0) => "Windows Server 2008".into(),
        (6, 1) => "Windows Server 2008 R2".into(),
        (6, 2) => "Windows Server 2012".into(),
        (6, 3) => "Windows Server 2012 R2".into(),
        (10, _) => "Windows Server 2016 ou plus récent".into(),
        (a, b) => format!("Windows {a}.{b}"),
    }
}

#[derive(Default)]
pub(super) struct Stats {
    files: u64,
    bytes: u64,
    links: Vec<String>,
    encrypted: Vec<String>,
    closed: Vec<String>,
    errors: Vec<String>,
    /// SID → (posé directement au moins une fois, exemple de chemin, nombre).
    sids: HashMap<String, (bool, String, u64)>,
    no_audit: bool,
}
impl Stats {
    fn rights(&mut self, p: &Path) {
        match sys::read_meta(p) {
            Ok(m) => {
                self.no_audit |= !m.sacl;
                let Some(s) = sd::parse(&m.sd) else { return };
                let aces = s.dacl.unwrap_or_default();
                if !aces.is_empty() && !aces.iter().any(|a| a.ty == 0 && (a.sid == "S-1-5-32-544" || a.sid == "S-1-1-0")) {
                    self.closed.push(display(p));
                }
                let mut all: Vec<(&str, bool)> = aces.iter().filter(|a| !a.sid.is_empty()).map(|a| (a.sid.as_str(), a.explicit())).collect();
                all.push((&s.owner, false));
                for (sid, x) in all {
                    if !sid.starts_with("S-1-5-21-") {
                        continue;
                    }
                    let e = self.sids.entry(sid.to_string()).or_insert_with(|| (false, display(p), 0));
                    e.0 |= x;
                    e.2 += 1;
                }
            }
            Err(e) => self.errors.push(format!("{} : {e}", display(p))),
        }
    }
    fn merge(&mut self, o: Stats) {
        self.files += o.files;
        self.bytes += o.bytes;
        self.links.extend(o.links);
        self.encrypted.extend(o.encrypted);
        self.closed.extend(o.closed);
        self.errors.extend(o.errors);
        self.no_audit |= o.no_audit;
        for (k, v) in o.sids {
            let e = self.sids.entry(k).or_insert((false, v.1, 0));
            e.0 |= v.0;
            e.2 += v.2;
        }
    }
}

pub(super) fn scan(root: PathBuf, disk: bool, prog: &Prog) -> Stats {
    let threads = crate::engine::fsutil::cpu_cores().clamp(4, 8);
    let queue = Mutex::new(vec![(root, disk)]);
    let working = AtomicU64::new(0);
    let total = Mutex::new(Stats::default());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                let mut st = Stats::default();
                loop {
                    if !prog.go() {
                        break;
                    }
                    let job = {
                        let mut q = queue.lock().unwrap();
                        let j = q.pop();
                        if j.is_some() {
                            working.fetch_add(1, Relaxed);
                        }
                        j
                    };
                    let Some((d, top)) = job else {
                        // Terminé seulement quand la file est vide et que personne ne peut la remplir.
                        if working.load(Relaxed) == 0 && queue.lock().unwrap().is_empty() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    };
                    prog.set_current(display(&d));
                    st.rights(&d);
                    match sys::list_dir(&d) {
                        Ok(l) => {
                            for e in l {
                                // Un seul dossier peut contenir des milliers de fichiers : la pause agit aussi entre deux fichiers.
                                if !prog.go() {
                                    break;
                                }
                                if top && system_entry(&e.name.to_string_lossy()) {
                                    continue;
                                }
                                let p = d.join(&e.name);
                                if e.link {
                                    st.links.push(display(&p));
                                } else if e.is_dir() {
                                    queue.lock().unwrap().push((p, false));
                                } else {
                                    st.files += 1;
                                    st.bytes += e.size;
                                    prog.files.fetch_add(1, Relaxed);
                                    prog.done_bytes.fetch_add(e.size, Relaxed);
                                    if e.attrs & sys::ATTR_ENCRYPTED != 0 {
                                        st.encrypted.push(display(&p));
                                    }
                                    st.rights(&p);
                                }
                            }
                        }
                        Err(e) => st.errors.push(format!("{} : {e}", display(&d))),
                    }
                    working.fetch_sub(1, Relaxed);
                }
                total.lock().unwrap().merge(st);
            });
        }
    });
    total.into_inner().unwrap()
}

/// Propose une destination par disque : la même lettre sur la cible.
fn default_map(cfg: &mut Config, st: &State, letters: &[String]) {
    for l in letters {
        if !cfg.volumes.iter().any(|v| v.letter.eq_ignore_ascii_case(l)) {
            let d = format!("{l}:\\");
            let there = sys::free_space(&cfg.target_path(st, &d)).is_some();
            cfg.volumes.push(VolMap { letter: l.clone(), dest: if there { d } else { String::new() } });
        }
    }
    cfg.volumes.retain(|v| letters.iter().any(|l| l.eq_ignore_ascii_case(&v.letter)));
    cfg.volumes.sort_by_key(|v| v.letter.to_uppercase());
}

/// Fait l'inventaire et complète la configuration (correspondance des disques).
pub fn run(cfg: &mut Config, st: &State, prog: &Prog) -> Result<Inventory, String> {
    cfg.validate()?;
    let missing = sys::enable_privileges();
    if !missing.is_empty() {
        return Err(format!("Relancez Fidelis en administrateur : Windows refuse {}.", missing.join(", ")));
    }
    prog.set_phase("Lecture des partages");
    let (sh, th) = (cfg.source_host(st), cfg.target_host(st));
    let os = |h: &str, n: &str| sys::server_name(h).map(|(_, a, b)| os_name((a, b))).map_err(|e| connect::why(&e, n));
    let (source_os, target_os) = (os(&sh, &cfg.source)?, os(&th, &cfg.target)?);
    let all = sys::shares(&sh).map_err(|e| connect::why(&e, &cfg.source))?;
    let there = sys::shares(&th).map_err(|e| connect::why(&e, &cfg.target))?;
    let (on_c, shares): (Vec<Share>, Vec<Share>) = all.into_iter().partition(|s| is_system(&s.path));
    let mut letters: Vec<String> = shares.iter().filter_map(|s| letter(&s.path)).collect();
    letters.sort();
    letters.dedup();
    default_map(cfg, st, &letters);
    let mut inv = Inventory { date: chrono::Local::now().format("%d/%m/%Y %H:%M").to_string(), source_os, target_os, ..Default::default() };
    let mut pts: Vec<Point> = vec![];
    let mut push = |level, text: String, list: Vec<String>| pts.push(Point { level, text, list });

    let mut lost = vec![];
    for s in &shares {
        if !prog.go() {
            return Err("Inventaire arrêté.".into());
        }
        if let Err(e) = sys::stat(&cfg.source_path(st, &s.path)) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(format!("Le dossier {} du partage {} est illisible : {e}", s.path, s.name));
            }
            lost.push(s.clone());
        }
    }
    inv.missing = lost.iter().map(|s| s.name.clone()).collect();
    let live: Vec<Share> = shares.iter().filter(|s| !inv.missing.contains(&s.name)).cloned().collect();

    // Lecture de tous les fichiers et de leurs droits, dossier partagé par dossier partagé.
    prog.set_phase("Lecture des fichiers et des droits");
    let mut wide_cfg = cfg.clone();
    for v in &mut wide_cfg.volumes {
        // Pour regrouper les partages, la destination n'a pas d'importance.
        v.dest = format!("{}:\\", if v.letter == "C" { "X" } else { &v.letter });
    }
    let mut all = Stats::default();
    let mut vols: BTreeMap<String, Volume> = letters.iter().map(|l| (l.clone(), Volume { letter: l.clone(), ..Default::default() })).collect();
    for s in &live {
        if let Some(v) = letter(&s.path).and_then(|l| vols.get_mut(&l)) {
            v.shares += 1;
        }
    }
    for r in plan(&wide_cfg, &live) {
        let st1 = scan(cfg.source_path(st, &r.src_local), r.on_disk(), prog);
        if prog.stopped() {
            return Err("Inventaire arrêté.".into());
        }
        if let Some(v) = letter(&r.src_local).and_then(|l| vols.get_mut(&l)) {
            v.files += st1.files;
            v.bytes += st1.bytes;
        }
        all.merge(st1);
    }

    // Points bloquants.
    let mut need: BTreeMap<String, u64> = BTreeMap::new();
    for v in vols.values_mut() {
        match cfg.map(&format!("{}:\\", v.letter)) {
            None => push(Level::Bloquant, format!("Le disque {}: n'a pas de destination sur la cible", v.letter), vec!["Indiquez un disque ou un dossier dans le tableau DISQUES, par exemple E:\\Disque-F, puis refaites l'inventaire.".into()]),
            Some(d) => {
                let vol = d[..2].to_uppercase();
                v.target_free = sys::free_space(&cfg.target_path(st, &format!("{vol}\\"))).map(|f| f.0);
                *need.entry(vol).or_default() += v.bytes;
            }
        }
    }
    for (vol, n) in &need {
        match sys::free_space(&cfg.target_path(st, &format!("{vol}\\"))) {
            None => push(Level::Bloquant, format!("Le disque {vol} de la cible est introuvable"), vec!["Créez-le, ou choisissez une autre destination.".into()]),
            // Marge de 5 % ; ce que la migration a déjà copié n'est plus à écrire.
            Some((free, _)) if st.owned.is_empty() && free < n + n / 20 => push(Level::Bloquant, format!("Place insuffisante sur {vol} de la cible"), vec![format!("Il faut {} et il reste {}.", crate::engine::report::human_bytes(n + n / 20), crate::engine::report::human_bytes(free))]),
            _ => {}
        }
    }
    let conf = pass::conflicts(cfg, st, &live);
    if !conf.is_empty() {
        push(Level::Bloquant, format!("La cible contient déjà {} élément(s) à l'endroit prévu", conf.len()), conf);
    }
    let clash: Vec<String> = live
        .iter()
        .filter_map(|s| {
            let h = there.iter().find(|x| x.name.eq_ignore_ascii_case(&format!("{}{}", s.name, cfg.share_suffix)))?;
            (!st.owned.iter().any(|o| under(&h.path, o))).then(|| format!("{} vise {}", h.name, h.path))
        })
        .collect();
    if !clash.is_empty() {
        push(Level::Bloquant, format!("{} partage(s) de même nom existent déjà sur la cible", clash.len()), clash);
    }
    if !all.errors.is_empty() {
        push(Level::Bloquant, format!("{} élément(s) illisibles sur la source", all.errors.len()), std::mem::take(&mut all.errors));
    }

    // Comptes présents dans les droits.
    prog.set_phase("Vérification des comptes");
    let own = sys::machine_sid(&sh);
    let (mut local, mut gone, mut people) = (vec![], vec![], vec![]);
    let mut sids: Vec<_> = all.sids.into_iter().collect();
    sids.sort_by(|a, b| b.1 .2.cmp(&a.1 .2));
    for (sid, (explicit, ex, n)) in sids {
        if !prog.go() {
            return Err("Inventaire arrêté.".into());
        }
        let a = sys::account(&sh, &sid);
        let line = format!("{} · {n} élément(s), par exemple {ex}", a.name);
        if own.as_ref().is_some_and(|o| sid.starts_with(&format!("{o}-"))) {
            local.push(line);
        } else if a.kind == AccountKind::Unknown {
            gone.push(line);
        } else if a.kind == AccountKind::User && explicit {
            people.push(line);
        }
    }
    if local.is_empty() {
        push(Level::Ok, "Aucun compte local de la source dans les droits".into(), vec![]);
    } else {
        push(Level::AVoir, format!("{} compte(s) local(aux) de la source ont des droits : la cible ne les connaît pas", local.len()), local);
    }
    // Membres des groupes intégrés : mêmes groupes partout, mais membres propres à chaque serveur.
    if let (Ok(a), Ok(b)) = (sys::group_members(&sh), sys::group_members(&th)) {
        let mut l = vec![];
        for (gn, gs, ms) in &a {
            let here = b.iter().find(|x| x.1 == *gs);
            for (ms_sid, mn) in ms {
                let is_local = own.as_ref().is_some_and(|o| ms_sid.starts_with(&format!("{o}-")));
                if !is_local && !here.is_some_and(|h| h.2.iter().any(|x| x.0 == *ms_sid)) {
                    l.push(format!("{mn} est membre de « {gn} » sur la source, pas sur la cible"));
                }
            }
        }
        if l.is_empty() {
            push(Level::Ok, "Les groupes intégrés ont les mêmes membres du domaine sur les deux serveurs".into(), vec![]);
        } else {
            push(Level::AVoir, format!("{} membre(s) de groupes intégrés à ajouter sur la cible", l.len()), l);
        }
    }
    if !lost.is_empty() {
        push(Level::AVoir, format!("{} partage(s) visent un dossier qui n'existe plus : ils ne seront pas repris", lost.len()), lost.iter().map(|s| format!("{} → {}", s.name, s.path)).collect());
    }
    if !all.links.is_empty() {
        push(Level::AVoir, format!("{} lien(s) vers d'autres dossiers : ils ne sont ni suivis ni copiés", all.links.len()), all.links);
    }
    if !all.encrypted.is_empty() {
        push(Level::AVoir, format!("{} fichier(s) chiffrés par Windows (EFS) : seul leur propriétaire peut les lire", all.encrypted.len()), all.encrypted);
    }
    if !on_c.is_empty() {
        push(Level::Info, format!("{} partage(s) sur C: ignorés, comme prévu", on_c.len()), on_c.iter().map(|s| format!("{} → {}", s.name, s.path)).collect());
    }
    if !people.is_empty() {
        push(Level::Info, format!("{} personne(s) ont des droits nominatifs : repris à l'identique", people.len()), people);
    }
    if !gone.is_empty() {
        push(Level::Info, format!("{} compte(s) supprimés du domaine restent dans les droits : repris à l'identique", gone.len()), gone);
    }
    if !all.closed.is_empty() {
        push(Level::Info, format!("{} élément(s) fermés aux administrateurs : lus en mode sauvegarde", all.closed.len()), all.closed);
    }
    if all.no_audit && cfg!(windows) {
        push(Level::AVoir, "Les réglages d'audit ne sont pas lisibles avec votre compte : ils ne seront pas repris".into(), vec![]);
    }
    if !sh.is_empty() && !th.is_empty() && cfg.test_roots.is_none() {
        push(
            Level::AVoir,
            format!("Fidelis tourne sur {}, qui n'est ni la source ni la cible", sys::computer_name()),
            vec![
                format!("L'inventaire peut se faire d'ici. Pour le test et la copie, lancez plutôt Fidelis sur {}.", cfg.target),
                "Sinon, chaque fichier traverse deux fois le réseau, en passant par cet ordinateur, qui doit rester allumé jusqu'à la fin.".into(),
            ],
        );
    }
    if live.is_empty() {
        push(Level::Bloquant, "Aucun partage à reprendre en dehors de C:".into(), vec![]);
    }
    // Ce qui demande une décision d'abord.
    pts.sort_by_key(|p| p.level as u8);
    for p in &mut pts {
        p.list.truncate(1000);
    }
    inv.shares = shares;
    inv.files = all.files;
    inv.bytes = all.bytes;
    inv.volumes = vols.into_values().collect();
    inv.points = pts;
    report::inventory(cfg, &inv)?;
    Ok(inv)
}
