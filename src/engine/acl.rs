//! Copie des droits NTFS (option « Copier les droits NTFS »), sans droits administrateur.
//!
//! - Un élément dont l'héritage est bloqué le reste, avec exactement ses propres droits.
//! - Un élément qui hérite garde ses droits propres et hérite du dossier de destination, lui-même reproduit.
//! - Le premier niveau copié n'a plus le même parent : ce qu'il héritait est figé en droits propres,
//!   sinon il prendrait les droits, parfois plus ouverts, du dossier de destination.
//! - Un fichier restreint est réservé à l'utilisateur dès sa création : il n'est jamais visible par d'autres,
//!   même pendant la copie ou si ses droits ne peuvent pas être posés.
use super::fsutil::display;
use super::report::RunLog;
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// Entrée héritée du dossier parent.
const INHERITED: u8 = 0x10;
/// S'applique aussi aux fichiers et sous-dossiers.
const TO_CHILDREN: u8 = 0x03;
const FULL: u32 = 0x001F_01FF;

/// Droits d'un fichier ou d'un dossier.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rules {
    /// Héritage bloqué.
    pub protected: bool,
    revision: u8,
    /// Entrées brutes, dans l'ordre. None = aucune liste (accès complet pour tous).
    aces: Option<Vec<Vec<u8>>>,
}

impl Rules {
    /// Ce qu'il faut écrire à destination. `freeze` : figer les droits hérités.
    fn wanted(&self, freeze: bool) -> Rules {
        let protected = self.protected || freeze;
        let aces = self.aces.as_ref().map(|v| {
            let mut out: Vec<Vec<u8>> = vec![];
            for a in v.iter().filter(|a| protected || a[1] & INHERITED == 0) {
                let mut a = a.clone();
                a[1] &= !INHERITED;
                // Une règle propre et une règle héritée identiques n'en font plus qu'une : la seconde n'a aucun effet.
                if !out.contains(&a) {
                    out.push(a);
                }
            }
            out
        });
        Rules { protected, revision: self.revision, aces }
    }

    /// Seulement les droits propres (non hérités), pour comparer.
    fn own(&self) -> Option<Vec<&[u8]>> {
        self.aces.as_ref().map(|v| v.iter().filter(|a| a[1] & INHERITED == 0).map(Vec::as_slice).collect())
    }

    fn same(&self, o: &Rules) -> bool {
        self.protected == o.protected && self.own() == o.own()
    }

    /// Vrai si l'héritage du dossier de destination ne suffit pas.
    fn special(&self) -> bool {
        self.protected || self.own().is_none_or(|v| !v.is_empty())
    }

    /// Droits réservés à ces comptes (SID binaires).
    fn only(sids: &[Vec<u8>], flags: u8) -> Rules {
        Rules { protected: true, revision: 2, aces: Some(sids.iter().map(|s| allow(s, flags)).collect()) }
    }

    /// Liste au format Windows, alignée sur 4 octets.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn bytes(&self) -> Option<Vec<u32>> {
        let v = self.aces.as_ref()?;
        let mut b = vec![self.revision.max(2), 0];
        let size = 8 + v.iter().map(Vec::len).sum::<usize>();
        b.extend((size as u16).to_le_bytes());
        b.extend((v.len() as u16).to_le_bytes());
        b.extend([0, 0]);
        for a in v {
            b.extend(a);
        }
        b.resize(b.len().div_ceil(4) * 4, 0);
        Some(b.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect())
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn parse(acl: &[u8]) -> Option<Rules> {
        let count = u16::from_le_bytes(acl.get(4..6)?.try_into().ok()?);
        let mut p = 8;
        let mut aces = vec![];
        for _ in 0..count {
            let n = u16::from_le_bytes(acl.get(p + 2..p + 4)?.try_into().ok()?) as usize;
            if n < 8 {
                return None;
            }
            aces.push(acl.get(p..p + n)?.to_vec());
            p += n;
        }
        Some(Rules { protected: false, revision: acl[0], aces: Some(aces) })
    }
}

fn allow(sid: &[u8], flags: u8) -> Vec<u8> {
    let mut a = vec![0, flags];
    a.extend(((8 + sid.len()) as u16).to_le_bytes());
    a.extend(FULL.to_le_bytes());
    a.extend(sid);
    a
}

/// « S-1-5-21-… » → format binaire.
fn sid_bytes(s: &str) -> Option<Vec<u8>> {
    let mut it = s.strip_prefix("S-1-")?.split('-');
    let auth: u64 = it.next()?.parse().ok()?;
    let subs: Vec<u32> = it.map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let mut b = vec![1, u8::try_from(subs.len()).ok()?];
    b.extend(&auth.to_be_bytes()[2..]);
    for x in subs {
        b.extend(x.to_le_bytes());
    }
    Some(b)
}

/// Utilisateur, SYSTEM et administrateurs.
fn private_sids(owner: Option<Vec<u8>>) -> Vec<Vec<u8>> {
    let mut v: Vec<Vec<u8>> = [crate::elevate::user_sid().as_deref(), Some("S-1-5-18"), Some("S-1-5-32-544")].into_iter().flatten().filter_map(sid_bytes).collect();
    // Sur un NAS, le propriétaire du fichier créé est le compte connu du NAS, parfois différent de celui du PC.
    if let Some(o) = owner {
        if !v.contains(&o) {
            v.push(o);
        }
    }
    v
}

/// Copie des droits pour une tâche. Sans effet si l'option est décochée ou si un disque ne gère pas les droits.
pub struct Acls {
    on: bool,
    /// Dossiers (source, destination) dont les droits ont été reproduits.
    dirs: HashSet<(PathBuf, PathBuf)>,
    /// Dossiers de destination dont les droits n'ont pas pu être posés.
    blocked: Vec<PathBuf>,
    /// Dossiers où l'utilisateur ne peut pas écrire d'après leurs droits : accès provisoire à retirer à la fin.
    relaxed: Vec<(PathBuf, Rules)>,
    done_dirs: u64,
    done_files: AtomicU64,
    warnings: Mutex<Vec<String>>,
}

impl Acls {
    /// Pose les droits des dossiers déjà créés, avant la copie des fichiers. Renvoie aussi les dossiers en échec.
    pub fn start(on: bool, sources: &[PathBuf], dest: &Path, dirs: &[(PathBuf, PathBuf)], log: &RunLog) -> (Acls, Vec<(PathBuf, PathBuf, String)>) {
        let mut a = Acls { on, dirs: HashSet::new(), blocked: vec![], relaxed: vec![], done_dirs: 0, done_files: AtomicU64::new(0), warnings: Mutex::default() };
        let mut failed = vec![];
        if !on {
            return (a, failed);
        }
        if !sys::supported(dest) {
            log.line("ATTENTION droits NTFS non copiés : le disque de destination ne gère pas les droits (FAT32, exFAT…)");
            a.on = false;
            return (a, failed);
        }
        for s in sources {
            if !sys::supported(&super::fsutil::long_path(s)) {
                log.line(&format!("ATTENTION droits NTFS non copiés : le disque de {} ne gère pas les droits", display(s)));
                a.on = false;
                return (a, failed);
            }
        }
        for (s, d) in dirs {
            // Copie d'un disque entier : le dossier de destination choisi par l'utilisateur garde ses droits.
            if s.file_name().is_none() {
                continue;
            }
            match a.dir(s, d) {
                Ok(()) => {
                    a.dirs.insert((s.clone(), d.clone()));
                    a.done_dirs += 1;
                }
                Err(e) => {
                    a.blocked.push(d.clone());
                    failed.push((s.clone(), d.clone(), format!("droits NTFS du dossier non reproduits, ses fichiers ne sont pas copiés : {e}")));
                }
            }
        }
        (a, failed)
    }

    /// L'héritage n'est gardé que si l'élément arrive dans la copie de son propre dossier parent.
    /// (Un fichier choisi à part peut venir d'un dossier copié ailleurs.)
    fn freeze(&self, src: &Path, dst: &Path) -> bool {
        match (src.parent(), dst.parent()) {
            (Some(s), Some(d)) => !self.dirs.contains(&(s.to_path_buf(), d.to_path_buf())),
            _ => true,
        }
    }

    fn dir(&mut self, s: &Path, d: &Path) -> io::Result<()> {
        if self.is_blocked(d) {
            return Err(io::Error::other("dossier parent en échec"));
        }
        let want = sys::read(s)?.wanted(self.freeze(s, d));
        self.set(d, &want)?;
        // Peut-on y écrire ? Un dossier en lecture seule pour nous doit quand même recevoir ses fichiers.
        let probe = d.join(format!("droits{}", super::scan::TMP_SUFFIX));
        match std::fs::File::create(&probe) {
            Ok(_) => {
                let _ = std::fs::remove_file(&probe);
            }
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                let mut open = want.clone();
                if let (Some(v), Some(me)) = (open.aces.as_mut(), crate::elevate::user_sid().as_deref().and_then(sid_bytes)) {
                    v.insert(0, allow(&me, TO_CHILDREN));
                    sys::write(d, &open)?;
                    self.relaxed.push((d.to_path_buf(), want));
                }
            }
            Err(e) => return Err(e),
        }
        Ok(())
    }

    fn set(&self, p: &Path, want: &Rules) -> io::Result<()> {
        if sys::read(p).is_ok_and(|r| r.same(want)) {
            return Ok(());
        }
        sys::write(p, want)?;
        let got = sys::read(p)?;
        if want.protected && !got.protected {
            return Err(io::Error::other("la destination n'a pas gardé le blocage de l'héritage"));
        }
        if !got.same(want) {
            self.warnings.lock().unwrap().push(format!("ATTENTION droits relus différents de la source : {}", display(p)));
        }
        Ok(())
    }

    pub fn is_blocked(&self, dst: &Path) -> bool {
        self.blocked.iter().any(|b| dst.starts_with(b))
    }

    /// Avant la copie : lit les droits du fichier source et réserve le fichier temporaire si besoin.
    pub fn before_file(&self, src: &Path, tmp: &Path) -> io::Result<()> {
        if !self.on {
            return Ok(());
        }
        let want = sys::read(src)?.wanted(self.freeze(src, tmp));
        if want.special() {
            let _ = std::fs::remove_file(tmp);
            std::fs::File::create(tmp)?;
            sys::write(tmp, &Rules::only(&private_sids(sys::owner(tmp)), 0))?;
        }
        Ok(())
    }

    /// Une fois le fichier en place : ses vrais droits.
    pub fn after_file(&self, src: &Path, dst: &Path) -> io::Result<()> {
        if !self.on {
            return Ok(());
        }
        self.set(dst, &sys::read(src)?.wanted(self.freeze(src, dst)))?;
        self.done_files.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Fin de la tâche : retire les accès provisoires et écrit le bilan dans le journal. Renvoie les dossiers en échec.
    pub fn finish(&self, log: &RunLog) -> Vec<(PathBuf, String)> {
        let mut failed = vec![];
        for (d, want) in &self.relaxed {
            if d.exists() {
                if let Err(e) = self.set(d, want) {
                    failed.push((d.clone(), format!("accès provisoire de l'utilisateur non retiré : {e}")));
                }
            }
        }
        if self.on {
            let w = self.warnings.lock().unwrap();
            w.iter().take(200).for_each(|l| log.line(l));
            if w.len() > 200 {
                log.line(&format!("ATTENTION … et {} autres éléments aux droits différents", w.len() - 200));
            }
            log.line(&format!("DROITS NTFS reproduits sur {} dossier(s) et {} fichier(s)", self.done_dirs, self.done_files.load(Ordering::Relaxed)));
        }
        failed
    }
}

#[cfg(not(windows))]
mod sys {
    use super::*;
    pub fn supported(_p: &Path) -> bool {
        true
    }
    pub fn read(p: &Path) -> io::Result<Rules> {
        std::fs::metadata(p).map(|_| Rules { aces: Some(vec![]), ..Default::default() })
    }
    pub fn write(_p: &Path, _r: &Rules) -> io::Result<()> {
        Ok(())
    }
    pub fn owner(_p: &Path) -> Option<Vec<u8>> {
        None
    }
}

#[cfg(windows)]
mod sys {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::*;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::Storage::FileSystem::*;

    const PERSISTENT_ACLS: u32 = 8;

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    fn check(r: u32) -> io::Result<()> {
        if r == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(r as i32))
        }
    }

    pub fn supported(p: &Path) -> bool {
        let mut root = vec![0u16; 32768];
        let mut flags = 0u32;
        unsafe {
            GetVolumePathNameW(wide(p).as_ptr(), root.as_mut_ptr(), root.len() as u32) != 0
                && GetVolumeInformationW(root.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(), &mut flags, std::ptr::null_mut(), 0) != 0
                && flags & PERSISTENT_ACLS != 0
        }
    }

    pub fn read(p: &Path) -> io::Result<Rules> {
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        unsafe {
            check(GetNamedSecurityInfoW(wide(p).as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, std::ptr::null_mut(), std::ptr::null_mut(), &mut dacl, std::ptr::null_mut(), &mut sd))?;
            let (mut control, mut rev) = (0u16, 0u32);
            let ok = GetSecurityDescriptorControl(sd, &mut control, &mut rev) != 0;
            let rules = if dacl.is_null() {
                Some(Rules { revision: 2, aces: None, protected: false })
            } else {
                Rules::parse(std::slice::from_raw_parts(dacl as *const u8, (*dacl).AclSize as usize))
            };
            LocalFree(sd as _);
            let mut rules = rules.filter(|_| ok).ok_or_else(|| io::Error::other("droits illisibles"))?;
            rules.protected = control & SE_DACL_PROTECTED != 0;
            Ok(rules)
        }
    }

    pub fn write(p: &Path, r: &Rules) -> io::Result<()> {
        let list = r.bytes();
        let info = DACL_SECURITY_INFORMATION | if r.protected { PROTECTED_DACL_SECURITY_INFORMATION } else { UNPROTECTED_DACL_SECURITY_INFORMATION };
        let dacl = list.as_ref().map_or(std::ptr::null(), |l| l.as_ptr() as *const ACL);
        check(unsafe { SetNamedSecurityInfoW(wide(p).as_ptr() as *mut u16, SE_FILE_OBJECT, info, std::ptr::null_mut(), std::ptr::null_mut(), dacl, std::ptr::null_mut()) })
    }

    pub fn owner(p: &Path) -> Option<Vec<u8>> {
        let mut sid: PSID = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        unsafe {
            check(GetNamedSecurityInfoW(wide(p).as_ptr(), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, &mut sid, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), &mut sd)).ok()?;
            let v = (!sid.is_null()).then(|| std::slice::from_raw_parts(sid as *const u8, GetLengthSid(sid) as usize).to_vec());
            LocalFree(sd as _);
            v
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_logic() {
        let admins = sid_bytes("S-1-5-32-544").unwrap();
        assert_eq!(admins, [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 2, 0, 0]);
        let users = sid_bytes("S-1-5-32-545").unwrap();
        let r = Rules { protected: false, revision: 2, aces: Some(vec![allow(&admins, 3), allow(&users, 3 | INHERITED)]) };
        // Héritage actif : seuls les droits propres sont écrits.
        let w = r.wanted(false);
        assert!(!w.protected && w.aces.as_ref().unwrap().len() == 1);
        // Premier niveau : tout est figé, l'héritage est bloqué.
        let w = r.wanted(true);
        assert!(w.protected && w.own().unwrap().len() == 2);
        // Une règle à la fois propre et héritée n'est écrite qu'une fois.
        let r2 = Rules { protected: false, revision: 2, aces: Some(vec![allow(&users, 3), allow(&users, 3 | INHERITED)]) };
        assert_eq!(r2.wanted(true).own().unwrap().len(), 1);
        // Fichier choisi à part, alors que son dossier est aussi copié : il n'hérite pas de la destination.
        let mut a = Acls { on: true, dirs: HashSet::new(), blocked: vec![], relaxed: vec![], done_dirs: 0, done_files: AtomicU64::new(0), warnings: Mutex::default() };
        a.dirs.insert(("/s/P".into(), "/d/P".into()));
        assert!(!a.freeze(Path::new("/s/P/x"), Path::new("/d/P/x")));
        assert!(a.freeze(Path::new("/s/P/x"), Path::new("/d/x")));
        // Aller-retour par le format de Windows.
        let b: Vec<u8> = w.bytes().unwrap().iter().flat_map(|x| x.to_le_bytes()).collect();
        assert_eq!(Rules::parse(&b).unwrap().aces, w.aces);
        assert!(!Rules { aces: Some(vec![allow(&users, INHERITED)]), ..Default::default() }.wanted(false).special());
        assert!(Rules::default().special(), "sans liste : accès complet, à reproduire tel quel");
    }

    #[cfg(windows)]
    mod real {
        use super::*;
        use crate::engine::*;
        use std::fs;
        use std::process::Command;

        fn run(exe: &str, args: &[&str]) -> String {
            let o = Command::new(exe).args(args).output().unwrap();
            assert!(o.status.success(), "{exe} {args:?} {} {}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            String::from_utf8_lossy(&o.stdout).to_string()
        }
        /// Droits vus par Windows lui-même (SDDL), sans le repère « hérité automatiquement ».
        fn sddl(p: &Path) -> String {
            run("powershell", &["-NoProfile", "-Command", &format!("$p='{}'; $k=if([IO.Directory]::Exists($p)){{[IO.Directory]}}else{{[IO.File]}}; $k::GetAccessControl($p,'Access').GetSecurityDescriptorSddlForm('Access')", p.display())]).trim().replace("D:PAI", "D:P").replace("D:AI", "D:")
        }

        #[test]
        fn restrictions_survive_the_copy() {
            let root = std::env::temp_dir().join(format!("fidelis-droits-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let src = root.join("Partage");
            fs::create_dir_all(src.join("Paie").join("2026")).unwrap();
            fs::create_dir_all(src.join("Lecture")).unwrap();
            fs::write(src.join("public.txt"), "public").unwrap();
            fs::write(src.join("secret.txt"), "secret").unwrap();
            fs::write(src.join("Paie/2026/bulletin.txt"), "bulletin").unwrap();
            fs::write(src.join("Lecture/note.txt"), "note").unwrap();
            let me = run("whoami", &[]).trim().to_string();
            let s = |p: &str| src.join(p).display().to_string();
            // Le partage laisse tout le monde lire ; secret.txt et Paie bloquent l'héritage.
            run("icacls", &[&src.display().to_string(), "/grant", "*S-1-1-0:(OI)(CI)R"]);
            for (p, f) in [("secret.txt", ""), ("Paie", "(OI)(CI)")] {
                run("icacls", &[&s(p), "/inheritance:r", "/grant:r", &format!("{me}:{f}F"), "/grant:r", &format!("*S-1-5-18:{f}F")]);
            }
            // Dossier où nous n'avons que la lecture : la copie doit quand même le remplir.
            run("icacls", &[&s("Lecture"), "/inheritance:r", "/grant:r", &format!("{me}:(OI)(CI)RX")]);
            // Destination ouverte à tous en modification.
            let dest = root.join("Dest");
            fs::create_dir_all(&dest).unwrap();
            run("icacls", &[&dest.display().to_string(), "/grant", "*S-1-5-32-545:(OI)(CI)M"]);
            let before = sddl(&dest);

            let spec = TaskSpec { name: "Droits".into(), sources: vec![src.clone(), src.join("public.txt")], dest: dest.clone(), mode: Mode::Differential, copy_acl: true, archive: false, flush: false, ..Default::default() };
            let go = || {
                let r = run_all(&spec, Progress::new(), &root.join("data"), &root.join("arch")).unwrap().remove(0);
                let j = fs::read_to_string(r.run_dir.join("journal.log")).unwrap();
                assert_eq!(r.errors, 0, "{j}");
                let top = dest.join("Partage");
                println!("source {}\ncopie  {}\nlu {:?}\nécrit {:?}", sddl(&src), sddl(&top), sys::read(&src), sys::read(&top));
                assert!(!j.contains("ATTENTION"), "{j}");
                assert!(j.contains("DROITS NTFS reproduits sur 4 dossier(s) et 5 fichier(s)"), "{j}");
                r
            };
            let check = || {
                let d = dest.join("Partage");
                let mut bad = vec![];
                for p in ["secret.txt", "Paie", "Paie/2026", "Paie/2026/bulletin.txt", "public.txt", "Lecture", "Lecture/note.txt"] {
                    let (a, b) = (sddl(&src.join(p)), sddl(&d.join(p)));
                    // public.txt hérite : les mêmes droits, reçus du dossier copié.
                    let norm = |x: &str| if p == "public.txt" { x.replace("ID", "") } else { x.to_string() };
                    if norm(&a) != norm(&b) {
                        bad.push(format!("{p} : {a} → {b}"));
                    }
                }
                for p in [dest.join("Partage"), dest.join("public.txt")] {
                    let x = sddl(&p);
                    if !x.starts_with("D:P") || x.contains(";BU)") {
                        bad.push(format!("la destination ouverte ne doit pas s'ajouter : {x}"));
                    }
                }
                if sddl(&dest) != before {
                    bad.push(format!("le dossier choisi garde ses droits : {before} → {}", sddl(&dest)));
                }
                assert!(bad.is_empty(), "{bad:#?}");
            };
            go();
            check();
            // Une copie faite par une version précédente est réparée, même si le contenu n'a pas changé.
            run("icacls", &[&dest.join("Partage/secret.txt").display().to_string().replace('/', "\\"), "/reset"]);
            let r = go();
            assert_eq!(r.files_same, 5);
            check();
            let _ = Command::new("icacls").args([root.display().to_string().as_str(), "/reset", "/T", "/C", "/Q"]).output();
            let _ = fs::remove_dir_all(&root);
        }
    }
}
