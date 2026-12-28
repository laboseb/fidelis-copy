//! Analyse des sources : liste des fichiers à traiter et de leurs destinations.
use super::fsutil::{display, long_path};
use super::Progress;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

pub const TMP_SUFFIX: &str = ".fidelis-tmp";

pub struct Item {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub size: u64,
    pub md: Metadata,
    /// Fichier ouvert ailleurs : où le lire dans le cliché instantané du disque.
    pub shadow: Option<super::vss::Shadow>,
}

impl Item {
    /// Chemin réellement lu : la source, ou sa photo dans le cliché.
    pub fn reader(&self) -> &Path {
        self.shadow.as_ref().map_or(&self.src, |s| &s.path)
    }
}

#[derive(Default)]
pub struct ScanResult {
    pub items: Vec<Item>,
    /// Dossiers à créer (source, destination), dans l'ordre parent → enfant.
    pub dirs: Vec<(PathBuf, PathBuf)>,
    /// Racines dossier → dossier (pour la synchronisation et le déplacement).
    pub roots: Vec<(PathBuf, PathBuf)>,
    pub errors: Vec<(String, String)>,
    pub skipped_links: Vec<String>,
}

/// Correspondance simple de motif (* et ?), insensible à la casse.
pub fn glob_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut pi, mut ni, mut star, mut mark) = (0usize, 0usize, usize::MAX, 0usize);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = pi;
            mark = ni;
            pi += 1;
        } else if star != usize::MAX {
            pi = star + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn excluded(excludes: &[String], name: &str) -> bool {
    name.ends_with(TMP_SUFFIX) || excludes.iter().any(|e| !e.trim().is_empty() && glob_match(e.trim(), name))
}

pub fn scan(sources: &[PathBuf], dest: &Path, excludes: &[String], progress: &Progress) -> ScanResult {
    scan_into(sources, Some(dest), excludes, progress)
}

/// `dest` = None : destinations relatives (copie vers un serveur distant).
pub fn scan_into(sources: &[PathBuf], dest: Option<&Path>, excludes: &[String], progress: &Progress) -> ScanResult {
    let mut r = ScanResult::default();
    let dest = dest.map(long_path).unwrap_or_default();
    for s in sources {
        if progress.cancelled() {
            break;
        }
        let src = long_path(s);
        let md = match std::fs::symlink_metadata(&src) {
            Ok(m) => m,
            Err(e) => {
                r.errors.push((display(&src), e.to_string()));
                continue;
            }
        };
        let name = match src.file_name() {
            Some(n) => n.to_os_string(),
            None => {
                // Racine d'un lecteur (ex. E:\) : on copie son contenu dans la destination.
                std::ffi::OsString::new()
            }
        };
        let target = if name.is_empty() { dest.clone() } else { dest.join(&name) };
        if md.is_dir() {
            r.roots.push((src.clone(), target.clone()));
            r.dirs.push((src.clone(), target.clone()));
            walk(&src, &target, excludes, progress, &mut r);
        } else if md.file_type().is_symlink() {
            r.skipped_links.push(display(&src));
        } else {
            add_file(&mut r, progress, src, target, md);
        }
    }
    r
}

fn add_file(r: &mut ScanResult, progress: &Progress, src: PathBuf, dst: PathBuf, md: Metadata) {
    let size = md.len();
    progress.total_files.fetch_add(1, Ordering::Relaxed);
    progress.total_bytes.fetch_add(size, Ordering::Relaxed);
    r.items.push(Item { src, dst, size, md, shadow: None });
}

fn walk(src_root: &Path, dst_root: &Path, excludes: &[String], progress: &Progress, r: &mut ScanResult) {
    let mut stack = vec![(src_root.to_path_buf(), dst_root.to_path_buf())];
    while let Some((sdir, ddir)) = stack.pop() {
        if progress.cancelled() {
            return;
        }
        let rd = match std::fs::read_dir(&sdir) {
            Ok(rd) => rd,
            Err(e) => {
                r.errors.push((display(&sdir), e.to_string()));
                continue;
            }
        };
        let mut entries: Vec<_> = rd.filter_map(|e| match e {
            Ok(e) => Some(e),
            Err(err) => {
                r.errors.push((display(&sdir), err.to_string()));
                None
            }
        }).collect();
        entries.sort_by_key(|e| e.file_name());
        let mut subdirs = vec![];
        for e in entries {
            let name = e.file_name();
            let name_s = name.to_string_lossy();
            if excluded(excludes, &name_s) {
                continue;
            }
            let sp = sdir.join(&name);
            let dp = ddir.join(&name);
            let md = match std::fs::symlink_metadata(&sp) {
                Ok(m) => m,
                Err(err) => {
                    r.errors.push((display(&sp), err.to_string()));
                    continue;
                }
            };
            if md.file_type().is_symlink() {
                r.skipped_links.push(display(&sp));
            } else if md.is_dir() {
                r.dirs.push((sp.clone(), dp.clone()));
                subdirs.push((sp, dp));
            } else {
                add_file(r, progress, sp, dp, md);
            }
        }
        // Ordre naturel : on dépile les sous-dossiers dans l'ordre alphabétique.
        subdirs.reverse();
        stack.extend(subdirs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn globs() {
        assert!(glob_match("*.tmp", "a.TMP"));
        assert!(glob_match("thumbs.db", "Thumbs.db"));
        assert!(glob_match("~$*", "~$Rapport.docx"));
        assert!(!glob_match("*.tmp", "a.tmpx"));
        assert!(glob_match("a?c", "abc"));
    }
}
