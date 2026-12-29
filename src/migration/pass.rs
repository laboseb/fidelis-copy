//! Passe de copie : met la cible à l'image de la source (contenu, droits, dates, flux, suppressions, partages).
use super::report::{Journal, Line};
use super::sys::{self, Entry, Meta};
use super::*;
use crate::engine::copy::read_full_aligned;
use crate::engine::fsutil::{display, AlignedBuf};
use crate::engine::HashAlgo;
use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    Test,
    Complete,
    Nuit,
    Finale,
}
impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Test => "Copie de test",
            Kind::Complete => "Copie complète",
            Kind::Nuit => "Passe de rattrapage",
            Kind::Finale => "Dernière passe",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PassResult {
    pub kind: Kind,
    pub started: String,
    pub seconds: u64,
    pub copied: u64,
    pub bytes: u64,
    /// Droits, dates ou attributs remis à l'identique sans recopier le contenu.
    pub fixed: u64,
    pub same: u64,
    /// Parmi eux, fichiers inchangés depuis le dernier contrôle complet : leurs droits n'ont pas été relus.
    pub skipped: u64,
    pub deleted: u64,
    pub shares: u64,
    /// Fichiers ouverts ou modifiés pendant la copie, à reprendre à la passe suivante.
    pub busy: Vec<String>,
    pub errors: Vec<String>,
    pub links: Vec<String>,
    /// L'audit n'a pas pu être lu partout.
    pub no_audit: bool,
    pub cancelled: bool,
    pub report: PathBuf,
}
impl PassResult {
    pub fn clean(&self) -> bool {
        !self.cancelled && self.errors.is_empty() && self.busy.is_empty()
    }
    pub fn summary(&self) -> String {
        let mut s = format!("{} : {} copié(s), {} mis à jour (droits ou dates), {} déjà identique(s){}, {} supprimé(s) sur la cible, {} partage(s)", self.kind.label(), self.copied, self.fixed, self.same, if self.skipped > 0 { format!(" dont {} sans aucun changement depuis le dernier contrôle", self.skipped) } else { String::new() }, self.deleted, self.shares);
        if !self.busy.is_empty() {
            s.push_str(&format!(", {} ouvert(s) à reprendre", self.busy.len()));
        }
        s.push_str(&format!(", {} erreur(s)", self.errors.len()));
        if self.cancelled {
            s.push_str(" · arrêtée avant la fin");
        }
        s
    }
}

struct Job {
    src: PathBuf,
    dst: PathBuf,
    e: Entry,
    old: Option<Entry>,
    /// À recopier même si taille et date sont identiques.
    force: bool,
    vol: String,
}

#[derive(Default)]
struct Acc {
    r: PassResult,
}

const RIGHTS_BAD: &str = "DIFFÉRENTS de la source";
/// Droits relus sur la cible après l'écriture, et comparés à ceux de la source.
fn check_rights(p: &Path, m: &Meta) -> io::Result<bool> {
    Ok(same_sd(m, &sys::read_meta(p)?))
}
fn rights_text(ok: bool, sacl: bool) -> &'static str {
    match (ok, sacl || cfg!(not(windows))) {
        (false, _) => RIGHTS_BAD,
        (_, true) => "repris et vérifiés",
        _ => "repris et vérifiés, audit non lisible",
    }
}

/// Nom provisoire court : il ne dépasse jamais la limite de 255 caractères d'un nom de fichier.
const TMP: &str = "~fidelis-";

fn long(p: &Path, e: &io::Error) -> String {
    format!("{} : {e}", display(p))
}
fn busy_err(e: &io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(32) | Some(33))
}
pub(super) fn key(n: &std::ffi::OsStr) -> String {
    n.to_string_lossy().to_lowercase()
}
/// Même contenu d'après la taille et la date exacte.
pub(super) fn same_data(a: &Entry, b: &Entry) -> bool {
    a.size == b.size && a.modified == b.modified
}
fn same_dates(a: &Entry, b: &Entry) -> bool {
    a.created == b.created && a.modified == b.modified && (a.attrs ^ b.attrs) & sys::ATTR_KEEP == 0
}
pub(super) fn same_sd(a: &Meta, b: &Meta) -> bool {
    match (sd::parse(&a.sd), sd::parse(&b.sd)) {
        (Some(x), Some(y)) => sd::diff(&x, &y, a.sacl && b.sacl, &|s| s.to_string()).is_empty(),
        _ => a.sd == b.sd,
    }
}

fn copy_stream(src: &Path, dst: &Path, prog: &Prog, buf: &mut AlignedBuf, count: bool) -> io::Result<(String, u64)> {
    let mut f = sys::open_read(src)?;
    let mut o = sys::create(dst)?;
    let mut h = HashAlgo::Sha256.hasher();
    let mut n = 0u64;
    loop {
        if !prog.go() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "arrêt demandé"));
        }
        let k = f.read(buf.as_mut())?;
        if k == 0 {
            break;
        }
        h.update(&buf.as_ref()[..k]);
        o.write_all(&buf.as_ref()[..k])?;
        n += k as u64;
        if count {
            prog.done_bytes.fetch_add(k as u64, Relaxed);
        }
        prog.throttle(k);
    }
    o.sync_all()?;
    Ok((h.finish_hex(), n))
}

/// Empreinte relue sur le disque, sans le cache de Windows.
pub(super) fn hash(p: &Path, prog: &Prog, buf: &mut AlignedBuf, limit: bool) -> io::Result<String> {
    let mut f = sys::open_uncached(p)?;
    let mut h = HashAlgo::Sha256.hasher();
    loop {
        if !prog.go() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "arrêt demandé"));
        }
        let k = read_full_aligned(&mut f, buf.as_mut())?;
        h.update(&buf.as_ref()[..k]);
        if limit {
            prog.throttle(k);
        }
        if k < buf.as_ref().len() {
            return Ok(h.finish_hex());
        }
    }
}

enum Done {
    Copied(String),
    Fixed,
    Same,
    /// Contenu copié, mais la source a changé pendant la lecture.
    Moving(String),
}

/// Résultat, audit lisible, droits relus identiques.
fn one(j: &Job, tmp_no: usize, ids: &sd::SidMap, prog: &Prog, buf: &mut AlignedBuf) -> io::Result<(Done, bool, bool)> {
    let mut m = sys::read_meta(&j.src)?;
    ids.apply(&mut m.sd);
    if let Some(old) = j.old.as_ref().filter(|_| !j.force) {
        if same_data(&j.e, old) {
            let d = sys::read_meta(&j.dst)?;
            if d.streams == m.streams {
                if same_dates(&j.e, old) && same_sd(&m, &d) {
                    return Ok((Done::Same, m.sacl, true));
                }
                sys::write_meta(&j.dst, Some(&m), Some(&j.e))?;
                return Ok((Done::Fixed, m.sacl, check_rights(&j.dst, &m)?));
            }
        }
    }
    let tmp = j.dst.with_file_name(format!("{TMP}{}-{tmp_no}.tmp", std::process::id()));
    let r = (|| {
        let mut last = Err(io::Error::other("copie impossible"));
        // Une source modifiée pendant la lecture est relue deux fois avant d'être laissée à la passe suivante.
        for _ in 0..3 {
            let start = sys::stat(&j.src)?;
            let (h, n) = copy_stream(&j.src, &tmp, prog, buf, true)?;
            for (name, _) in &m.streams {
                let (s, d) = (sys::stream_path(&j.src, name), sys::stream_path(&tmp, name));
                let (a, _) = copy_stream(&s, &d, prog, buf, false)?;
                if hash(&d, prog, buf, false)? != a {
                    return Err(io::Error::other(format!("le flux {name} relu est différent de l'original")));
                }
            }
            if hash(&tmp, prog, buf, false)? != h {
                return Err(io::Error::other("le fichier relu est différent de l'original"));
            }
            let end = sys::stat(&j.src)?;
            let mut e = start.clone();
            e.name = j.e.name.clone();
            let stable = same_data(&start, &end) && n == start.size;
            if !stable {
                prog.done_bytes.fetch_sub(n, Relaxed);
                // Date volontairement ancienne : la passe suivante reprendra ce fichier.
                e.modified = e.created.max(1) - 1;
            }
            last = Ok((h, e, stable));
            if stable {
                break;
            }
        }
        let (h, e, stable) = last?;
        // Droits et dates avant la mise en place : le fichier n'apparaît jamais avec des droits trop larges.
        sys::write_meta(&tmp, Some(&m), Some(&e))?;
        sys::replace(&tmp, &j.dst)?;
        Ok((if stable { Done::Copied(h) } else { Done::Moving(h) }, check_rights(&j.dst, &m)?))
    })();
    if r.is_err() {
        let _ = sys::delete(&tmp, false);
    }
    r.map(|(d, ok)| (d, m.sacl, ok))
}

fn delete_tree(p: &Path, e: &Entry, n: &mut u64) -> io::Result<()> {
    if e.is_dir() && !e.link {
        for c in sys::list_dir(p)? {
            delete_tree(&p.join(&c.name), &c, n)?;
        }
    }
    sys::delete(p, e.is_dir())?;
    *n += 1;
    Ok(())
}

/// Premier élément de la cible qui n'a pas été créé par cette migration.
fn foreign(cfg: &Config, st: &State, local: &str) -> io::Result<Option<String>> {
    let low = local.trim_end_matches('\\').to_lowercase();
    if st.owned.iter().any(|o| under(&low, o)) {
        return Ok(None);
    }
    let p = cfg.target_path(st, local);
    let list = match sys::list_dir(&p) {
        Ok(l) => l,
        Err(e) if gone(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    for e in list {
        let n = e.name.to_string_lossy();
        let c = format!("{}\\{n}", local.trim_end_matches('\\'));
        if (local.len() <= 3 && system_entry(&n)) || protected(&p.join(&e.name)) {
            continue;
        }
        if e.is_dir() && st.owned.iter().any(|o| under(o, &c)) {
            if let Some(f) = foreign(cfg, st, &c)? {
                return Ok(Some(f));
            }
        } else {
            return Ok(Some(c));
        }
    }
    Ok(None)
}

/// Vérifie qu'aucun dossier de la cible n'appartient à quelqu'un d'autre. Renvoie les conflits.
pub fn conflicts(cfg: &Config, st: &State, shares: &[Share]) -> Vec<String> {
    let mut v = vec![];
    for r in plan(cfg, shares) {
        match foreign(cfg, st, &r.dst_local) {
            Ok(None) => {}
            Ok(Some(f)) => v.push(f),
            Err(e) => v.push(format!("{} : {e}", r.dst_local)),
        }
    }
    v
}

/// Dossiers au-dessus d'un partage, du disque vers le partage : leurs droits comptent pour l'héritage.
fn chain(local: &str) -> Vec<String> {
    let t = local.trim_end_matches('\\');
    let mut out = vec![format!("{}\\", &t[..2])];
    let mut cur = t[..2].to_string();
    for part in t[2..].split('\\').filter(|p| !p.is_empty()) {
        cur = format!("{cur}\\{part}");
        out.push(cur.clone());
    }
    out
}

/// Dossiers réunis sur la cible alors qu'ils ne transmettent pas les mêmes droits sur la source.
pub fn inherit(cfg: &Config, st: &State, shares: &[Share]) -> Vec<String> {
    if cfg.entry.is_empty() {
        return vec![];
    }
    let read = |p: PathBuf| sys::read_meta(&p).ok().and_then(|m| sd::parse(&m.sd)).map(|s| s.passes_on());
    let entry = cfg.entry.trim_end_matches('\\').to_lowercase();
    let mut first: HashMap<String, (String, Option<Vec<(u8, u8, u32, String)>>)> = HashMap::new();
    if let Some(r) = read(cfg.target_path(st, &cfg.entry)) {
        first.insert(entry, (format!("{} (déjà présent)", cfg.entry), Some(r)));
    }
    let (mut seen, mut out) = (HashSet::new(), vec![]);
    for r in plan(cfg, shares) {
        let c = chain(&r.src_local);
        for s in &c[..c.len() - 1] {
            let Some(d) = cfg.map(s) else { continue };
            if !seen.insert(s.to_lowercase()) {
                continue;
            }
            let mine = read(cfg.source_path(st, s));
            let (who, theirs) = first.entry(d.trim_end_matches('\\').to_lowercase()).or_insert_with(|| (s.clone(), mine.clone()));
            if who != s && *theirs != mine {
                out.push(format!("{s} est réuni avec {who} dans {d}"));
            }
        }
    }
    out
}

struct Ctx<'a> {
    prog: &'a Prog,
    acc: &'a Mutex<Acc>,
    log: &'a Journal,
    /// Dossiers de la cible ; vrai si leurs dates sont à remettre de toute façon.
    dirs: &'a Mutex<Vec<(PathBuf, Entry, bool)>>,
    /// Dossiers où un élément a été ajouté, remplacé ou supprimé : Windows en a changé la date.
    touched: &'a Mutex<HashSet<PathBuf>>,
    mark: Option<&'a Mark>,
    ids: &'a sd::SidMap,
    st: &'a State,
}

struct Folder {
    src: PathBuf,
    dst: PathBuf,
    vol: String,
    /// Racine d'un disque, où Windows garde ses propres dossiers.
    disk: bool,
    /// Dossier de départ.
    top: bool,
}

/// Parcourt les dossiers : crée les sous-dossiers avec leurs droits, supprime ce qui n'existe plus, distribue les fichiers.
fn walk(c: &Ctx, threads: usize, first: Vec<Folder>, tx: &crossbeam_channel::Sender<Job>) {
    crawl(threads, first, c.prog, |Folder { src: sd, dst: dd, vol, disk, top }, subs| {
        let err = |m: String| {
            c.prog.errors.fetch_add(1, Relaxed);
            c.acc.lock().unwrap().r.errors.push(m);
        };
        let mut list = match sys::list_dir(&sd) {
            Ok(l) => l,
            Err(e) => {
                // Sans la liste de la source, on ne supprime rien sur la cible.
                err(long(&sd, &e));
                return;
            }
        };
        let old = match sys::list_dir(&dd) {
            Ok(l) => l,
            Err(e) => {
                err(long(&dd, &e));
                return;
            }
        };
        if top {
            list.retain(|e| !(disk && system_entry(&e.name.to_string_lossy())));
            let own = old.iter().filter(|e| !(disk && system_entry(&e.name.to_string_lossy())) && !protected(&dd.join(&e.name))).count();
            if list.is_empty() && own > 0 {
                err(format!("{} est vide sur la source alors que la cible contient {own} élément(s) : rien n'a été supprimé, vérifiez le disque de la source.", display(&sd)));
                return;
            }
        }
        let mut have: HashMap<String, Entry> = old.into_iter().map(|e| (key(&e.name), e)).collect();
        list.sort_by_key(|e| key(&e.name));
        let mut files = vec![];
        let (mut skipped, mut bytes, mut touched) = (0u64, 0u64, false);
        for e in list {
            let (s, d) = (sd.join(&e.name), dd.join(&e.name));
            let k = key(&e.name);
            if e.link {
                c.acc.lock().unwrap().r.links.push(display(&s));
                have.remove(&k);
                continue;
            }
            let mut prev = have.remove(&k);
            // Un fichier a remplacé un dossier de même nom, ou l'inverse.
            if let Some(p) = prev.take_if(|p| p.is_dir() != e.is_dir() || p.link) {
                let mut n = 0;
                if let Err(x) = delete_tree(&d, &p, &mut n) {
                    err(long(&d, &x));
                    continue;
                }
                c.acc.lock().unwrap().r.deleted += n;
                touched = true;
            }
            let known = prev.as_ref().is_some_and(|p| c.mark.is_some_and(|m| m.unchanged(&e, p))) && !c.st.must_redo(&s);
            if e.is_dir() {
                if known {
                    c.dirs.lock().unwrap().push((d.clone(), e, false));
                    subs.push(Folder { src: s, dst: d, vol: vol.clone(), disk: false, top: false });
                    continue;
                }
                touched |= prev.is_none();
                match make_dir(&s, &d, prev.as_ref(), c.ids) {
                    Ok(m) => {
                        c.log.dir(&s, &d, &m);
                        let mut a = c.acc.lock().unwrap();
                        a.r.fixed += (m.what == Made::Fixed) as u64;
                        a.r.no_audit |= !m.sacl;
                        if !m.rights {
                            drop(a);
                            err(format!("{} : les droits relus sur ce dossier sont différents de la source", display(&d)));
                        }
                    }
                    Err(x) => {
                        err(long(&s, &x));
                        continue;
                    }
                }
                c.dirs.lock().unwrap().push((d.clone(), e, true));
                subs.push(Folder { src: s, dst: d, vol: vol.clone(), disk: false, top: false });
            } else if known {
                skipped += 1;
                bytes += e.size;
            } else {
                files.push(Job { force: c.st.must_redo(&s), src: s, dst: d, e, old: prev, vol: vol.clone() });
            }
        }
        // Ce qui reste n'existe plus sur la source.
        for (_, e) in have {
            let p = dd.join(&e.name);
            if (top && disk && system_entry(&e.name.to_string_lossy())) || protected(&p) {
                continue;
            }
            let mut n = 0;
            touched = true;
            let r = delete_tree(&p, &e, &mut n);
            let tmp = e.name.to_string_lossy().starts_with(TMP);
            if !tmp {
                c.acc.lock().unwrap().r.deleted += n;
                if r.is_ok() {
                    let detail = if n > 1 { format!("absent de la source, avec les {} éléments qu'il contenait", n - 1) } else { "absent de la source".into() };
                    c.log.add(Line { code: "SUPPR", dst: display(&p), size: e.size, detail, ..Default::default() });
                }
            }
            if let Err(x) = r {
                err(long(&p, &x));
            }
        }
        if skipped > 0 {
            c.prog.files.fetch_add(skipped, Relaxed);
            c.prog.done_bytes.fetch_add(bytes, Relaxed);
            c.prog.add_volume(&vol, bytes);
            c.prog.set_current(display(&sd));
            let mut a = c.acc.lock().unwrap();
            a.r.same += skipped;
            a.r.skipped += skipped;
        }
        if touched {
            c.touched.lock().unwrap().insert(dd);
        }
        for f in files {
            if tx.send(f).is_err() {
                return;
            }
        }
    });
}

#[derive(Clone, Copy, PartialEq)]
enum Made {
    New,
    Fixed,
    Same,
}
struct Dir {
    what: Made,
    /// Audit lisible.
    sacl: bool,
    /// Droits relus identiques à la source.
    rights: bool,
}
impl Journal {
    fn dir(&self, src: &Path, dst: &Path, d: &Dir) {
        if d.what != Made::Same {
            let detail = if d.what == Made::New { "" } else { "droits mis à jour" }.to_string();
            self.add(Line { code: "DOSSIER", src: display(src), dst: display(dst), rights: rights_text(d.rights, d.sacl), detail, ..Default::default() });
        }
    }
}

/// Crée le dossier s'il manque, lui donne les droits de la source, puis les relit.
fn make_dir(src: &Path, dst: &Path, prev: Option<&Entry>, ids: &sd::SidMap) -> io::Result<Dir> {
    let mut m = sys::read_meta(src)?;
    ids.apply(&mut m.sd);
    if prev.is_none() {
        match sys::make_dir(dst) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            r => r?,
        }
    } else {
        let d = sys::read_meta(dst)?;
        if d.streams == m.streams && same_sd(&m, &d) {
            return Ok(Dir { what: Made::Same, sacl: m.sacl, rights: true });
        }
    }
    for (name, _) in &m.streams {
        let (mut a, mut b) = (sys::open_read(&sys::stream_path(src, name))?, sys::create(&sys::stream_path(dst, name))?);
        io::copy(&mut a, &mut b)?;
    }
    sys::write_meta(dst, Some(&m), None)?;
    Ok(Dir { what: if prev.is_some() { Made::Fixed } else { Made::New }, sacl: m.sacl, rights: check_rights(dst, &m)? })
}

/// Partage tel qu'il doit être sur la cible.
pub(super) fn wanted(cfg: &Config, s: &Share, ids: &sd::SidMap) -> Option<Share> {
    let mut sd = s.sd.clone();
    ids.apply(&mut sd);
    Some(Share { sd, name: format!("{}{}", s.name, cfg.share_suffix), path: cfg.map(&s.path)?, ..s.clone() })
}
pub(super) fn same_share(a: &Share, b: &Share) -> bool {
    let sd_same = match (sd::parse(&a.sd), sd::parse(&b.sd)) {
        (Some(x), Some(y)) => x.dacl == y.dacl,
        // Sans descripteur sur la source, Windows applique son droit par défaut des deux côtés.
        (None, _) => true,
        _ => false,
    };
    sd_same && a.path.trim_end_matches('\\').eq_ignore_ascii_case(b.path.trim_end_matches('\\')) && a.remark == b.remark && a.max_uses == b.max_uses && a.flags == b.flags
}

pub fn run(cfg: &Config, st: &mut State, shares: &[Share], kind: Kind, prog: &Prog) -> Result<PassResult, String> {
    cfg.validate()?;
    if shares.is_empty() {
        return Err("Aucun partage à copier.".into());
    }
    let missing = sys::enable_privileges();
    if !missing.is_empty() {
        return Err(format!("Relancez Fidelis en administrateur : Windows refuse {}.", missing.join(", ")));
    }
    let host_ok = |h: &str, what: &str, name: &str| if cfg.test_roots.is_some() { Ok(()) } else { sys::shares(h).map(|_| ()).map_err(|e| format!("Le serveur {what} {name} ne répond pas ou refuse votre compte : {e}")) };
    host_ok(&cfg.source_host(st), "source", &cfg.source)?;
    host_ok(&cfg.target_host(st), "cible", &cfg.target)?;
    check_overlap(cfg, shares)?;
    let c = conflicts(cfg, st, shares);
    if !c.is_empty() {
        return Err(format!("Rien n'a été copié : la cible contient déjà des éléments que Fidelis n'a pas créés, par exemple {}. Déplacez-les ou choisissez une autre destination pour ce disque.", c[0]));
    }
    let ids = matching(cfg, st)?;
    let scope = Mark::scope(cfg, shares);
    if kind == Kind::Finale && st.mark.as_ref().is_some_and(|m| m.scope == scope && m.ids != ids.key()) {
        return Err("Un compte local a été créé ou supprimé sur l'un des serveurs depuis le dernier rattrapage : tous les droits seraient à relire pendant la coupure. Faites d'abord un rattrapage, accès ouverts.".into());
    }
    let t0 = Instant::now();
    let started = chrono::Local::now();
    let roots = plan(cfg, shares);
    let acc = Mutex::new(Acc { r: PassResult { kind, started: started.format("%d/%m/%Y %H:%M:%S").to_string(), ..Default::default() } });
    let log = Journal::new(cfg, &started, kind, shares)?;
    let dirs: Mutex<Vec<(PathBuf, Entry, bool)>> = Mutex::new(vec![]);
    let touched: Mutex<HashSet<PathBuf>> = Mutex::new(HashSet::new());
    // La copie de test et la copie complète contrôlent tout ; les suivantes, ce qui a changé depuis.
    let mark = st.mark.clone().filter(|m| m.scope == scope && m.ids == ids.key() && matches!(kind, Kind::Nuit | Kind::Finale));
    // Horloge de la source avant toute lecture : un fichier changé pendant la passe sera revu à la suivante.
    let begin = sys::clock(&cfg.source_host(st));
    match &mark {
        Some(m) => log.note(&format!("Contrôle de ce qui a changé depuis le {}, droits compris. Le reste, daté par Windows comme inchangé sur les deux serveurs, est compté sans être rouvert.", m.date)),
        None => log.note("Contrôle complet : contenu, dates et droits de chaque élément"),
    }
    if !ids.list.is_empty() {
        log.note(&format!("Comptes locaux de la source, droits rattachés au compte du même nom sur la cible : {}", ids.list.iter().map(|x| x.2.as_str()).collect::<Vec<_>>().join(", ")));
    }
    prog.set_phase("Copie et vérification");

    // 1. Dossiers parents et dossiers partagés, avec leurs droits.
    let mut ready = vec![];
    // Un dossier commun à plusieurs disques reçoit les droits du premier, une seule fois.
    let mut parents: HashSet<String> = HashSet::new();
    let entry = cfg.entry.trim_end_matches('\\').to_lowercase();
    for r in &roots {
        let res = (|| -> io::Result<()> {
            let (srcs, base) = (chain(&r.src_local), cfg.map(&r.src_local[..2]).unwrap_or_default());
            // Dossiers de la cible au-dessus de la correspondance de disque (« E:\Disques » de « E:\Disques\F »).
            for d in chain(&base).iter().rev().skip(1).rev() {
                let p = cfg.target_path(st, d);
                if d.len() > 3 && sys::stat(&p).is_err() {
                    sys::make_dir(&p)?;
                }
            }
            for s in &srcs {
                let d = cfg.map(s).ok_or_else(|| io::Error::other("disque sans destination"))?;
                let (sp, dp) = (cfg.source_path(st, s), cfg.target_path(st, &d));
                let (low, last) = (d.trim_end_matches('\\').to_lowercase(), Some(s) == srcs.last());
                // Un dossier d'entrée déjà présent garde ses droits : il peut contenir autre chose.
                if !last && (!parents.insert(low.clone()) || (low == entry && sys::stat(&dp).is_ok())) {
                    continue;
                }
                let e = sys::stat(&sp)?;
                let prev = match sys::stat(&dp) {
                    Ok(e) => Some(e),
                    Err(x) if gone(&x) => None,
                    Err(x) => return Err(x),
                };
                let m = make_dir(&sp, &dp, prev.as_ref(), &ids)?;
                log.dir(&sp, &dp, &m);
                if !m.rights {
                    prog.errors.fetch_add(1, Relaxed);
                    acc.lock().unwrap().r.errors.push(format!("{d} : les droits relus sur ce dossier sont différents de la source"));
                }
                if d.len() > 3 {
                    dirs.lock().unwrap().push((dp, e, true));
                }
                // Retenu avant toute copie : une passe interrompue pourra reprendre.
                if last && !st.owned.contains(&low) {
                    st.owned.push(low);
                }
            }
            Ok(())
        })();
        match res {
            Ok(()) => ready.push(r),
            Err(e) => {
                prog.errors.fetch_add(1, Relaxed);
                acc.lock().unwrap().r.errors.push(format!("{} : {e}", r.src_local));
            }
        }
    }
    save_state(st)?;

    // 2. Fichiers : des fils parcourent les dossiers, d'autres copient. Accès coupés, le serveur est tout à nous.
    let threads = match kind {
        Kind::Test => 8,
        Kind::Complete | Kind::Nuit => 16,
        Kind::Finale => 32,
    };
    let (tx, rx) = crossbeam_channel::bounded::<Job>(2000);
    std::thread::scope(|s| {
        for n in 0..threads {
            let (rx, acc, log, touched, ids) = (rx.clone(), &acc, &log, &touched, &ids);
            s.spawn(move || {
                let mut buf = AlignedBuf::new(2 << 20);
                for j in rx {
                    if !prog.go() {
                        continue;
                    }
                    prog.set_current(display(&j.src));
                    let r = one(&j, n, ids, prog, &mut buf);
                    let copied = matches!(r, Ok((Done::Copied(_) | Done::Moving(_), ..)));
                    if !copied {
                        prog.done_bytes.fetch_add(j.e.size, Relaxed);
                    }
                    if !matches!(r, Ok((Done::Same | Done::Fixed, ..))) {
                        touched.lock().unwrap().insert(j.dst.parent().unwrap_or(&j.dst).to_path_buf());
                    }
                    prog.add_volume(&j.vol, j.e.size);
                    prog.files.fetch_add(1, Relaxed);
                    let p = display(&j.src);
                    let mut l = Line { src: p.clone(), dst: display(&j.dst), size: j.e.size, ..Default::default() };
                    let mut a = acc.lock().unwrap();
                    match r {
                        Ok((d, sacl, rights)) => {
                            a.r.no_audit |= !sacl;
                            l.rights = rights_text(rights, sacl);
                            match d {
                                Done::Same => a.r.same += 1,
                                Done::Fixed => {
                                    a.r.fixed += 1;
                                    (l.code, l.detail) = ("DROITS", "contenu déjà identique, droits ou dates mis à jour".into());
                                }
                                Done::Copied(h) => {
                                    a.r.copied += 1;
                                    a.r.bytes += j.e.size;
                                    (l.code, l.hash) = ("OK", h);
                                }
                                Done::Moving(h) => {
                                    a.r.busy.push(p.clone());
                                    (l.code, l.hash, l.detail) = ("REPRISE", h, "modifié pendant la copie, à reprendre".into());
                                }
                            }
                            if !rights {
                                prog.errors.fetch_add(1, Relaxed);
                                a.r.errors.push(format!("{} : les droits relus sur ce fichier sont différents de la source", l.dst));
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted && prog.stopped() => {}
                        Err(e) if busy_err(&e) => {
                            a.r.busy.push(p);
                            (l.code, l.detail) = ("REPRISE", "ouvert et verrouillé, à reprendre".into());
                        }
                        // Supprimé de la source depuis la lecture du dossier : la passe suivante le retirera de la cible.
                        Err(e) if gone(&e) && sys::stat(&j.src).is_err() => {
                            a.r.busy.push(p);
                            (l.code, l.detail) = ("REPRISE", "supprimé de la source pendant la copie".into());
                        }
                        Err(e) => {
                            prog.errors.fetch_add(1, Relaxed);
                            a.r.errors.push(format!("{p} : {e}"));
                            (l.code, l.detail) = ("ERREUR", e.to_string());
                        }
                    }
                    drop(a);
                    // Les fichiers déjà identiques sont seulement comptés : sinon, chaque nuit réécrirait tout le serveur dans le journal.
                    if !l.code.is_empty() {
                        log.add(l);
                    }
                }
            });
        }
        drop(rx);
        let c = Ctx { prog, acc: &acc, log: &log, dirs: &dirs, touched: &touched, mark: mark.as_ref(), ids: &ids, st };
        let first = ready.iter().map(|r| Folder { src: cfg.source_path(st, &r.src_local), dst: cfg.target_path(st, &r.dst_local), vol: letter(&r.src_local).unwrap_or_default(), disk: r.on_disk(), top: true }).collect();
        walk(&c, threads, first, &tx);
        drop(tx);
    });

    // 3. Dates des dossiers modifiés, à la fin : les copier plus tôt serait inutile, chaque ajout les change.
    let (dirs, touched) = (dirs.into_inner().unwrap(), touched.into_inner().unwrap());
    let todo: Vec<_> = dirs.iter().filter(|(p, _, all)| *all || touched.contains(p)).collect();
    std::thread::scope(|s| {
        for part in todo.chunks(todo.len().div_ceil(threads).max(1)) {
            let acc = &acc;
            s.spawn(move || {
                for (p, e, _) in part {
                    if let Err(x) = sys::write_meta(p, None, Some(e)) {
                        acc.lock().unwrap().r.errors.push(long(p, &x));
                    }
                }
            });
        }
    });
    let mut acc = acc.into_inner().unwrap();

    // 4. Partages, seulement ceux dont le dossier est prêt.
    if !prog.stopped() {
        prog.set_phase("Création des partages");
        let host = cfg.target_host(st);
        match sys::shares(&host) {
            Ok(have) => {
                let mut put = vec![];
                for s in shares {
                    if !ready.iter().any(|r| under(&s.path, &r.src_local)) {
                        continue;
                    }
                    let Some(w) = wanted(cfg, s, &ids) else { continue };
                    let cur = have.iter().find(|x| x.name.eq_ignore_ascii_case(&w.name));
                    if let Some(c) = cur {
                        if same_share(&w, c) {
                            continue;
                        }
                        // Un partage de même nom qui vise un dossier étranger à la migration sert jusqu'à la bascule,
                        // puis ouvre la nouvelle copie. L'ancien dossier et ses fichiers restent en place.
                        if !st.owned.iter().any(|o| under(&c.path, o)) {
                            if kind != Kind::Finale {
                                log.note(&format!("Partage {} : il existait déjà sur la cible et vise {}. Il ouvrira la nouvelle copie, {}, à la bascule.", c.name, c.path, w.path));
                                continue;
                            }
                            log.note(&format!("Partage {} : il visait {} sur la cible, il ouvre maintenant {}. L'ancien dossier reste en place.", c.name, c.path, w.path));
                        }
                    }
                    let done = sys::put_share(&host, &w);
                    // Refusé par Windows : l'ancien partage est remis.
                    if let (Err(_), Some(c)) = (&done, cur) {
                        if !sys::shares(&host).is_ok_and(|v| v.iter().any(|x| x.name.eq_ignore_ascii_case(&c.name))) {
                            let _ = sys::put_share(&host, c);
                        }
                    }
                    match done {
                        Ok(()) => {
                            acc.r.shares += 1;
                            put.push((s, w));
                        }
                        Err(e) => acc.r.errors.push(format!("Partage {} : {e}", w.name)),
                    }
                }
                // Relus sur la cible, comme les fichiers.
                let now = if put.is_empty() { vec![] } else { sys::shares(&host).unwrap_or_default() };
                for (s, w) in put {
                    let ok = now.iter().any(|x| x.name.eq_ignore_ascii_case(&w.name) && same_share(&w, x));
                    if !ok {
                        acc.r.errors.push(format!("Partage {} : relu sur la cible, il est différent de la source", w.name));
                    }
                    log.add(Line { code: "PARTAGE", src: format!("{} ({})", s.name, s.path), dst: format!("{} ({})", w.name, w.path), rights: if ok { "repris et vérifiés" } else { RIGHTS_BAD }, ..Default::default() });
                }
            }
            Err(e) => acc.r.errors.push(format!("Partages de la cible : {e}")),
        }
    }
    acc.r.cancelled = prog.stopped();
    // Nouveau repère, seulement après un contrôle entier et sans erreur. La dernière passe garde celui d'avant :
    // la comparaison qui la suit relit ainsi tout ce qu'elle a touché.
    match kind {
        Kind::Complete | Kind::Nuit => {
            let clocks = begin.and_then(|a| Ok((a, sys::clock(&cfg.target_host(st))?)));
            st.mark = match clocks {
                Ok((a, b)) if !acc.r.cancelled && acc.r.errors.is_empty() && acc.r.busy.len() < AGAIN => {
                    // Horloge à la seconde : la fin de la passe est comprise.
                    Some(Mark { scope, source: a, target: b + 10_000_000, date: started.format("%d/%m/%Y à %H:%M").to_string(), ids: ids.key() })
                }
                // Une passe arrêtée n'efface pas le repère précédent : il reste vrai. Une erreur, si.
                _ if acc.r.cancelled && acc.r.errors.is_empty() => mark,
                _ => None,
            };
        }
        Kind::Test | Kind::Finale => {}
    }
    if kind != Kind::Test && !acc.r.cancelled {
        // Après une erreur, on ne sait pas lesquels ont été corrigés : ils restent à revoir.
        if acc.r.errors.is_empty() {
            st.again.clear();
        }
        st.again.extend(acc.r.busy.iter().take(AGAIN).map(|p| p.to_lowercase()));
    }
    acc.r.seconds = t0.elapsed().as_secs();
    acc.r.report = log.finish(cfg, &mut acc.r)?;
    // Le résultat gardé en mémoire reste court ; le détail complet est dans le rapport.
    let full = acc.r.clone();
    let mut short = acc.r;
    for v in [&mut short.busy, &mut short.errors, &mut short.links] {
        v.truncate(200);
    }
    st.passes.push(short);
    let extra = st.passes.len().saturating_sub(60);
    // La première copie complète reste toujours dans l'historique.
    let mut k = 0;
    st.passes.retain(|p| {
        let drop = k < extra && p.kind != Kind::Complete;
        k += drop as usize;
        !drop
    });
    save_state(st)?;
    Ok(full)
}
