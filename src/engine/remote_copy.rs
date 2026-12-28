//! Copie vers une destination distante (SFTP, WebDAV, FTPS, FTP).
//!
//! Même promesse qu'en local : chaque fichier est envoyé sous un nom temporaire, relu sur le
//! serveur (ou haché par le serveur lui-même en SFTP), comparé à l'original, puis renommé.
//! La destination ne reçoit donc que des fichiers vérifiés.
use super::copy::{file_name_of, new_run_dir, open_src, p_idle, short, Limiter};
use super::fsutil::{self, display};
use super::report::{self, RunLog};
use super::scan::{self, Item, TMP_SUFFIX};
use super::space;
use super::vss;
use super::{FileRecord, HashAlgo, Mode, Progress, RunSummary, Status, TaskSpec};
use crate::remote::{self, Connection, Entry, Remote};
use std::collections::{BTreeMap, HashSet};
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// Au-delà, les serveurs (NAS notamment) refusent souvent des sessions supplémentaires.
const MAX_SESSIONS: usize = 6;

struct Ctx<'a> {
    spec: &'a TaskSpec,
    conn: &'a Connection,
    secret: &'a str,
    progress: &'a Progress,
    limiter: Option<&'a Limiter>,
    root: String,
    /// État distant avant la copie : chemin → entrée.
    before: &'a BTreeMap<String, Entry>,
    /// Dossiers distants créés par cette copie (pour l'arrêt d'urgence).
    new_dirs: &'a Mutex<Vec<String>>,
    known_dirs: &'a Mutex<HashSet<String>>,
    vss: &'a vss::Session,
}

enum Err {
    Io(io::Error),
    Mismatch { src: String, dst: String },
    Cancelled,
}
impl From<io::Error> for Err {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::Interrupted {
            Err::Cancelled
        } else {
            Err::Io(e)
        }
    }
}
impl Err {
    fn message(&self) -> String {
        match self {
            Err::Io(e) => e.to_string(),
            Err::Mismatch { src, dst } => format!("empreintes différentes (source {}, destination {})", short(src), short(dst)),
            Err::Cancelled => "annulé".into(),
        }
    }
    /// Erreurs réseau : on reconnecte et on retente. Erreurs de sécurité : jamais.
    fn retryable(&self) -> bool {
        match self {
            Err::Io(e) => {
                let m = e.to_string();
                !(m.contains("EMPREINTE") || m.contains("CERTIFICAT") || m.contains("refusé") || m.contains("interdit"))
            }
            Err::Mismatch { .. } => true,
            Err::Cancelled => false,
        }
    }
}

/// Lecteur de la source : calcule l'empreinte, compte la progression, applique la limite de débit.
struct Feed<'a> {
    f: std::fs::File,
    hasher: Option<super::hash::Hasher>,
    sha256: Option<super::hash::Hasher>,
    ctx: &'a Ctx<'a>,
    slot: usize,
    label: String,
    done: u64,
    total: f32,
}

impl Read for Feed<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let p = self.ctx.progress;
        if p.cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "annulé"));
        }
        p.wait_if_paused();
        let n = self.f.read(buf)?;
        if n > 0 {
            if let Some(h) = self.hasher.as_mut() {
                h.update(&buf[..n]);
            }
            if let Some(h) = self.sha256.as_mut() {
                h.update(&buf[..n]);
            }
            self.done += n as u64;
            p.copied_bytes.fetch_add(n as u64, Ordering::Relaxed);
            if let Some(l) = self.ctx.limiter {
                l.consume(n);
            }
            p.set_slot(self.slot, &self.label, "envoi", (self.done as f32 / self.total).min(1.0));
        }
        Ok(n)
    }
}

fn rel_of(item_dst: &Path) -> String {
    item_dst.to_string_lossy().replace('\\', "/")
}

fn mtime_of(md: &std::fs::Metadata) -> i64 {
    md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Fichier déjà présent et à jour : même taille, et version distante au moins aussi récente.
fn same_remote(item: &Item, e: Option<&Entry>) -> bool {
    match e {
        Some(e) if !e.is_dir && e.size == item.size => e.mtime == 0 || e.mtime + 2 >= mtime_of(&item.md),
        _ => false,
    }
}

fn ensure_dir(ctx: &Ctx, r: &mut dyn Remote, dir: &str) -> io::Result<()> {
    if ctx.known_dirs.lock().unwrap().contains(dir) {
        return Ok(());
    }
    let created = remote::mkdir_all(r, dir)?;
    ctx.new_dirs.lock().unwrap().extend(created);
    let mut k = ctx.known_dirs.lock().unwrap();
    let mut cur = Some(dir.to_string());
    while let Some(c) = cur {
        if !k.insert(c.clone()) {
            break;
        }
        cur = remote::parent(&c);
    }
    Ok(())
}

fn upload(ctx: &Ctx, r: &mut dyn Remote, item: &Item, path: &str, slot: usize) -> Result<String, Err> {
    let spec = ctx.spec;
    let p = ctx.progress;
    if let Some(dir) = remote::parent(path) {
        ensure_dir(ctx, r, &dir)?;
    }
    let tmp = format!("{path}{TMP_SUFFIX}");
    let label = file_name_of(&item.src);
    let mut feed = Feed {
        f: match &item.shadow {
            Some(s) => std::fs::File::open(&s.path)?,
            None => open_src(&item.src)?,
        },
        hasher: Some(spec.algo.hasher()),
        // L'empreinte SHA-256 sert aussi à la comparaison faite par le serveur SFTP.
        sha256: if spec.algo != HashAlgo::Sha256 { Some(HashAlgo::Sha256.hasher()) } else { None },
        ctx,
        slot,
        label: label.clone(),
        done: 0,
        total: item.size.max(1) as f32,
    };
    let res = (|| -> Result<String, Err> {
        r.put(&tmp, &mut feed, item.size)?;
        if feed.done != item.size {
            return Err(Err::Io(remote::err("le fichier source a changé de taille pendant l'envoi")));
        }
        let hash = feed.hasher.take().unwrap().finish_hex();
        let sha = feed.sha256.take().map(|h| h.finish_hex()).unwrap_or_else(|| hash.clone());
        if spec.verify {
            p.set_slot(slot, &label, "vérification", 0.0);
            // 1) Empreinte calculée par le serveur (SFTP avec accès SSH) : rien ne retransite.
            if let Some(h) = r.server_sha256(&tmp) {
                if h != sha {
                    return Err(Err::Mismatch { src: sha, dst: h });
                }
                p.verified_bytes.fetch_add(item.size, Ordering::Relaxed);
            } else {
                // 2) Relecture complète du fichier envoyé.
                let mut h = spec.algo.hasher();
                let mut n = 0u64;
                let total = item.size.max(1) as f32;
                r.get(&tmp, &mut |b| {
                    if p.cancelled() {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "annulé"));
                    }
                    h.update(b);
                    n += b.len() as u64;
                    p.verified_bytes.fetch_add(b.len() as u64, Ordering::Relaxed);
                    p.set_slot(slot, &label, "vérification", (n as f32 / total).min(1.0));
                    Ok(())
                })
                .inspect_err(|_| {
                    p.verified_bytes.fetch_sub(n, Ordering::Relaxed);
                })?;
                let h = h.finish_hex();
                if n != item.size || h != hash {
                    p.verified_bytes.fetch_sub(n, Ordering::Relaxed);
                    return Err(Err::Mismatch { src: hash, dst: h });
                }
            }
        }
        r.rename(&tmp, path)?;
        if spec.preserve_times {
            let _ = r.set_mtime(path, mtime_of(&item.md));
        }
        Ok(hash)
    })();
    if res.is_err() {
        let _ = r.remove_file(&tmp);
        p.copied_bytes.fetch_sub(feed.done, Ordering::Relaxed);
    }
    res
}

fn process(ctx: &Ctx, sess: &mut Option<Box<dyn Remote>>, item: &Item, slot: usize) -> Option<FileRecord> {
    let spec = ctx.spec;
    let path = remote::join(&ctx.root, &rel_of(&item.dst));
    let mut rec = FileRecord {
        src: display(&item.src),
        dst: remote::display(&ctx.conn.name, &path),
        size: item.size,
        hash: String::new(),
        status: Status::Ok,
        retries: 0,
        created: false,
            snapshot: String::new(),
    };
    let before = ctx.before.get(&path);
    if matches!(spec.mode, Mode::Differential | Mode::Mirror) && same_remote(item, before) {
        rec.status = Status::Same;
        return Some(rec);
    }
    if spec.dry_run {
        if vss::probe(&item.src).is_err_and(|e| vss::is_lock(&e)) {
            rec.status = Status::Planned(ctx.vss.plan(&item.src));
            return Some(rec);
        }
        let what = if before.is_some() { "remplacer" } else { "envoyer" };
        rec.status = Status::Planned(if spec.mode == Mode::Move { format!("{what} puis supprimer la source") } else { what.into() });
        return Some(rec);
    }
    let mut attempt = 0;
    let mut shadow: Option<Item> = None;
    loop {
        if sess.is_none() {
            match remote::connect(ctx.conn, ctx.secret) {
                Ok(s) => *sess = Some(s),
                Err(e) => {
                    let e = Err::Io(e);
                    if e.retryable() && attempt < spec.retries {
                        attempt += 1;
                        rec.retries = attempt;
                        ctx.progress.log(format!("Reconnexion {attempt} au serveur : {}", e.message()));
                        std::thread::sleep(Duration::from_millis(1500 * attempt as u64));
                        continue;
                    }
                    rec.status = Status::Error(format!("connexion au serveur : {}", e.message()));
                    return Some(rec);
                }
            }
        }
        match upload(ctx, sess.as_mut().unwrap().as_mut(), shadow.as_ref().unwrap_or(item), &path, slot) {
            Ok(h) => {
                rec.hash = h;
                rec.created = before.is_none();
                rec.status = if spec.verify { Status::Ok } else { Status::Copied };
                break;
            }
            Err(Err::Cancelled) => return None,
            // Fichier ouvert ailleurs : une seconde chance, puis le cliché instantané (comme en local).
            Err(Err::Io(ref e)) if shadow.is_none() && vss::is_lock(e) => {
                let mut why = String::new();
                if !ctx.vss.enabled() || attempt > 0 || spec.retries == 0 || ctx.vss.ready(&item.src) {
                    ctx.progress.set_slot(slot, &rec.src, "cliché du disque", 0.0);
                    match ctx.vss.shadow_item(item) {
                        Ok(it) => {
                            rec.size = it.size;
                            rec.snapshot = it.shadow.as_ref().map(|s| s.time.clone()).unwrap_or_default();
                            ctx.progress.log(format!("Fichier ouvert, {} : {}", rec.snapshot_note(), rec.src));
                            shadow = Some(it);
                            continue;
                        }
                        Err(e) => why = e,
                    }
                }
                if attempt >= spec.retries {
                    rec.status = Status::Error(format!("{} : {why}", vss::LOCKED));
                    return Some(rec);
                }
                attempt += 1;
                rec.retries = attempt;
                ctx.progress.log(format!("Nouvelle tentative {attempt} pour {} : {}", rec.src, vss::LOCKED));
                std::thread::sleep(Duration::from_millis(1000 * attempt as u64));
            }
            Err(e) if e.retryable() && attempt < spec.retries => {
                attempt += 1;
                rec.retries = attempt;
                ctx.progress.log(format!("Nouvelle tentative {attempt} pour {} : {}", rec.src, e.message()));
                ctx.progress.set_slot(slot, &rec.src, "attente", 0.0);
                if matches!(e, Err::Io(_)) {
                    *sess = None; // nouvelle session : la précédente est peut-être rompue
                }
                std::thread::sleep(Duration::from_millis(1000 * attempt as u64));
            }
            Err(e) => {
                rec.status = Status::Error(e.message());
                return Some(rec);
            }
        }
    }
    if spec.mode == Mode::Move && !rec.snapshot.is_empty() {
        rec.status = Status::Error("envoyé depuis le cliché du disque, mais source conservée : elle est ouverte dans un autre programme".into());
        return Some(rec);
    }
    if spec.mode == Mode::Move && rec.status == Status::Ok {
        fsutil::clear_readonly(&item.src);
        match std::fs::remove_file(&item.src) {
            Ok(()) => rec.status = Status::Moved,
            Err(e) => rec.status = Status::Error(format!("envoyé et vérifié, mais source non supprimée : {e}")),
        }
    }
    Some(rec)
}

/// Inventaire récursif d'un dossier distant (chemins absolus).
fn walk_remote(r: &mut dyn Remote, root: &str, out: &mut BTreeMap<String, Entry>, progress: &Progress) -> io::Result<()> {
    let mut stack = vec![root.to_string()];
    while let Some(d) = stack.pop() {
        if progress.cancelled() {
            break;
        }
        for e in r.list(&d)? {
            let p = remote::join(&d, &e.name);
            if e.is_dir {
                stack.push(p.clone());
            }
            out.insert(p, e);
        }
    }
    Ok(())
}

pub fn run_remote_task(spec: &TaskSpec, progress: Arc<Progress>, data_dir: &Path, archive_dir: &Path) -> io::Result<RunSummary> {
    let started = chrono::Local::now();
    let t0 = Instant::now();
    let (id, run_dir) = new_run_dir(spec, &started, data_dir)?;
    let log = RunLog::create(&run_dir.join("journal.log"))?;
    log.line(&format!("TÂCHE « {} »  mode={}  hachage={}{}", spec.name, spec.mode.label(), spec.algo.label(), if spec.dry_run { "  SIMULATION" } else { "" }));
    for s in &spec.sources {
        log.line(&format!("SOURCE {}", display(s)));
    }
    let root = remote::norm_path(&spec.dest.to_string_lossy());
    log.line(&format!("DESTINATION {}", remote::display(&spec.remote, &root)));

    let records: Mutex<Vec<FileRecord>> = Mutex::new(vec![]);
    let push_err = |msg: String| {
        log.line(&format!("ERREUR {msg}"));
    };
    let conn = remote::find(&spec.remote);
    let secret = conn.as_ref().map(|c| remote::secrets::get(&c.secret_key()).unwrap_or_default()).unwrap_or_default();

    // Connexion initiale + inventaire de la destination.
    let mut before: BTreeMap<String, Entry> = BTreeMap::new();
    let mut fatal: Option<String> = None;
    let mut first: Option<Box<dyn Remote>> = None;
    match &conn {
        None => fatal = Some(format!("connexion « {} » introuvable (Paramètres › Connexions)", spec.remote)),
        Some(c) => {
            log.line(&format!("SERVEUR {}", c.describe()));
            if c.kind == remote::Kind::Ftp {
                log.line("ATTENTION FTP non chiffré : mot de passe et fichiers circulent en clair sur le réseau");
            }
            match remote::connect(c, &secret) {
                Ok(mut r) => {
                    match r.stat(&root) {
                        Ok(Some(e)) if e.is_dir => {
                            if let Err(e) = walk_remote(r.as_mut(), &root, &mut before, &progress) {
                                fatal = Some(format!("lecture de la destination : {e}"));
                            }
                        }
                        Ok(Some(_)) => fatal = Some(format!("{root} existe sur le serveur mais n'est pas un dossier")),
                        Ok(None) => {}
                        Err(e) => fatal = Some(format!("lecture de la destination : {e}")),
                    }
                    first = Some(r);
                }
                Err(e) => fatal = Some(format!("connexion au serveur : {e}")),
            }
        }
    }

    progress.scanning.store(true, Ordering::Relaxed);
    let scan = scan::scan_into(&spec.sources, None, &spec.excludes, &progress);
    progress.scanning.store(false, Ordering::Relaxed);
    for (p, e) in &scan.errors {
        let rec = FileRecord { src: p.clone(), dst: String::new(), size: 0, hash: String::new(), status: Status::Error(format!("lecture source : {e}")), retries: 0, created: false, snapshot: String::new() };
        progress.errors.fetch_add(1, Ordering::Relaxed);
        log.record(&rec);
        records.lock().unwrap().push(rec);
    }
    for l in &scan.skipped_links {
        log.line(&format!("LIEN   {l}  (lien symbolique ou jonction non suivi)"));
    }

    let auto = if spec.threads == 0 { fsutil::auto_threads(fsutil::DriveKind::Unknown, fsutil::DriveKind::Network, spec.cpu) } else { spec.threads };
    let mut threads = auto.clamp(1, MAX_SESSIONS);
    if spec.max_threads > 0 {
        threads = threads.min(spec.max_threads);
    }
    log.line(&format!(
        "ANALYSE {} fichiers, {}  ·  destination distante  ·  {} session(s) en parallèle  ·  {} fichier(s) déjà présents sur le serveur",
        scan.items.len(),
        report::human_bytes(progress.total_bytes.load(Ordering::Relaxed)),
        threads,
        before.values().filter(|e| !e.is_dir).count()
    ));
    *progress.slots.lock().unwrap() = vec![Default::default(); threads];

    // Garde-fou d'espace : demandé au serveur quand il sait répondre (SFTP avec « df », WebDAV avec quota).
    let space = if fatal.is_some() {
        None
    } else {
        let (mut write, mut replaced, mut largest) = (0u64, 0u64, 0u64);
        for it in &scan.items {
            let e = before.get(&remote::join(&root, &rel_of(&it.dst)));
            if matches!(spec.mode, Mode::Differential | Mode::Mirror) && same_remote(it, e) {
                continue;
            }
            write += it.size;
            if let Some(e) = e.filter(|e| !e.is_dir) {
                replaced += e.size;
                largest = largest.max(e.size);
            }
        }
        let target = spec.remote.clone();
        let sp = first.as_mut().and_then(|r| r.space(&root));
        Some(match sp {
            Some((free, total)) => {
                let want = write.saturating_sub(replaced) + (largest.saturating_mul(threads as u64)).min(replaced) + space::reserve(total.unwrap_or(0));
                space::SpaceCheck { need: write, free: Some(free), total, short: want.saturating_sub(free), target, removable: false }
            }
            None => space::SpaceCheck { need: write, target, ..Default::default() },
        })
    };

    if let Some(sp) = &space {
        log.line(&sp.line());
        if !sp.ok() {
            if spec.dry_run {
                log.line("SIMULATION la copie réelle serait refusée faute de place");
            } else {
                log.line("COPIE NON LANCÉE faute de place : rien n'a été écrit sur le serveur");
                fatal = Some(format!("non copié : place insuffisante sur le serveur (il manque {})", space::human(sp.short)));
            }
        }
    }

    // Simulation : test de vitesse réel sur le serveur (fichier test supprimé aussitôt).
    let estimate = if spec.dry_run && fatal.is_none() {
        progress.set_slot(0, "Test de vitesse du serveur", "test", 0.0);
        let mut e = super::speed::Estimate { threads, verify: spec.verify, limit_mbs: spec.bandwidth_mbs as f64, ..Default::default() };
        let mut src_files = vec![];
        for it in &scan.items {
            let ex = before.get(&remote::join(&root, &rel_of(&it.dst)));
            if matches!(spec.mode, Mode::Differential | Mode::Mirror) && same_remote(it, ex) {
                continue;
            }
            e.files += 1;
            e.bytes += it.size;
            src_files.push((it.src.clone(), it.size));
        }
        e.src_media = spec.sources.first().map(|p| super::speed::media_label(p)).unwrap_or_default();
        let media = conn.as_ref().map(|c| format!("serveur {} ({})", c.kind.label(), c.host)).unwrap_or_else(|| "serveur distant".into());
        if let Some(r) = first.as_mut() {
            // Dossier existant le plus proche de la destination.
            let mut dir = Some(root.clone());
            while let Some(d) = dir.clone() {
                if matches!(r.stat(&d), Ok(Some(ref en)) if en.is_dir) || d == "/" {
                    break;
                }
                dir = remote::parent(&d);
            }
            super::speed::test_remote(r.as_mut(), &dir.unwrap_or_else(|| "/".into()), media, &mut e);
        } else {
            e.dest_media = media;
        }
        e.src_mbs = super::speed::source_speed(&src_files);
        e.hash_mbs = super::speed::hash_speed(spec.algo);
        e.compute();
        log.line(&e.line());
        Some(e)
    } else {
        None
    };

    let new_dirs: Mutex<Vec<String>> = Mutex::new(vec![]);
    let known_dirs: Mutex<HashSet<String>> = Mutex::new(before.iter().filter(|(_, e)| e.is_dir).map(|(p, _)| p.clone()).collect());
    if !before.is_empty() || first.as_mut().map(|r| matches!(r.stat(&root), Ok(Some(_)))).unwrap_or(false) {
        known_dirs.lock().unwrap().insert(root.clone());
    }

    let restore_priority = fsutil::apply_priority(spec.cpu);
    let limiter = Limiter::new(spec.bandwidth_mbs);
    if let Some(msg) = &fatal {
        push_err(msg.clone());
        // Aucun fichier ne peut partir : chacun est noté en erreur pour un rapport complet.
        for it in &scan.items {
            let rec = FileRecord {
                src: display(&it.src),
                dst: remote::display(&spec.remote, &remote::join(&root, &rel_of(&it.dst))),
                size: it.size,
                hash: String::new(),
                status: Status::Error(msg.clone()),
                retries: 0,
                created: false,
            snapshot: String::new(),
            };
            progress.errors.fetch_add(1, Ordering::Relaxed);
            progress.done_files.fetch_add(1, Ordering::Relaxed);
            progress.copied_bytes.fetch_add(it.size, Ordering::Relaxed);
            progress.verified_bytes.fetch_add(it.size, Ordering::Relaxed);
            log.record(&rec);
            records.lock().unwrap().push(rec);
        }
    } else {
        let c = conn.as_ref().unwrap();
        let session = vss::Session::of(spec);
        let ctx = Ctx {
            spec,
            conn: c,
            secret: &secret,
            progress: &progress,
            limiter: limiter.as_ref(),
            root: root.clone(),
            before: &before,
            new_dirs: &new_dirs,
            known_dirs: &known_dirs,
            vss: &session,
        };
        let mut order: Vec<&Item> = scan.items.iter().collect();
        order.sort_by(|a, b| b.size.cmp(&a.size));
        let (tx, rx) = crossbeam_channel::unbounded::<&Item>();
        for it in order {
            let _ = tx.send(it);
        }
        drop(tx);
        let first_sess = Mutex::new(first.take());
        std::thread::scope(|s| {
            for slot in 0..threads {
                let rx = rx.clone();
                let ctx = &ctx;
                let records = &records;
                let log = &log;
                let first_sess = &first_sess;
                s.spawn(move || {
                    // Le premier thread réutilise la session d'inventaire ; les autres ouvrent la leur.
                    let mut sess: Option<Box<dyn Remote>> = if slot == 0 { first_sess.lock().unwrap().take() } else { None };
                    for item in rx.iter() {
                        if ctx.progress.cancelled() {
                            break;
                        }
                        ctx.progress.wait_if_paused();
                        if let Some(rec) = process(ctx, &mut sess, item, slot) {
                            let p = ctx.progress;
                            p.done_files.fetch_add(1, Ordering::Relaxed);
                            match &rec.status {
                                Status::Same => {
                                    p.skipped_files.fetch_add(1, Ordering::Relaxed);
                                    p.copied_bytes.fetch_add(rec.size, Ordering::Relaxed);
                                    p.verified_bytes.fetch_add(rec.size, Ordering::Relaxed);
                                }
                                Status::Error(_) | Status::Planned(_) => {
                                    if rec.status.is_error() {
                                        p.errors.fetch_add(1, Ordering::Relaxed);
                                    }
                                    p.copied_bytes.fetch_add(rec.size, Ordering::Relaxed);
                                    p.verified_bytes.fetch_add(rec.size, Ordering::Relaxed);
                                }
                                Status::Copied => {
                                    p.verified_bytes.fetch_add(rec.size, Ordering::Relaxed);
                                }
                                _ => {}
                            }
                            log.record(&rec);
                            records.lock().unwrap().push(rec);
                        }
                        p_idle(ctx.progress, slot);
                    }
                    p_idle(ctx.progress, slot);
                });
            }
        });
        first = first_sess.into_inner().unwrap();
    }
    restore_priority();
    let cancelled = progress.cancelled();

    // Synchroniser : suppression distante de ce qui n'existe plus dans la source.
    if fatal.is_none() && !cancelled && spec.mode == Mode::Mirror {
        if !scan.errors.is_empty() {
            log.line("ATTENTION suppression de synchronisation annulée : la source n'a pas pu être lue entièrement");
        } else if let Some(c) = &conn {
            let mut keep: HashSet<String> = scan.items.iter().map(|i| remote::join(&root, &rel_of(&i.dst))).collect();
            for (_, d) in &scan.dirs {
                let mut cur = Some(remote::join(&root, &rel_of(d)));
                while let Some(x) = cur {
                    if !keep.insert(x.clone()) {
                        break;
                    }
                    cur = remote::parent(&x);
                }
            }
            match first.take().map(Ok).unwrap_or_else(|| remote::connect(c, &secret)) {
                Ok(mut r) => {
                    let mut dirs = vec![];
                    for (p, e) in &before {
                        if keep.contains(p) {
                            continue;
                        }
                        // Un élément exclu (ou situé dans un dossier exclu) n'est jamais supprimé,
                        // sauf les restes de copies interrompues (.fidelis-tmp).
                        let name = p.rsplit('/').next().unwrap_or("");
                        let rel = p.strip_prefix(&root).unwrap_or(p);
                        let in_excluded = rel.split('/').filter(|x| !x.is_empty()).any(|x| scan::excluded(&spec.excludes, x) && !x.ends_with(TMP_SUFFIX));
                        if in_excluded && !name.ends_with(TMP_SUFFIX) {
                            continue;
                        }
                        if e.is_dir {
                            dirs.push(p.clone());
                            continue;
                        }
                        let mut rec = FileRecord { src: String::new(), dst: remote::display(&c.name, p), size: e.size, hash: String::new(), status: Status::Deleted, retries: 0, created: false, snapshot: String::new() };
                        if spec.dry_run {
                            rec.status = Status::Planned("supprimer du serveur".into());
                        } else if let Err(err) = r.remove_file(p) {
                            rec.status = Status::Error(format!("suppression impossible : {err}"));
                        }
                        log.record(&rec);
                        records.lock().unwrap().push(rec);
                    }
                    if !spec.dry_run {
                        dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
                        for d in dirs {
                            let _ = r.remove_dir(&d);
                        }
                    }
                }
                Err(e) => log.line(&format!("ERREUR suppression de synchronisation impossible : {e}")),
            }
        }
    }
    if fatal.is_none() && !cancelled && spec.mode == Mode::Move && !spec.dry_run {
        let mut dirs: Vec<&std::path::PathBuf> = scan.dirs.iter().map(|(s, _)| s).collect();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.as_os_str().len()));
        for d in dirs {
            let _ = std::fs::remove_dir(d);
        }
    }

    let mut records = records.into_inner().unwrap();
    let mut rolled_back = 0u64;
    if cancelled && !spec.dry_run && progress.rollback.load(Ordering::Relaxed) {
        if let Some(c) = &conn {
            rolled_back = rollback(c, &secret, &mut records, &new_dirs.into_inner().unwrap(), &log);
        }
    }
    for l in vss::Session::of(spec).events() {
        log.line(&l);
    }
    let ended = chrono::Local::now();
    let count = |f: &dyn Fn(&Status) -> bool| records.iter().filter(|r| f(&r.status)).count() as u64;
    let mut summary = RunSummary {
        id,
        task: spec.clone(),
        started: started.format("%d/%m/%Y %H:%M:%S").to_string(),
        ended: ended.format("%d/%m/%Y %H:%M:%S").to_string(),
        seconds: t0.elapsed().as_secs_f64(),
        files_total: scan.items.len() as u64,
        files_ok: count(&|s| matches!(s, Status::Ok | Status::Copied | Status::Moved)),
        files_same: count(&|s| matches!(s, Status::Same)),
        files_deleted: count(&|s| matches!(s, Status::Deleted)),
        errors: count(&|s| s.is_error()) + u64::from(fatal.is_some() && scan.items.is_empty()),
        bytes: records.iter().filter(|r| matches!(r.status, Status::Ok | Status::Copied | Status::Moved)).map(|r| r.size).sum(),
        threads,
        cancelled,
        rolled_back,
        run_dir: run_dir.clone(),
        archive: None,
        log_seal: String::new(),
        mail_status: String::new(),
        space,
        estimate,
        files_snapshot: super::copy::snapshots(&records),
    };
    report::finalize(&mut summary, &records, &log, archive_dir)?;
    progress.finished.store(true, Ordering::Relaxed);
    Ok(summary)
}

fn rollback(c: &Connection, secret: &str, records: &mut [FileRecord], new_dirs: &[String], log: &RunLog) -> u64 {
    log.line("ARRÊT D'URGENCE effacement de la copie partielle demandé");
    let mut r = match remote::connect(c, secret) {
        Ok(r) => r,
        Err(e) => {
            log.line(&format!("ERREUR effacement impossible, serveur injoignable : {e}"));
            return 0;
        }
    };
    let (mut n, mut kept) = (0, 0);
    for rec in records.iter_mut() {
        if !matches!(rec.status, Status::Ok | Status::Copied) {
            continue;
        }
        if !rec.created {
            kept += 1;
            continue;
        }
        let Some((_, path)) = remote::parse_display(&rec.dst) else { continue };
        match r.remove_file(&path) {
            Ok(()) => {
                n += 1;
                rec.status = Status::RolledBack;
                rec.hash.clear();
                log.record(rec);
            }
            Err(e) => log.line(&format!("ERREUR effacement impossible de {} : {e}", rec.dst)),
        }
    }
    let mut dirs: Vec<&String> = new_dirs.iter().collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
    for d in dirs {
        let _ = r.remove_dir(d);
    }
    if kept > 0 {
        log.line(&format!("CONSERVÉ {kept} fichier(s) qui existaient déjà avant la copie (remplacés, non effacés)"));
    }
    log.line(&format!("EFFACÉ {n} fichier(s) créés par cette copie"));
    n
}

/// Empreinte d'un fichier distant (revérification).
pub fn remote_hash(sessions: &mut BTreeMap<String, Box<dyn Remote>>, dst: &str, algo: HashAlgo, progress: &Progress) -> Result<String, String> {
    let (name, path) = remote::parse_display(dst).ok_or("chemin distant invalide")?;
    if !sessions.contains_key(&name) {
        let c = remote::find(&name).ok_or_else(|| format!("connexion « {name} » introuvable"))?;
        let r = remote::open(&c).map_err(|e| e.to_string())?;
        sessions.insert(name.clone(), r);
    }
    let r = sessions.get_mut(&name).unwrap();
    let mut h = algo.hasher();
    r.get(&path, &mut |b| {
        h.update(b);
        progress.verified_bytes.fetch_add(b.len() as u64, Ordering::Relaxed);
        Ok(())
    })
    .map_err(|e| e.to_string())?;
    Ok(h.finish_hex())
}
