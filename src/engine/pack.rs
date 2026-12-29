//! Copie dans une archive (version 1.6) : ZIP (Deflate, AES-256), 7z (LZMA2, AES-256) ou RAR (avec WinRAR installé).
//! Chaque fichier est haché pendant l'ajout, puis l'archive est relue et chaque fichier comparé à son empreinte.
use super::fsutil::{self, display};
use super::report::{self, RunLog};
use super::scan::{self, Item};
use super::{space, FileRecord, Mode, Progress, RunSummary, Status, TaskSpec};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PackFormat {
    #[default]
    Zip,
    SevenZ,
    Rar,
}

impl PackFormat {
    pub fn ext(self) -> &'static str {
        match self {
            PackFormat::Zip => "zip",
            PackFormat::SevenZ => "7z",
            PackFormat::Rar => "rar",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            PackFormat::Zip => "ZIP",
            PackFormat::SevenZ => "7z",
            PackFormat::Rar => "RAR",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct PackOptions {
    pub format: PackFormat,
    /// 0 = rapide, 1 = normale, 2 = maximale.
    pub level: u8,
    /// Nom de l'archive sans extension ; vide = nom de la tâche + date.
    #[serde(default)]
    pub name: String,
    /// Mot de passe (jamais enregistré dans les tâches ni dans les journaux).
    #[serde(default, skip_serializing)]
    pub password: String,
    /// Taille des morceaux en octets, 0 = une seule archive.
    #[serde(default)]
    pub split: u64,
}

impl PackOptions {
    pub fn level_label(&self) -> &'static str {
        match self.level {
            0 => "rapide",
            1 => "normale",
            _ => "maximale",
        }
    }
    /// Nom de fichier final (sans « .001 » ni « .part1 »).
    pub fn file_name(&self, task: &str) -> String {
        let base = if self.name.trim().is_empty() {
            format!("{} {}", if task.trim().is_empty() { "Copie" } else { task.trim() }, chrono::Local::now().format("%Y-%m-%d"))
        } else {
            self.name.trim().to_string()
        };
        let clean: String = base.chars().map(|c| if "\\/:*?\"<>|".contains(c) || c.is_control() { '_' } else { c }).collect();
        let ext = format!(".{}", self.format.ext());
        if clean.to_lowercase().ends_with(&ext) {
            clean
        } else {
            format!("{clean}{ext}")
        }
    }
}

/// Emplacement de Rar.exe (WinRAR), s'il est installé.
pub fn find_rar() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("FIDELIS_RAR") {
        let p = PathBuf::from(p);
        return p.is_file().then_some(p);
    }
    #[cfg(windows)]
    {
        let mut cands = vec![];
        for v in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
            if let Ok(d) = std::env::var(v) {
                cands.push(PathBuf::from(d).join("WinRAR").join("Rar.exe"));
            }
        }
        cands.push(PathBuf::from(r"C:\Program Files\WinRAR\Rar.exe"));
        cands.into_iter().find(|p| p.is_file())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

// ───────────────────────── Fichier découpé en morceaux (.001, .002…) ─────────────────────────

/// Fichier vu comme un seul flux, réparti en morceaux de taille fixe (nom.7z.001, nom.7z.002…).
/// Sans découpage, c'est un simple fichier.
pub struct SplitFile {
    base: PathBuf,
    part: u64,
    files: Vec<File>,
    pos: u64,
    len: u64,
    write: bool,
}

impl SplitFile {
    pub fn part_path(base: &Path, part: u64, i: usize) -> PathBuf {
        if part == 0 {
            base.to_path_buf()
        } else {
            let mut s = base.as_os_str().to_owned();
            s.push(format!(".{:03}", i + 1));
            PathBuf::from(s)
        }
    }
    pub fn create(base: &Path, part: u64) -> io::Result<Self> {
        let f = File::create(fsutil::long_path(&Self::part_path(base, part, 0)))?;
        Ok(Self { base: base.to_path_buf(), part, files: vec![f], pos: 0, len: 0, write: true })
    }
    pub fn open(base: &Path, part: u64) -> io::Result<Self> {
        let mut files = vec![];
        let mut len = 0;
        loop {
            let p = fsutil::long_path(&Self::part_path(base, part, files.len()));
            match File::open(&p) {
                Ok(f) => {
                    len += f.metadata()?.len();
                    files.push(f);
                }
                Err(e) if files.is_empty() => return Err(e),
                Err(_) => break,
            }
            if part == 0 {
                break;
            }
        }
        Ok(Self { base: base.to_path_buf(), part, files, pos: 0, len, write: false })
    }
    /// Chemins de tous les morceaux présents.
    pub fn parts(base: &Path, part: u64) -> Vec<PathBuf> {
        let mut v = vec![];
        loop {
            let p = Self::part_path(base, part, v.len());
            if !fsutil::long_path(&p).exists() {
                break;
            }
            v.push(p);
            if part == 0 {
                break;
            }
        }
        v
    }
    fn locate(&mut self) -> io::Result<(usize, u64)> {
        if self.part == 0 {
            return Ok((0, self.pos));
        }
        let i = (self.pos / self.part) as usize;
        while self.files.len() <= i {
            if !self.write {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "morceau d'archive manquant"));
            }
            let p = fsutil::long_path(&Self::part_path(&self.base, self.part, self.files.len()));
            self.files.push(File::options().read(true).write(true).create(true).truncate(true).open(p)?);
        }
        Ok((i, self.pos % self.part))
    }
    pub fn sync(&mut self) -> io::Result<()> {
        for f in &self.files {
            f.sync_all()?;
        }
        Ok(())
    }
}

impl Write for SplitFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let (i, off) = self.locate()?;
        let room = if self.part == 0 { buf.len() } else { (self.part - off).min(buf.len() as u64) as usize };
        let f = &mut self.files[i];
        f.seek(SeekFrom::Start(off))?;
        let n = f.write(&buf[..room])?;
        self.pos += n as u64;
        self.len = self.len.max(self.pos);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        for f in &mut self.files {
            f.flush()?;
        }
        Ok(())
    }
}

impl Read for SplitFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let (i, off) = self.locate()?;
        let mut room = (self.len - self.pos).min(buf.len() as u64);
        if self.part > 0 {
            room = room.min(self.part - off);
        }
        let f = &mut self.files[i];
        f.seek(SeekFrom::Start(off))?;
        let n = f.read(&mut buf[..room as usize])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for SplitFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let np = match to {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::End(d) => self.len as i128 + d as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
        };
        if np < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "position négative"));
        }
        self.pos = np as u64;
        Ok(self.pos)
    }
}

// ───────────────────────── Lecture d'une source avec empreinte ─────────────────────────

struct HashingReader<'a> {
    inner: File,
    hasher: Option<super::hash::Hasher>,
    progress: &'a Progress,
    done: u64,
    size: u64,
    name: String,
}

impl Read for HashingReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.progress.cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "arrêt demandé"));
        }
        self.progress.wait_if_paused();
        let n = self.inner.read(buf)?;
        if let Some(h) = self.hasher.as_mut() {
            h.update(&buf[..n]);
        }
        self.done += n as u64;
        self.progress.copied_bytes.fetch_add(n as u64, Ordering::Relaxed);
        self.progress.set_slot(0, &self.name, "compression", if self.size > 0 { self.done as f32 / self.size as f32 } else { 1.0 });
        Ok(n)
    }
}

/// Nom de l'entrée dans l'archive : chemin relatif à la destination, séparé par « / ».
fn entry_name(it: &Item, dest: &Path) -> String {
    // L'analyse construit les destinations à partir du chemin étendu (\\?\ sous Windows).
    let long = fsutil::long_path(dest);
    let rel = it.dst.strip_prefix(&long).or_else(|_| it.dst.strip_prefix(dest)).unwrap_or(&it.dst);
    rel.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect::<Vec<_>>().join("/")
}

/// Empreinte d'un flux lu jusqu'au bout.
fn hash_stream(algo: super::hash::HashAlgo, r: &mut dyn Read, progress: &Progress, name: &str, size: u64) -> io::Result<String> {
    let mut h = algo.hasher();
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        if progress.cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "arrêt demandé"));
        }
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        done += n as u64;
        progress.verified_bytes.fetch_add(n as u64, Ordering::Relaxed);
        progress.set_slot(0, name, "vérification", if size > 0 { done as f32 / size as f32 } else { 1.0 });
    }
    Ok(h.finish_hex())
}

// ───────────────────────── Tâche « copie en archive » ─────────────────────────

/// Envoie les morceaux de l'archive dans `root` sur le serveur de la tâche : nom provisoire, contrôle de
/// l'empreinte SHA-256 (calculée par le serveur, sinon par relecture), puis renommage. En cas d'échec ou
/// d'arrêt, les morceaux déjà envoyés sont retirés du serveur.
fn upload_parts(spec: &TaskSpec, root: &str, parts: &[PathBuf], log: &RunLog, progress: &Progress) -> Result<(), String> {
    use super::hash::HashAlgo;
    use crate::remote;
    let conn = remote::find(&spec.remote).ok_or_else(|| format!("connexion « {} » introuvable (Paramètres › Connexions)", spec.remote))?;
    log.line(&format!("SERVEUR {}", conn.describe()));
    let mut r = remote::open(&conn).map_err(|e| format!("connexion au serveur : {e}"))?;
    let total: u64 = parts.iter().filter_map(|p| std::fs::metadata(fsutil::long_path(p)).ok()).map(|m| m.len()).sum();
    if let Some((free, _)) = r.space(root) {
        if free < total {
            return Err(format!("place insuffisante sur le serveur ({} libres pour {})", report::human_bytes(free), report::human_bytes(total)));
        }
    }
    remote::mkdir_all(r.as_mut(), root).map_err(|e| format!("création de {root} : {e}"))?;
    let mut sent: Vec<String> = vec![];
    let mut done = 0u64;
    let res = (|| -> Result<(), String> {
        for p in parts {
            if progress.cancelled() {
                return Err("arrêt demandé".into());
            }
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
            let dst = remote::join(root, &name);
            let tmp = remote::join(root, &format!("{name}.fidelis-tmp"));
            let len = std::fs::metadata(fsutil::long_path(p)).map_err(|e| e.to_string())?.len();
            let want = super::hash::hash_file(HashAlgo::Sha256, p).map_err(|e| e.to_string())?;
            progress.set_slot(0, &name, "envoi au serveur", 0.0);
            let mut f = File::open(fsutil::long_path(p)).map_err(|e| e.to_string())?;
            let mut reader = ProgressReader { inner: &mut f, done: &mut done, total, progress, name: &name };
            r.put(&tmp, &mut reader, len).map_err(|e| format!("envoi de {name} : {e}"))?;
            sent.push(tmp.clone());
            let got = match r.server_sha256(&tmp) {
                Some(h) => h,
                None => {
                    let mut h = HashAlgo::Sha256.hasher();
                    r.get(&tmp, &mut |b| {
                        h.update(b);
                        Ok(())
                    })
                    .map_err(|e| format!("relecture de {name} sur le serveur : {e}"))?;
                    h.finish_hex()
                }
            };
            if !got.eq_ignore_ascii_case(&want) {
                return Err(format!("{name} : empreinte DIFFÉRENTE sur le serveur"));
            }
            let _ = r.remove_file(&dst);
            r.rename(&tmp, &dst).map_err(|e| format!("renommage de {name} : {e}"))?;
            sent.pop();
            sent.push(dst.clone());
            log.line(&format!("ENVOI  {}  ·  {}  ·  SHA-256 {}  vérifié sur le serveur", remote::display(&spec.remote, &dst), report::human_bytes(len), want));
        }
        Ok(())
    })();
    if let Err(e) = &res {
        for p in &sent {
            let _ = r.remove_file(p);
        }
        log.line(&format!("ERREUR envoi de l'archive au serveur : {e} (morceaux déjà envoyés retirés)"));
    }
    res
}

/// Lecteur qui fait avancer la barre de l'envoi et s'interrompt sur arrêt.
struct ProgressReader<'a> {
    inner: &'a mut File,
    done: &'a mut u64,
    total: u64,
    progress: &'a Progress,
    name: &'a str,
}

impl Read for ProgressReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.progress.cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "arrêt demandé"));
        }
        let n = self.inner.read(buf)?;
        *self.done += n as u64;
        if self.total > 0 {
            self.progress.set_slot(0, self.name, "envoi au serveur", *self.done as f32 / self.total as f32);
        }
        Ok(n)
    }
}

pub fn run_pack_task(spec: &TaskSpec, opts: &PackOptions, progress: Arc<Progress>, data_dir: &Path, archive_dir: &Path) -> io::Result<RunSummary> {
    let started = chrono::Local::now();
    let t0 = Instant::now();
    let (id, run_dir) = super::copy::new_run_dir(spec, &started, data_dir)?;
    let log = RunLog::create(&run_dir.join("journal.log"))?;
    let file_name = opts.file_name(&spec.name);
    // Vers un serveur (NAS, cloud) : l'archive est créée et vérifiée dans un dossier temporaire du PC,
    // puis envoyée ; l'empreinte de chaque morceau est contrôlée sur le serveur.
    let remote_root = (!spec.remote.is_empty()).then(|| crate::remote::norm_path(&spec.dest.to_string_lossy()));
    let local_dest = match &remote_root {
        Some(_) => std::env::temp_dir().join("FidelisCopy-archive").join(&id),
        None => spec.dest.clone(),
    };
    let target = local_dest.join(&file_name);
    let shown_target = match &remote_root {
        Some(root) => crate::remote::display(&spec.remote, &crate::remote::join(root, &file_name)),
        None => display(&target),
    };
    log.line(&format!(
        "TÂCHE « {} »  archive {} (compression {}){}{}  hachage={}{}",
        spec.name,
        opts.format.label(),
        opts.level_label(),
        if opts.password.is_empty() { "" } else { ", chiffrée AES-256" },
        if opts.split > 0 { format!(", morceaux de {}", report::human_bytes(opts.split)) } else { String::new() },
        spec.algo.label(),
        if spec.dry_run { "  SIMULATION" } else { "" }
    ));
    for s in &spec.sources {
        log.line(&format!("SOURCE {}", display(s)));
    }
    log.line(&format!("DESTINATION {shown_target}"));
    if spec.mode != Mode::All {
        log.line(&format!("NOTE   en archive, tous les fichiers des sources sont ajoutés (le mode « {} » ne s'applique pas)", spec.mode.label()));
    }

    progress.scanning.store(true, Ordering::Relaxed);
    // Les chemins de destination servent seulement à nommer les entrées de l'archive.
    let mut scan = scan::scan(&spec.sources, &local_dest, &spec.excludes, &progress);
    progress.scanning.store(false, Ordering::Relaxed);
    let mut records: Vec<FileRecord> = vec![];
    for (p, e) in &scan.errors {
        let rec = FileRecord { src: p.clone(), dst: String::new(), size: 0, hash: String::new(), status: Status::Error(format!("lecture source : {e}")), retries: 0, created: false, snapshot: String::new() };
        progress.errors.fetch_add(1, Ordering::Relaxed);
        log.record(&rec);
        records.push(rec);
    }
    // Fichiers ouverts ailleurs : lus dans un cliché instantané. Sans cliché, le fichier est signalé en erreur
    // et le reste de l'archive est créé normalement.
    let files_total = scan.items.len() as u64;
    let session = super::vss::Session::of(spec);
    let mut locked: Vec<PathBuf> = vec![];
    let mut items = vec![];
    for it in std::mem::take(&mut scan.items) {
        use super::vss;
        if progress.cancelled() || !vss::probe(&it.src).is_err_and(|e| vss::is_lock(&e)) {
            items.push(it);
            continue;
        }
        let mut rec = FileRecord { src: display(&it.src), dst: format!("{} › {}", shown_target, entry_name(&it, &local_dest)), size: it.size, hash: String::new(), status: Status::Ok, retries: 0, created: false, snapshot: String::new() };
        let r = if opts.format == PackFormat::Rar && session.enabled() {
            Err("WinRAR ne peut pas lire le cliché instantané, choisissez le format ZIP ou 7z".to_string())
        } else if spec.dry_run {
            Err(session.plan(&it.src))
        } else {
            session.shadow_item(&it)
        };
        match r {
            Ok(s) => items.push(s),
            Err(e) => {
                progress.done_files.fetch_add(1, Ordering::Relaxed);
                progress.copied_bytes.fetch_add(it.size, Ordering::Relaxed);
                progress.verified_bytes.fetch_add(it.size, Ordering::Relaxed);
                rec.status = if spec.dry_run {
                    Status::Planned(e)
                } else {
                    progress.errors.fetch_add(1, Ordering::Relaxed);
                    Status::Error(format!("{} : {e}", vss::LOCKED))
                };
                log.record(&rec);
                records.push(rec);
                locked.push(it.src);
            }
        }
    }
    scan.items = items;
    for l in session.events() {
        log.line(&l);
    }
    let total: u64 = scan.items.iter().map(|i| i.size).sum();
    log.line(&format!("ANALYSE {} fichiers, {}", scan.items.len(), report::human_bytes(total)));
    *progress.slots.lock().unwrap() = vec![Default::default(); 1];

    // Place : l'archive ne dépasse pas le total des sources (au pire, pas de compression).
    // Vers un serveur, c'est la place du dossier temporaire qui compte d'abord ; celle du serveur est demandée à l'envoi.
    let space_dir = if remote_root.is_some() { std::env::temp_dir() } else { spec.dest.clone() };
    let space = space::check_local(&space_dir, total, 0, 0);
    log.line(&space.line());
    if !space.ok() {
        log.line("ATTENTION la place libre est inférieure au total des sources : l'archive compressée peut tenir, mais ce n'est pas garanti");
    }

    let dst_of = |it: &Item| format!("{} › {}", shown_target, entry_name(it, &local_dest));
    let mut archive_info: Option<String> = None;
    if spec.dry_run {
        for it in &scan.items {
            let rec = FileRecord { src: display(&it.src), dst: dst_of(it), size: it.size, hash: String::new(), status: Status::Planned("ajout à l'archive".into()), retries: 0, created: false, snapshot: String::new() };
            progress.done_files.fetch_add(1, Ordering::Relaxed);
            progress.copied_bytes.fetch_add(it.size, Ordering::Relaxed);
            progress.verified_bytes.fetch_add(it.size, Ordering::Relaxed);
            log.record(&rec);
            records.push(rec);
        }
    } else if !scan.items.is_empty() {
        if let Err(e) = std::fs::create_dir_all(fsutil::long_path(&local_dest)) {
            log.line(&format!("ERREUR destination inaccessible : {e}"));
        }
        // Une archive du même nom est remplacée : on retire d'abord ses anciens morceaux.
        for p in existing_parts(&target, opts) {
            let _ = std::fs::remove_file(fsutil::long_path(&p));
        }
        let restore_priority = fsutil::apply_priority(spec.cpu);
        // Les noms des entrées sont calculés par rapport au dossier où l'archive est réellement créée.
        let mut wspec = TaskSpec { dest: local_dest.clone(), remote: String::new(), ..spec.clone() };
        // WinRAR parcourt lui-même les sources : les fichiers verrouillés lui sont retirés, sinon il échouerait.
        wspec.excludes.extend(locked.iter().map(|p| display(p)));
        let res = match opts.format {
            PackFormat::Zip => write_zip(&wspec, opts, &target, &scan.items, &progress),
            PackFormat::SevenZ => write_7z(&wspec, opts, &target, &scan.items, &progress),
            PackFormat::Rar => write_rar(&wspec, opts, &target, &scan.items, &progress),
        };
        restore_priority();
        match res {
            Ok(hashes) => {
                let parts = existing_parts(&target, opts);
                let size: u64 = parts.iter().filter_map(|p| std::fs::metadata(fsutil::long_path(p)).ok()).map(|m| m.len()).sum();
                let info = format!(
                    "ARCHIVE {}  ·  {} morceau(x)  ·  {} pour {} de sources ({:.0} %)",
                    shown_target,
                    parts.len(),
                    report::human_bytes(size),
                    report::human_bytes(total),
                    if total > 0 { size as f64 * 100.0 / total as f64 } else { 100.0 }
                );
                log.line(&info);
                archive_info = Some(info);
                // Relecture : chaque fichier de l'archive comparé à l'empreinte prise pendant l'ajout.
                let found = if spec.verify && !progress.cancelled() {
                    let names: Vec<(String, u64)> = scan.items.iter().map(|it| (entry_name(it, &local_dest), it.size)).collect();
                    match verify(spec.algo, opts, &target, &names, &progress) {
                        Ok(m) => Some(m),
                        Err(e) => {
                            log.line(&format!("ERREUR relecture de l'archive impossible : {e}"));
                            Some(Default::default())
                        }
                    }
                } else {
                    None
                };
                // Envoi au serveur, morceau par morceau, avec contrôle de l'empreinte de chaque morceau envoyé.
                let upload_err = match &remote_root {
                    Some(root) if !progress.cancelled() => upload_parts(spec, root, &parts, &log, &progress).err(),
                    _ => None,
                };
                for (it, h) in scan.items.iter().zip(hashes) {
                    let name = entry_name(it, &local_dest);
                    let status = match (&found, &h) {
                        (_, None) => Status::Error("non ajouté à l'archive (arrêt)".into()),
                        _ if upload_err.is_some() => Status::Error(format!("envoi de l'archive au serveur : {}", upload_err.as_deref().unwrap_or_default())),
                        (None, Some(_)) => Status::Copied,
                        (Some(m), Some(h)) => match m.get(&name) {
                            Some(v) if v == h => Status::Ok,
                            Some(_) => Status::Error("EMPREINTE DIFFÉRENTE dans l'archive".into()),
                            None => Status::Error("absent de l'archive à la relecture".into()),
                        },
                    };
                    if status.is_error() {
                        progress.errors.fetch_add(1, Ordering::Relaxed);
                    }
                    progress.done_files.fetch_add(1, Ordering::Relaxed);
                    let rec = FileRecord { src: display(&it.src), dst: dst_of(it), size: it.size, hash: h.unwrap_or_default(), status, retries: 0, created: true, snapshot: it.shadow.as_ref().map(|s| s.time.clone()).unwrap_or_default() };
                    log.record(&rec);
                    records.push(rec);
                }
            }
            Err(e) => {
                log.line(&format!("ERREUR création de l'archive : {e}"));
                for it in &scan.items {
                    let rec = FileRecord { src: display(&it.src), dst: dst_of(it), size: it.size, hash: String::new(), status: Status::Error(format!("archive : {e}")), retries: 0, created: false, snapshot: String::new() };
                    progress.errors.fetch_add(1, Ordering::Relaxed);
                    progress.done_files.fetch_add(1, Ordering::Relaxed);
                    records.push(rec);
                }
            }
        }
        // Une archive interrompue ou fausse est inutilisable : elle est retirée.
        if progress.cancelled() {
            for p in existing_parts(&target, opts) {
                let _ = std::fs::remove_file(fsutil::long_path(&p));
            }
            log.line("ARRÊT archive incomplète supprimée de la destination");
        }
        if remote_root.is_some() {
            let _ = std::fs::remove_dir_all(fsutil::long_path(&local_dest));
        }
    }
    progress.set_slot(0, "", "", 0.0);

    let ended = chrono::Local::now();
    let count = |f: &dyn Fn(&Status) -> bool| records.iter().filter(|r| f(&r.status)).count() as u64;
    let mut summary = RunSummary {
        id,
        task: spec.clone(),
        started: started.format("%d/%m/%Y %H:%M:%S").to_string(),
        ended: ended.format("%d/%m/%Y %H:%M:%S").to_string(),
        seconds: t0.elapsed().as_secs_f64(),
        files_total,
        files_ok: count(&|s| matches!(s, Status::Ok | Status::Copied)),
        files_same: 0,
        files_deleted: 0,
        errors: count(&|s| s.is_error()),
        bytes: records.iter().filter(|r| matches!(r.status, Status::Ok | Status::Copied)).map(|r| r.size).sum(),
        threads: 1,
        cancelled: progress.cancelled(),
        rolled_back: 0,
        run_dir: run_dir.clone(),
        archive: None,
        log_seal: String::new(),
        mail_status: String::new(),
        space: Some(space),
        estimate: None,
        files_snapshot: super::copy::snapshots(&records),
    };
    let _ = archive_info;
    report::finalize(&mut summary, &records, &log, archive_dir)?;
    progress.finished.store(true, Ordering::Relaxed);
    Ok(summary)
}

/// Morceaux existants de l'archive (un seul fichier sans découpage).
pub fn existing_parts(target: &Path, opts: &PackOptions) -> Vec<PathBuf> {
    if opts.format == PackFormat::Rar {
        if opts.split == 0 {
            return if fsutil::long_path(target).exists() { vec![target.to_path_buf()] } else { vec![] };
        }
        let stem = target.with_extension("");
        let mut v = vec![];
        for i in 1.. {
            let p = PathBuf::from(format!("{}.part{}.rar", stem.display(), i));
            let p2 = PathBuf::from(format!("{}.part{:02}.rar", stem.display(), i));
            let p3 = PathBuf::from(format!("{}.part{:03}.rar", stem.display(), i));
            match [p, p2, p3].into_iter().find(|p| fsutil::long_path(p).exists()) {
                Some(p) => v.push(p),
                None => break,
            }
        }
        return v;
    }
    SplitFile::parts(target, opts.split)
}

/// Fichier déjà compressé (photo, vidéo, archive…) : le recompresser coûte beaucoup de temps pour un gain nul.
/// On l'enregistre tel quel. Repéré par son extension, ou par un essai rapide de compression sur son début.
fn incompressible(it: &Item) -> bool {
    const EXT: &[&str] = &[
        "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "avif", "mp4", "m4v", "mov", "mkv", "avi", "wmv", "webm", "mp3", "m4a", "aac", "flac", "ogg", "opus", "wma", "zip", "7z", "rar", "gz", "tgz", "bz2", "xz", "zst", "lz4", "cab", "msi", "iso", "docx", "xlsx", "pptx", "odt", "ods", "odp", "jar", "apk", "epub",
    ];
    if it.size < 4096 {
        return false;
    }
    let ext = it.src.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if EXT.contains(&ext.as_str()) {
        return true;
    }
    let mut buf = vec![0u8; 256 * 1024];
    let Ok(mut f) = File::open(fsutil::long_path(it.reader())) else { return false };
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    let mut e = flate2::write::DeflateEncoder::new(Vec::with_capacity(n), flate2::Compression::fast());
    if e.write_all(&buf[..n]).is_err() {
        return false;
    }
    e.finish().map(|c| c.len() as f64 > n as f64 * 0.97).unwrap_or(false)
}

fn open_source(it: &Item) -> io::Result<File> {
    File::open(fsutil::long_path(it.reader()))
}

fn write_zip(spec: &TaskSpec, opts: &PackOptions, target: &Path, items: &[Item], progress: &Progress) -> io::Result<Vec<Option<String>>> {
    use zip::write::SimpleFileOptions;
    let out = SplitFile::create(target, opts.split)?;
    let mut z = zip::ZipWriter::new(out);
    let level = match opts.level {
        0 => 1,
        1 => 6,
        _ => 9,
    };
    let mut hashes = vec![];
    for it in items {
        if progress.cancelled() {
            hashes.push(None);
            continue;
        }
        let name = entry_name(it, &spec.dest);
        let mut o = if incompressible(it) {
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)
        } else {
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(level))
        }
        .large_file(it.size >= 0xFFFF_0000);
        if let Ok(t) = it.md.modified() {
            let dt: chrono::DateTime<chrono::Local> = t.into();
            use chrono::{Datelike, Timelike};
            if let Ok(d) = zip::DateTime::from_date_and_time(dt.year().clamp(1980, 2107) as u16, dt.month() as u8, dt.day() as u8, dt.hour() as u8, dt.minute() as u8, dt.second() as u8) {
                o = o.last_modified_time(d);
            }
        }
        let res = (|| -> io::Result<String> {
            if opts.password.is_empty() {
                z.start_file(name.clone(), o).map_err(io::Error::other)?;
            } else {
                z.start_file(name.clone(), o.with_aes_encryption(zip::AesMode::Aes256, &opts.password)).map_err(io::Error::other)?;
            }
            let mut r = HashingReader { inner: open_source(it)?, hasher: Some(spec.algo.hasher()), progress, done: 0, size: it.size, name: name.clone() };
            io::copy(&mut r, &mut z)?;
            Ok(r.hasher.take().unwrap().finish_hex())
        })();
        match res {
            Ok(h) => hashes.push(Some(h)),
            Err(e) if progress.cancelled() => {
                let _ = e;
                hashes.push(None);
            }
            Err(e) => return Err(io::Error::new(e.kind(), format!("{} : {e}", display(&it.src)))),
        }
    }
    let mut out = z.finish().map_err(io::Error::other)?;
    out.flush()?;
    if spec.flush {
        out.sync()?;
    }
    Ok(hashes)
}

fn write_7z(spec: &TaskSpec, opts: &PackOptions, target: &Path, items: &[Item], progress: &Progress) -> io::Result<Vec<Option<String>>> {
    use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderConfiguration};
    let out = SplitFile::create(target, opts.split)?;
    let mut w = ArchiveWriter::new(out).map_err(io::Error::other)?;
    let level = match opts.level {
        0 => 1,
        1 => 5,
        _ => 9,
    };
    // Plusieurs threads, en bornant la mémoire (le niveau 9 utilise un dictionnaire de 64 Mo, environ 700 Mo par thread).
    let cores = fsutil::cpu_cores() as u32;
    let threads = match opts.level {
        0 => cores.clamp(1, 8),
        1 => cores.clamp(1, 4),
        _ => cores.clamp(1, 2),
    };
    let lz: EncoderConfiguration = if threads > 1 { Lzma2Options::from_level_mt(level, threads, 0) } else { Lzma2Options::from_level(level) }.into();
    let copy: EncoderConfiguration = sevenz_rust2::EncoderMethod::COPY.into();
    let methods = |c: &EncoderConfiguration| -> Vec<EncoderConfiguration> {
        if opts.password.is_empty() {
            vec![c.clone()]
        } else {
            vec![AesEncoderOptions::new(opts.password.as_str().into()).into(), c.clone()]
        }
    };
    w.set_encrypt_header(!opts.password.is_empty());
    let mut hashes = vec![];
    for it in items {
        if progress.cancelled() {
            hashes.push(None);
            continue;
        }
        let name = entry_name(it, &spec.dest);
        w.set_content_methods(methods(if incompressible(it) { &copy } else { &lz }));
        let entry = ArchiveEntry::from_path(fsutil::long_path(it.reader()), name.clone());
        let mut r = HashingReader { inner: open_source(it)?, hasher: Some(spec.algo.hasher()), progress, done: 0, size: it.size, name };
        match w.push_archive_entry(entry, Some(&mut r)) {
            Ok(_) => hashes.push(Some(r.hasher.take().unwrap().finish_hex())),
            Err(_) if progress.cancelled() => hashes.push(None),
            Err(e) => return Err(io::Error::other(format!("{} : {e}", display(&it.src)))),
        }
    }
    let mut out = w.finish()?;
    out.flush()?;
    if spec.flush {
        out.sync()?;
    }
    Ok(hashes)
}

fn rar_cmd(rar: &Path) -> std::process::Command {
    #[allow(unused_mut)]
    let mut c = std::process::Command::new(rar);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

fn write_rar(spec: &TaskSpec, opts: &PackOptions, target: &Path, items: &[Item], progress: &Progress) -> io::Result<Vec<Option<String>>> {
    let rar = find_rar().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "WinRAR (Rar.exe) introuvable sur ce PC"))?;
    // Les empreintes des sources sont prises avant l'ajout, fichier par fichier.
    let mut hashes = vec![];
    for it in items {
        if progress.cancelled() {
            hashes.push(None);
            continue;
        }
        let name = entry_name(it, &spec.dest);
        let mut r = HashingReader { inner: open_source(it)?, hasher: Some(spec.algo.hasher()), progress, done: 0, size: it.size, name };
        io::copy(&mut r, &mut io::sink())?;
        hashes.push(Some(r.hasher.take().unwrap().finish_hex()));
    }
    if progress.cancelled() {
        return Ok(hashes);
    }
    progress.set_slot(0, &display(target), "compression WinRAR", 0.5);
    let mut c = rar_cmd(&rar);
    c.arg("a").arg("-r").arg("-ep1").arg("-ma5").arg("-y").arg("-idq").arg(format!("-m{}", match opts.level {
        0 => 1,
        1 => 3,
        _ => 5,
    }));
    if !opts.password.is_empty() {
        c.arg(format!("-hp{}", opts.password));
    }
    if opts.split > 0 {
        c.arg(format!("-v{}b", opts.split));
    }
    for x in &spec.excludes {
        if !x.trim().is_empty() {
            c.arg(format!("-x{}", x.trim()));
        }
    }
    c.arg(fsutil::long_path(target));
    for s in &spec.sources {
        c.arg(s);
    }
    let out = c.output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!("WinRAR a échoué (code {}) : {}", out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stderr).trim())));
    }
    Ok(hashes)
}

/// Relit l'archive et renvoie l'empreinte de chaque entrée (nom avec « / » → empreinte).
fn verify(algo: super::hash::HashAlgo, opts: &PackOptions, target: &Path, names: &[(String, u64)], progress: &Progress) -> io::Result<std::collections::HashMap<String, String>> {
    let mut m = std::collections::HashMap::new();
    let size_of: std::collections::HashMap<String, u64> = names.iter().cloned().collect();
    match opts.format {
        PackFormat::Zip => {
            let mut z = zip::ZipArchive::new(SplitFile::open(target, opts.split)?).map_err(io::Error::other)?;
            for i in 0..z.len() {
                let mut f = if opts.password.is_empty() { z.by_index(i) } else { z.by_index_decrypt(i, opts.password.as_bytes()) }.map_err(io::Error::other)?;
                if f.is_dir() {
                    continue;
                }
                let name = f.name().to_string();
                let size = size_of.get(&name).copied().unwrap_or(f.size());
                let h = hash_stream(algo, &mut f, progress, &name, size)?;
                m.insert(name, h);
            }
        }
        PackFormat::SevenZ => {
            let pw = if opts.password.is_empty() { sevenz_rust2::Password::empty() } else { opts.password.as_str().into() };
            let mut r = sevenz_rust2::ArchiveReader::new(SplitFile::open(target, opts.split)?, pw).map_err(io::Error::other)?;
            let mut err: Option<io::Error> = None;
            r.for_each_entries(|e, rd| {
                if e.is_directory {
                    return Ok(true);
                }
                let size = size_of.get(&e.name).copied().unwrap_or(e.size);
                match hash_stream(algo, rd, progress, &e.name, size) {
                    Ok(h) => {
                        m.insert(e.name.clone(), h);
                        Ok(true)
                    }
                    Err(x) => {
                        err = Some(x);
                        Ok(false)
                    }
                }
            })
            .map_err(io::Error::other)?;
            if let Some(e) = err {
                return Err(e);
            }
        }
        PackFormat::Rar => {
            let rar = find_rar().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "WinRAR (Rar.exe) introuvable"))?;
            let first = existing_parts(target, opts).into_iter().next().unwrap_or_else(|| target.to_path_buf());
            for (name, size) in names {
                if progress.cancelled() {
                    break;
                }
                let name = name.clone();
                let mut c = rar_cmd(&rar);
                c.arg("p").arg("-inul").arg("-y");
                c.arg(if opts.password.is_empty() { "-p-".to_string() } else { format!("-p{}", opts.password) });
                c.arg(fsutil::long_path(&first)).arg(name.replace('/', "\\"));
                c.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
                let mut child = c.spawn()?;
                let h = hash_stream(algo, child.stdout.as_mut().unwrap(), progress, &name, *size);
                let st = child.wait()?;
                if let (Ok(h), true) = (h, st.success()) {
                    m.insert(name, h);
                }
            }
        }
    }
    Ok(m)
}

/// Revérifie une copie en archive : relit l'archive et compare chaque fichier à l'empreinte du jour de la copie.
pub fn reverify(summary: &RunSummary, recs: &[FileRecord], progress: &Progress) -> (u64, u64, Vec<String>) {
    let Some(opts) = &summary.task.pack else { return (0, 0, vec![]) };
    let todo: Vec<&FileRecord> = recs.iter().filter(|r| !r.hash.is_empty() && r.dst.contains(" › ")).collect();
    let Some(first) = todo.first() else { return (0, 0, vec![]) };
    let shown = first.dst.split(" › ").next().unwrap_or_default().to_string();
    // Archive sur un serveur : ses morceaux sont rapatriés dans un dossier temporaire pour la relire.
    // Un dossier par revérification : deux lancées en même temps ne doivent pas s'effacer l'une l'autre.
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp_dir = std::env::temp_dir().join(format!("FidelisCopy-reverif-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let target = if shown.starts_with(crate::remote::SCHEME) {
        match fetch_remote(&shown, opts, &tmp_dir) {
            Ok(t) => t,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                return (0, todo.len() as u64, vec![format!("ARCHIVE ILLISIBLE {shown}  (rapatriement depuis le serveur : {e})")]);
            }
        }
    } else {
        PathBuf::from(&shown)
    };
    let names: Vec<(String, u64)> = todo.iter().map(|r| (r.dst.split(" › ").nth(1).unwrap_or_default().to_string(), r.size)).collect();
    progress.total_files.store(todo.len() as u64, Ordering::Relaxed);
    progress.total_bytes.store(names.iter().map(|n| n.1).sum(), Ordering::Relaxed);
    *progress.slots.lock().unwrap() = vec![Default::default(); 1];
    let (mut ok, mut bad, mut problems) = (0u64, 0u64, vec![]);
    match verify(summary.task.algo, opts, &target, &names, progress) {
        Ok(m) => {
            for r in todo {
                let name = r.dst.split(" › ").nth(1).unwrap_or_default();
                match m.get(name) {
                    Some(h) if *h == r.hash => ok += 1,
                    Some(_) => {
                        bad += 1;
                        problems.push(format!("ÉCART {}", r.dst));
                    }
                    None => {
                        bad += 1;
                        problems.push(format!("ABSENT {}", r.dst));
                    }
                }
                progress.done_files.fetch_add(1, Ordering::Relaxed);
            }
        }
        Err(e) => {
            bad = todo.len() as u64;
            problems.push(format!("ARCHIVE ILLISIBLE {shown}  ({e}){}", " — une archive chiffrée ne peut être revérifiée qu'en l'ouvrant avec son mot de passe (7-Zip, WinRAR)"));
        }
    }
    let _ = std::fs::remove_dir_all(&tmp_dir);
    (ok, bad, problems)
}

/// Télécharge l'archive (et ses morceaux) depuis le serveur dans `dir`, renvoie le chemin local du premier.
fn fetch_remote(shown: &str, opts: &PackOptions, dir: &Path) -> Result<PathBuf, String> {
    use crate::remote;
    let (conn, path) = remote::parse_display(shown).ok_or("chemin distant invalide")?;
    let c = remote::find(&conn).ok_or_else(|| format!("connexion « {conn} » introuvable"))?;
    let mut r = remote::open(&c).map_err(|e| e.to_string())?;
    let name = path.rsplit('/').next().unwrap_or_default().to_string();
    let parent = path[..path.len() - name.len()].to_string();
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    // Morceaux présents sur le serveur : même nom, ou nom.001, .002… (ou .partN.rar).
    let listed: Vec<String> = r.list(&parent).map_err(|e| e.to_string())?.into_iter().map(|e| e.name).collect();
    let stem = name.strip_suffix(".rar").unwrap_or(&name).to_string();
    let mut wanted: Vec<String> = listed
        .into_iter()
        .filter(|n| {
            *n == name
                || (opts.split > 0 && n.strip_prefix(&format!("{name}.")).is_some_and(|x| x.len() == 3 && x.chars().all(|c| c.is_ascii_digit())))
                || (opts.format == PackFormat::Rar && n.starts_with(&format!("{stem}.part")) && n.ends_with(".rar"))
        })
        .collect();
    wanted.sort();
    if wanted.is_empty() {
        return Err(format!("{name} est absent du serveur"));
    }
    for n in &wanted {
        let mut f = File::create(dir.join(n)).map_err(|e| e.to_string())?;
        r.get(&remote::join(&parent, n), &mut |b| f.write_all(b)).map_err(|e| format!("{n} : {e}"))?;
    }
    Ok(dir.join(&name))
}
