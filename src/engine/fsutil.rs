//! Outils système de fichiers : chemins longs, métadonnées, type de disque.
use std::path::{Path, PathBuf};

/// Convertit un chemin en forme « étendue » Windows (\\?\ ou \\?\UNC\)
/// pour dépasser la limite historique de 260 caractères.
pub fn long_path(p: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
        let s = abs.to_string_lossy().replace('/', "\\");
        if s.starts_with(r"\\?\") || s.starts_with(r"\\.\") {
            return PathBuf::from(s);
        }
        if let Some(rest) = s.strip_prefix(r"\\") {
            return PathBuf::from(format!(r"\\?\UNC\{}", rest));
        }
        PathBuf::from(format!(r"\\?\{}", s))
    }
    #[cfg(not(windows))]
    {
        std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
    }
}

/// Forme lisible d'un chemin (sans préfixe \\?\) pour les journaux et l'IHM.
pub fn display(p: &Path) -> String {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{}", rest);
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    s.to_string()
}

pub fn len_chars(p: &Path) -> usize {
    display(p).chars().count()
}

/// Copie les attributs Windows (lecture seule, caché, système, archive).
#[cfg(windows)]
pub fn copy_attributes(src_attrs: u32, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::*;
    let keep = FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_ARCHIVE;
    let attrs = src_attrs & keep;
    let w: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
    let ok = unsafe { SetFileAttributesW(w.as_ptr(), if attrs == 0 { FILE_ATTRIBUTE_NORMAL } else { attrs }) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn copy_attributes(_src_attrs: u32, _dst: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Copie les droits NTFS (propriétaire, groupe, ACL) de src vers dst.
#[cfg(windows)]
pub fn copy_acl(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::*;
    use windows_sys::Win32::Security::*;
    let ws: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
    let wd: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
    // Le DACL suffit pour un utilisateur standard ; propriétaire et groupe exigent des privilèges.
    let info = DACL_SECURITY_INFORMATION;
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let r = unsafe {
        GetNamedSecurityInfoW(ws.as_ptr(), SE_FILE_OBJECT, info, std::ptr::null_mut(), std::ptr::null_mut(), &mut dacl, std::ptr::null_mut(), &mut sd)
    };
    if r != 0 {
        return Err(std::io::Error::from_raw_os_error(r as i32));
    }
    let r2 = unsafe {
        SetNamedSecurityInfoW(wd.as_ptr() as *mut u16, SE_FILE_OBJECT, info | UNPROTECTED_DACL_SECURITY_INFORMATION, std::ptr::null_mut(), std::ptr::null_mut(), dacl, std::ptr::null_mut())
    };
    unsafe { LocalFree(sd as _) };
    if r2 != 0 {
        return Err(std::io::Error::from_raw_os_error(r2 as i32));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn copy_acl(_src: &Path, _dst: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(windows)]
pub fn file_attributes(md: &std::fs::Metadata) -> u32 {
    use std::os::windows::fs::MetadataExt;
    md.file_attributes()
}
#[cfg(not(windows))]
pub fn file_attributes(_md: &std::fs::Metadata) -> u32 {
    0
}

/// Retire l'attribut lecture seule (nécessaire pour remplacer ou supprimer).
pub fn clear_readonly(p: &Path) {
    if let Ok(md) = std::fs::metadata(p) {
        let mut perm = md.permissions();
        if perm.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            let _ = std::fs::set_permissions(p, perm);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Hdd,
    Ssd,
    Network,
    Unknown,
}

impl DriveKind {
    pub fn label(self) -> &'static str {
        match self {
            DriveKind::Hdd => "disque dur",
            DriveKind::Ssd => "SSD",
            DriveKind::Network => "réseau",
            DriveKind::Unknown => "inconnu",
        }
    }
}

/// Détecte le type de support d'un chemin (pénalité de recherche = disque à plateaux).
#[cfg(windows)]
pub fn drive_kind(p: &Path) -> DriveKind {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::Ioctl::*;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let d = display(&std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()));
    if d.starts_with(r"\\") {
        return DriveKind::Network;
    }
    let letter = match d.chars().next() {
        Some(c) if c.is_ascii_alphabetic() => c,
        _ => return DriveKind::Unknown,
    };
    let root: Vec<u16> = format!("{}:\\", letter).encode_utf16().chain(Some(0)).collect();
    if unsafe { GetDriveTypeW(root.as_ptr()) } == 4 {
        return DriveKind::Network; // DRIVE_REMOTE (lecteur réseau mappé)
    }
    let vol: Vec<u16> = std::ffi::OsStr::new(&format!(r"\\.\{}:", letter)).encode_wide().chain(Some(0)).collect();
    unsafe {
        let h = CreateFileW(vol.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
        if h == INVALID_HANDLE_VALUE {
            return DriveKind::Unknown;
        }
        let mut q: STORAGE_PROPERTY_QUERY = std::mem::zeroed();
        q.PropertyId = StorageDeviceSeekPenaltyProperty;
        q.QueryType = PropertyStandardQuery;
        let mut out: DEVICE_SEEK_PENALTY_DESCRIPTOR = std::mem::zeroed();
        let mut ret = 0u32;
        let ok = DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            &q as *const _ as *const _,
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            &mut out as *mut _ as *mut _,
            std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            &mut ret,
            std::ptr::null_mut(),
        );
        CloseHandle(h);
        if ok == 0 {
            return DriveKind::Unknown;
        }
        if out.IncursSeekPenalty != 0 {
            DriveKind::Hdd
        } else {
            DriveKind::Ssd
        }
    }
}

#[cfg(not(windows))]
pub fn drive_kind(_p: &Path) -> DriveKind {
    DriveKind::Ssd
}

pub fn cpu_cores() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
}

/// Nombre de threads conseillé selon les supports, le processeur et le niveau choisi.
pub fn auto_threads(src: DriveKind, dst: DriveKind, level: super::CpuLevel) -> usize {
    use super::CpuLevel::*;
    let cores = cpu_cores();
    if src == DriveKind::Hdd || dst == DriveKind::Hdd {
        // Sur un disque à plateaux, plus de threads = plus de déplacements de tête = plus lent.
        return if level == Discret { 1 } else { 2 };
    }
    if src == DriveKind::Network || dst == DriveKind::Network {
        return match level {
            Discret => 2,
            Equilibre => (cores / 2).clamp(4, 8),
            Maximal => cores.clamp(8, 16),
        };
    }
    match level {
        Discret => (cores / 4).clamp(1, 4),
        Equilibre => (cores / 2).clamp(2, 12),
        Maximal => (cores * 3 / 2).clamp(4, 48),
    }
}

/// Applique la priorité Windows correspondant au niveau ; renvoie une fonction de restauration.
#[cfg(windows)]
pub fn apply_priority(level: super::CpuLevel) -> impl FnOnce() {
    use windows_sys::Win32::System::Threading::*;
    unsafe {
        let h = GetCurrentProcess();
        match level {
            super::CpuLevel::Discret => {
                // Mode arrière-plan : baisse aussi la priorité des accès disque.
                SetPriorityClass(h, PROCESS_MODE_BACKGROUND_BEGIN);
            }
            super::CpuLevel::Equilibre => {
                SetPriorityClass(h, NORMAL_PRIORITY_CLASS);
            }
            super::CpuLevel::Maximal => {
                SetPriorityClass(h, HIGH_PRIORITY_CLASS);
            }
        }
    }
    move || unsafe {
        let h = GetCurrentProcess();
        if level == super::CpuLevel::Discret {
            SetPriorityClass(h, PROCESS_MODE_BACKGROUND_END);
        }
        SetPriorityClass(h, NORMAL_PRIORITY_CLASS);
    }
}

#[cfg(not(windows))]
pub fn apply_priority(_level: super::CpuLevel) -> impl FnOnce() {
    || {}
}

/// Tampon mémoire aligné sur 4 Kio (exigé par les lectures sans cache Windows).
pub struct AlignedBuf {
    ptr: *mut u8,
    len: usize,
}
unsafe impl Send for AlignedBuf {}

impl AlignedBuf {
    pub const ALIGN: usize = 4096;
    pub fn new(len: usize) -> Self {
        let len = len.div_ceil(Self::ALIGN) * Self::ALIGN;
        let layout = std::alloc::Layout::from_size_align(len, Self::ALIGN).expect("layout");
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        if ptr.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        AlignedBuf { ptr, len }
    }
    pub fn as_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
    pub fn as_ref(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}
impl Drop for AlignedBuf {
    fn drop(&mut self) {
        let layout = std::alloc::Layout::from_size_align(self.len, Self::ALIGN).unwrap();
        unsafe { std::alloc::dealloc(self.ptr, layout) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn display_strips_prefix() {
        assert_eq!(display(Path::new(r"\\?\C:\a\b")), r"C:\a\b");
        assert_eq!(display(Path::new(r"\\?\UNC\nas\share\x")), r"\\nas\share\x");
    }
    #[test]
    fn aligned() {
        let mut b = AlignedBuf::new(5000);
        assert_eq!(b.as_mut().len(), 8192);
        assert_eq!(b.as_ref().as_ptr() as usize % 4096, 0);
    }
}
