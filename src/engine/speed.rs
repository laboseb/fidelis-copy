//! Simulation : test de vitesse réel des supports et estimation de la durée de la copie.
//!
//! Le test écrit un fichier temporaire (au plus 256 Mo) sur la destination, le relit sans cache,
//! mesure le coût des petits fichiers, la lecture des sources et le calcul d'empreinte,
//! puis supprime tout ce qu'il a créé.
use super::copy::{open_uncached, read_full_aligned};
use super::fsutil::AlignedBuf;
use super::hash::HashAlgo;
use super::report::{human_bytes, human_duration};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MIB: f64 = 1_048_576.0;
const TEST_MAX: u64 = 256 * 1024 * 1024;
const CHUNK: usize = 4 * 1024 * 1024;
const WRITE_TIME: Duration = Duration::from_millis(2500);
const READ_TIME: Duration = Duration::from_millis(1500);
const SMALL_FILES: usize = 32;

/// Résultat du test de vitesse et durée estimée (copie + vérification).
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Estimate {
    /// Type de support reconnu (ex. « SSD NVMe (Samsung SSD 980) », « Clé USB », « NAS (SFTP) »).
    pub dest_media: String,
    pub src_media: String,
    /// Débits mesurés, en Mo/s (0 = non mesuré).
    pub write_mbs: f64,
    pub read_mbs: f64,
    pub src_mbs: f64,
    pub hash_mbs: f64,
    /// Coût moyen de création d'un petit fichier sur la destination, en millisecondes.
    pub per_file_ms: f64,
    pub files: u64,
    pub bytes: u64,
    pub threads: usize,
    pub verify: bool,
    /// Limite de débit choisie dans la tâche, en Mo/s (0 = aucune).
    pub limit_mbs: f64,
    /// Durée estimée, en secondes.
    pub seconds: f64,
    /// Vrai si le test d'écriture sur la destination a pu être fait.
    pub tested: bool,
    pub note: String,
}

impl Estimate {
    /// « ≈ 3 min 40 s »
    pub fn short(&self) -> String {
        format!("≈ {}", human_duration(self.seconds))
    }
    /// Ligne du journal.
    pub fn line(&self) -> String {
        let mut s = format!(
            "ESTIMATION durée ≈ {} pour {} fichier(s), {} ; destination : {}",
            human_duration(self.seconds),
            self.files,
            human_bytes(self.bytes),
            self.dest_media
        );
        if self.tested {
            s.push_str(&format!(
                " ; écriture {}, relecture {}, {} ms par fichier",
                rate(self.write_mbs),
                rate(self.read_mbs),
                format!("{:.1}", self.per_file_ms).replace('.', ",")
            ));
        }
        if self.src_mbs > 0.0 {
            s.push_str(&format!(" ; source ({}) {}", self.src_media, rate(self.src_mbs)));
        }
        s.push_str(&format!(" ; empreinte {} par thread, {} thread(s)", rate(self.hash_mbs), self.threads));
        if !self.note.is_empty() {
            s.push_str(&format!(" ; {}", self.note));
        }
        s
    }
    /// Détail lisible pour l'interface et le rapport.
    pub fn detail(&self) -> String {
        let mut v = vec![format!("Destination : {}", self.dest_media)];
        if self.tested {
            v.push(format!("écriture {} · relecture {}", rate(self.write_mbs), rate(self.read_mbs)));
        }
        if self.src_mbs > 0.0 {
            v.push(format!("source {} : {}", self.src_media, rate(self.src_mbs)));
        }
        if !self.note.is_empty() {
            v.push(self.note.clone());
        }
        v.join(" · ")
    }

    /// Calcule la durée à partir des mesures.
    pub fn compute(&mut self) {
        let cores = super::fsutil::cpu_cores().max(1);
        let par = self.threads.clamp(1, cores) as f64;
        let hash_total = if self.hash_mbs > 0.0 { self.hash_mbs * par } else { f64::INFINITY };
        let mut rate_copy = hash_total;
        if self.write_mbs > 0.0 {
            rate_copy = rate_copy.min(self.write_mbs);
        }
        if self.src_mbs > 0.0 {
            rate_copy = rate_copy.min(self.src_mbs);
        }
        if !rate_copy.is_finite() || rate_copy <= 0.0 {
            rate_copy = 100.0; // valeur prudente si rien n'a pu être mesuré
        }
        if self.limit_mbs > 0.0 {
            rate_copy = rate_copy.min(self.limit_mbs);
        }
        let mb = self.bytes as f64 / MIB;
        // Les petits fichiers se créent en parallèle, mais un support ne gagne guère au-delà de 4 files d'attente.
        let small = self.files as f64 * self.per_file_ms / 1000.0 / par.min(4.0);
        let mut t = mb / rate_copy + small;
        if self.verify {
            let mut rate_v = hash_total;
            if self.read_mbs > 0.0 {
                rate_v = rate_v.min(self.read_mbs);
            }
            if !rate_v.is_finite() || rate_v <= 0.0 {
                rate_v = rate_copy;
            }
            t += mb / rate_v;
        }
        self.seconds = t;
    }
}

fn rate(mbs: f64) -> String {
    if mbs <= 0.0 {
        return "non mesuré".into();
    }
    if mbs >= 1024.0 {
        format!("{:.1} Go/s", mbs / 1024.0).replace('.', ",")
    } else {
        format!("{:.0} Mo/s", mbs)
    }
}

/// Données non compressibles (un disque ou un NAS qui compresse ne doit pas fausser le test).
fn fill_random(buf: &mut [u8], seed: &mut u64) {
    for c in buf.chunks_mut(8) {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        let b = seed.to_le_bytes();
        c.copy_from_slice(&b[..c.len()]);
    }
}

/// Vitesse du calcul d'empreinte, sur un seul thread.
pub fn hash_speed(algo: HashAlgo) -> f64 {
    let mut buf = vec![0u8; 8 * 1024 * 1024];
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    fill_random(&mut buf, &mut seed);
    let t = Instant::now();
    let mut h = algo.hasher();
    for _ in 0..4 {
        h.update(&buf);
    }
    let _ = h.finish_hex();
    32.0 / t.elapsed().as_secs_f64().max(1e-6)
}

/// Lecture d'un échantillon des sources (les plus gros fichiers d'abord), sans cache.
pub fn source_speed(files: &[(PathBuf, u64)]) -> f64 {
    let mut list: Vec<&(PathBuf, u64)> = files.iter().filter(|(_, s)| *s >= 64 * 1024).collect();
    list.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
    let mut buf = AlignedBuf::new(CHUNK);
    let (mut n, t) = (0u64, Instant::now());
    'outer: for (p, _) in list.into_iter().take(16) {
        let Ok(mut f) = open_uncached(&super::fsutil::long_path(p)) else { continue };
        loop {
            match read_full_aligned(&mut f, buf.as_mut()) {
                Ok(0) | Err(_) => break,
                Ok(k) => n += k as u64,
            }
            if n >= TEST_MAX / 2 || t.elapsed() >= READ_TIME {
                break 'outer;
            }
        }
    }
    let s = t.elapsed().as_secs_f64();
    if n < 1024 * 1024 || s <= 0.0 {
        0.0
    } else {
        n as f64 / MIB / s
    }
}

/// Test réel sur une destination locale ou réseau (\\serveur\partage).
pub fn test_local(dest: &Path, guarantee: bool, est: &mut Estimate) {
    est.dest_media = media_label(dest);
    let Some(dir) = super::space::existing_ancestor(dest) else {
        est.note = "test de vitesse impossible : destination introuvable".into();
        return;
    };
    let free = super::space::volume_info(&dir).map(|v| v.free).unwrap_or(u64::MAX);
    // Jamais plus d'un vingtième de la place libre.
    let limit = TEST_MAX.min(free / 20) / CHUNK as u64 * CHUNK as u64;
    if limit < CHUNK as u64 {
        est.note = "test de vitesse sauté : trop peu de place libre".into();
        return;
    }
    let pid = std::process::id();
    let file = dir.join(format!(".fidelis-test-vitesse-{pid}.tmp"));
    let small_dir = dir.join(format!(".fidelis-test-vitesse-{pid}"));
    let r = (|| -> std::io::Result<()> {
        // 1. Écriture, jusqu'à la fin réelle sur le disque (sync).
        let mut buf = vec![0u8; CHUNK];
        let mut seed = 0x2545_F491_4F6C_DD1Du64 ^ pid as u64;
        let mut f = std::fs::File::create(super::fsutil::long_path(&file))?;
        let t = Instant::now();
        let mut written = 0u64;
        while written < limit && t.elapsed() < WRITE_TIME {
            fill_random(&mut buf, &mut seed);
            f.write_all(&buf)?;
            written += CHUNK as u64;
        }
        f.sync_all()?;
        drop(f);
        est.write_mbs = written as f64 / MIB / t.elapsed().as_secs_f64().max(1e-6);
        // 2. Relecture sans cache, comme la vérification.
        let mut f = open_uncached(&super::fsutil::long_path(&file))?;
        let mut abuf = AlignedBuf::new(CHUNK);
        let t = Instant::now();
        let mut read = 0u64;
        while t.elapsed() < READ_TIME {
            match read_full_aligned(&mut f, abuf.as_mut())? {
                0 => break,
                k => read += k as u64,
            }
        }
        drop(f);
        if read > 0 {
            est.read_mbs = read as f64 / MIB / t.elapsed().as_secs_f64().max(1e-6);
        }
        // 3. Petits fichiers : création, écriture, fermeture.
        std::fs::create_dir_all(super::fsutil::long_path(&small_dir))?;
        let data = vec![0x5Au8; 4096];
        let t = Instant::now();
        for i in 0..SMALL_FILES {
            let p = super::fsutil::long_path(&small_dir.join(format!("f{i}.tmp")));
            let mut f = std::fs::File::create(&p)?;
            f.write_all(&data)?;
            if guarantee {
                f.sync_all()?;
            }
        }
        est.per_file_ms = t.elapsed().as_secs_f64() * 1000.0 / SMALL_FILES as f64;
        Ok(())
    })();
    // Nettoyage : rien ne doit rester sur la destination.
    let _ = std::fs::remove_file(super::fsutil::long_path(&file));
    let _ = std::fs::remove_dir_all(super::fsutil::long_path(&small_dir));
    match r {
        Ok(()) => est.tested = true,
        Err(e) => est.note = format!("test de vitesse incomplet ({e})"),
    }
}

/// Test réel sur un serveur distant (SFTP, WebDAV, FTPS, FTP).
pub fn test_remote(r: &mut dyn crate::remote::Remote, dir: &str, media: String, est: &mut Estimate) {
    est.dest_media = media;
    let pid = std::process::id();
    let file = crate::remote::join(dir, &format!(".fidelis-test-vitesse-{pid}.tmp"));
    const REMOTE_TEST: u64 = 32 * 1024 * 1024;
    let res = (|| -> std::io::Result<()> {
        let mut data = vec![0u8; REMOTE_TEST as usize];
        let mut seed = 0x1234_5678_9ABC_DEF1u64 ^ pid as u64;
        fill_random(&mut data, &mut seed);
        let t = Instant::now();
        r.put(&file, &mut std::io::Cursor::new(&data), REMOTE_TEST)?;
        est.write_mbs = REMOTE_TEST as f64 / MIB / t.elapsed().as_secs_f64().max(1e-6);
        let t = Instant::now();
        let mut n = 0u64;
        r.get(&file, &mut |b| {
            n += b.len() as u64;
            Ok(())
        })?;
        if n > 0 {
            est.read_mbs = n as f64 / MIB / t.elapsed().as_secs_f64().max(1e-6);
        }
        // Petits fichiers : chaque envoi coûte au moins un aller-retour avec le serveur.
        let small = vec![0x5Au8; 4096];
        let t = Instant::now();
        let k = 6;
        for i in 0..k {
            let p = crate::remote::join(dir, &format!(".fidelis-test-vitesse-{pid}-{i}.tmp"));
            r.put(&p, &mut std::io::Cursor::new(&small), small.len() as u64)?;
            let _ = r.remove_file(&p);
        }
        est.per_file_ms = t.elapsed().as_secs_f64() * 1000.0 / k as f64;
        Ok(())
    })();
    let _ = r.remove_file(&file);
    match res {
        Ok(()) => est.tested = true,
        Err(e) => est.note = format!("test de vitesse incomplet ({e})"),
    }
}

/// Type de support d'un chemin, en clair.
#[cfg(windows)]
pub fn media_label(p: &Path) -> String {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::Ioctl::*;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let d = super::fsutil::display(&std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()));
    if d.starts_with(r"\\") {
        return "partage réseau".into();
    }
    let letter = match d.chars().next() {
        Some(c) if c.is_ascii_alphabetic() => c.to_ascii_uppercase(),
        _ => return "support inconnu".into(),
    };
    let root: Vec<u16> = format!("{letter}:\\").encode_utf16().chain(Some(0)).collect();
    match unsafe { GetDriveTypeW(root.as_ptr()) } {
        4 => return format!("lecteur réseau {letter}:"),
        6 => return format!("RAM disk {letter}:"),
        5 => return format!("lecteur optique {letter}:"),
        _ => {}
    }
    let removable = unsafe { GetDriveTypeW(root.as_ptr()) } == 2;
    let vol: Vec<u16> = std::ffi::OsStr::new(&format!(r"\\.\{letter}:")).encode_wide().chain(Some(0)).collect();
    let (mut bus, mut product, mut seek) = (0i32, String::new(), None::<bool>);
    unsafe {
        let h = CreateFileW(vol.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
        if h != INVALID_HANDLE_VALUE {
            let mut q: STORAGE_PROPERTY_QUERY = std::mem::zeroed();
            q.PropertyId = StorageDeviceProperty;
            q.QueryType = PropertyStandardQuery;
            let mut out = vec![0u8; 1024];
            let mut ret = 0u32;
            let ok = DeviceIoControl(
                h,
                IOCTL_STORAGE_QUERY_PROPERTY,
                &q as *const _ as *const _,
                std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                out.as_mut_ptr() as *mut _,
                out.len() as u32,
                &mut ret,
                std::ptr::null_mut(),
            );
            if ok != 0 && ret >= 32 {
                // STORAGE_DEVICE_DESCRIPTOR : ProductIdOffset à 16, BusType à 28.
                let u32_at = |o: usize| u32::from_le_bytes([out[o], out[o + 1], out[o + 2], out[o + 3]]);
                bus = u32_at(28) as i32;
                let off = u32_at(16) as usize;
                if off > 0 && off < out.len() {
                    let end = out[off..].iter().position(|b| *b == 0).map_or(out.len(), |e| off + e);
                    product = String::from_utf8_lossy(&out[off..end]).trim().to_string();
                }
            }
            let mut q: STORAGE_PROPERTY_QUERY = std::mem::zeroed();
            q.PropertyId = StorageDeviceSeekPenaltyProperty;
            q.QueryType = PropertyStandardQuery;
            let mut sp: DEVICE_SEEK_PENALTY_DESCRIPTOR = std::mem::zeroed();
            let ok = DeviceIoControl(
                h,
                IOCTL_STORAGE_QUERY_PROPERTY,
                &q as *const _ as *const _,
                std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                &mut sp as *mut _ as *mut _,
                std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
                &mut ret,
                std::ptr::null_mut(),
            );
            if ok != 0 {
                seek = Some(sp.IncursSeekPenalty != 0);
            }
            CloseHandle(h);
        }
    }
    // STORAGE_BUS_TYPE : 7 USB, 12 SD, 13 MMC, 14 virtuel, 15 virtuel (fichier), 17 NVMe.
    let kind = match (bus, seek, removable) {
        (12 | 13, _, _) => "carte mémoire".to_string(),
        (7, _, true) | (_, _, true) => "clé USB / support amovible".to_string(),
        (7, Some(true), _) => "disque dur USB externe".to_string(),
        (7, _, _) => "SSD USB externe".to_string(),
        (17, _, _) => "SSD NVMe".to_string(),
        (14 | 15, _, _) => "disque virtuel (RAM disk ou VHD)".to_string(),
        (_, Some(true), _) => "disque dur (HDD)".to_string(),
        (_, Some(false), _) => "SSD".to_string(),
        _ => "disque local".to_string(),
    };
    if product.is_empty() {
        format!("{kind} {letter}:")
    } else {
        format!("{kind} {letter}: ({product})")
    }
}

#[cfg(not(windows))]
pub fn media_label(p: &Path) -> String {
    if let Ok(v) = std::env::var("FIDELIS_TEST_MEDIA") {
        return v;
    }
    let _ = p;
    "disque local".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimate_math() {
        let mut e = Estimate { write_mbs: 100.0, read_mbs: 200.0, src_mbs: 400.0, hash_mbs: 1000.0, per_file_ms: 10.0, files: 400, bytes: 1000 * 1_048_576, threads: 4, verify: true, ..Default::default() };
        e.compute();
        // 1000 Mo / 100 Mo/s = 10 s ; 400 × 10 ms / 4 = 1 s ; vérification 1000 / 200 = 5 s.
        assert!((e.seconds - 16.0).abs() < 0.01, "{}", e.seconds);
        e.verify = false;
        e.compute();
        assert!((e.seconds - 11.0).abs() < 0.01);
    }

    #[test]
    fn real_test_cleans_up() {
        let d = std::env::temp_dir().join(format!("fid-speed-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let src = d.join("src.bin");
        std::fs::write(&src, vec![7u8; 3 * 1024 * 1024]).unwrap();
        let mut e = Estimate { files: 10, bytes: 3 * 1024 * 1024, threads: 2, verify: true, ..Default::default() };
        test_local(&d.join("pas-encore-cree"), false, &mut e);
        assert!(e.tested, "{}", e.note);
        assert!(e.write_mbs > 0.0 && e.read_mbs > 0.0 && e.per_file_ms > 0.0);
        e.src_mbs = source_speed(&[(src, 3 * 1024 * 1024)]);
        e.hash_mbs = hash_speed(HashAlgo::Sha256);
        e.compute();
        assert!(e.seconds > 0.0);
        // Seul le fichier source reste : le test n'a rien laissé.
        let left: Vec<_> = std::fs::read_dir(&d).unwrap().map(|x| x.unwrap().file_name()).collect();
        assert_eq!(left.len(), 1, "{left:?}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
