//! Passe de copie : met la cible à l'image de la source (contenu, droits, dates, flux, suppressions, partages).
use super::sys::{self, Entry, Meta};
use super::*;
use crate::engine::copy::read_full_aligned;
use crate::engine::fsutil::{display, AlignedBuf};
use crate::engine::HashAlgo;
use std::collections::HashMap;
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
pub struct PassResult {
    pub kind: Kind,
    pub started: String,
    pub seconds: u64,
    pub copied: u64,
    pub bytes: u64,
    /// Droits, dates ou attributs remis à l'identique sans recopier le contenu.
    pub fixed: u64,
    pub same: u64,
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
        let mut s = format!("{} : {} copié(s), {} mis à jour (droits ou dates), {} déjà identique(s), {} supprimé(s) sur la cible, {} partage(s)", self.kind.label(), self.copied, self.fixed, self.same, self.deleted, self.shares);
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
    vol: String,
}

#[derive(Default)]
struct Acc {
    r: PassResult,
    csv: Vec<(String, u64, String, &'static str)>,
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

fn one(j: &Job, tmp_no: usize, prog: &Prog, buf: &mut AlignedBuf) -> io::Result<(Done, bool)> {
    let m = sys::read_meta(&j.src)?;
    if let Some(old) = &j.old {
        if same_data(&j.e, old) {
            let d = sys::read_meta(&j.dst)?;
            if d.streams == m.streams {
                if same_dates(&j.e, old) && same_sd(&m, &d) {
                    return Ok((Done::Same, m.sacl));
                }
                sys::write_meta(&j.dst, Some(&m), Some(&j.e))?;
                return Ok((Done::Fixed, m.sacl));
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
        Ok(if stable { Done::Copied(h) } else { Done::Moving(h) })
    })();
    if r.is_err() {
        let _ = sys::delete(&tmp, false);
    }
    r.map(|d| (d, m.sacl))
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
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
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

struct Ctx<'a> {
    prog: &'a Prog,
    acc: &'a Mutex<Acc>,
    dirs: &'a Mutex<Vec<(PathBuf, Entry)>>,
}

/// Parcourt un dossier (`disk` : la racine d'un disque, où Windows garde ses propres dossiers) : crée les sous-dossiers avec leurs droits, supprime ce qui n'existe plus, distribue les fichiers.
fn walk(c: &Ctx, src: PathBuf, dst: PathBuf, vol: &str, disk: bool, tx: &crossbeam_channel::Sender<Job>) {
    let mut stack = vec![(src, dst, true)];
    while let Some((sd, dd, top)) = stack.pop() {
        if !c.prog.go() {
            return;
        }
        let err = |m: String| {
            c.prog.errors.fetch_add(1, Relaxed);
            c.acc.lock().unwrap().r.errors.push(m);
        };
        let mut list = match sys::list_dir(&sd) {
            Ok(l) => l,
            Err(e) => {
                // Sans la liste de la source, on ne supprime rien sur la cible.
                err(long(&sd, &e));
                continue;
            }
        };
        let old = match sys::list_dir(&dd) {
            Ok(l) => l,
            Err(e) => {
                err(long(&dd, &e));
                continue;
            }
        };
        if top {
            list.retain(|e| !(disk && system_entry(&e.name.to_string_lossy())));
            let own = old.iter().filter(|e| !(disk && system_entry(&e.name.to_string_lossy())) && !protected(&dd.join(&e.name))).count();
            if list.is_empty() && own > 0 {
                err(format!("{} est vide sur la source alors que la cible contient {own} élément(s) : rien n'a été supprimé, vérifiez le disque de la source.", display(&sd)));
                continue;
            }
        }
        let mut have: HashMap<String, Entry> = old.into_iter().map(|e| (key(&e.name), e)).collect();
        list.sort_by_key(|e| key(&e.name));
        let mut subs = vec![];
        let mut files = vec![];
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
            }
            if e.is_dir() {
                match make_dir(&s, &d, prev.as_ref()) {
                    Ok((fixed, sacl)) => {
                        let mut a = c.acc.lock().unwrap();
                        a.r.fixed += fixed as u64;
                        a.r.no_audit |= !sacl;
                    }
                    Err(x) => {
                        err(long(&s, &x));
                        continue;
                    }
                }
                c.dirs.lock().unwrap().push((d.clone(), e));
                subs.push((s, d, false));
            } else {
                files.push(Job { src: s, dst: d, e, old: prev, vol: vol.to_string() });
            }
        }
        // Ce qui reste n'existe plus sur la source.
        for (_, e) in have {
            let p = dd.join(&e.name);
            if (top && disk && system_entry(&e.name.to_string_lossy())) || protected(&p) {
                continue;
            }
            let mut n = 0;
            let r = delete_tree(&p, &e, &mut n);
            let tmp = e.name.to_string_lossy().starts_with(TMP);
            if !tmp {
                let mut a = c.acc.lock().unwrap();
                a.r.deleted += n;
                a.csv.push((display(&p), e.size, String::new(), "supprimé (absent de la source)"));
            }
            if let Err(x) = r {
                err(long(&p, &x));
            }
        }
        for f in files {
            if tx.send(f).is_err() {
                return;
            }
        }
        subs.reverse();
        stack.extend(subs);
    }
}

/// Crée le dossier s'il manque et lui donne les droits de la source. Vrai si les droits d'un dossier existant ont changé.
fn make_dir(src: &Path, dst: &Path, prev: Option<&Entry>) -> io::Result<(bool, bool)> {
    let m = sys::read_meta(src)?;
    if prev.is_none() {
        match sys::make_dir(dst) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            r => r?,
        }
    } else {
        let d = sys::read_meta(dst)?;
        if d.streams == m.streams && same_sd(&m, &d) {
            return Ok((false, m.sacl));
        }
    }
    for (name, _) in &m.streams {
        let (mut a, mut b) = (sys::open_read(&sys::stream_path(src, name))?, sys::create(&sys::stream_path(dst, name))?);
        io::copy(&mut a, &mut b)?;
    }
    sys::write_meta(dst, Some(&m), None)?;
    Ok((prev.is_some(), m.sacl))
}

/// Partage tel qu'il doit être sur la cible.
pub(super) fn wanted(cfg: &Config, s: &Share) -> Option<Share> {
    Some(Share { name: format!("{}{}", s.name, cfg.share_suffix), path: cfg.map(&s.path)?, ..s.clone() })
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
    let c = conflicts(cfg, st, shares);
    if !c.is_empty() {
        return Err(format!("Rien n'a été copié : la cible contient déjà des éléments que Fidelis n'a pas créés, par exemple {}. Déplacez-les ou choisissez une autre destination pour ce disque.", c[0]));
    }
    let t0 = Instant::now();
    let started = chrono::Local::now();
    let roots = plan(cfg, shares);
    let acc = Mutex::new(Acc { r: PassResult { kind, started: started.format("%d/%m/%Y %H:%M:%S").to_string(), ..Default::default() }, csv: vec![] });
    let dirs: Mutex<Vec<(PathBuf, Entry)>> = Mutex::new(vec![]);
    prog.set_phase("Copie et vérification");

    // 1. Dossiers parents et dossiers partagés, avec leurs droits.
    let mut ready = vec![];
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
                let e = sys::stat(&sp)?;
                let prev = match sys::stat(&dp) {
                    Ok(e) => Some(e),
                    Err(x) if x.kind() == io::ErrorKind::NotFound => None,
                    Err(x) => return Err(x),
                };
                make_dir(&sp, &dp, prev.as_ref())?;
                if d.len() > 3 {
                    dirs.lock().unwrap().push((dp, e));
                }
                let low = d.trim_end_matches('\\').to_lowercase();
                // Retenu avant toute copie : une passe interrompue pourra reprendre.
                if Some(s) == srcs.last() && !st.owned.contains(&low) {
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

    // 2. Fichiers : un fil parcourt, plusieurs copient.
    let threads = crate::engine::fsutil::cpu_cores().clamp(4, 8);
    let (tx, rx) = crossbeam_channel::bounded::<Job>(2000);
    std::thread::scope(|s| {
        for n in 0..threads {
            let (rx, acc) = (rx.clone(), &acc);
            s.spawn(move || {
                let mut buf = AlignedBuf::new(2 << 20);
                for j in rx {
                    if !prog.go() {
                        continue;
                    }
                    prog.set_current(display(&j.src));
                    let r = one(&j, n, prog, &mut buf);
                    let copied = matches!(r, Ok((Done::Copied(_) | Done::Moving(_), _)));
                    if !copied {
                        prog.done_bytes.fetch_add(j.e.size, Relaxed);
                    }
                    prog.add_volume(&j.vol, j.e.size);
                    prog.files.fetch_add(1, Relaxed);
                    let p = display(&j.src);
                    let mut a = acc.lock().unwrap();
                    match r {
                        Ok((d, sacl)) => {
                            a.r.no_audit |= !sacl;
                            match d {
                                Done::Same => a.r.same += 1,
                                Done::Fixed => {
                                    a.r.fixed += 1;
                                    a.csv.push((p, j.e.size, String::new(), "droits ou dates mis à jour"));
                                }
                                Done::Copied(h) => {
                                    a.r.copied += 1;
                                    a.r.bytes += j.e.size;
                                    a.csv.push((p, j.e.size, h, "copié et vérifié"));
                                }
                                Done::Moving(h) => {
                                    a.r.busy.push(p.clone());
                                    a.csv.push((p, j.e.size, h, "modifié pendant la copie, à reprendre"));
                                }
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted && prog.stopped() => {}
                        Err(e) if busy_err(&e) => {
                            a.r.busy.push(p.clone());
                            a.csv.push((p, j.e.size, String::new(), "ouvert et verrouillé, à reprendre"));
                        }
                        // Supprimé de la source depuis la lecture du dossier : la passe suivante le retirera de la cible.
                        Err(e) if e.kind() == io::ErrorKind::NotFound && sys::stat(&j.src).is_err() => a.r.busy.push(p),
                        Err(e) => {
                            prog.errors.fetch_add(1, Relaxed);
                            a.r.errors.push(format!("{p} : {e}"));
                            a.csv.push((p, j.e.size, String::new(), "erreur"));
                        }
                    }
                }
            });
        }
        drop(rx);
        let c = Ctx { prog, acc: &acc, dirs: &dirs };
        for r in &ready {
            let vol = letter(&r.src_local).unwrap_or_default();
            walk(&c, cfg.source_path(st, &r.src_local), cfg.target_path(st, &r.dst_local), &vol, r.on_disk(), &tx);
        }
        drop(tx);
    });

    // 3. Dates des dossiers, des plus profonds vers la racine (les copier plus tôt serait inutile : chaque ajout les change).
    let mut acc = acc.into_inner().unwrap();
    for (p, e) in dirs.into_inner().unwrap().iter().rev() {
        if let Err(x) = sys::write_meta(p, None, Some(e)) {
            acc.r.errors.push(long(p, &x));
        }
    }

    // 4. Partages, seulement ceux dont le dossier est prêt.
    if !prog.stopped() {
        prog.set_phase("Création des partages");
        let host = cfg.target_host(st);
        match sys::shares(&host) {
            Ok(have) => {
                for s in shares {
                    if !ready.iter().any(|r| under(&s.path, &r.src_local)) {
                        continue;
                    }
                    let Some(w) = wanted(cfg, s) else { continue };
                    let cur = have.iter().find(|x| x.name.eq_ignore_ascii_case(&w.name));
                    if let Some(c) = cur {
                        if same_share(&w, c) {
                            continue;
                        }
                        // Un partage de même nom qui vise un dossier étranger à la migration est laissé en place.
                        if !st.owned.iter().any(|o| under(&c.path, o)) {
                            acc.r.errors.push(format!("Le partage {} existe déjà sur la cible et vise {} : il n'a pas été modifié.", c.name, c.path));
                            continue;
                        }
                    }
                    match sys::put_share(&host, &w) {
                        Ok(()) => acc.r.shares += 1,
                        Err(e) => acc.r.errors.push(format!("Partage {} : {e}", w.name)),
                    }
                }
            }
            Err(e) => acc.r.errors.push(format!("Partages de la cible : {e}")),
        }
    }
    acc.r.cancelled = prog.stopped();
    acc.r.seconds = t0.elapsed().as_secs();
    acc.r.report = report::pass(cfg, &started, &acc.r, &acc.csv)?;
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
