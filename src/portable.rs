//! « Copier Fidelis sur la clé USB » : l'application est autonome depuis son .exe.
//! Les fichiers sont copiés dans X:\FidelisCopy\, vérifiés par SHA-256, et un fichier repère
//! active le mode portable : paramètres, tâches et journaux restent alors sur la clé.
use crate::engine::hash::{hash_file, HashAlgo};
use crate::engine::space::{volume_info, VolumeInfo};
use std::path::{Path, PathBuf};

/// Nom du dossier créé sur la clé.
pub const DIR: &str = "FidelisCopy";
/// Fichier repère du mode portable, à côté de fidelis.exe.
pub const MARKER: &str = "FidelisCopy-portable.txt";
/// Dossier des paramètres et journaux en mode portable, à côté de fidelis.exe.
pub const DATA: &str = "Donnees";

/// Dossier de l'exécutable en cours, s'il contient le repère du mode portable.
pub fn portable_home() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    dir.join(MARKER).is_file().then(|| dir.join(DATA))
}

/// Clés USB et cartes mémoire branchées (lecteurs amovibles).
#[cfg(windows)]
pub fn removable_drives() -> Vec<VolumeInfo> {
    let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
    (0..26u32)
        .filter(|i| mask & (1 << i) != 0)
        .filter_map(|i| {
            let root = format!("{}:\\", (b'A' + i as u8) as char);
            let w: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
            // DRIVE_REMOVABLE = 2. On ne lit le volume (étiquette, place) que pour ceux-là,
            // pour ne pas réveiller un lecteur réseau ou optique.
            if unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(w.as_ptr()) } != 2 {
                return None;
            }
            volume_info(Path::new(&root)).filter(|v| v.removable)
        })
        .collect()
}

/// Hors Windows (tests) : FIDELIS_TEST_USB liste des dossiers séparés par « ; » qui jouent le rôle de clés.
#[cfg(not(windows))]
pub fn removable_drives() -> Vec<VolumeInfo> {
    std::env::var("FIDELIS_TEST_USB")
        .unwrap_or_default()
        .split(';')
        .filter(|s| !s.trim().is_empty())
        .enumerate()
        .filter_map(|(i, s)| {
            let mut v = volume_info(Path::new(s.trim()))?;
            v.root = PathBuf::from(s.trim());
            v.letter = format!("{}:", (b'F' + i as u8) as char);
            v.label = format!("CLE-TEST-{}", i + 1);
            v.removable = true;
            Some(v)
        })
        .collect()
}

/// Un fichier copié et vérifié.
#[derive(Debug)]
pub struct Copied {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

/// Fichiers de l'application à emporter, pris dans le dossier de l'exécutable en cours
/// (ou FIDELIS_APP_DIR pour les tests).
fn app_files() -> Result<(PathBuf, Vec<PathBuf>), String> {
    let dir = match std::env::var("FIDELIS_APP_DIR") {
        Ok(d) => PathBuf::from(d),
        Err(_) => std::env::current_exe().map_err(|e| e.to_string())?.parent().ok_or("dossier de l'application introuvable")?.to_path_buf(),
    };
    let names: &[&str] = if cfg!(windows) {
        &["fidelis.exe", "fidelisc.exe", "Manuel-Fidelis-Copy.pdf", "LICENSE.txt", "THIRD-PARTY-NOTICES.txt"]
    } else {
        &["fidelis", "fidelisc", "Manuel-Fidelis-Copy.pdf", "LICENSE.txt", "THIRD-PARTY-NOTICES.txt"]
    };
    let files: Vec<PathBuf> = names.iter().map(|n| dir.join(n)).filter(|p| p.is_file()).collect();
    let main = if cfg!(windows) { "fidelis.exe" } else { "fidelis" };
    if !files.iter().any(|p| p.file_name().is_some_and(|n| n == main)) {
        return Err(format!("{main} est introuvable dans {}", dir.display()));
    }
    Ok((dir, files))
}

/// Copie Fidelis Copy sur la clé `root`, dans root\FidelisCopy\, vérifie chaque fichier par SHA-256
/// et active le mode portable. Les paramètres et journaux déjà présents sur la clé sont conservés.
pub fn copy_app_to(root: &Path) -> Result<(PathBuf, Vec<Copied>), String> {
    let (src_dir, files) = app_files()?;
    let dest = root.join(DIR);
    if std::fs::canonicalize(&src_dir).ok() == std::fs::canonicalize(&dest).ok() {
        return Err("Fidelis Copy fonctionne déjà depuis cette clé : il n'y a rien à copier.".into());
    }
    let need: u64 = files.iter().filter_map(|p| p.metadata().ok()).map(|m| m.len()).sum();
    if let Some(v) = volume_info(root) {
        let already: u64 = files.iter().filter_map(|p| dest.join(p.file_name()?).metadata().ok()).map(|m| m.len()).sum();
        if v.free + already < need + 1024 * 1024 {
            return Err(format!(
                "Place insuffisante sur la clé : il faut {}, il reste {}.",
                crate::engine::report::human_bytes(need),
                crate::engine::report::human_bytes(v.free)
            ));
        }
    }
    std::fs::create_dir_all(&dest).map_err(|e| format!("Impossible de créer {} : {e}", dest.display()))?;
    let mut out = Vec::new();
    for src in &files {
        let name = src.file_name().unwrap().to_string_lossy().to_string();
        let target = dest.join(&name);
        let tmp = dest.join(format!("{name}.fidelis-tmp"));
        let res = (|| -> std::io::Result<()> {
            std::fs::copy(src, &tmp)?;
            std::fs::OpenOptions::new().write(true).open(&tmp)?.sync_all()?;
            if target.exists() {
                std::fs::remove_file(&target)?;
            }
            std::fs::rename(&tmp, &target)
        })();
        if let Err(e) = res {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("Copie de {name} impossible : {e}"));
        }
        let a = hash_file(HashAlgo::Sha256, src).map_err(|e| format!("Lecture de {name} : {e}"))?;
        let b = hash_file(HashAlgo::Sha256, &target).map_err(|e| format!("Relecture de {name} sur la clé : {e}"))?;
        if a != b {
            return Err(format!("{name} : l'empreinte sur la clé est DIFFÉRENTE de l'original. La clé est peut-être défectueuse."));
        }
        out.push(Copied { name, size: src.metadata().map(|m| m.len()).unwrap_or(0), sha256: a });
    }
    let mut marker = String::from(
        "Fidelis Copy - mode portable\r\n\
         \r\n\
         Ce fichier indique que Fidelis Copy fonctionne depuis cette clé, sans installation.\r\n\
         Paramètres, tâches, journaux et rapports sont rangés dans le dossier « Donnees » à côté de fidelis.exe.\r\n\
         Supprimez ce fichier pour utiliser à la place les paramètres du poste (%APPDATA%\\FidelisCopy).\r\n\
         \r\n\
         Fichiers copiés et vérifiés (SHA-256) :\r\n",
    );
    for c in &out {
        marker.push_str(&format!("{}  {}\r\n", c.sha256, c.name));
    }
    std::fs::write(dest.join(MARKER), marker).map_err(|e| format!("Écriture du repère portable : {e}"))?;
    let _ = std::fs::create_dir_all(dest.join(DATA));
    Ok((dest, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_to_usb_verified() {
        let base = std::env::temp_dir().join(format!("fidelis-test-usb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let app = base.join("app");
        let key = base.join("cle");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&key).unwrap();
        let (gui, cli) = if cfg!(windows) { ("fidelis.exe", "fidelisc.exe") } else { ("fidelis", "fidelisc") };
        std::fs::write(app.join(gui), vec![7u8; 300_000]).unwrap();
        std::fs::write(app.join(cli), b"cli").unwrap();
        std::fs::write(app.join("Manuel-Fidelis-Copy.pdf"), b"%PDF").unwrap();
        std::env::set_var("FIDELIS_APP_DIR", &app);
        std::env::set_var("FIDELIS_TEST_USB", key.display().to_string());
        // Hors Windows, FIDELIS_TEST_USB simule une clé ; sous Windows on lit les vrais lecteurs.
        #[cfg(not(windows))]
        assert_eq!(removable_drives().len(), 1);
        let _ = removable_drives();
        let (dest, files) = copy_app_to(&key).unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!(std::fs::read(dest.join(gui)).unwrap().len(), 300_000);
        let m = std::fs::read_to_string(dest.join(MARKER)).unwrap();
        assert!(m.contains(&files[0].sha256));
        assert!(dest.join(DATA).is_dir());
        // Une seconde copie remplace les fichiers sans erreur.
        assert!(copy_app_to(&key).is_ok());
        // Sans l'exécutable principal : refus clair.
        std::fs::remove_file(app.join(gui)).unwrap();
        assert!(copy_app_to(&key).unwrap_err().contains("introuvable"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
