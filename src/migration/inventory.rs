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
    /// Nombre d'éléments par dossier principal, quand la liste cite des fichiers.
    #[serde(default)]
    pub by: Vec<(String, u64)>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Volume {
    pub letter: String,
    pub shares: u64,
    pub files: u64,
    pub bytes: u64,
    pub target_free: Option<u64>,
    /// La destination ne peut pas recevoir tout ce qui y est prévu.
    #[serde(default)]
    pub short: bool,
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
    /// Disques de la cible hors C:, avec leur place libre.
    pub target_disks: Vec<(String, u64)>,
    /// Serveur décrit par cet inventaire.
    pub source: String,
    /// Une destination ou la cible a changé depuis : la partie « cible » est à revérifier.
    pub stale: bool,
    /// De quoi ne relire que les variations la fois suivante.
    pub scan: Option<Scan>,
    /// Comptes locaux de la source présents dans les droits : « nom · nombre, exemple ».
    pub local: Vec<String>,
}

/// Ce que la lecture des droits a trouvé, gardé pour l'inventaire suivant.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Scan {
    /// Horloge de la source au début de la lecture.
    begin: i64,
    /// Dossiers lus en entier, en minuscules.
    roots: Vec<String>,
    sids: HashMap<String, (bool, String, u64)>,
    closed: Few,
    no_audit: bool,
}

/// Étendue de la prochaine vérification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// Tous les fichiers et tous les droits.
    Full,
    /// Tous les dossiers, mais seulement les droits de ce qui a changé.
    Changes,
    /// La cible seule : l'inventaire de la source est gardé.
    Target,
}
pub fn how(cfg: &Config, st: &State) -> How {
    match &st.inventory {
        Some(i) if i.source.eq_ignore_ascii_case(&cfg.source) && (i.stale || i.quick()) => How::Target,
        Some(i) if i.source.eq_ignore_ascii_case(&cfg.source) && i.scan.is_some() => How::Changes,
        _ => How::Full,
    }
}

const UNREADABLE: &str = "élément(s) illisibles sur la source";

impl Inventory {
    /// Les points à régler se revérifient-ils sans tout relire ?
    fn quick(&self) -> bool {
        let mut b = self.points.iter().filter(|p| p.level == Level::Bloquant).peekable();
        b.peek().is_some() && b.all(|p| TARGET_POINTS.iter().any(|t| p.text.contains(t)) || self.is_short_list(p))
    }
    /// La liste des éléments illisibles est-elle complète, donc revérifiable un par un ?
    fn is_short_list(&self, p: &Point) -> bool {
        p.text.ends_with(UNREADABLE) && p.text.split(' ').next().and_then(|n| n.parse().ok()) == Some(p.list.len())
    }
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

/// Liste dont on garde le nombre exact et les premiers exemples : sur des millions de fichiers, tout garder remplirait la mémoire.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Few {
    n: u64,
    v: Vec<String>,
    /// Total par dossier principal.
    #[serde(default)]
    by: BTreeMap<String, u64>,
}
impl Few {
    fn push(&mut self, s: String) {
        self.n += 1;
        *self.by.entry(points::top(&s)).or_default() += 1;
        if self.v.len() < 1000 {
            self.v.push(s);
        }
    }
    fn merge(&mut self, o: Few) {
        self.n += o.n;
        let room = 1000 - self.v.len();
        self.v.extend(o.v.into_iter().take(room));
        for (k, n) in o.by {
            *self.by.entry(k).or_default() += n;
        }
    }
    fn point(self, level: Level, text: String) -> Point {
        Point { level, text, list: self.v, by: self.by.into_iter().collect() }
    }
}

#[derive(Default)]
pub(super) struct Stats {
    files: u64,
    bytes: u64,
    links: Few,
    encrypted: Few,
    closed: Few,
    errors: Few,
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
            // Supprimé par un utilisateur entre la liste et la lecture : ce n'est pas une erreur.
            Err(e) if gone(&e) => {}
            Err(e) => self.errors.push(format!("{} : {e}", display(p))),
        }
    }
    fn merge(&mut self, o: Stats) {
        self.files += o.files;
        self.bytes += o.bytes;
        self.links.merge(o.links);
        self.encrypted.merge(o.encrypted);
        self.closed.merge(o.closed);
        self.errors.merge(o.errors);
        self.no_audit |= o.no_audit;
        for (k, v) in o.sids {
            let e = self.sids.entry(k).or_insert((false, v.1, 0));
            e.0 |= v.0;
            e.2 += v.2;
        }
    }
}

/// `since` : seuls les droits changés après cette date (horloge de la source) sont relus.
pub(super) fn scan(root: PathBuf, disk: bool, since: Option<i64>, prog: &Prog) -> Stats {
    let old = |e: &sys::Entry| since.is_some_and(|t| e.changed > 0 && e.changed < t - MARGIN);
    let total = Mutex::new(Stats::default());
    crawl(crate::engine::fsutil::cpu_cores().clamp(4, 8), vec![(root, disk, false)], prog, |(d, top, known), subs| {
        let mut st = Stats::default();
        prog.set_current(display(&d));
        if !known {
            st.rights(&d);
        }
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
                        subs.push((p, false, old(&e)));
                    } else {
                        st.files += 1;
                        st.bytes += e.size;
                        prog.files.fetch_add(1, Relaxed);
                        prog.done_bytes.fetch_add(e.size, Relaxed);
                        if e.attrs & sys::ATTR_ENCRYPTED != 0 {
                            st.encrypted.push(display(&p));
                        }
                        if !old(&e) {
                            st.rights(&p);
                        }
                    }
                }
            }
            Err(e) if gone(&e) => {}
            Err(e) => st.errors.push(format!("{} : {e}", display(&d))),
        }
        total.lock().unwrap().merge(st);
    });
    total.into_inner().unwrap()
}

/// Propose un dossier d'entrée sur le disque de la cible qui a le plus de place : la cible n'a pas forcément les mêmes disques.
fn default_map(cfg: &mut Config, disks: &[(String, u64)], letters: &[String]) {
    if cfg.volumes.is_empty() && cfg.entry.is_empty() {
        if let Some((d, _)) = disks.iter().max_by_key(|d| d.1) {
            cfg.entry = cfg.entry_on(d);
        }
    }
    for l in letters {
        if !cfg.volumes.iter().any(|v| v.letter.eq_ignore_ascii_case(l)) {
            cfg.volumes.push(VolMap { letter: l.clone(), dest: if cfg.entry.is_empty() { String::new() } else { cfg.entry.clone() } });
        }
    }
    cfg.volumes.retain(|v| letters.iter().any(|l| l.eq_ignore_ascii_case(&v.letter)));
    cfg.volumes.sort_by_key(|v| v.letter.to_uppercase());
}

/// Points qui dépendent de la cible : refaits quand elle change, sans relire la source.
const TARGET_POINTS: [&str; 13] = ["compte local de la source", "local(aux) de la source ont des droits", "local(aux) de la source", "racine d'un disque", "n'a pas de destination sur la cible", "de la cible est introuvable", "Place insuffisante", "sur plusieurs disques", "droits hérités différents", "La cible contient déjà", "de même nom existent déjà sur la cible", "groupes intégrés", "Fidelis tourne sur"];

/// Fait l'inventaire et complète la configuration (correspondance des disques).
pub fn run(cfg: &mut Config, st: &State, prog: &Prog) -> Result<Inventory, String> {
    cfg.validate()?;
    let missing = sys::enable_privileges();
    if !missing.is_empty() {
        return Err(format!("Relancez Fidelis en administrateur : Windows refuse {}.", missing.join(", ")));
    }
    let (sh, th) = (cfg.source_host(st), cfg.target_host(st));
    let os = |h: &str, n: &str| sys::server_name(h).map(|(_, a, b)| os_name((a, b))).map_err(|e| connect::why(&e, n));
    let mode = how(cfg, st);
    let mut inv = match (&st.inventory, mode) {
        (Some(i), How::Target) => {
            let mut i = i.clone();
            // Inventaire d'une version précédente : la liste était dans le point lui-même.
            if let (true, Some(p)) = (i.local.is_empty(), i.points.iter().find(|p| p.text.contains("de la source ont des droits"))) {
                i.local = p.list.clone();
            }
            i.points.retain(|p| !TARGET_POINTS.iter().any(|t| p.text.contains(t)));
            retry(cfg, st, &mut i, prog)?;
            i
        }
        (last, _) => {
            prog.set_phase("Lecture des partages");
            let source_os = os(&sh, &cfg.source)?;
            source(cfg, st, last.as_ref().filter(|_| mode == How::Changes).and_then(|i| i.scan.clone()), source_os, prog)?
        }
    };
    prog.set_phase("Vérification de la cible");
    inv.target_os = os(&th, &cfg.target)?;
    target(cfg, st, &mut inv)?;
    inv.source = cfg.source.clone();
    inv.stale = false;
    // Ce qui demande une décision d'abord.
    inv.points.sort_by_key(|p| p.level as u8);
    for p in &mut inv.points {
        p.list.truncate(1000);
    }
    report::inventory(cfg, &inv)?;
    Ok(inv)
}

/// Relit seulement les éléments qui étaient illisibles.
fn retry(cfg: &Config, st: &State, inv: &mut Inventory, prog: &Prog) -> Result<(), String> {
    let Some(at) = inv.points.iter().position(|p| inv.is_short_list(p)) else { return Ok(()) };
    prog.set_phase("Relecture des éléments illisibles");
    sys::stat(&cfg.source_path(st, &inv.shares.first().map(|s| s.path.clone()).unwrap_or_default())).map_err(|e| connect::why(&e, &cfg.source))?;
    // Un nom Windows ne contient jamais « : » entouré d'espaces.
    let mut paths: Vec<String> = inv.points[at].list.iter().filter_map(|l| l.split_once(" : ")).map(|(p, _)| p.to_string()).collect();
    paths.sort();
    paths.dedup();
    let mut all = Stats::default();
    for p in paths {
        let path = crate::engine::fsutil::long_path(Path::new(&p));
        match sys::stat(&path) {
            Err(e) if gone(&e) => {}
            Err(e) => all.errors.push(format!("{p} : {e}")),
            Ok(e) if e.is_dir() && !e.link => {
                let s = scan(path, false, None, prog);
                // Compté seulement maintenant qu'il est lisible.
                if let (0, Some(v)) = (s.errors.n, volume_of(&p).and_then(|l| inv.volumes.iter_mut().find(|v| v.letter.eq_ignore_ascii_case(&l)))) {
                    v.files += s.files;
                    v.bytes += s.bytes;
                    inv.files += s.files;
                    inv.bytes += s.bytes;
                }
                all.merge(s);
            }
            Ok(_) => all.rights(&path),
        }
        if prog.stopped() {
            return Err("Vérification arrêtée.".into());
        }
    }
    if all.errors.n == 0 {
        inv.points.remove(at);
    } else {
        inv.points[at].text = format!("{} {UNREADABLE}", all.errors.n);
        inv.points[at].list = all.errors.v;
        inv.points[at].by = all.errors.by.into_iter().collect();
    }
    Ok(())
}
/// Disque d'un chemin affiché : « E:\Data » ou « \\\\serveur\E$\Data ».
fn volume_of(shown: &str) -> Option<String> {
    letter(shown).or_else(|| shown.strip_prefix("\\\\")?.split('\\').nth(1)?.strip_suffix('$').map(str::to_string))
}

/// Lecture de la source : partages, fichiers, droits.
fn source(cfg: &Config, st: &State, last: Option<Scan>, source_os: String, prog: &Prog) -> Result<Inventory, String> {
    let sh = cfg.source_host(st);
    let all = sys::shares(&sh).map_err(|e| connect::why(&e, &cfg.source))?;
    let begin = sys::clock(&sh).unwrap_or(0);
    let (on_c, shares): (Vec<Share>, Vec<Share>) = all.into_iter().partition(|s| is_system(&s.path));
    let mut letters: Vec<String> = shares.iter().filter_map(|s| letter(&s.path)).collect();
    letters.sort();
    letters.dedup();
    let mut inv = Inventory { date: chrono::Local::now().format("%d/%m/%Y %H:%M").to_string(), source_os, ..Default::default() };
    let mut pts: Vec<Point> = vec![];
    // Points dont la liste cite des fichiers.
    let mut files: Vec<Point> = vec![];
    let mut push = |level, text: String, list: Vec<String>| pts.push(Point { level, text, list, by: vec![] });

    let mut lost = vec![];
    for s in &shares {
        if !prog.go() {
            return Err("Inventaire arrêté.".into());
        }
        if let Err(e) = sys::stat(&cfg.source_path(st, &s.path)) {
            if !gone(&e) {
                return Err(format!("Le dossier {} du partage {} est illisible : {e}", s.path, s.name));
            }
            lost.push(s.clone());
        }
    }
    inv.missing = lost.iter().map(|s| s.name.clone()).collect();
    let live: Vec<Share> = shares.iter().filter(|s| !inv.missing.contains(&s.name)).cloned().collect();

    // Lecture de tous les fichiers et de leurs droits, dossier partagé par dossier partagé.
    prog.set_phase("Lecture des fichiers et des droits");
    // Pour regrouper les partages, la destination n'a pas d'importance.
    let wide_cfg = Config { volumes: letters.iter().map(|l| VolMap { letter: l.clone(), dest: format!("{l}:\\") }).collect(), ..cfg.clone() };
    let last = last.unwrap_or_default();
    let mut all = Stats { sids: last.sids, closed: last.closed, no_audit: last.no_audit, ..Default::default() };
    let mut roots = vec![];
    let mut vols: BTreeMap<String, Volume> = letters.iter().map(|l| (l.clone(), Volume { letter: l.clone(), ..Default::default() })).collect();
    for s in &live {
        if let Some(v) = letter(&s.path).and_then(|l| vols.get_mut(&l)) {
            v.shares += 1;
        }
    }
    for r in plan(&wide_cfg, &live) {
        // Un dossier déjà lu en entier : seulement ses variations.
        let root = r.src_local.to_lowercase();
        let since = last.roots.contains(&root).then_some(last.begin);
        roots.push(root);
        let st1 = scan(cfg.source_path(st, &r.src_local), r.on_disk(), since, prog);
        if prog.stopped() {
            return Err("Inventaire arrêté.".into());
        }
        if let Some(v) = letter(&r.src_local).and_then(|l| vols.get_mut(&l)) {
            v.files += st1.files;
            v.bytes += st1.bytes;
        }
        all.merge(st1);
    }

    // Avec une erreur ou sans horloge, l'inventaire suivant relira tout.
    let keep = all.errors.n == 0 && begin > 0;
    inv.scan = keep.then(|| Scan { begin, roots, sids: all.sids.clone(), closed: all.closed.clone(), no_audit: all.no_audit });
    if all.errors.n > 0 {
        let e = std::mem::take(&mut all.errors);
        files.push(e.clone().point(Level::Bloquant, format!("{} {UNREADABLE}", e.n)));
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
    inv.local = local;
    if !lost.is_empty() {
        push(Level::AVoir, format!("{} partage(s) visent un dossier qui n'existe plus : ils ne seront pas repris", lost.len()), lost.iter().map(|s| format!("{} → {}", s.name, s.path)).collect());
    }
    if all.links.n > 0 {
        let t = format!("{} lien(s) vers d'autres dossiers : ils ne sont ni suivis ni copiés", all.links.n);
        files.push(all.links.point(Level::AVoir, t));
    }
    if all.encrypted.n > 0 {
        let t = format!("{} fichier(s) chiffrés par Windows (EFS) : seul leur propriétaire peut les lire", all.encrypted.n);
        files.push(all.encrypted.point(Level::AVoir, t));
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
    if all.closed.n > 0 {
        let t = format!("{} élément(s) fermés aux administrateurs : lus en mode sauvegarde", all.closed.n);
        files.push(all.closed.point(Level::Info, t));
    }
    if all.no_audit && cfg!(windows) {
        push(Level::AVoir, "Les réglages d'audit ne sont pas lisibles avec votre compte : ils ne seront pas repris".into(), vec![]);
    }
    if live.is_empty() {
        push(Level::Bloquant, "Aucun partage à reprendre en dehors de C:".into(), vec![]);
    }
    inv.shares = shares;
    inv.files = all.files;
    inv.bytes = all.bytes;
    inv.volumes = vols.into_values().collect();
    pts.extend(files);
    inv.points = pts;
    Ok(inv)
}

/// Contrôle de la cible : disques, place, conflits, groupes. Quelques secondes, sans relire les fichiers de la source.
fn target(cfg: &mut Config, st: &State, inv: &mut Inventory) -> Result<(), String> {
    let (sh, th) = (cfg.source_host(st), cfg.target_host(st));
    let there = sys::shares(&th).map_err(|e| connect::why(&e, &cfg.target))?;
    let letters: Vec<String> = inv.volumes.iter().map(|v| v.letter.clone()).collect();
    inv.target_disks = ('D'..='Z').filter_map(|c| sys::free_space(&cfg.target_path(st, &format!("{c}:\\"))).map(|f| (c.to_string(), f.0))).collect();
    default_map(cfg, &inv.target_disks, &letters);
    let live: Vec<Share> = inv.shares.iter().filter(|s| !inv.missing.contains(&s.name)).cloned().collect();
    separate(cfg, st, &live);
    let mut pts: Vec<Point> = vec![];
    let mut push = |level, text: String, list: Vec<String>| pts.push(Point { level, text, list, by: vec![] });
    if let Some(better) = cfg.better_entry() {
        push(Level::Info, format!("Le dossier d'entrée est la racine d'un disque de la cible ({})", cfg.entry), vec![format!("Dossier conseillé : {better}")]);
    }
    // Points bloquants.
    let mut need: BTreeMap<String, u64> = BTreeMap::new();
    for v in &mut inv.volumes {
        match cfg.map(&format!("{}:\\", v.letter)) {
            None => push(Level::Bloquant, format!("Le disque {}: n'a pas de destination sur la cible", v.letter), vec!["Indiquez un dossier d'entrée dans la carte DESTINATION, par exemple E:\\Serveur, puis cliquez sur « Vérifier la cible… ».".into()]),
            Some(d) => {
                let vol = d[..2].to_uppercase();
                v.target_free = sys::free_space(&cfg.target_path(st, &format!("{vol}\\"))).map(|f| f.0);
                *need.entry(vol).or_default() += v.bytes;
            }
        }
    }
    // Marge de 5 % ; ce que la migration a déjà copié n'est plus à écrire.
    let short = |free: u64, n: u64| st.owned.is_empty() && free < n + n / 20;
    for v in &mut inv.volumes {
        let n = cfg.map(&format!("{}:\\", v.letter)).and_then(|d| need.get(&d[..2].to_uppercase()).copied()).unwrap_or(0);
        v.short = v.target_free.is_some_and(|f| short(f, n));
    }
    for (vol, n) in &need {
        match sys::free_space(&cfg.target_path(st, &format!("{vol}\\"))) {
            None => push(Level::Bloquant, format!("Le disque {vol} de la cible est introuvable"), vec!["Créez-le, ou choisissez une autre destination.".into()]),
            Some((free, _)) if short(free, *n) => push(Level::Bloquant, format!("Place insuffisante sur {vol} de la cible"), vec![format!("Il faut {} et il reste {}.", crate::engine::report::human_bytes(n + n / 20), crate::engine::report::human_bytes(free))]),
            _ => {}
        }
    }
    if !cfg.renames.is_empty() {
        let mut l: Vec<String> = cfg.renames.iter().map(|r| format!("{} ira dans {}", r.from, r.to)).collect();
        l.push("Pour ne rien mélanger, la lettre du disque est ajoutée au nom du dossier. Les partages gardent leur nom : les utilisateurs ne voient pas de différence.".into());
        push(Level::AVoir, format!("{} dossier(s) de même nom sur plusieurs disques : rangés séparément", cfg.renames.len()), l);
    }
    let mut l = pass::inherit(cfg, st, &live);
    if !l.is_empty() {
        let n = l.len();
        l.push("Chaque fichier garde exactement ses droits actuels. À savoir pour plus tard : si vous modifiez un jour les droits de ce dossier commun dans Windows, il transmettra les siens à tout ce qu'il contient.".into());
        push(Level::Info, format!("{n} dossier(s) réunis ont des droits hérités différents"), l);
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
        push(Level::Info, format!("{} partage(s) de même nom existent déjà sur la cible", clash.len()), clash);
    }
    let own = sys::machine_sid(&sh);
    accounts(cfg, st, &inv.local, &live, &mut push)?;
    // Membres des groupes intégrés : mêmes groupes partout, mais membres propres à chaque serveur.
    if let (Ok(a), Ok(b)) = (sys::group_members(&sh), sys::group_members(&th)) {
        let mut l = vec![];
        for (gn, gs, ms) in &a {
            let here = b.iter().find(|x| x.1 == *gs);
            for (ms_sid, mn) in ms {
                let is_local = own.as_ref().is_some_and(|o| ms_sid.starts_with(&format!("{o}-")));
                if !is_local && !points::is_service(ms_sid) && !here.is_some_and(|h| h.2.iter().any(|x| x.0 == *ms_sid)) {
                    l.push(format!("{mn} est membre de « {gn} » sur la source, pas sur la cible"));
                }
            }
        }
        if l.is_empty() {
            push(Level::Ok, "Les groupes intégrés ont les mêmes membres du domaine sur les deux serveurs".into(), vec![]);
        } else {
            push(Level::Info, format!("{} membre(s) de groupes intégrés absent(s) de la cible", l.len()), l);
        }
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
    inv.points.extend(pts);
    Ok(())
}

/// Comptes locaux de la source qui ont des droits : à recréer sur la cible, déjà retrouvés, ou sans objet.
fn accounts(cfg: &Config, st: &State, local: &[String], live: &[Share], push: &mut impl FnMut(Level, String, Vec<String>)) -> Result<(), String> {
    let read = |h: String, n: &str| sys::local_accounts(&h).map_err(|e| connect::why(&e, n));
    let (ours, theirs) = (read(cfg.source_host(st), &cfg.source)?, read(cfg.target_host(st), &cfg.target)?);
    let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    let bare = |l: &str| l.split(" · ").next().unwrap_or("").rsplit('\\').next().unwrap_or("").to_string();
    let mut all = local.to_vec();
    // Un compte peut n'avoir de droits que sur un partage.
    for (name, sid) in &ours {
        let on: Vec<&str> = live.iter().filter(|s| sd::parse(&s.sd).and_then(|d| d.dacl).is_some_and(|d| d.iter().any(|a| a.sid == *sid))).map(|s| s.name.as_str()).collect();
        if !on.is_empty() && !all.iter().any(|l| same(&bare(l), name)) {
            all.push(format!("{name} · droits de {} partage(s) : {}", on.len(), on.join(", ")));
        }
    }
    let (mut missing, mut found, mut other) = (vec![], vec![], vec![]);
    for l in all {
        let n = bare(&l);
        if !ours.iter().any(|x| same(&x.0, &n)) {
            other.push(l);
        } else if theirs.iter().any(|x| same(&x.0, &n)) {
            found.push(l);
        } else {
            missing.push(l);
        }
    }
    if missing.is_empty() && found.is_empty() && other.is_empty() {
        push(Level::Ok, "Aucun compte local de la source dans les droits".into(), vec![]);
    }
    for (level, text, l) in [
        (Level::AVoir, "à recréer sur la cible, s'ils servent encore", missing),
        (Level::Info, "retrouvé(s) sur la cible", found),
        (Level::Info, "intégrés à Windows ou déjà supprimés", other),
    ] {
        if !l.is_empty() {
            push(level, format!("{} compte(s) local(aux) de la source {text}", l.len()), l);
        }
    }
    Ok(())
}
