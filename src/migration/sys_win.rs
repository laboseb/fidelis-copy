use super::*;
use std::fs::OpenOptions;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::NetworkManagement::NetManagement::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken, SetThreadToken};

const BACKUP: u32 = FILE_FLAG_BACKUP_SEMANTICS;
const NOFOLLOW: u32 = FILE_FLAG_OPEN_REPARSE_POINT;
/// Lecture et écriture du journal d'audit d'un fichier (demande le privilège « Gérer l'audit »).
const SACL_ACCESS: u32 = 0x0100_0000;
const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}
unsafe fn from_w(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    while *p.add(n) != 0 {
        n += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
}
/// Nom de serveur pour les fonctions réseau : nul pour ce PC.
fn server_w(server: &str) -> Vec<u16> {
    if server.is_empty() { vec![0] } else { wide(format!(r"\\{}", server.trim_start_matches('\\'))) }
}
fn server_ptr(w: &[u16]) -> *const u16 {
    if w.len() <= 1 { std::ptr::null() } else { w.as_ptr() }
}
fn net(code: u32) -> io::Result<()> {
    if code == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(code as i32)) }
}

fn open(p: &Path, access: u32, flags: u32) -> io::Result<File> {
    let _a = act_path(p)?;
    OpenOptions::new().access_mode(access).share_mode(SHARE_ALL).custom_flags(BACKUP | flags).open(p)
}

/// Ouvre en demandant aussi l'audit ; sans le privilège, ouvre sans l'audit.
fn open_sec(p: &Path, access: u32, flags: u32) -> io::Result<(File, bool)> {
    match open(p, access | SACL_ACCESS, flags) {
        Ok(f) => Ok((f, true)),
        Err(e) if matches!(e.raw_os_error(), Some(5) | Some(1314)) => open(p, access, flags).map(|f| (f, false)),
        Err(e) => Err(e),
    }
}

pub fn list_dir(p: &Path) -> io::Result<Vec<Entry>> {
    let f = open(p, FILE_LIST_DIRECTORY | SYNCHRONIZE, 0)?;
    let mut buf = vec![0u64; 16 * 1024]; // 128 Kio, aligné sur 8 octets
    let bytes = (buf.len() * 8) as u32;
    let mut out = vec![];
    loop {
        let ok = unsafe { GetFileInformationByHandleEx(f.as_raw_handle() as HANDLE, FileFullDirectoryInfo, buf.as_mut_ptr() as *mut _, bytes) };
        if ok == 0 {
            let e = io::Error::last_os_error();
            return match e.raw_os_error().map(|c| c as u32) {
                Some(ERROR_NO_MORE_FILES) => Ok(out),
                Some(ERROR_FILE_NOT_FOUND) if out.is_empty() => Ok(out),
                _ => Err(e),
            };
        }
        let base = buf.as_ptr() as *const u8;
        let mut off = 0usize;
        loop {
            let i = unsafe { &*(base.add(off) as *const FILE_FULL_DIR_INFO) };
            let name = unsafe {
                let ptr = base.add(off + std::mem::offset_of!(FILE_FULL_DIR_INFO, FileName)) as *const u16;
                std::slice::from_raw_parts(ptr, i.FileNameLength as usize / 2)
            };
            if name != [46] && name != [46, 46] {
                // Pour un point d'analyse, EaSize contient son type : lien symbolique ou jonction.
                let link = i.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && matches!(i.EaSize, 0xA000_000C | 0xA000_0003);
                out.push(Entry {
                    name: OsString::from_wide(name),
                    attrs: i.FileAttributes,
                    size: if i.FileAttributes & ATTR_DIR != 0 { 0 } else { i.EndOfFile as u64 },
                    created: i.CreationTime,
                    accessed: i.LastAccessTime,
                    modified: i.LastWriteTime,
                    changed: i.ChangeTime,
                    link,
                });
            }
            if i.NextEntryOffset == 0 {
                break;
            }
            off += i.NextEntryOffset as usize;
        }
    }
}

pub fn stat(p: &Path) -> io::Result<Entry> {
    let f = open(p, FILE_READ_ATTRIBUTES, NOFOLLOW)?;
    let mut i: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(f.as_raw_handle() as HANDLE, &mut i) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let ft = |t: FILETIME| ((t.dwHighDateTime as i64) << 32) | t.dwLowDateTime as i64;
    Ok(Entry {
        name: p.file_name().unwrap_or_default().to_os_string(),
        attrs: i.dwFileAttributes,
        size: if i.dwFileAttributes & ATTR_DIR != 0 { 0 } else { ((i.nFileSizeHigh as u64) << 32) | i.nFileSizeLow as u64 },
        created: ft(i.ftCreationTime),
        accessed: ft(i.ftLastAccessTime),
        modified: ft(i.ftLastWriteTime),
        changed: i64::MAX,
        link: i.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0,
    })
}

fn streams(f: &File) -> io::Result<Vec<(String, u64)>> {
    let mut buf = vec![0u64; 8 * 1024];
    let ok = unsafe { GetFileInformationByHandleEx(f.as_raw_handle() as HANDLE, FileStreamInfo, buf.as_mut_ptr() as *mut _, (buf.len() * 8) as u32) };
    if ok == 0 {
        let e = io::Error::last_os_error();
        return match e.raw_os_error().map(|c| c as u32) {
            // Dossier sans flux, ou système de fichiers sans flux secondaires (FAT, ReFS ancien…).
            Some(ERROR_HANDLE_EOF) | Some(ERROR_INVALID_PARAMETER) | Some(ERROR_NOT_SUPPORTED) => Ok(vec![]),
            _ => Err(e),
        };
    }
    let base = buf.as_ptr() as *const u8;
    let (mut off, mut out) = (0usize, vec![]);
    loop {
        let i = unsafe { &*(base.add(off) as *const FILE_STREAM_INFO) };
        let name = unsafe {
            let ptr = base.add(off + std::mem::offset_of!(FILE_STREAM_INFO, StreamName)) as *const u16;
            String::from_utf16_lossy(std::slice::from_raw_parts(ptr, i.StreamNameLength as usize / 2))
        };
        if name != "::$DATA" && name.ends_with(":$DATA") {
            out.push((name, i.StreamSize as u64));
        }
        if i.NextEntryOffset == 0 {
            break;
        }
        off += i.NextEntryOffset as usize;
    }
    out.sort();
    Ok(out)
}

fn sec_info(sacl: bool) -> u32 {
    OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | if sacl { SACL_SECURITY_INFORMATION } else { 0 }
}

/// Droits (propriétaire, groupe, liste d'accès, audit) et flux secondaires, sans ouvrir le contenu.
pub fn read_meta(p: &Path) -> io::Result<Meta> {
    let (f, sacl) = open_sec(p, FILE_READ_ATTRIBUTES | READ_CONTROL, 0)?;
    let h = f.as_raw_handle() as HANDLE;
    let mut buf = vec![0u8; 1024];
    let mut need = 0u32;
    while unsafe { GetKernelObjectSecurity(h, sec_info(sacl), buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut need) } == 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) || need as usize <= buf.len() {
            return Err(e);
        }
        buf.resize(need as usize, 0);
    }
    let n = unsafe { GetSecurityDescriptorLength(buf.as_mut_ptr() as *mut _) } as usize;
    buf.truncate(n);
    Ok(Meta { sd: buf, sacl, streams: streams(&f)? })
}

/// Écrit à l'identique les droits, puis les dates et attributs.
/// SetKernelObjectSecurity écrit le descripteur tel quel, blocage d'héritage compris, sans rien propager.
pub fn write_meta(p: &Path, m: Option<&Meta>, e: Option<&Entry>) -> io::Result<()> {
    let mut access = FILE_WRITE_ATTRIBUTES | FILE_READ_ATTRIBUTES;
    if let Some(m) = m {
        access |= WRITE_DAC | WRITE_OWNER | READ_CONTROL | if m.sacl { SACL_ACCESS } else { 0 };
    }
    let f = open(p, access, 0)?;
    let h = f.as_raw_handle() as HANDLE;
    if let Some(m) = m {
        let sd = super::super::sd::for_apply(&m.sd);
        if unsafe { SetKernelObjectSecurity(h, sec_info(m.sacl), sd.as_ptr() as *mut _) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    if let Some(e) = e {
        let a = (e.attrs & ATTR_KEEP) | (e.attrs & ATTR_DIR);
        let b = FILE_BASIC_INFO {
            CreationTime: e.created,
            LastAccessTime: e.accessed,
            LastWriteTime: e.modified,
            ChangeTime: 0,
            FileAttributes: if a == 0 { FILE_ATTRIBUTE_NORMAL } else { a },
        };
        set_info(h, FileBasicInfo, &b)?;
    }
    Ok(())
}

fn set_info<T>(h: HANDLE, class: FILE_INFO_BY_HANDLE_CLASS, v: &T) -> io::Result<()> {
    if unsafe { SetFileInformationByHandle(h, class, v as *const T as *const _, std::mem::size_of::<T>() as u32) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn open_read(p: &Path) -> io::Result<File> {
    open(p, GENERIC_READ, FILE_FLAG_SEQUENTIAL_SCAN)
}
pub fn open_uncached(p: &Path) -> io::Result<File> {
    open(p, GENERIC_READ, FILE_FLAG_NO_BUFFERING | FILE_FLAG_SEQUENTIAL_SCAN).or_else(|_| open_read(p))
}
pub fn create(p: &Path) -> io::Result<File> {
    let _a = act_path(p)?;
    OpenOptions::new().write(true).create(true).truncate(true).access_mode(GENERIC_WRITE).share_mode(FILE_SHARE_READ).custom_flags(BACKUP).open(p)
}
/// Chemin d'un flux secondaire : « fichier:nom:$DATA ».
pub fn stream_path(p: &Path, name: &str) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(name);
    PathBuf::from(s)
}
pub fn make_dir(p: &Path) -> io::Result<()> {
    let _a = act_path(p)?;
    let w = wide(p);
    if unsafe { CreateDirectoryW(w.as_ptr(), std::ptr::null()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
/// Supprime un fichier, un lien ou un dossier vide, même en lecture seule (jamais la cible d'un lien).
pub fn delete(p: &Path, dir: bool) -> io::Result<()> {
    let _a = act_path(p)?;
    let f = open(p, DELETE | FILE_WRITE_ATTRIBUTES, NOFOLLOW)?;
    let h = f.as_raw_handle() as HANDLE;
    let b = FILE_BASIC_INFO { CreationTime: 0, LastAccessTime: 0, LastWriteTime: 0, ChangeTime: 0, FileAttributes: if dir { ATTR_DIR } else { FILE_ATTRIBUTE_NORMAL } };
    let _ = set_info(h, FileBasicInfo, &b);
    set_info(h, FileDispositionInfo, &FILE_DISPOSITION_INFO { DeleteFile: 1 })
}
/// Met le fichier vérifié à sa place définitive.
pub fn replace(tmp: &Path, dst: &Path) -> io::Result<()> {
    let _a = act_path(dst)?;
    let (a, b) = (wide(tmp), wide(dst));
    let mv = || {
        if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    };
    match mv() {
        // Ancien fichier en lecture seule ou fermé aux administrateurs : on le retire en mode sauvegarde.
        Err(e) if e.raw_os_error() == Some(5) => {
            delete(dst, false)?;
            mv()
        }
        r => r,
    }
}

const PRIVILEGES: [&str; 4] = ["SeBackupPrivilege", "SeRestorePrivilege", "SeSecurityPrivilege", "SeTakeOwnershipPrivilege"];

/// Active les privilèges de sauvegarde sur un jeton. Renvoie ceux que Windows refuse.
unsafe fn enable_on(t: HANDLE) -> Vec<&'static str> {
    let mut missing = vec![];
    for name in PRIVILEGES {
        let w = wide(name);
        let mut tp: TOKEN_PRIVILEGES = std::mem::zeroed();
        tp.PrivilegeCount = 1;
        tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        let ok = LookupPrivilegeValueW(std::ptr::null(), w.as_ptr(), &mut tp.Privileges[0].Luid) != 0
            && AdjustTokenPrivileges(t, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut()) != 0
            && GetLastError() == 0;
        if !ok {
            missing.push(name);
        }
    }
    missing
}

/// Active les privilèges de sauvegarde du programme. Renvoie ceux que Windows refuse.
pub fn enable_privileges() -> Vec<&'static str> {
    unsafe {
        let mut t: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut t) == 0 {
            return PRIVILEGES.to_vec();
        }
        let missing = enable_on(t);
        CloseHandle(t);
        missing
    }
}

/// Compte pour le réseau. Sur ce PC, Fidelis garde l'identité et les droits de la session Windows.
struct Token {
    user: String,
    h: HANDLE,
}
unsafe impl Send for Token {}
unsafe impl Sync for Token {}
impl Drop for Token {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.h) };
    }
}
#[derive(Clone)]
pub struct Login(std::sync::Arc<Token>);
impl Login {
    pub fn user(&self) -> &str {
        &self.0.user
    }
}

/// Prépare un compte pour les accès réseau. Windows ne vérifie le mot de passe qu'au premier contact avec un serveur.
pub fn login(user: &str, password: &str) -> io::Result<Login> {
    let (domain, name) = user.split_once('\\').map_or((None, user), |(d, n)| (Some(wide(d)), n));
    let (name, mut pw) = (wide(name), wide(password));
    unsafe {
        let (mut t, mut d): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
        let ok = LogonUserW(name.as_ptr(), domain.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()), pw.as_ptr(), LOGON32_LOGON_NEW_CREDENTIALS, LOGON32_PROVIDER_WINNT50, &mut t);
        let e = io::Error::last_os_error();
        pw.iter_mut().for_each(|c| std::ptr::write_volatile(c, 0));
        if ok == 0 {
            return Err(e);
        }
        let ok = DuplicateTokenEx(t, TOKEN_IMPERSONATE | TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES, std::ptr::null(), SecurityImpersonation, TokenImpersonation, &mut d);
        let e = io::Error::last_os_error();
        CloseHandle(t);
        if ok == 0 {
            return Err(e);
        }
        let l = Login(std::sync::Arc::new(Token { user: user.to_string(), h: d }));
        enable_on(d);
        Ok(l)
    }
}

thread_local!(static ACTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
/// Tant que cette valeur existe, ce fil présente au serveur `host` le compte choisi pour lui.
struct Act(Option<Login>);
fn act(host: &str) -> io::Result<Act> {
    // Un appel imbriqué vise toujours le même serveur : le compte est déjà en place.
    if ACTING.get() {
        return Ok(Act(None));
    }
    let l = login_for(host);
    if let Some(l) = &l {
        if unsafe { SetThreadToken(std::ptr::null(), l.0.h) } == 0 {
            return Err(io::Error::last_os_error());
        }
        ACTING.set(true);
    }
    Ok(Act(l))
}
fn act_path(p: &Path) -> io::Result<Act> {
    act(&host_of(p))
}
impl Drop for Act {
    fn drop(&mut self) {
        if self.0.is_some() {
            unsafe { RevertToSelf() };
            ACTING.set(false);
        }
    }
}

/// Place d'un volume : (libre, totale).
pub fn free_space(p: &Path) -> Option<(u64, u64)> {
    let _a = act_path(p).ok()?;
    let mut s = p.as_os_str().to_os_string();
    if !p.to_string_lossy().ends_with('\\') {
        s.push("\\");
    }
    let w = wide(s);
    let (mut free, mut total) = (0u64, 0u64);
    (unsafe { GetDiskFreeSpaceExW(w.as_ptr(), std::ptr::null_mut(), &mut total, &mut free) } != 0).then_some((free, total))
}

pub fn computer_name() -> String {
    use windows_sys::Win32::System::SystemInformation::*;
    let mut b = [0u16; 256];
    let mut n = b.len() as u32;
    if unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, b.as_mut_ptr(), &mut n) } == 0 {
        return std::env::var("COMPUTERNAME").unwrap_or_default();
    }
    String::from_utf16_lossy(&b[..n as usize])
}

struct NetBuf(*mut u8);
impl Drop for NetBuf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { NetApiBufferFree(self.0 as *const _) };
        }
    }
}

pub fn shares(server: &str) -> io::Result<Vec<Share>> {
    let _a = act(server)?;
    let sw = server_w(server);
    let mut buf = NetBuf(std::ptr::null_mut());
    let (mut n, mut total) = (0u32, 0u32);
    net(unsafe { NetShareEnum(server_ptr(&sw), 502, &mut buf.0, u32::MAX, &mut n, &mut total, std::ptr::null_mut()) })?;
    let rows = if n == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(buf.0 as *const SHARE_INFO_502, n as usize) } };
    let mut out = vec![];
    for r in rows {
        // Seulement les partages de fichiers créés par l'administrateur : ni C$, ADMIN$, IPC$, ni imprimantes.
        if r.shi502_type != 0 {
            continue;
        }
        let name = unsafe { from_w(r.shi502_netname) };
        let sd = if r.shi502_security_descriptor.is_null() {
            vec![]
        } else {
            unsafe {
                let len = GetSecurityDescriptorLength(r.shi502_security_descriptor) as usize;
                std::slice::from_raw_parts(r.shi502_security_descriptor as *const u8, len).to_vec()
            }
        };
        let mut b5 = NetBuf(std::ptr::null_mut());
        let nw = wide(&name);
        let flags = if unsafe { NetShareGetInfo(server_ptr(&sw), nw.as_ptr(), 1005, &mut b5.0) } == 0 { unsafe { (*(b5.0 as *const SHARE_INFO_1005)).shi1005_flags } } else { 0 };
        out.push(Share {
            name,
            path: unsafe { from_w(r.shi502_path) },
            remark: unsafe { from_w(r.shi502_remark) },
            max_uses: r.shi502_max_uses,
            // Cache (0x30), ouvertures partagées (0x100, 0x200, 0x400), énumération selon les droits (0x800).
            flags: flags & 0x0F30,
            sd,
        });
    }
    out.sort_by_key(|s| s.name.to_lowercase());
    Ok(out)
}

/// Crée le partage, ou le remplace s'il existe avec d'autres réglages.
pub fn put_share(server: &str, s: &Share) -> io::Result<()> {
    let _a = act(server)?;
    if shares(server)?.iter().any(|x| x.name.eq_ignore_ascii_case(&s.name)) {
        delete_share(server, &s.name)?;
    }
    let sw = server_w(server);
    let (mut name, mut remark, mut path) = (wide(&s.name), wide(&s.remark), wide(&s.path));
    let mut sd = s.sd.clone();
    let info = SHARE_INFO_502 {
        shi502_netname: name.as_mut_ptr(),
        shi502_type: 0,
        shi502_remark: remark.as_mut_ptr(),
        shi502_permissions: 0,
        shi502_max_uses: s.max_uses,
        shi502_current_uses: 0,
        shi502_path: path.as_mut_ptr(),
        shi502_passwd: std::ptr::null_mut(),
        shi502_reserved: 0,
        shi502_security_descriptor: if sd.is_empty() { std::ptr::null_mut() } else { sd.as_mut_ptr() as *mut _ },
    };
    net(unsafe { NetShareAdd(server_ptr(&sw), 502, &info as *const _ as *const u8, std::ptr::null_mut()) })?;
    let f = SHARE_INFO_1005 { shi1005_flags: s.flags };
    net(unsafe { NetShareSetInfo(server_ptr(&sw), name.as_ptr(), 1005, &f as *const _ as *const u8, std::ptr::null_mut()) })
}

pub fn delete_share(server: &str, name: &str) -> io::Result<()> {
    let _a = act(server)?;
    let (sw, n) = (server_w(server), wide(name));
    net(unsafe { NetShareDel(server_ptr(&sw), n.as_ptr(), 0) })
}

/// Sessions ouvertes sur le serveur : « utilisateur (poste) », sans la nôtre.
pub fn sessions(server: &str) -> io::Result<Vec<String>> {
    let _a = act(server)?;
    let sw = server_w(server);
    let mut buf = NetBuf(std::ptr::null_mut());
    let (mut n, mut total) = (0u32, 0u32);
    net(unsafe { NetSessionEnum(server_ptr(&sw), std::ptr::null(), std::ptr::null(), 10, &mut buf.0, u32::MAX, &mut n, &mut total, std::ptr::null_mut()) })?;
    let rows = if n == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(buf.0 as *const SESSION_INFO_10, n as usize) } };
    // Le compte de Fidelis lui-même : celui choisi pour ce serveur, sinon celui de la session.
    let me = who(server).unwrap_or_else(|| std::env::var("USERNAME").unwrap_or_default());
    let me = me.rsplit('\\').next().unwrap_or("").split('@').next().unwrap_or("").to_string();
    Ok(rows
        .iter()
        .map(|r| unsafe { (from_w(r.sesi10_username), from_w(r.sesi10_cname)) })
        .filter(|(u, _)| !u.is_empty() && !u.eq_ignore_ascii_case(&me) && !u.ends_with('$'))
        .map(|(u, c)| format!("{u} ({})", c.trim_start_matches('\\')))
        .collect())
}

/// Horloge du serveur, dans l'unité des dates de fichiers (à la seconde, par défaut).
pub fn clock(server: &str) -> io::Result<i64> {
    let _a = act(server)?;
    let sw = server_w(server);
    let mut buf = NetBuf(std::ptr::null_mut());
    net(unsafe { NetRemoteTOD(server_ptr(&sw), &mut buf.0) })?;
    let t = unsafe { (*(buf.0 as *const TIME_OF_DAY_INFO)).tod_elapsedt };
    Ok((t as i64 + 11_644_473_600) * 10_000_000)
}

/// Nom que le serveur se donne lui-même, et version de Windows.
/// (NetServerGetInfo renvoie parfois le nom demandé, par exemple une adresse IP : il ne prouve rien.)
pub fn server_name(server: &str) -> io::Result<(String, u32, u32)> {
    let _a = act(server)?;
    let sw = server_w(server);
    let mut buf = NetBuf(std::ptr::null_mut());
    if let Err(e) = net(unsafe { NetWkstaGetInfo(server_ptr(&sw), 100, &mut buf.0) }) {
        // Cet appel répond « accès refusé » même quand le mot de passe est faux : le partage de fichiers, lui, dit la vraie cause.
        let real = if e.raw_os_error() == Some(5) && !server.is_empty() { std::fs::metadata(format!(r"\\{server}\ADMIN$\")).err() } else { None };
        return Err(real.filter(|r| r.raw_os_error().is_some()).unwrap_or(e));
    }
    let i = unsafe { &*(buf.0 as *const WKSTA_INFO_100) };
    Ok((unsafe { from_w(i.wki100_computername) }, i.wki100_ver_major, i.wki100_ver_minor))
}

/// Identifiant de la base de comptes locale d'un serveur (S-1-5-21-…), pour reconnaître ses comptes locaux.
pub fn machine_sid(server: &str) -> Option<String> {
    let _a = act(server).ok()?;
    let host = if server.is_empty() { computer_name() } else { server_name(server).ok()?.0 };
    // Le nom d'un domaine de comptes local est le nom NetBIOS du serveur.
    let name: String = host.chars().take(15).collect();
    let (sw, nw) = (server_w(server), wide(&name));
    let (mut sid, mut dom) = ([0u64; 32], [0u16; 256]);
    let (mut ns, mut nd, mut used) = (256u32, 256u32, 0i32);
    if unsafe { LookupAccountNameW(server_ptr(&sw), nw.as_ptr(), sid.as_mut_ptr() as *mut _, &mut ns, dom.as_mut_ptr(), &mut nd, &mut used) } == 0 {
        return None;
    }
    let b = unsafe { std::slice::from_raw_parts(sid.as_ptr() as *const u8, 256) };
    (used == SidTypeDomain).then(|| super::super::sd::sid_string(b)).flatten()
}

/// Comptes et groupes créés sur ce serveur : (nom, SID). Sans ceux de Windows, ni ceux du domaine.
pub fn local_accounts(server: &str) -> io::Result<Vec<(String, String)>> {
    let _a = act(server)?;
    let host = if server.is_empty() { computer_name() } else { server_name(server)?.0 };
    let host: String = host.chars().take(15).collect();
    let sw = server_w(server);
    let mut buf = NetBuf(std::ptr::null_mut());
    let (mut n, mut total) = (0u32, 0u32);
    net(unsafe { NetUserEnum(server_ptr(&sw), 0, 0, &mut buf.0, u32::MAX, &mut n, &mut total, std::ptr::null_mut()) })?;
    let rows = if n == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(buf.0 as *const USER_INFO_0, n as usize) } };
    let mut out = vec![];
    for r in rows {
        let name = unsafe { from_w(r.usri0_name) };
        let nw = wide(format!("{host}\\{name}"));
        let (mut sid, mut dom) = ([0u64; 32], [0u16; 256]);
        let (mut ns, mut nd, mut used) = (256u32, 256u32, 0i32);
        if unsafe { LookupAccountNameW(server_ptr(&sw), nw.as_ptr(), sid.as_mut_ptr() as *mut _, &mut ns, dom.as_mut_ptr(), &mut nd, &mut used) } == 0 {
            let e = io::Error::last_os_error();
            // Contrôleur de domaine : ses comptes sont ceux du domaine, il n'en a pas de locaux.
            if e.raw_os_error() == Some(ERROR_NONE_MAPPED as i32) {
                continue;
            }
            return Err(e);
        }
        if let Some(s) = super::super::sd::sid_string(unsafe { std::slice::from_raw_parts(sid.as_ptr() as *const u8, 256) }) {
            out.push((name, s));
        }
    }
    out.extend(group_members(server)?.into_iter().map(|(n, s, _)| (n, s)));
    // Au-dessous de 1000 : comptes intégrés à Windows.
    out.retain(|(_, s)| s.starts_with("S-1-5-21-") && s.rsplit('-').next().and_then(|r| r.parse::<u32>().ok()).is_some_and(|r| r >= 1000));
    Ok(out)
}

/// Nom d'un compte à partir de son identifiant.
pub fn account(server: &str, sid: &str) -> Account {
    let _a = act(server);
    let mut b: Vec<u8> = vec![1, 0];
    let parts: Vec<u64> = sid.split('-').skip(2).filter_map(|x| x.parse().ok()).collect();
    let unknown = || Account { name: sid.to_string(), kind: AccountKind::Unknown };
    let Some((auth, subs)) = parts.split_first() else { return unknown() };
    b[1] = subs.len() as u8;
    b.extend(&auth.to_be_bytes()[2..]);
    for s in subs {
        b.extend((*s as u32).to_le_bytes());
    }
    let sw = server_w(server);
    let (mut name, mut dom) = ([0u16; 256], [0u16; 256]);
    let (mut nn, mut nd, mut used) = (256u32, 256u32, 0i32);
    if unsafe { LookupAccountSidW(server_ptr(&sw), b.as_mut_ptr() as *mut _, name.as_mut_ptr(), &mut nn, dom.as_mut_ptr(), &mut nd, &mut used) } == 0 {
        return unknown();
    }
    let s = |x: &[u16], n: u32| String::from_utf16_lossy(&x[..n as usize]);
    let (n, d) = (s(&name, nn), s(&dom, nd));
    Account { name: if d.is_empty() { n } else { format!("{d}\\{n}") }, kind: if used == SidTypeUser { AccountKind::User } else { AccountKind::Other } }
}

/// Groupes locaux : (nom, SID, membres (SID, nom)).
pub fn group_members(server: &str) -> io::Result<Vec<(String, String, Vec<(String, String)>)>> {
    let _a = act(server)?;
    let sw = server_w(server);
    let mut buf = NetBuf(std::ptr::null_mut());
    let (mut n, mut total) = (0u32, 0u32);
    net(unsafe { NetLocalGroupEnum(server_ptr(&sw), 0, &mut buf.0, u32::MAX, &mut n, &mut total, std::ptr::null_mut()) })?;
    let rows = if n == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(buf.0 as *const LOCALGROUP_INFO_0, n as usize) } };
    let mut out = vec![];
    for r in rows {
        let name = unsafe { from_w(r.lgrpi0_name) };
        let gw = wide(&name);
        let mut b = NetBuf(std::ptr::null_mut());
        let (mut k, mut t) = (0u32, 0u32);
        net(unsafe { NetLocalGroupGetMembers(server_ptr(&sw), gw.as_ptr(), 2, &mut b.0, u32::MAX, &mut k, &mut t, std::ptr::null_mut()) })?;
        let m = if k == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(b.0 as *const LOCALGROUP_MEMBERS_INFO_2, k as usize) } };
        let members = m
            .iter()
            .map(|x| unsafe {
                let len = GetLengthSid(x.lgrmi2_sid) as usize;
                (super::super::sd::sid_string(std::slice::from_raw_parts(x.lgrmi2_sid as *const u8, len)).unwrap_or_default(), from_w(x.lgrmi2_domainandname))
            })
            .collect();
        // SID du groupe : il a le même nom d'une langue de Windows à l'autre.
        let (mut sid, mut dom) = ([0u64; 32], [0u16; 256]);
        let (mut ns, mut nd, mut used) = (256u32, 256u32, 0i32);
        let ok = unsafe { LookupAccountNameW(server_ptr(&sw), gw.as_ptr(), sid.as_mut_ptr() as *mut _, &mut ns, dom.as_mut_ptr(), &mut nd, &mut used) } != 0;
        let gs = if ok { super::super::sd::sid_string(unsafe { std::slice::from_raw_parts(sid.as_ptr() as *const u8, 256) }).unwrap_or_default() } else { String::new() };
        out.push((name, gs, members));
    }
    Ok(out)
}

/// Relance l'application avec les droits administrateur (fenêtre visible).
pub fn relaunch_as_admin(exe: Option<&Path>) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let exe = exe.map(Path::to_path_buf).map_or_else(|| std::env::current_exe().map_err(|e| e.to_string()), Ok)?;
    let (verb, file) = (wide("runas"), wide(exe.as_os_str()));
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), 1) };
    if r as usize > 32 { Ok(()) } else { Err("Windows n'a pas accordé les droits administrateur.".into()) }
}
