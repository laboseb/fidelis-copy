//! Comparaison de la cible avec la source, sans rien modifier.
use super::pass::{hash, key, same_data, same_share, wanted};
use super::sys::{self, Entry};
use super::*;
use crate::engine::fsutil::{display, AlignedBuf};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum What {
    Contenu,
    Droits,
    Partage,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Diff {
    pub what: What,
    pub path: String,
    pub source: String,
    pub target: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ShareResult {
    pub name: String,
    pub files: u64,
    pub content: u64,
    pub rights: u64,
    pub share: u64,
}
impl ShareResult {
    pub fn ok(&self) -> bool {
        self.content + self.rights + self.share == 0
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Comparison {
    pub date: String,
    pub seconds: u64,
    /// Contenu relu octet par octet des deux côtés (sinon : taille et date exacte).
    pub deep: bool,
    pub files: u64,
    /// Parmi eux, fichiers présents des deux côtés et inchangés depuis le dernier contrôle complet : droits non relus.
    pub skipped: u64,
    pub shares: Vec<ShareResult>,
    pub total: u64,
    /// Les premiers écarts ; la liste complète est dans le rapport.
    pub diffs: Vec<Diff>,
    pub cancelled: bool,
    pub report: PathBuf,
    /// Partages de la cible qui ouvriront la nouvelle copie à la bascule : pas encore un écart.
    pub later: Vec<String>,
    /// Tous les éléments différents, à recopier (voir State::redo).
    #[serde(skip)]
    pub redo: Vec<String>,
}
impl Comparison {
    pub fn ok(&self) -> bool {
        !self.cancelled && self.total == 0
    }
}

struct Job {
    s: PathBuf,
    d: PathBuf,
    a: Entry,
    b: Entry,
    in_shares: Vec<usize>,
    deep: bool,
}

/// `deep` relit tout le contenu et tous les droits. Sinon, et si `mark` vaut pour ces partages, seuls les éléments
/// changés depuis ce repère sont rouverts ; les autres sont comparés par leur présence, leur taille et leurs dates.
pub fn run(cfg: &Config, st: &State, shares: &[Share], deep: bool, mark: Option<&Mark>, prog: &Prog) -> Result<Comparison, String> {
    cfg.validate()?;
    let missing = sys::enable_privileges();
    if !missing.is_empty() {
        return Err(format!("Relancez Fidelis en administrateur : Windows refuse {}.", missing.join(", ")));
    }
    check_overlap(cfg, shares)?;
    let ids = matching(cfg, st)?;
    let mark = mark.filter(|m| !deep && m.scope == Mark::scope(cfg, shares) && m.ids == ids.key());
    let t0 = Instant::now();
    let now = chrono::Local::now();
    prog.set_phase(if deep { "Comparaison du contenu et des droits" } else { "Comparaison des fichiers et des droits" });
    let host = cfg.target_host(st);
    let there = sys::shares(&host).map_err(|e| format!("Partages de la cible : {e}"))?;
    let source_now = sys::shares(&cfg.source_host(st)).map_err(|e| format!("Partages de la source : {e}"))?;
    let res: Mutex<Vec<ShareResult>> = Mutex::new(shares.iter().map(|s| ShareResult { name: s.name.clone(), ..Default::default() }).collect());
    let diffs: Mutex<Vec<Diff>> = Mutex::new(vec![]);
    let names: Mutex<HashMap<String, String>> = Mutex::new(HashMap::new());
    let src_host = cfg.source_host(st);
    let name = |sid: &str| {
        if let Some(n) = names.lock().unwrap().get(sid) {
            return n.clone();
        }
        let n = ids.name(sid).unwrap_or_else(|| sys::account(&src_host, sid).name);
        names.lock().unwrap().insert(sid.to_string(), n.clone());
        n
    };
    let add = |what: What, path: String, source: &str, target: &str, in_shares: &[usize]| {
        let mut r = res.lock().unwrap();
        for i in in_shares {
            match what {
                What::Contenu => r[*i].content += 1,
                What::Droits => r[*i].rights += 1,
                What::Partage => r[*i].share += 1,
            }
        }
        diffs.lock().unwrap().push(Diff { what, path, source: source.into(), target: target.into() });
    };
    // Droits, dates et attributs d'un élément présent des deux côtés.
    let meta = |s: &Path, d: &Path, a: &Entry, b: &Entry, w: &[usize]| {
        match (sys::read_meta(s), sys::read_meta(d)) {
            (Ok(mut x), Ok(y)) => {
                ids.apply(&mut x.sd);
                if x.streams != y.streams {
                    add(What::Contenu, display(s), &format!("{} flux secondaire(s)", x.streams.len()), "flux différents", w);
                }
                match (sd::parse(&x.sd), sd::parse(&y.sd)) {
                    (Some(p), Some(q)) => {
                        for (l, r) in sd::diff(&p, &q, x.sacl && y.sacl, &name) {
                            add(What::Droits, display(s), &l, &r, w);
                        }
                    }
                    _ => add(What::Droits, display(s), "droits illisibles", "", w),
                }
            }
            (Err(e), _) => add(What::Droits, display(s), &format!("illisible : {e}"), "", w),
            (_, Err(e)) => add(What::Droits, display(s), "", &format!("illisible : {e}"), w),
        }
        if (a.attrs ^ b.attrs) & sys::ATTR_KEEP != 0 || a.created != b.created {
            add(What::Contenu, display(s), "attributs ou date de création", "différents", w);
        }
    };
    let (files, skipped) = (AtomicU64::new(0), AtomicU64::new(0));
    let threads = if deep { 8 } else { 16 };
    let (tx, rx) = crossbeam_channel::bounded::<Job>(2000);
    std::thread::scope(|sc| {
        for _ in 0..threads {
            let (rx, meta, add, res, files) = (rx.clone(), &meta, &add, &res, &files);
            sc.spawn(move || {
                let mut buf = AlignedBuf::new(2 << 20);
                for j in rx {
                    if !prog.go() {
                        continue;
                    }
                    prog.set_current(display(&j.s));
                    files.fetch_add(1, Relaxed);
                    prog.files.fetch_add(1, Relaxed);
                    {
                        let mut r = res.lock().unwrap();
                        for i in &j.in_shares {
                            r[*i].files += 1;
                        }
                    }
                    if !same_data(&j.a, &j.b) {
                        let t = |e: &Entry| format!("{} octets", e.size);
                        let (l, r) = if j.a.size != j.b.size { (t(&j.a), t(&j.b)) } else { ("date de modification".into(), "différente".into()) };
                        add(What::Contenu, display(&j.s), &l, &r, &j.in_shares);
                    } else if j.deep {
                        match (hash(&j.s, prog, &mut buf, true), hash(&j.d, prog, &mut buf, false)) {
                            (Ok(x), Ok(y)) if x == y => {}
                            (Ok(x), Ok(y)) => add(What::Contenu, display(&j.s), &format!("SHA-256 {}…", &x[..12]), &format!("SHA-256 {}…", &y[..12]), &j.in_shares),
                            _ if prog.stopped() => continue,
                            (Err(e), _) => add(What::Contenu, display(&j.s), &format!("illisible : {e}"), "", &j.in_shares),
                            (_, Err(e)) => add(What::Contenu, display(&j.s), "", &format!("illisible : {e}"), &j.in_shares),
                        }
                    }
                    meta(&j.s, &j.d, &j.a, &j.b, &j.in_shares);
                    prog.done_bytes.fetch_add(j.a.size, Relaxed);
                }
            });
        }
        drop(rx);
        struct Folder {
            root: usize,
            local: String,
            s: PathBuf,
            d: PathBuf,
            /// Partages concernés.
            w: Vec<usize>,
            top: bool,
            /// Inchangé depuis le repère.
            known: bool,
        }
        let roots = plan(cfg, shares);
        let at = |root: usize, local: &str| roots[root].shares.iter().filter(|(_, p)| p.trim_end_matches('\\').eq_ignore_ascii_case(local.trim_end_matches('\\'))).map(|(i, _)| *i).collect::<Vec<_>>();
        let first = roots.iter().enumerate().map(|(i, r)| Folder { root: i, local: r.src_local.clone(), s: cfg.source_path(st, &r.src_local), d: cfg.target_path(st, &r.dst_local), w: at(i, &r.src_local), top: true, known: false }).collect();
        crawl(threads, first, prog, |Folder { root, local, s, d, w, top, known }, subs| {
            let r = &roots[root];
            let mut same = 0u64;
            if !known {
                match (sys::stat(&s), sys::stat(&d)) {
                    (Ok(a), Ok(b)) => {
                        // La date de création de la racine d'un disque ne peut pas être reproduite.
                        let b = if top && r.on_disk() { a.clone() } else { b };
                        meta(&s, &d, &a, &b, &w);
                    }
                    (Err(e), _) => {
                        add(What::Contenu, display(&s), &format!("illisible : {e}"), "", &w);
                        return;
                    }
                    (_, Err(e)) => {
                        add(What::Contenu, display(&s), "présent", &format!("absent : {e}"), &w);
                        return;
                    }
                }
            }
                let (l, m) = match (sys::list_dir(&s), sys::list_dir(&d)) {
                    (Ok(l), Ok(m)) => (l, m),
                    (Err(e), _) | (_, Err(e)) => {
                        add(What::Contenu, display(&s), &format!("dossier illisible : {e}"), "", &w);
                        return;
                    }
                };
                let mut have: HashMap<String, Entry> = m.into_iter().map(|e| (key(&e.name), e)).collect();
                for a in l {
                    let n = a.name.to_string_lossy().to_string();
                    if (top && r.on_disk() && system_entry(&n)) || a.link {
                        have.remove(&key(&a.name));
                        continue;
                    }
                    let (p, q) = (s.join(&a.name), d.join(&a.name));
                    match have.remove(&key(&a.name)) {
                        Some(b) if b.is_dir() == a.is_dir() => {
                            let known = mark.is_some_and(|m| m.unchanged(&a, &b)) && !st.must_redo(&p);
                            if a.is_dir() {
                                let c = format!("{}\\{n}", local.trim_end_matches('\\'));
                                let mut w2 = w.clone();
                                w2.extend(at(root, &c));
                                subs.push(Folder { root, local: c, s: p, d: q, w: w2, top: false, known });
                            } else if known {
                                same += 1;
                                prog.done_bytes.fetch_add(a.size, Relaxed);
                            } else {
                                let _ = tx.send(Job { s: p, d: q, a, b, in_shares: w.clone(), deep });
                            }
                        }
                        Some(_) => add(What::Contenu, display(&p), "fichier ou dossier", "type différent", &w),
                        None => add(What::Contenu, display(&p), "présent", "absent", &w),
                    }
                }
                for (_, e) in have {
                    let p = d.join(&e.name);
                    if !(top && r.on_disk() && system_entry(&e.name.to_string_lossy())) && !protected(&p) {
                        add(What::Contenu, display(&p), "absent", "présent", &w);
                    }
                }
            if same > 0 {
                prog.set_current(display(&s));
                prog.files.fetch_add(same, Relaxed);
                files.fetch_add(same, Relaxed);
                skipped.fetch_add(same, Relaxed);
                let mut r = res.lock().unwrap();
                w.iter().for_each(|i| r[*i].files += same);
            }
        });
        drop(tx);
    });
    // Après la dernière passe, chaque partage doit ouvrir la nouvelle copie.
    let after = st.passes.last().is_some_and(|p| p.kind == pass::Kind::Finale);
    let mut later = vec![];
    for (i, s) in shares.iter().enumerate() {
        let Some(live) = source_now.iter().find(|x| x.name.eq_ignore_ascii_case(&s.name)) else {
            add(What::Partage, s.name.clone(), "partage supprimé de la source depuis l'inventaire", "", &[i]);
            continue;
        };
        let Some(want) = wanted(cfg, live, &ids) else { continue };
        match there.iter().find(|x| x.name.eq_ignore_ascii_case(&want.name)) {
            None => add(What::Partage, s.name.clone(), "partagé", "partage absent", &[i]),
            Some(h) if !after && !st.owned.iter().any(|o| under(&h.path, o)) => later.push(format!("{} (vise encore {})", h.name, h.path)),
            Some(h) if !same_share(&want, h) => {
                let mut told = false;
                if let (Some(p), Some(q)) = (sd::parse(&want.sd), sd::parse(&h.sd)) {
                    let (p, q) = (sd::Sd { dacl: p.dacl, ..Default::default() }, sd::Sd { dacl: q.dacl, ..Default::default() });
                    for (l, r) in sd::diff(&p, &q, false, &name) {
                        told = true;
                        add(What::Partage, s.name.clone(), &l, &r, &[i]);
                    }
                }
                if !told {
                    add(What::Partage, s.name.clone(), "chemin, description ou réglages du partage", "différents", &[i]);
                }
            }
            _ => {}
        }
    }
    for x in &source_now {
        // Un nouveau partage de la source, hors C:, absent de l'inventaire.
        let known = st.inventory.as_ref().is_some_and(|i| i.shares.iter().any(|s| s.name.eq_ignore_ascii_case(&x.name)));
        if !known && !is_system(&x.path) && cfg.share_suffix.is_empty() {
            add(What::Partage, x.name.clone(), "nouveau partage depuis l'inventaire : refaites l'inventaire", "absent", &[]);
        }
    }
    let diffs = diffs.into_inner().unwrap();
    let mut c = Comparison {
        date: now.format("%d/%m/%Y %H:%M:%S").to_string(),
        seconds: t0.elapsed().as_secs(),
        deep,
        files: files.into_inner(),
        skipped: skipped.into_inner(),
        shares: res.into_inner().unwrap(),
        total: diffs.len() as u64,
        diffs,
        cancelled: prog.stopped(),
        report: PathBuf::new(),
        later,
        redo: vec![],
    };
    // Le contenu d'abord : lui seul peut différer sans que rien ne le montre.
    c.diffs.sort_by_key(|d| d.what != What::Contenu);
    c.redo = c.diffs.iter().filter(|d| d.what != What::Partage).map(|d| d.path.to_lowercase()).collect();
    c.redo.dedup();
    c.report = report::comparison(cfg, &now, &c)?;
    c.diffs.truncate(200);
    Ok(c)
}
