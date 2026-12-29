//! Copie des fichiers ouverts (version 1.8) : cliché instantané Windows (VSS).
//!
//! Quand un fichier source est verrouillé par un autre programme, il est lu dans une photo du disque
//! prise par Windows. Créer cette photo exige les droits administrateur : un petit processus auxiliaire
//! (le même exécutable, option `--vss-helper`) est lancé avec la confirmation de Windows, une seule fois
//! par tâche. Il dialogue par un canal nommé et garde les clichés en vie ; dès que la tâche se termine,
//! ou si Fidelis Copy est fermé, le canal se ferme et Windows supprime les clichés.
use super::scan::Item;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Fichier à lire dans le cliché, avec l'heure de celui-ci (« 22:41:07 »).
#[derive(Clone, Debug, PartialEq)]
pub struct Shadow {
    pub path: PathBuf,
    pub time: String,
}

#[derive(Clone, Debug)]
struct Snap {
    device: String,
    time: String,
}

/// Clichés d'une exécution, partagés par tous ses threads et toutes ses destinations.
pub struct Session {
    enabled: bool,
    /// Peut-on afficher la demande de droits administrateur ? Non pour une tâche planifiée.
    prompt: bool,
    st: Mutex<State>,
}

#[derive(Default)]
struct State {
    vols: HashMap<String, Result<Snap, String>>,
    /// Refus ou échec valable pour toute la tâche : on ne redemande pas à chaque fichier.
    fatal: Option<String>,
    events: Vec<String>,
    #[cfg(windows)]
    helper: Option<win::Helper>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Session(enabled={})", self.enabled)
    }
}

/// Le fichier est-il verrouillé par un autre programme ?
pub fn is_lock(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(32) | Some(33)) && (cfg!(windows) || demo_pattern().is_some())
}

/// Hors Windows (développement, tests, captures du manuel) : motif des fichiers réputés verrouillés.
#[cfg(not(windows))]
fn demo_pattern() -> Option<String> {
    std::env::var("FIDELIS_DEMO_LOCKED").ok().filter(|s| !s.is_empty())
}
#[cfg(windows)]
fn demo_pattern() -> Option<String> {
    None
}

/// Simule un verrou hors Windows ; sans effet sous Windows, où le verrou est réel.
pub fn demo_lock(p: &Path) -> io::Result<()> {
    if let Some(pat) = demo_pattern() {
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if super::scan::glob_match(&pat, &name) {
            return Err(io::Error::from_raw_os_error(32));
        }
    }
    Ok(())
}

pub const LOCKED: &str = "fichier ouvert et verrouillé par un autre programme";

/// Essaie d'ouvrir et de lire le début d'une source, sans la copier.
pub fn probe(p: &Path) -> io::Result<()> {
    use std::io::Read;
    let mut f = super::copy::open_src(p)?;
    f.read(&mut [0u8; 1]).map(|_| ())
}

impl Session {
    pub fn new(enabled: bool, prompt: bool) -> Arc<Session> {
        Arc::new(Session { enabled, prompt, st: Mutex::default() })
    }

    /// Session d'une tâche : celle déjà partagée entre ses destinations, sinon une nouvelle.
    pub fn of(spec: &super::TaskSpec) -> Arc<Session> {
        spec.vss.clone().unwrap_or_else(|| {
            use std::io::IsTerminal;
            let prompt = match spec.origin.as_str() {
                "planifiee" => false,
                "commande" => io::stdin().is_terminal(),
                _ => true,
            };
            Session::new(spec.open_files, prompt)
        })
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Lignes de journal : clichés créés ou refusés.
    pub fn events(&self) -> Vec<String> {
        self.st.lock().unwrap().events.clone()
    }

    /// Un cliché du disque de ce fichier existe-t-il déjà (ou a-t-il déjà échoué) ?
    pub fn ready(&self, src: &Path) -> bool {
        let st = self.st.lock().unwrap();
        st.fatal.is_some() || volume_of(src).map(|(v, _)| st.vols.contains_key(&v)).unwrap_or(true)
    }

    /// Emplacement de `src` dans un cliché du disque, créé au besoin.
    pub fn resolve(&self, src: &Path) -> Result<Shadow, String> {
        if !self.enabled {
            return Err("cochez « Copier les fichiers ouverts » pour le copier".into());
        }
        let (vol, rel) = volume_of(src)?;
        let mut st = self.st.lock().unwrap();
        if let Some(e) = &st.fatal {
            return Err(e.clone());
        }
        let snap = match st.vols.get(&vol) {
            Some(r) => r.clone()?,
            None => {
                let shown = super::fsutil::display(src).chars().take(2).collect::<String>();
                let r = self.create(&mut st, &vol);
                match &r {
                    Ok(s) => st.events.push(format!("CLICHÉ disque {shown} photographié à {} (cliché instantané Windows) pour copier les fichiers ouverts", s.time)),
                    Err(e) => st.events.push(format!("ATTENTION cliché instantané du disque {shown} impossible : {e}")),
                }
                st.vols.insert(vol, r.clone());
                r?
            }
        };
        let path = PathBuf::from(format!("{}{}", snap.device, rel));
        Ok(Shadow { path, time: snap.time })
    }

    /// Simulation : ce que fera la vraie copie d'un fichier actuellement verrouillé.
    pub fn plan(&self, src: &Path) -> String {
        if !self.enabled {
            return format!("ÉCHEC PRÉVU ({LOCKED} ; option « Copier les fichiers ouverts » décochée)");
        }
        match volume_of(src) {
            Ok(_) => "copier depuis un cliché instantané du disque (fichier ouvert)".into(),
            Err(e) => format!("ÉCHEC PRÉVU ({LOCKED} ; {e})"),
        }
    }

    /// Prépare la lecture d'un élément verrouillé dans le cliché : chemin, taille et dates d'alors.
    pub fn shadow_item(&self, item: &Item) -> Result<Item, String> {
        let s = self.resolve(&item.src)?;
        let md = std::fs::metadata(&s.path).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                format!("absent du cliché de {} (créé juste après)", s.time)
            } else {
                format!("illisible dans le cliché de {} : {e}", s.time)
            }
        })?;
        Ok(Item { src: item.src.clone(), dst: item.dst.clone(), size: md.len(), md, shadow: Some(s) })
    }

    #[cfg(windows)]
    fn create(&self, st: &mut State, vol: &str) -> Result<Snap, String> {
        if st.helper.is_none() {
            if !self.prompt && !crate::elevate::is_elevated() {
                let e = "droits administrateur absents : ouvrez la planification de cette tâche dans Fidelis Copy et enregistrez-la à nouveau".to_string();
                st.fatal = Some(e.clone());
                return Err(e);
            }
            match win::Helper::start() {
                Ok(h) => st.helper = Some(h),
                Err(e) => {
                    st.fatal = Some(e.clone());
                    return Err(e);
                }
            }
        }
        let r = st.helper.as_mut().unwrap().snapshot(vol);
        match r {
            Ok(r) => r,
            Err(e) => {
                // L'auxiliaire s'est arrêté : inutile d'insister pour les autres fichiers.
                st.helper = None;
                let e = format!("l'auxiliaire administrateur ne répond plus ({e})");
                st.fatal = Some(e.clone());
                Err(e)
            }
        }
    }

    #[cfg(not(windows))]
    fn create(&self, _st: &mut State, _vol: &str) -> Result<Snap, String> {
        let _ = self.prompt;
        if demo_pattern().is_some() {
            if std::env::var("FIDELIS_DEMO_REFUSE").is_ok() {
                _st.fatal = Some(crate::elevate::REFUSED.into());
                return Err(crate::elevate::REFUSED.into());
            }
            return Ok(Snap { device: String::new(), time: chrono::Local::now().format("%H:%M:%S").to_string() });
        }
        Err("cliché instantané disponible sous Windows uniquement".into())
    }
}

/// Volume d'un fichier et chemin relatif à la racine de ce volume (commençant par « \ »).
#[cfg(not(windows))]
fn volume_of(src: &Path) -> Result<(String, String), String> {
    Ok(("/".into(), src.to_string_lossy().to_string()))
}

#[cfg(windows)]
fn volume_of(src: &Path) -> Result<(String, String), String> {
    use windows_sys::Win32::Storage::FileSystem::*;
    let full = super::fsutil::long_path(src).to_string_lossy().to_string();
    if full.starts_with(r"\\?\UNC\") {
        return Err("source sur un partage réseau : le cliché instantané ne marche que pour les disques de ce PC".into());
    }
    let w = |s: &str| -> Vec<u16> { s.encode_utf16().chain(Some(0)).collect() };
    let text = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]);
    let mut root = vec![0u16; 32768];
    if unsafe { GetVolumePathNameW(w(&full).as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
        return Err(format!("disque introuvable : {}", io::Error::last_os_error()));
    }
    let root = text(&root);
    let mut name = [0u16; 64];
    if unsafe { GetVolumeNameForVolumeMountPointW(w(&root).as_ptr(), name.as_mut_ptr(), name.len() as u32) } == 0 {
        return Err("source hors des disques de ce PC : cliché instantané impossible".into());
    }
    let mut fs = [0u16; 32];
    let ok = unsafe { GetVolumeInformationW(w(&root).as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), fs.as_mut_ptr(), fs.len() as u32) };
    let fs = text(&fs);
    if ok != 0 && !fs.eq_ignore_ascii_case("NTFS") && !fs.eq_ignore_ascii_case("ReFS") {
        return Err(format!("disque au format {fs} : le cliché instantané demande un disque NTFS"));
    }
    // La racine peut être rendue avec ou sans le préfixe \\?\ : on compare sans lui.
    let bare = |s: &str| s.strip_prefix(r"\\?\").unwrap_or(s).to_string();
    let (f, r) = (bare(&full), bare(&root));
    let r = r.trim_end_matches('\\');
    match f.get(..r.len()) {
        Some(head) if head.eq_ignore_ascii_case(r) => Ok((text(&name), f[r.len()..].to_string())),
        _ => Err("chemin source non reconnu pour le cliché instantané".into()),
    }
}

/// Point d'entrée du processus auxiliaire (`--vss-helper <canal>`). Renvoie Some(code) si l'appel lui est destiné.
pub fn helper_main(args: &[String]) -> Option<i32> {
    if args.first().map(String::as_str) != Some("--vss-helper") {
        return None;
    }
    #[cfg(windows)]
    {
        Some(match args.get(1) {
            Some(n) if win::valid_pipe(n) => win::serve(n).map(|_| 0).unwrap_or(1),
            _ => 2,
        })
    }
    #[cfg(not(windows))]
    {
        Some(2)
    }
}

#[cfg(windows)]
mod win {
    use super::Snap;
    use std::ffi::c_void;
    use std::fs::File;
    use std::io::{self, BufRead, BufReader, Write};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::FromRawHandle;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, Instant};
    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::Com::*;
    use windows_sys::Win32::System::LibraryLoader::*;
    use windows_sys::Win32::System::Pipes::*;

    const PREFIX: &str = r"\\.\pipe\FidelisCopy-vss-";

    pub fn valid_pipe(n: &str) -> bool {
        n.strip_prefix(PREFIX).is_some_and(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
    }

    /// Seuls les noms de volume Windows sont acceptés : \\?\Volume{…}\
    fn valid_volume(v: &str) -> bool {
        v.strip_prefix(r"\\?\Volume{").and_then(|r| r.strip_suffix(r"}\")).is_some_and(|g| g.len() == 36 && g.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
    }

    /// Côté copie : dialogue avec le processus administrateur. Sa libération ferme le canal, donc supprime les clichés.
    pub struct Helper {
        w: File,
        r: BufReader<File>,
        #[cfg(not(test))]
        proc_: crate::elevate::Admin,
        #[cfg(test)]
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Helper {
        pub fn start() -> Result<Helper, String> {
            static N: AtomicU32 = AtomicU32::new(0);
            use std::hash::{BuildHasher, Hasher};
            let rnd = std::collections::hash_map::RandomState::new().build_hasher().finish();
            let name = format!("{PREFIX}{}-{}-{rnd:016x}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
            let wname: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            let h = unsafe {
                CreateNamedPipeW(
                    wname.as_ptr(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    4096,
                    4096,
                    0,
                    std::ptr::null(),
                )
            };
            if h == INVALID_HANDLE_VALUE {
                return Err(format!("canal interne : {}", io::Error::last_os_error()));
            }
            let pipe = unsafe { File::from_raw_handle(h as _) };
            #[cfg(not(test))]
            let proc_ = {
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                crate::elevate::run_as_admin(&exe, &["--vss-helper", &name])?
            };
            // Tests : le programme de test ne peut pas se relancer lui-même, l'auxiliaire est un thread.
            #[cfg(test)]
            let thread = {
                let n = name.clone();
                Some(std::thread::spawn(move || {
                    let _ = serve(&n);
                }))
            };
            let t0 = Instant::now();
            loop {
                let ready = unsafe { ConnectNamedPipe(h, std::ptr::null_mut()) } != 0;
                match unsafe { GetLastError() } {
                    // Succès en mode sans attente : le canal est prêt, personne n'est encore connecté.
                    _ if ready => {}
                    ERROR_PIPE_CONNECTED => break,
                    ERROR_PIPE_LISTENING => {}
                    e => return Err(format!("canal interne (code {e})")),
                }
                #[cfg(not(test))]
                if let Some(c) = proc_.exited(0) {
                    return Err(format!("l'auxiliaire administrateur s'est arrêté (code {c})"));
                }
                if t0.elapsed() > Duration::from_secs(60) {
                    return Err("l'auxiliaire administrateur n'a pas répondu".into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            // Seul le processus que nous venons de lancer peut répondre.
            #[cfg(not(test))]
            {
                let mut pid = 0u32;
                unsafe { GetNamedPipeClientProcessId(h, &mut pid) };
                if pid == 0 || pid != proc_.pid() {
                    return Err("canal interne occupé par un autre programme".into());
                }
            }
            let mode = PIPE_READMODE_BYTE | PIPE_WAIT;
            unsafe { SetNamedPipeHandleState(h, &mode, std::ptr::null(), std::ptr::null()) };
            let r = pipe.try_clone().map_err(|e| e.to_string())?;
            Ok(Helper {
                w: pipe,
                r: BufReader::new(r),
                #[cfg(not(test))]
                proc_,
                #[cfg(test)]
                thread,
            })
        }

        /// Err = dialogue rompu ; Ok(Err) = Windows a refusé ce disque.
        pub fn snapshot(&mut self, vol: &str) -> Result<Result<Snap, String>, String> {
            self.w.write_all(format!("{vol}\n").as_bytes()).map_err(|e| e.to_string())?;
            let mut l = String::new();
            if self.r.read_line(&mut l).map_err(|e| e.to_string())? == 0 {
                return Err("canal fermé".into());
            }
            let l = l.trim_end();
            Ok(match l.strip_prefix("OK ").and_then(|x| x.split_once('|')) {
                Some((time, device)) => Ok(Snap { device: device.to_string(), time: time.to_string() }),
                None => Err(l.strip_prefix("ERR ").unwrap_or(l).to_string()),
            })
        }
    }

    impl Drop for Helper {
        fn drop(&mut self) {
            // Fin du dialogue : l'auxiliaire libère les clichés puis s'arrête.
            let _ = self.w.write_all(b"FIN\n");
            #[cfg(not(test))]
            {
                let _ = self.proc_.exited(15_000);
            }
            #[cfg(test)]
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// Côté administrateur : crée un cliché par volume demandé et les garde jusqu'à la fermeture du canal.
    pub fn serve(name: &str) -> io::Result<()> {
        let mut o = std::fs::OpenOptions::new();
        // Identification seulement : le programme d'en face ne peut pas emprunter les droits administrateur.
        o.read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION);
        let pipe = o.open(name)?;
        let mut w = pipe.try_clone()?;
        unsafe {
            CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32);
            // Les programmes qui préparent leurs données (Outlook, SQL…) doivent pouvoir répondre.
            CoInitializeSecurity(std::ptr::null_mut(), -1, std::ptr::null(), std::ptr::null(), RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL_IDENTIFY, std::ptr::null(), EOAC_DYNAMIC_CLOAKING as u32, std::ptr::null());
        }
        let mut alive: Vec<Backup> = vec![];
        for l in BufReader::new(pipe).lines() {
            let Ok(l) = l else { break };
            if l == "FIN" {
                break;
            }
            let ans = if !valid_volume(&l) {
                "ERR volume invalide".to_string()
            } else {
                match Backup::patient(&l) {
                    Ok((b, device)) => {
                        alive.push(b);
                        format!("OK {}|{device}", chrono::Local::now().format("%H:%M:%S"))
                    }
                    Err(e) => format!("ERR {}", e.replace(['\r', '\n'], " ")),
                }
            };
            if w.write_all(format!("{ans}\n").as_bytes()).is_err() {
                break;
            }
        }
        drop(alive);
        Ok(())
    }

    const RPC_C_AUTHN_LEVEL_PKT_PRIVACY: u32 = 6;
    const RPC_C_IMP_LEVEL_IDENTIFY: u32 = 2;

    type Hr = i32;
    type Obj = *mut *const *const c_void;

    /// Méthode n° `i` de la table virtuelle d'un objet COM.
    unsafe fn slot(o: Obj, i: usize) -> *const c_void {
        *(*o).add(i)
    }
    unsafe fn release(o: Obj) {
        let f: unsafe extern "system" fn(Obj) -> u32 = std::mem::transmute(slot(o, 2));
        f(o);
    }

    fn vss_error(step: &str, hr: Hr) -> String {
        let what = match hr as u32 {
            0x8007_0005 => "droits administrateur insuffisants",
            0x8004_230C => "Windows ne sait pas photographier ce disque",
            0x8004_2316 => "un autre cliché est déjà en cours de création",
            0x8004_2317 => "nombre maximal de clichés atteint sur ce disque",
            0x8004_231F => "pas assez de place libre sur le disque source pour le cliché",
            0x8004_2306 | 0x8004_230F => "le fournisseur de clichés de Windows a échoué",
            _ => "",
        };
        if what.is_empty() {
            format!("{step} (code 0x{:08X})", hr as u32)
        } else {
            format!("{what} (code 0x{:08X})", hr as u32)
        }
    }

    // Ordre des méthodes de IVssBackupComponents (vsbackup.h), après les 3 de IUnknown.
    const INITIALIZE_FOR_BACKUP: usize = 5;
    const SET_BACKUP_STATE: usize = 6;
    const GATHER_WRITER_METADATA: usize = 9;
    const PREPARE_FOR_BACKUP: usize = 14;
    const ABORT_BACKUP: usize = 15;
    const GATHER_WRITER_STATUS: usize = 16;
    const BACKUP_COMPLETE: usize = 27;
    const START_SNAPSHOT_SET: usize = 36;
    const ADD_TO_SNAPSHOT_SET: usize = 37;
    const DO_SNAPSHOT_SET: usize = 38;
    const GET_SNAPSHOT_PROPERTIES: usize = 42;
    const VSS_S_ASYNC_FINISHED: Hr = 0x0004_230A;
    const VSS_BT_COPY: i32 = 5;

    #[repr(C)]
    struct SnapshotProp {
        id: GUID,
        set: GUID,
        count: i32,
        device: *mut u16,
        others: [*mut u16; 5],
        provider: GUID,
        attributes: i32,
        created: i64,
        status: i32,
    }

    /// Cliché non persistant : Windows le supprime dès que cet objet est libéré, même si le processus est tué.
    struct Backup {
        o: Obj,
        done: bool,
    }

    impl Backup {
        unsafe fn start_async(&self, i: usize, step: &str) -> Result<(), String> {
            let f: unsafe extern "system" fn(Obj, *mut Obj) -> Hr = std::mem::transmute(slot(self.o, i));
            let mut a: Obj = std::ptr::null_mut();
            let hr = f(self.o, &mut a);
            if hr < 0 || a.is_null() {
                return Err(vss_error(step, hr));
            }
            let wait: unsafe extern "system" fn(Obj, u32) -> Hr = std::mem::transmute(slot(a, 4));
            let query: unsafe extern "system" fn(Obj, *mut Hr, *mut i32) -> Hr = std::mem::transmute(slot(a, 5));
            // 5 minutes au plus : au-delà, l'état « en attente » est traité comme un échec, la copie continue.
            let mut hr = wait(a, 300_000);
            if hr >= 0 {
                let mut st: Hr = 0;
                hr = query(a, &mut st, std::ptr::null_mut());
                if hr >= 0 {
                    hr = st;
                }
            }
            release(a);
            if hr < 0 || (hr != 0 && hr != VSS_S_ASYNC_FINISHED) {
                return Err(vss_error(step, hr));
            }
            Ok(())
        }

        /// Disque très occupé : Windows abandonne parfois un cliché qu'il réussit juste après.
        fn patient(vol: &str) -> Result<(Backup, String), String> {
            // Délais dépassés (vidage, pause des écritures) et échecs passagers du fournisseur.
            const PASSING: [&str; 4] = ["0x80042313", "0x80042314", "0x80042306", "0x8004230F"];
            let mut r = Self::snapshot(vol);
            for _ in 0..2 {
                match &r {
                    Err(e) if PASSING.iter().any(|c| e.contains(c)) => {
                        std::thread::sleep(Duration::from_secs(5));
                        r = Self::snapshot(vol);
                    }
                    _ => break,
                }
            }
            r
        }

        fn snapshot(vol: &str) -> Result<(Backup, String), String> {
            unsafe {
                let dll: Vec<u16> = "vssapi.dll\0".encode_utf16().collect();
                let lib = LoadLibraryExW(dll.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
                if lib.is_null() {
                    return Err("service de clichés instantanés absent de ce Windows".into());
                }
                let create = GetProcAddress(lib, c"CreateVssBackupComponentsInternal".as_ptr() as _).ok_or("service de clichés instantanés absent de ce Windows")?;
                let free = GetProcAddress(lib, c"VssFreeSnapshotPropertiesInternal".as_ptr() as _).ok_or("service de clichés instantanés absent de ce Windows")?;
                let create: unsafe extern "system" fn(*mut Obj) -> Hr = std::mem::transmute(create);
                let free: unsafe extern "system" fn(*mut SnapshotProp) = std::mem::transmute(free);

                let mut o: Obj = std::ptr::null_mut();
                let hr = create(&mut o);
                if hr < 0 || o.is_null() {
                    return Err(vss_error("service de clichés instantanés indisponible", hr));
                }
                let mut b = Backup { o, done: false };
                let check = |hr: Hr, step: &str| if hr < 0 { Err(vss_error(step, hr)) } else { Ok(()) };

                let init: unsafe extern "system" fn(Obj, *const u16) -> Hr = std::mem::transmute(slot(o, INITIALIZE_FOR_BACKUP));
                check(init(o, std::ptr::null()), "préparation du cliché")?;
                // Type « copie » : les programmes ne vident pas leurs journaux, la vraie sauvegarde n'est pas perturbée.
                let state: unsafe extern "system" fn(Obj, u8, u8, i32, u8) -> Hr = std::mem::transmute(slot(o, SET_BACKUP_STATE));
                check(state(o, 0, 0, VSS_BT_COPY, 0), "préparation du cliché")?;
                b.start_async(GATHER_WRITER_METADATA, "préparation des programmes ouverts")?;
                let start: unsafe extern "system" fn(Obj, *mut GUID) -> Hr = std::mem::transmute(slot(o, START_SNAPSHOT_SET));
                let mut set: GUID = std::mem::zeroed();
                // Un autre logiciel de sauvegarde peut créer un cliché au même moment : on patiente un peu.
                let mut hr = start(o, &mut set);
                for _ in 0..60 {
                    if hr as u32 != 0x8004_2316 {
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(2));
                    hr = start(o, &mut set);
                }
                check(hr, "création du cliché")?;
                let add: unsafe extern "system" fn(Obj, *const u16, GUID, *mut GUID) -> Hr = std::mem::transmute(slot(o, ADD_TO_SNAPSHOT_SET));
                let wvol: Vec<u16> = vol.encode_utf16().chain(Some(0)).collect();
                let mut id: GUID = std::mem::zeroed();
                check(add(o, wvol.as_ptr(), std::mem::zeroed(), &mut id), "ajout du disque au cliché")?;
                b.start_async(PREPARE_FOR_BACKUP, "préparation des programmes ouverts")?;
                b.start_async(DO_SNAPSHOT_SET, "création du cliché")?;
                let _ = b.start_async(GATHER_WRITER_STATUS, "état des programmes ouverts");
                b.done = true;
                let props: unsafe extern "system" fn(Obj, GUID, *mut SnapshotProp) -> Hr = std::mem::transmute(slot(o, GET_SNAPSHOT_PROPERTIES));
                let mut p: SnapshotProp = std::mem::zeroed();
                check(props(o, id, &mut p), "lecture du cliché")?;
                let mut n = 0;
                while !p.device.is_null() && *p.device.add(n) != 0 {
                    n += 1;
                }
                let device = if n == 0 { String::new() } else { String::from_utf16_lossy(std::slice::from_raw_parts(p.device, n)) };
                free(&mut p);
                if device.is_empty() {
                    return Err("cliché créé mais introuvable".into());
                }
                Ok((b, device))
            }
        }
    }

    impl Drop for Backup {
        fn drop(&mut self) {
            unsafe {
                if self.done {
                    let _ = self.start_async(BACKUP_COMPLETE, "fin du cliché");
                } else {
                    let abort: unsafe extern "system" fn(Obj) -> Hr = std::mem::transmute(slot(self.o, ABORT_BACKUP));
                    abort(self.o);
                }
                release(self.o);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn names_are_checked() {
            assert!(super::valid_pipe(r"\\.\pipe\FidelisCopy-vss-12-0-00ff"));
            assert!(!super::valid_pipe(r"\\.\pipe\autre"));
            assert!(!super::valid_pipe(r"C:\fichier"));
            assert!(super::valid_volume(r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\"));
            assert!(!super::valid_volume(r"C:\"));
        }
    }
}
