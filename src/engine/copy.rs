//! Copie multi-thread avec empreinte à la volée et vérification sans cache.
use super::acl;
use super::fsutil::{self, display, AlignedBuf};
use super::hash::Hasher;
use super::report::{self, RunLog};
use super::scan::{self, Item, TMP_SUFFIX};
use super::space;
use super::speed;
use super::vss;
use super::{FileRecord, HashAlgo, Mode, Progress, RunSummary, Status, TaskSpec};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BUF: usize = 4 << 20; // 4 Mio par tampon
const PIPELINE_MIN: u64 = 8 << 20; // au-delà de 8 Mio, lecture et écriture en parallèle
const POOL: usize = 3;

#[cfg(windows)]
const FLAG_SEQ: u32 = 0x0800_0000; // FILE_FLAG_SEQUENTIAL_SCAN
#[cfg(windows)]
const FLAG_NOBUF: u32 = 0x2000_0000; // FILE_FLAG_NO_BUFFERING

pub enum CopyErr {
    Io(io::Error),
    /// La source est verrouillée par un autre programme.
    Locked(io::Error),
    Mismatch { src: String, dst: String },
    Cancelled,
}

impl CopyErr {
    fn retryable(&self) -> bool {
        match self {
            CopyErr::Io(e) => matches!(e.raw_os_error(), Some(32) | Some(33) | Some(59) | Some(64) | Some(121) | Some(1450)),
            CopyErr::Locked(_) => true,
            CopyErr::Mismatch { .. } => true,
            CopyErr::Cancelled => false,
        }
    }
    fn message(&self) -> String {
        match self {
            CopyErr::Io(e) => e.to_string(),
            CopyErr::Locked(_) => vss::LOCKED.into(),
            CopyErr::Mismatch { src, dst } => format!("empreintes différentes (source {}, destination {})", short(src), short(dst)),
            CopyErr::Cancelled => "annulé".into(),
        }
    }
}

impl From<io::Error> for CopyErr {
    fn from(e: io::Error) -> Self {
        CopyErr::Io(e)
    }
}

/// Erreur de lecture de la source : un verrou se traite à part, par le cliché instantané.
fn src_err(e: io::Error) -> CopyErr {
    if vss::is_lock(&e) {
        CopyErr::Locked(e)
    } else {
        CopyErr::Io(e)
    }
}

pub(super) fn short(h: &str) -> String {
    if h.len() > 16 {
        format!("{}…{}", &h[..8], &h[h.len() - 4..])
    } else {
        h.to_string()
    }
}

/// Limiteur de débit global (Mo/s), partagé par tous les threads.
pub struct Limiter {
    rate: f64,
    state: Mutex<(Instant, u64)>,
}

impl Limiter {
    pub fn new(mbs: u32) -> Option<Limiter> {
        if mbs == 0 {
            None
        } else {
            Some(Limiter { rate: mbs as f64 * 1_048_576.0, state: Mutex::new((Instant::now(), 0)) })
        }
    }
    pub fn consume(&self, n: usize) {
        let wait = {
            let mut s = self.state.lock().unwrap();
            s.1 += n as u64;
            let expected = s.1 as f64 / self.rate;
            let elapsed = s.0.elapsed().as_secs_f64();
            if expected > elapsed {
                expected - elapsed
            } else {
                0.0
            }
        };
        if wait > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(wait.min(2.0)));
        }
    }
}

pub(super) fn open_src(p: &Path) -> io::Result<File> {
    vss::demo_lock(p)?;
    let mut o = OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.custom_flags(FLAG_SEQ);
    }
    o.open(p)
}

/// Ouvre en lecture sans cache Windows : on relit vraiment ce qui est sur le disque.
pub(super) fn open_uncached(p: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let r = OpenOptions::new().read(true).custom_flags(FLAG_NOBUF | FLAG_SEQ).open(p);
        if r.is_ok() {
            return r;
        }
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_DIRECT: i32 = 0o40000; // x86_64
        if let Ok(f) = OpenOptions::new().read(true).custom_flags(O_DIRECT).open(p) {
            return Ok(f);
        }
    }
    OpenOptions::new().read(true).open(p)
}

fn read_full(f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// Lecture pour un fichier ouvert sans cache (FILE_FLAG_NO_BUFFERING / O_DIRECT) :
/// chaque appel doit partir d'une adresse et d'une longueur multiples du secteur.
/// Une lecture qui ne remplit pas un multiple de 4 Kio signifie la fin du fichier :
/// on ne relance jamais une lecture à une position non alignée (erreur 87 sous Windows).
pub(super) fn read_full_aligned(f: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => {
                n += k;
                if k % AlignedBuf::ALIGN != 0 {
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

fn tmp_path(dst: &Path) -> PathBuf {
    let mut name = dst.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(TMP_SUFFIX);
    dst.with_file_name(name)
}

pub(super) fn file_name_of(p: &Path) -> String {
    display(p)
}

struct Ctx<'a> {
    spec: &'a TaskSpec,
    progress: &'a Progress,
    limiter: Option<&'a Limiter>,
    vss: &'a vss::Session,
    acls: &'a acl::Acls,
}

/// Copie src → tmp en calculant l'empreinte de ce qui est lu. Renvoie (empreinte, octets).
fn copy_data(ctx: &Ctx, item: &Item, tmp: &Path, slot: usize, buf: &mut AlignedBuf) -> Result<(String, u64), CopyErr> {
    let mut src = match &item.shadow {
        Some(s) => File::open(&s.path)?,
        None => open_src(&item.src).map_err(src_err)?,
    };
    let mut out = OpenOptions::new().write(true).create(true).truncate(true).open(tmp)?;
    if item.size > 0 {
        let _ = out.set_len(item.size); // pré-allocation : moins de fragmentation
    }
    let mut hasher = ctx.spec.algo.hasher();
    let label = file_name_of(&item.src);
    let total = item.size.max(1) as f32;
    let mut written: u64 = 0;
    let p = ctx.progress;

    let account = |n: usize, written: &mut u64| {
        *written += n as u64;
        p.copied_bytes.fetch_add(n as u64, Ordering::Relaxed);
        if let Some(l) = ctx.limiter {
            l.consume(n);
        }
        p.set_slot(slot, &label, "copie", (*written as f32 / total).min(1.0));
    };

    let result: Result<(), CopyErr> = if item.size < PIPELINE_MIN {
        loop {
            if p.cancelled() {
                break Err(CopyErr::Cancelled);
            }
            p.wait_if_paused();
            let n = read_full(&mut src, buf.as_mut()).map_err(src_err)?;
            if n == 0 {
                break Ok(());
            }
            out.write_all(&buf.as_ref()[..n])?;
            hasher.update(&buf.as_ref()[..n]);
            account(n, &mut written);
            if n < buf.as_ref().len() {
                break Ok(());
            }
        }
    } else {
        // Lecture et écriture simultanées : un thread lit pendant que l'autre écrit et hache.
        let (tx_full, rx_full) = crossbeam_channel::bounded::<(AlignedBuf, usize)>(POOL);
        let (tx_empty, rx_empty) = crossbeam_channel::bounded::<AlignedBuf>(POOL);
        for _ in 0..POOL {
            let _ = tx_empty.send(AlignedBuf::new(BUF));
        }
        std::thread::scope(|s| {
            let reader = s.spawn(move || -> io::Result<()> {
                let mut src = src;
                while let Ok(mut b) = rx_empty.recv() {
                    let len = b.as_ref().len();
                    let n = read_full(&mut src, b.as_mut())?;
                    if n == 0 {
                        return Ok(());
                    }
                    if tx_full.send((b, n)).is_err() {
                        return Ok(());
                    }
                    if n < len {
                        return Ok(());
                    }
                }
                Ok(())
            });
            let w: Result<(), CopyErr> = (|| {
                let rx_full = rx_full;
                let tx_empty = tx_empty;
                for (b, n) in rx_full.iter() {
                    if p.cancelled() {
                        return Err(CopyErr::Cancelled);
                    }
                    p.wait_if_paused();
                    out.write_all(&b.as_ref()[..n])?;
                    hasher.update(&b.as_ref()[..n]);
                    account(n, &mut written);
                    let _ = tx_empty.send(b);
                }
                Ok(())
            })();
            let r = reader.join().unwrap_or_else(|_| Err(io::Error::other("lecture interrompue")));
            match (w, r) {
                (Err(e), _) => Err(e),
                (Ok(()), Err(e)) => Err(src_err(e)),
                (Ok(()), Ok(())) => Ok(()),
            }
        })
    };
    if let Err(e) = result {
        p.copied_bytes.fetch_sub(written, Ordering::Relaxed);
        return Err(e);
    }
    if written != item.size {
        out.set_len(written)?;
    }
    if ctx.spec.flush {
        p.set_slot(slot, &label, "écriture", 1.0);
        out.sync_all()?;
    }
    if ctx.spec.preserve_times {
        let _ = out.set_times(file_times(&item.md));
    }
    drop(out);
    Ok((hasher.finish_hex(), written))
}

fn file_times(md: &std::fs::Metadata) -> std::fs::FileTimes {
    let mut t = std::fs::FileTimes::new();
    if let Ok(m) = md.modified() {
        t = t.set_modified(m);
    }
    if let Ok(a) = md.accessed() {
        t = t.set_accessed(a);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTimesExt;
        if let Ok(c) = md.created() {
            t = t.set_created(c);
        }
    }
    t
}

/// Empreinte d'un fichier relu sans cache.
pub fn hash_uncached(algo: HashAlgo, p: &Path, progress: Option<(&Progress, usize)>, buf: &mut AlignedBuf) -> Result<String, CopyErr> {
    let mut done = 0u64;
    let r = hash_uncached_inner(algo, p, progress, buf, &mut done);
    if r.is_err() {
        // Le volume compté pendant une relecture ratée est retiré du compteur.
        if let Some((pr, _)) = progress {
            pr.verified_bytes.fetch_sub(done, Ordering::Relaxed);
        }
    }
    r
}

fn hash_uncached_inner(algo: HashAlgo, p: &Path, progress: Option<(&Progress, usize)>, buf: &mut AlignedBuf, done: &mut u64) -> Result<String, CopyErr> {
    let mut f = open_uncached(p)?;
    let mut h: Hasher = algo.hasher();
    let label = display(p);
    let label = label.strip_suffix(".fidelis-tmp").map(str::to_string).unwrap_or(label);
    let size = f.metadata().map(|m| m.len()).unwrap_or(0).max(1) as f32;
    loop {
        if let Some((pr, _)) = progress {
            if pr.cancelled() {
                return Err(CopyErr::Cancelled);
            }
            pr.wait_if_paused();
        }
        let n = read_full_aligned(&mut f, buf.as_mut())?;
        if n == 0 {
            break;
        }
        h.update(&buf.as_ref()[..n]);
        *done += n as u64;
        if let Some((pr, slot)) = progress {
            pr.verified_bytes.fetch_add(n as u64, Ordering::Relaxed);
            pr.set_slot(slot, &label, "vérification", (*done as f32 / size).min(1.0));
        }
        if n < buf.as_ref().len() {
            break;
        }
    }
    Ok(h.finish_hex())
}

fn same_file(item: &Item) -> bool {
    match std::fs::metadata(&item.dst) {
        Ok(d) if d.is_file() && d.len() == item.size => match (d.modified(), item.md.modified()) {
            (Ok(a), Ok(b)) => {
                let diff = if a > b { a.duration_since(b) } else { b.duration_since(a) };
                diff.map(|x| x <= Duration::from_secs(2)).unwrap_or(false)
            }
            _ => false,
        },
        _ => false,
    }
}

fn copy_one(ctx: &Ctx, item: &Item, slot: usize, buf: &mut AlignedBuf) -> Result<String, CopyErr> {
    let tmp = tmp_path(&item.dst);
    let mut copied = 0u64;
    let res = (|| {
        ctx.acls.before_file(&item.src, &tmp).map_err(|e| CopyErr::Io(io::Error::new(e.kind(), format!("droits NTFS : {e}"))))?;
        let (hash, written) = copy_data(ctx, item, &tmp, slot, buf)?;
        copied = written;
        // Vérification sur le fichier temporaire : la destination finale ne reçoit
        // qu'un fichier déjà vérifié, même en cas d'arrêt pendant la vérification.
        if ctx.spec.verify {
            let h2 = hash_uncached(ctx.spec.algo, &tmp, Some((ctx.progress, slot)), buf)?;
            if h2 != hash {
                return Err(CopyErr::Mismatch { src: hash, dst: h2 });
            }
        }
        if item.dst.exists() {
            fsutil::clear_readonly(&item.dst);
        }
        std::fs::rename(&tmp, &item.dst)?;
        if ctx.spec.preserve_attrs {
            let _ = fsutil::copy_attributes(fsutil::file_attributes(&item.md), &item.dst);
        }
        Ok(hash)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
        ctx.progress.copied_bytes.fetch_sub(copied, Ordering::Relaxed);
    }
    res
}

fn process(ctx: &Ctx, item: &Item, slot: usize, buf: &mut AlignedBuf) -> Option<FileRecord> {
    let spec = ctx.spec;
    let mut rec = FileRecord {
        src: display(&item.src),
        dst: display(&item.dst),
        size: item.size,
        hash: String::new(),
        status: Status::Ok,
        retries: 0,
        created: false,
            snapshot: String::new(),
    };
    if matches!(spec.mode, Mode::Differential | Mode::Mirror) && same_file(item) {
        rec.status = match if spec.dry_run { Ok(()) } else { ctx.acls.after_file(&item.src, &item.dst) } {
            Ok(()) => Status::Same,
            Err(e) => Status::Error(format!("contenu identique, mais droits NTFS non reproduits : {e}")),
        };
        return Some(rec);
    }
    if spec.dry_run {
        if vss::probe(&item.src).is_err_and(|e| vss::is_lock(&e)) {
            rec.status = Status::Planned(ctx.vss.plan(&item.src));
            return Some(rec);
        }
        let what = if item.dst.exists() { "remplacer" } else { "copier" };
        rec.status = Status::Planned(if spec.mode == Mode::Move { format!("{what} puis supprimer la source") } else { what.into() });
        return Some(rec);
    }
    if ctx.acls.is_blocked(&item.dst) {
        rec.status = Status::Error("non copié : les droits NTFS de son dossier n'ont pas pu être reproduits".into());
        return Some(rec);
    }
    let existed = item.dst.exists();
    let mut attempt = 0;
    let mut shadow: Option<Item> = None;
    loop {
        match copy_one(ctx, shadow.as_ref().unwrap_or(item), slot, buf) {
            Ok(h) => {
                rec.hash = h;
                rec.created = !existed;
                rec.status = if spec.verify { Status::Ok } else { Status::Copied };
                if let Err(e) = ctx.acls.after_file(&item.src, &item.dst) {
                    // Jamais plus ouvert que la source : un fichier restreint reste réservé à l'utilisateur.
                    rec.status = Status::Error(format!("copié, mais droits NTFS non reproduits : {e}"));
                    return Some(rec);
                }
                break;
            }
            Err(CopyErr::Cancelled) => return None,
            // Fichier ouvert ailleurs : une seconde chance pour un verrou bref (antivirus…), puis le cliché instantané.
            Err(CopyErr::Locked(_)) if shadow.is_none() => {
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
                ctx.progress.set_slot(slot, &rec.src, "attente", 0.0);
                std::thread::sleep(Duration::from_millis(800 * attempt as u64));
            }
            Err(e) if e.retryable() && attempt < spec.retries => {
                attempt += 1;
                rec.retries = attempt;
                ctx.progress.log(format!("Nouvelle tentative {attempt} pour {} : {}", rec.src, e.message()));
                ctx.progress.set_slot(slot, &rec.src, "attente", 0.0);
                std::thread::sleep(Duration::from_millis(800 * attempt as u64));
            }
            Err(e) => {
                rec.status = Status::Error(e.message());
                return Some(rec);
            }
        }
    }
    if spec.mode == Mode::Move && !rec.snapshot.is_empty() {
        // Le programme qui l'utilise a pu le modifier depuis le cliché : l'original n'est jamais supprimé.
        rec.status = Status::Error("copié depuis le cliché du disque, mais source conservée : elle est ouverte dans un autre programme".into());
        return Some(rec);
    }
    if spec.mode == Mode::Move && rec.status == Status::Ok {
        fsutil::clear_readonly(&item.src);
        match std::fs::remove_file(&item.src) {
            Ok(()) => rec.status = Status::Moved,
            Err(e) => rec.status = Status::Error(format!("copié et vérifié, mais source non supprimée : {e}")),
        }
    }
    Some(rec)
}

#[cfg(windows)]
fn set_dir_times(src: &Path, dst: &Path) {
    use std::os::windows::fs::OpenOptionsExt;
    if let Ok(md) = std::fs::metadata(src) {
        if let Ok(f) = OpenOptions::new().access_mode(0x100).custom_flags(0x0200_0000).open(dst) {
            let _ = f.set_times(file_times(&md));
        }
    }
}
#[cfg(not(windows))]
fn set_dir_times(_src: &Path, _dst: &Path) {}

/// Supprime de la destination ce qui n'existe plus dans la source (mode Synchroniser).
fn mirror_delete(spec: &TaskSpec, scan: &scan::ScanResult, records: &Mutex<Vec<FileRecord>>, log: &RunLog) {
    use std::collections::HashSet;
    let norm = |p: &Path| display(p).to_lowercase();
    let mut keep: HashSet<String> = scan.items.iter().map(|i| norm(&i.dst)).collect();
    keep.extend(scan.dirs.iter().map(|(_, d)| norm(d)));
    for (_, droot) in &scan.roots {
        let mut files = vec![];
        let mut dirs = vec![];
        let mut stack = vec![droot.clone()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().to_string();
                if scan::excluded(&spec.excludes, &name) && !name.ends_with(TMP_SUFFIX) {
                    continue;
                }
                let Ok(md) = std::fs::symlink_metadata(&p) else { continue };
                if md.is_dir() && !md.file_type().is_symlink() {
                    if !keep.contains(&norm(&p)) {
                        dirs.push(p.clone());
                    }
                    stack.push(p);
                } else if !keep.contains(&norm(&p)) {
                    files.push((p, md.len()));
                }
            }
        }
        for (p, size) in files {
            let mut rec = FileRecord { src: String::new(), dst: display(&p), size, hash: String::new(), status: Status::Deleted, retries: 0, created: false, snapshot: String::new() };
            if spec.dry_run {
                rec.status = Status::Planned("supprimer de la destination".into());
            } else {
                fsutil::clear_readonly(&p);
                if let Err(e) = std::fs::remove_file(&p) {
                    rec.status = Status::Error(format!("suppression impossible : {e}"));
                }
            }
            log.record(&rec);
            records.lock().unwrap().push(rec);
        }
        if !spec.dry_run {
            dirs.sort_by_key(|d| std::cmp::Reverse(d.as_os_str().len()));
            for d in dirs {
                let _ = std::fs::remove_dir(&d);
            }
        }
    }
}

/// Dossier unique de l'exécution, même pour deux exécutions de la même tâche dans la même seconde.
pub(super) fn new_run_dir(spec: &TaskSpec, started: &chrono::DateTime<chrono::Local>, data_dir: &Path) -> io::Result<(String, PathBuf)> {
    let base_id = format!("{}_{}", started.format("%Y-%m-%d_%H%M%S"), report::safe_name(&spec.name));
    let mut id = base_id.clone();
    let mut n = 2;
    let runs = data_dir.join("runs");
    std::fs::create_dir_all(&runs)?;
    // La création échoue si le dossier existe : deux copies parallèles ne peuvent pas prendre le même.
    loop {
        let run_dir = runs.join(&id);
        match std::fs::create_dir(&run_dir) {
            Ok(()) => return Ok((id, run_dir)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                id = format!("{base_id}-{n}");
                n += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Exécute une tâche complète. `data_dir` reçoit le dossier de l'exécution (journal, rapports).
pub fn run_task(spec: &TaskSpec, progress: Arc<Progress>, data_dir: &Path, archive_dir: &Path) -> io::Result<RunSummary> {
    let mut spec = spec.clone();
    spec.vss = Some(vss::Session::of(&spec));
    let mut r = run_one(&spec, progress, data_dir, archive_dir);
    if let Ok(s) = &mut r {
        // Le résumé reste en mémoire dans l'interface : il ne doit pas garder les clichés en vie.
        s.task.vss = None;
    }
    r
}

fn run_one(spec: &TaskSpec, progress: Arc<Progress>, data_dir: &Path, archive_dir: &Path) -> io::Result<RunSummary> {
    // L'archive passe en premier : vers un serveur, elle est créée sur le PC puis envoyée.
    if let Some(p) = &spec.pack {
        return super::pack::run_pack_task(spec, p, progress, data_dir, archive_dir);
    }
    if !spec.remote.is_empty() {
        return super::remote_copy::run_remote_task(spec, progress, data_dir, archive_dir);
    }
    let started = chrono::Local::now();
    let t0 = Instant::now();
    // Identifiant unique, même pour deux exécutions de la même tâche dans la même seconde.
    let (id, run_dir) = new_run_dir(spec, &started, data_dir)?;
    let log = RunLog::create(&run_dir.join("journal.log"))?;
    log.line(&format!("TÂCHE « {} »  mode={}  hachage={}{}", spec.name, spec.mode.label(), spec.algo.label(), if spec.dry_run { "  SIMULATION" } else { "" }));
    for s in &spec.sources {
        log.line(&format!("SOURCE {}", display(s)));
    }
    log.line(&format!("DESTINATION {}", display(&spec.dest)));
    if !spec.pre_note.is_empty() {
        log.line(&spec.pre_note);
    }

    progress.scanning.store(true, Ordering::Relaxed);
    let scan = scan::scan(&spec.sources, &spec.dest, &spec.excludes, &progress);
    progress.scanning.store(false, Ordering::Relaxed);
    let records: Mutex<Vec<FileRecord>> = Mutex::new(vec![]);
    for (p, e) in &scan.errors {
        let rec = FileRecord { src: p.clone(), dst: String::new(), size: 0, hash: String::new(), status: Status::Error(format!("lecture source : {e}")), retries: 0, created: false, snapshot: String::new() };
        progress.errors.fetch_add(1, Ordering::Relaxed);
        log.record(&rec);
        records.lock().unwrap().push(rec);
    }
    for l in &scan.skipped_links {
        log.line(&format!("LIEN   {l}  (lien symbolique ou jonction non suivi)"));
    }

    let src_kind = spec.sources.first().map(|s| fsutil::drive_kind(s)).unwrap_or(fsutil::DriveKind::Unknown);
    let dst_kind = fsutil::drive_kind(&spec.dest);
    let threads = if spec.threads == 0 { fsutil::auto_threads(src_kind, dst_kind, spec.cpu) } else { spec.threads.clamp(1, 64) };
    let threads = if spec.max_threads > 0 { threads.min(spec.max_threads) } else { threads };
    log.line(&format!(
        "ANALYSE {} fichiers, {}  ·  source {}  ·  destination {}  ·  {} threads  ·  processeur {} ({} cœurs)",
        scan.items.len(),
        report::human_bytes(progress.total_bytes.load(Ordering::Relaxed)),
        src_kind.label(),
        dst_kind.label(),
        threads,
        spec.cpu.label(),
        fsutil::cpu_cores()
    ));
    *progress.slots.lock().unwrap() = vec![Default::default(); threads];

    // Garde-fou : la copie tient-elle sur la destination ? Vérifié avant toute écriture, aussi en simulation.
    let space = {
        let (mut write, mut replaced, mut largest) = (0u64, 0u64, 0u64);
        for it in &scan.items {
            if matches!(spec.mode, Mode::Differential | Mode::Mirror) && same_file(it) {
                continue;
            }
            write += it.size;
            if let Ok(d) = std::fs::metadata(&it.dst) {
                if d.is_file() {
                    replaced += d.len();
                    largest = largest.max(d.len());
                }
            }
        }
        space::check_local(&spec.dest, write, replaced, largest.saturating_mul(threads as u64))
    };
    log.line(&space.line());
    let space_abort = !space.ok() && !spec.dry_run;
    if space_abort {
        log.line("COPIE NON LANCÉE faute de place : rien n'a été écrit sur la destination");
    } else if !space.ok() {
        log.line("SIMULATION la copie réelle serait refusée faute de place");
    }
    let skip_all = space_abort;

    // Simulation : test de vitesse réel pour une durée réaliste (fichier test supprimé aussitôt).
    let estimate = if spec.dry_run {
        progress.set_slot(0, "Test de vitesse des supports", "test", 0.0);
        let mut e = speed::Estimate { threads, verify: spec.verify, limit_mbs: spec.bandwidth_mbs as f64, ..Default::default() };
        let mut src_files = vec![];
        for it in &scan.items {
            if matches!(spec.mode, Mode::Differential | Mode::Mirror) && same_file(it) {
                continue;
            }
            e.files += 1;
            e.bytes += it.size;
            src_files.push((it.src.clone(), it.size));
        }
        e.src_media = spec.sources.first().map(|p| speed::media_label(p)).unwrap_or_default();
        speed::test_local(&spec.dest, spec.flush, &mut e);
        e.src_mbs = speed::source_speed(&src_files);
        e.hash_mbs = speed::hash_speed(spec.algo);
        e.compute();
        log.line(&e.line());
        Some(e)
    } else {
        None
    };

    // Dossiers créés par cette copie, pour pouvoir les retirer après un arrêt d'urgence.
    let mut new_dirs: Vec<PathBuf> = vec![];
    if !spec.dry_run && !skip_all {
        let root = fsutil::long_path(&spec.dest);
        if !root.exists() {
            new_dirs.push(root.clone());
        }
        for (_, d) in &scan.dirs {
            // Le dossier et ses parents absents (create_dir_all les crée aussi).
            let mut cur = Some(d.as_path());
            while let Some(c) = cur {
                if c.exists() {
                    break;
                }
                new_dirs.push(c.to_path_buf());
                cur = c.parent();
            }
        }
        // Les fichiers à la racine d'une source dossier ont aussi leur dossier parent.
        let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
        for it in &scan.items {
            if let Some(par) = it.dst.parent() {
                if !seen.insert(par.to_path_buf()) {
                    continue;
                }
                let mut cur = Some(par);
                while let Some(c) = cur {
                    if c.exists() {
                        break;
                    }
                    new_dirs.push(c.to_path_buf());
                    cur = c.parent();
                }
            }
        }
        new_dirs.sort();
        new_dirs.dedup();
        if let Err(e) = std::fs::create_dir_all(fsutil::long_path(&spec.dest)) {
            log.line(&format!("ERREUR destination inaccessible : {e}"));
        }
        for (_, d) in &scan.dirs {
            if let Err(e) = std::fs::create_dir_all(d) {
                log.line(&format!("ERREUR création du dossier {} : {e}", display(d)));
            }
        }
    }

    let copy_acl = spec.copy_acl && !spec.dry_run && !skip_all;
    let (acls, failed) = acl::Acls::start(copy_acl, &spec.sources, &fsutil::long_path(&spec.dest), &scan.dirs, &log);
    let acl_error = |src: String, dst: String, why: String| {
        let rec = FileRecord { src, dst, size: 0, hash: String::new(), status: Status::Error(why), retries: 0, created: false, snapshot: String::new() };
        progress.errors.fetch_add(1, Ordering::Relaxed);
        log.record(&rec);
        records.lock().unwrap().push(rec);
    };
    for (s, d, why) in failed {
        acl_error(display(&s), display(&d), why);
    }

    let restore_priority = fsutil::apply_priority(spec.cpu);
    let limiter = Limiter::new(spec.bandwidth_mbs);
    let session = vss::Session::of(spec);
    let ctx = Ctx { spec, progress: &progress, limiter: limiter.as_ref(), vss: &session, acls: &acls };
    // Les gros fichiers partent en premier : ils ne finissent pas seuls à la fin pendant que les autres threads attendent.
    let mut order: Vec<&Item> = scan.items.iter().collect();
    order.sort_by(|a, b| b.size.cmp(&a.size));
    let (tx, rx) = crossbeam_channel::unbounded::<&Item>();
    if skip_all {
        order.clear();
    }
    for it in order {
        let _ = tx.send(it);
    }
    drop(tx);
    std::thread::scope(|s| {
        for slot in 0..threads {
            let rx = rx.clone();
            let ctx = &ctx;
            let records = &records;
            let log = &log;
            s.spawn(move || {
                let mut buf = AlignedBuf::new(BUF);
                for item in rx.iter() {
                    if ctx.progress.cancelled() {
                        break;
                    }
                    ctx.progress.wait_if_paused();
                    if let Some(rec) = process(ctx, item, slot, &mut buf) {
                        let p = ctx.progress;
                        p.done_files.fetch_add(1, Ordering::Relaxed);
                        match &rec.status {
                            Status::Same => {
                                p.skipped_files.fetch_add(1, Ordering::Relaxed);
                                p.copied_bytes.fetch_add(rec.size, Ordering::Relaxed);
                                p.verified_bytes.fetch_add(rec.size, Ordering::Relaxed);
                            }
                            Status::Error(_) => {
                                p.errors.fetch_add(1, Ordering::Relaxed);
                                // Compte le volume pour que la barre atteigne 100 %.
                                p.copied_bytes.fetch_add(rec.size, Ordering::Relaxed);
                                p.verified_bytes.fetch_add(rec.size, Ordering::Relaxed);
                            }
                            Status::Planned(_) => {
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

    restore_priority();
    let cancelled = progress.cancelled();
    if !cancelled && !spec.dry_run && spec.preserve_times {
        for (s, d) in scan.dirs.iter().rev() {
            set_dir_times(s, d);
        }
    }
    if !cancelled && !skip_all && spec.mode == Mode::Mirror {
        if scan.errors.is_empty() {
            mirror_delete(spec, &scan, &records, &log);
        } else {
            log.line("ATTENTION suppression de synchronisation annulée : la source n'a pas pu être lue entièrement");
        }
    }
    if !cancelled && !skip_all && spec.mode == Mode::Move && !spec.dry_run {
        let mut dirs: Vec<&PathBuf> = scan.dirs.iter().map(|(s, _)| s).collect();
        dirs.sort_by_key(|d| std::cmp::Reverse(d.as_os_str().len()));
        for d in dirs {
            let _ = std::fs::remove_dir(d);
        }
    }

    // Après les suppressions et les déplacements : les accès provisoires ne servent plus.
    for (d, why) in acls.finish(&log) {
        acl_error(String::new(), display(&d), why);
    }

    let mut records = records.into_inner().unwrap();
    let mut rolled_back = 0u64;
    if cancelled && !spec.dry_run && progress.rollback.load(Ordering::Relaxed) {
        rolled_back = rollback(&mut records, &new_dirs, &log);
    }
    for l in session.events() {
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
        errors: count(&|s| s.is_error()),
        bytes: records.iter().filter(|r| matches!(r.status, Status::Ok | Status::Copied | Status::Moved)).map(|r| r.size).sum(),
        threads,
        cancelled,
        rolled_back,
        run_dir: run_dir.clone(),
        archive: None,
        log_seal: String::new(),
        mail_status: String::new(),
        space: Some(space),
        estimate,
        files_snapshot: snapshots(&records),
    };
    report::finalize(&mut summary, &records, &log, archive_dir)?;
    progress.finished.store(true, Ordering::Relaxed);
    Ok(summary)
}

/// Fichiers réellement copiés depuis un cliché.
pub(super) fn snapshots(records: &[FileRecord]) -> u64 {
    records.iter().filter(|r| !r.snapshot.is_empty() && matches!(r.status, Status::Ok | Status::Copied)).count() as u64
}

/// Après un arrêt d'urgence : efface les fichiers et dossiers que cette copie a créés.
/// Les fichiers qui existaient déjà (remplacés) et les fichiers déjà déplacés (source supprimée) sont conservés.
fn rollback(records: &mut [FileRecord], new_dirs: &[PathBuf], log: &RunLog) -> u64 {
    log.line("ARRÊT D'URGENCE effacement de la copie partielle demandé");
    let mut n = 0;
    let mut kept = 0;
    for r in records.iter_mut() {
        if !matches!(r.status, Status::Ok | Status::Copied) {
            continue;
        }
        if !r.created {
            kept += 1;
            continue;
        }
        let p = fsutil::long_path(Path::new(&r.dst));
        fsutil::clear_readonly(&p);
        match std::fs::remove_file(&p) {
            Ok(()) => {
                n += 1;
                r.status = Status::RolledBack;
                r.hash.clear();
                log.record(r);
            }
            Err(e) => log.line(&format!("ERREUR effacement impossible de {} : {e}", r.dst)),
        }
    }
    let mut dirs: Vec<&PathBuf> = new_dirs.iter().collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.as_os_str().len()));
    for d in dirs {
        let _ = std::fs::remove_dir(d);
    }
    if kept > 0 {
        log.line(&format!("CONSERVÉ {kept} fichier(s) qui existaient déjà avant la copie (remplacés, non effacés)"));
    }
    log.line(&format!("EFFACÉ {n} fichier(s) créés par cette copie"));
    n
}

pub(super) fn p_idle(p: &Progress, slot: usize) {
    p.set_slot(slot, "", "", 0.0);
}

/// Revérifie une exécution passée : relit chaque fichier de destination et compare son empreinte.
pub fn reverify(run_dir: &Path, progress: Arc<Progress>) -> io::Result<(u64, u64, Vec<String>)> {
    let recs = report::load_records(run_dir)?;
    let summary = report::load_summary(run_dir)?;
    if summary.task.pack.is_some() {
        let (ok, bad, problems) = super::pack::reverify(&summary, &recs, &progress);
        progress.errors.store(bad, Ordering::Relaxed);
        progress.finished.store(true, Ordering::Relaxed);
        let stamp = chrono::Local::now().format("%Y-%m-%d_%H%M%S");
        let mut txt = format!("Revérification de l'archive du {}\r\nFichiers conformes : {ok}\r\nFichiers en écart : {bad}\r\n", chrono::Local::now().format("%d/%m/%Y %H:%M:%S"));
        for p in &problems {
            txt.push_str(p);
            txt.push_str("\r\n");
        }
        std::fs::write(run_dir.join(format!("reverification_{stamp}.txt")), txt)?;
        return Ok((ok, bad, problems));
    }
    // Fichiers copiés : comparés à l'empreinte enregistrée le jour de la copie.
    // Fichiers « déjà identiques » (aucune empreinte enregistrée) : comparés à la source actuelle.
    let todo: Vec<&FileRecord> = recs
        .iter()
        .filter(|r| !r.dst.is_empty() && (!r.hash.is_empty() || (r.status == Status::Same && !r.src.is_empty())))
        .collect();
    progress.total_files.store(todo.len() as u64, Ordering::Relaxed);
    progress.total_bytes.store(todo.iter().map(|r| if r.hash.is_empty() { r.size * 2 } else { r.size }).sum(), Ordering::Relaxed);
    *progress.slots.lock().unwrap() = vec![Default::default(); 1];
    let mut buf = AlignedBuf::new(BUF);
    let mut sessions = std::collections::BTreeMap::new();
    let (mut ok, mut bad, mut problems) = (0u64, 0u64, vec![]);
    let mut vs_source = 0u64;
    for r in todo {
        if progress.cancelled() {
            break;
        }
        let algo = summary.task.algo;
        let expected = if r.hash.is_empty() {
            vs_source += 1;
            match hash_uncached(algo, &fsutil::long_path(Path::new(&r.src)), Some((&progress, 0)), &mut buf) {
                Ok(h) => h,
                Err(e) => {
                    bad += 1;
                    problems.push(format!("NON VÉRIFIABLE {}  (source illisible : {})", r.dst, e.message()));
                    progress.done_files.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
            }
        } else {
            r.hash.clone()
        };
        let found = if r.dst.starts_with(crate::remote::SCHEME) {
            progress.set_slot(0, &r.dst, "vérification", 0.0);
            super::remote_copy::remote_hash(&mut sessions, &r.dst, algo, &progress).map_err(|e| CopyErr::Io(io::Error::other(e)))
        } else {
            hash_uncached(algo, &fsutil::long_path(Path::new(&r.dst)), Some((&progress, 0)), &mut buf)
        };
        match found {
            Ok(h) if h == expected => ok += 1,
            Ok(h) => {
                bad += 1;
                let what = if r.hash.is_empty() { "DIFFÉRENT DE LA SOURCE" } else { "MODIFIÉ" };
                problems.push(format!("{what}  {}  (attendu {}, trouvé {})", r.dst, short(&expected), short(&h)));
            }
            Err(e) => {
                bad += 1;
                problems.push(format!("ILLISIBLE {}  ({})", r.dst, e.message()));
            }
        }
        progress.done_files.fetch_add(1, Ordering::Relaxed);
        progress.copied_bytes.store(progress.verified_bytes.load(Ordering::Relaxed), Ordering::Relaxed);
    }
    progress.errors.store(bad, Ordering::Relaxed);
    progress.finished.store(true, Ordering::Relaxed);
    let stamp = chrono::Local::now().format("%Y-%m-%d_%H%M%S");
    let mut txt = format!(
        "Revérification du {}\r\nFichiers conformes : {ok}\r\nFichiers en écart : {bad}\r\nDont fichiers « déjà identiques » comparés à la source actuelle : {vs_source}\r\n",
        chrono::Local::now().format("%d/%m/%Y %H:%M:%S")
    );
    for p in &problems {
        txt.push_str(p);
        txt.push_str("\r\n");
    }
    std::fs::write(run_dir.join(format!("reverification_{stamp}.txt")), txt)?;
    Ok((ok, bad, problems))
}
