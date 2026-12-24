//! Espace disque de la destination, clés USB et effacement complet d'une clé.
use super::fsutil::display;
use std::io;
use std::path::{Path, PathBuf};

/// Volume (lecteur) qui porte un chemin.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VolumeInfo {
    /// Racine du volume, ex. « F:\ » ou « \\NAS\partage\ ».
    pub root: PathBuf,
    /// Lettre du lecteur pour l'affichage, ex. « F: » (vide pour un partage réseau).
    pub letter: String,
    /// Nom de la clé ou du disque (étiquette de volume).
    pub label: String,
    /// Clé USB ou carte mémoire (lecteur amovible).
    pub removable: bool,
    pub total: u64,
    /// Place libre utilisable par l'utilisateur.
    pub free: u64,
}

impl VolumeInfo {
    /// Texte du badge : « F:  KINGSTON (57,7 Go) ».
    pub fn badge(&self) -> String {
        let name = if self.label.is_empty() { "clé sans nom".to_string() } else { self.label.clone() };
        format!("{}  {}", self.letter, name)
    }
}

/// Premier dossier existant en remontant (la destination n'existe souvent pas encore).
pub(super) fn existing_ancestor(p: &Path) -> Option<PathBuf> {
    let p = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut cur = Some(p.as_path());
    while let Some(c) = cur {
        if super::fsutil::long_path(c).exists() {
            return Some(c.to_path_buf());
        }
        cur = c.parent();
    }
    None
}

#[cfg(windows)]
pub fn volume_info(p: &Path) -> Option<VolumeInfo> {
    use windows_sys::Win32::Storage::FileSystem::*;
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(Some(0)).collect() };
    let from_wide = |b: &[u16]| -> String { String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]) };
    let base = existing_ancestor(p)?;
    let base = display(&base);
    let mut root = [0u16; 512];
    if unsafe { GetVolumePathNameW(wide(&base).as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
        return None;
    }
    let root_s = from_wide(&root);
    let root_w = wide(&root_s);
    let kind = unsafe { GetDriveTypeW(root_w.as_ptr()) };
    let mut label = [0u16; 261];
    unsafe {
        GetVolumeInformationW(root_w.as_ptr(), label.as_mut_ptr(), label.len() as u32, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), 0);
    }
    let (mut free, mut total, mut _all_free) = (0u64, 0u64, 0u64);
    if unsafe { GetDiskFreeSpaceExW(root_w.as_ptr(), &mut free, &mut total, &mut _all_free) } == 0 {
        return None;
    }
    let letter = if root_s.len() >= 2 && root_s.as_bytes()[1] == b':' { root_s[..2].to_uppercase() } else { String::new() };
    Some(VolumeInfo {
        root: PathBuf::from(&root_s),
        letter,
        label: from_wide(&label),
        // DRIVE_REMOVABLE = 2 : clé USB, carte SD. Les disques USB externes sont « fixes » : jamais proposés à l'effacement.
        removable: kind == 2,
        total,
        free,
    })
}

#[cfg(not(windows))]
pub fn volume_info(p: &Path) -> Option<VolumeInfo> {
    use std::os::unix::ffi::OsStrExt;
    let base = existing_ancestor(p)?;
    let c = std::ffi::CString::new(base.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let frs = st.f_frsize as u64;
    let mut v = VolumeInfo { root: PathBuf::from("/"), letter: "/".into(), label: String::new(), removable: false, total: st.f_blocks as u64 * frs, free: st.f_bavail as u64 * frs };
    // Essais automatiques : FIDELIS_TEST_USB=<dossier>[=<octets libres>[=<taille>[=<lettre>[=<nom>]]]]
    // simule une clé USB montée dans ce dossier.
    if let Ok(spec) = std::env::var("FIDELIS_TEST_USB") {
        let f: Vec<&str> = spec.split('=').collect();
        let dir = PathBuf::from(f[0]);
        if base.starts_with(&dir) {
            v.root = dir;
            v.letter = f.get(3).unwrap_or(&"U:").to_string();
            v.label = f.get(4).unwrap_or(&"CLE TEST").to_string();
            v.removable = true;
            if let Some(x) = f.get(1).and_then(|x| x.parse().ok()) {
                v.free = x;
            }
            if let Some(x) = f.get(2).and_then(|x| x.parse().ok()) {
                v.total = x;
            }
        }
    }
    Some(v)
}

/// Taille lisible avec l'unité adaptée (octets, Ko, Mo, Go, To), virgule décimale.
pub fn human(n: u64) -> String {
    const U: [&str; 5] = ["octets", "Ko", "Mo", "Go", "To"];
    if n < 1024 {
        return format!("{n} {}", if n < 2 { "octet" } else { "octets" });
    }
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    let s = if v >= 100.0 { format!("{v:.0}") } else { format!("{v:.1}") };
    format!("{} {}", s.replace('.', ","), U[i])
}

/// Nombre avec espaces fines entre milliers : 15 247 830 016.
pub fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('\u{202f}');
        }
        out.push(c);
    }
    out
}

/// Marge de sécurité gardée libre sur la destination (système de fichiers, journaux, fichiers temporaires).
pub fn reserve(total_volume: u64) -> u64 {
    let pct = total_volume / 200; // 0,5 %
    pct.clamp(16 << 20, 256 << 20)
}

/// Résultat du contrôle d'espace fait au lancement.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct SpaceCheck {
    /// Octets qui seront réellement écrits (fichiers nouveaux ou modifiés).
    pub need: u64,
    /// Place libre au lancement (None = non vérifiable, ex. serveur FTP).
    pub free: Option<u64>,
    pub total: Option<u64>,
    /// Octets manquants (0 = la copie tient).
    pub short: u64,
    /// Volume ou serveur concerné, pour les messages.
    pub target: String,
    pub removable: bool,
}

impl SpaceCheck {
    pub fn ok(&self) -> bool {
        self.short == 0
    }
    pub fn line(&self) -> String {
        match self.free {
            None => format!("ESPACE {} à écrire · espace libre de la destination non vérifiable", human(self.need)),
            Some(f) if self.short > 0 => format!(
                "ESPACE INSUFFISANT sur {} : {} à écrire, {} libres, il manque {}",
                self.target,
                human(self.need),
                human(f),
                human(self.short)
            ),
            Some(f) => format!("ESPACE {} à écrire · {} libres sur {} · reste après copie {}", human(self.need), human(f), self.target, human(f.saturating_sub(self.need))),
        }
    }
}

/// Compare le besoin à la place libre d'un volume local.
/// `write` : octets à écrire ; `replaced` : taille des fichiers existants qui seront remplacés (libérés à la fin) ;
/// `overlap` : place occupée en même temps par l'ancien et le nouveau fichier pendant le remplacement.
pub fn check_local(dest: &Path, write: u64, replaced: u64, overlap: u64) -> SpaceCheck {
    let need = write;
    match volume_info(dest) {
        Some(v) => {
            let want = write.saturating_sub(replaced) + overlap.min(replaced) + reserve(v.total);
            SpaceCheck {
                need,
                free: Some(v.free),
                total: Some(v.total),
                short: want.saturating_sub(v.free),
                target: if v.letter.is_empty() { display(&v.root) } else if v.label.is_empty() { v.letter.clone() } else { format!("{} ({})", v.letter, v.label) },
                removable: v.removable,
            }
        }
        None => SpaceCheck { need, target: display(dest), ..Default::default() },
    }
}

/// Une source se trouve-t-elle sur ce volume ? (on n'efface jamais le volume d'une source)
pub fn sources_on(sources: &[PathBuf], root: &Path) -> bool {
    sources.iter().any(|s| {
        let a = std::path::absolute(s).unwrap_or_else(|_| s.clone());
        lower(&a).starts_with(&lower(root))
    })
}

fn lower(p: &Path) -> String {
    let mut s = display(p).to_lowercase().replace('/', "\\");
    if !s.ends_with('\\') {
        s.push('\\');
    }
    s
}

/// Éléments système d'une clé, jamais effacés.
const KEEP: [&str; 2] = ["system volume information", "$recycle.bin"];

/// Efface tout le contenu d'une clé USB (pas de formatage : le nom de la clé est conservé).
/// Refuse tout volume qui n'est pas amovible, et la racine doit être exactement celle du volume.
/// Renvoie (fichiers effacés, octets libérés).
pub fn erase_removable(root: &Path, sources: &[PathBuf], on_file: &dyn Fn(u64)) -> io::Result<(u64, u64)> {
    let v = volume_info(root).ok_or_else(|| io::Error::other("volume introuvable"))?;
    if !v.removable {
        return Err(io::Error::other("ce lecteur n'est pas une clé USB amovible : effacement refusé"));
    }
    if lower(&v.root) != lower(root) {
        return Err(io::Error::other("seule la racine entière de la clé peut être effacée"));
    }
    if sources_on(sources, &v.root) {
        return Err(io::Error::other("une source se trouve sur cette clé : effacement refusé"));
    }
    let (mut files, mut bytes) = (0u64, 0u64);
    let mut first_err: Option<io::Error> = None;
    for e in std::fs::read_dir(super::fsutil::long_path(&v.root))? {
        let e = e?;
        let name = e.file_name().to_string_lossy().to_lowercase();
        if KEEP.contains(&name.as_str()) {
            continue;
        }
        if let Err(err) = remove_tree(&e.path(), &mut files, &mut bytes, on_file) {
            first_err.get_or_insert(err);
        }
    }
    match first_err {
        Some(e) => Err(io::Error::new(e.kind(), format!("effacement incomplet ({files} fichier(s) effacés) : {e}"))),
        None => Ok((files, bytes)),
    }
}

fn remove_tree(p: &Path, files: &mut u64, bytes: &mut u64, on_file: &dyn Fn(u64)) -> io::Result<()> {
    let md = std::fs::symlink_metadata(p)?;
    if md.is_dir() && !md.file_type().is_symlink() {
        for e in std::fs::read_dir(p)? {
            remove_tree(&e?.path(), files, bytes, on_file)?;
        }
        super::fsutil::clear_readonly(p);
        std::fs::remove_dir(p)
    } else {
        super::fsutil::clear_readonly(p);
        if md.is_dir() {
            std::fs::remove_dir(p)?;
        } else {
            std::fs::remove_file(p)?;
        }
        *files += 1;
        *bytes += md.len();
        on_file(*files);
        Ok(())
    }
}

/// Taille totale et nombre de fichiers des sources (affichage sous la liste). `stop` interrompt le calcul.
/// Taille et nombre de fichiers de chaque source, dans l'ordre de la liste.
pub fn measure_each(sources: &[PathBuf], excludes: &[String], stop: &dyn Fn() -> bool) -> Vec<(u64, u64)> {
    sources.iter().map(|s| if stop() { (0, 0) } else { measure_from(std::slice::from_ref(s), sources, excludes, stop) }).collect()
}

pub fn measure_sources(sources: &[PathBuf], excludes: &[String], stop: &dyn Fn() -> bool) -> (u64, u64) {
    measure_from(sources, sources, excludes, stop)
}

fn measure_from(start: &[PathBuf], sources: &[PathBuf], excludes: &[String], stop: &dyn Fn() -> bool) -> (u64, u64) {
    let (mut bytes, mut files) = (0u64, 0u64);
    let mut stack: Vec<PathBuf> = start.to_vec();
    while let Some(p) = stack.pop() {
        if stop() {
            break;
        }
        let lp = super::fsutil::long_path(&p);
        let Ok(md) = std::fs::symlink_metadata(&lp) else { continue };
        if md.file_type().is_symlink() {
            continue;
        }
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if !name.is_empty() && excludes.iter().any(|x| super::scan::glob_match(x, &name)) && !sources.contains(&p) {
            continue;
        }
        if md.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&lp) {
                for e in rd.flatten() {
                    stack.push(p.join(e.file_name()));
                }
            }
        } else {
            files += 1;
            bytes += md.len();
        }
    }
    (bytes, files)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn units() {
        assert_eq!(human(0), "0 octet");
        assert_eq!(human(900), "900 octets");
        assert_eq!(human(1536), "1,5 Ko");
        assert_eq!(human(15_247_830_016), "14,2 Go");
        assert_eq!(human(3 * (1u64 << 40)), "3,0 To");
        assert_eq!(group(15_247_830_016), "15\u{202f}247\u{202f}830\u{202f}016");
        assert_eq!(reserve(0), 16 << 20);
        assert_eq!(reserve(1 << 50), 256 << 20);
    }
}
