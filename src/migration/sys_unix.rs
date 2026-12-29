//! Hors Windows : version simplifiée (ni droits NTFS ni partages réels), pour tester la logique des passes
//! et préparer les captures d'écran.
use super::*;
use std::fs;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

fn entry(name: OsString, md: &fs::Metadata) -> Entry {
    let t = md.modified().ok().map(to_ft).unwrap_or(0);
    Entry { name, attrs: if md.is_dir() { ATTR_DIR } else { 0 }, size: if md.is_dir() { 0 } else { md.len() }, created: 0, accessed: 0, modified: t, changed: md.ctime() * 10_000_000 + md.ctime_nsec() / 100, link: md.file_type().is_symlink() }
}
fn to_ft(t: std::time::SystemTime) -> i64 {
    t.duration_since(std::time::UNIX_EPOCH).map(|d| (d.as_nanos() / 100) as i64).unwrap_or(0)
}
pub fn clock(_server: &str) -> io::Result<i64> {
    Ok(to_ft(std::time::SystemTime::now()) / 10_000_000 * 10_000_000)
}
pub fn list_dir(p: &Path) -> io::Result<Vec<Entry>> {
    let mut v = vec![];
    for e in fs::read_dir(p)? {
        let e = e?;
        v.push(entry(e.file_name(), &fs::symlink_metadata(e.path())?));
    }
    Ok(v)
}
pub fn stat(p: &Path) -> io::Result<Entry> {
    Ok(entry(p.file_name().unwrap_or_default().to_os_string(), &fs::symlink_metadata(p)?))
}
pub fn read_meta(p: &Path) -> io::Result<Meta> {
    // Les bits de permission jouent le rôle des droits NTFS dans les tests.
    let m = fs::symlink_metadata(p)?.mode() & 0o777;
    let sd = super::super::sd::tests_sd(m);
    Ok(Meta { sd, sacl: false, streams: vec![] })
}
pub fn write_meta(p: &Path, m: Option<&Meta>, e: Option<&Entry>) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(m) = m {
        let mode = super::super::sd::parse(&m.sd).and_then(|s| s.dacl.and_then(|d| d.first().map(|a| a.mask))).unwrap_or(0o644);
        fs::set_permissions(p, fs::Permissions::from_mode(mode))?;
    }
    if let Some(e) = e {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(e.modified as u64 * 100);
        fs::File::open(p)?.set_modified(t)?;
    }
    Ok(())
}
pub fn open_read(p: &Path) -> io::Result<File> {
    File::open(p)
}
pub fn open_uncached(p: &Path) -> io::Result<File> {
    fs::OpenOptions::new().read(true).custom_flags(0o40000).open(p).or_else(|_| File::open(p))
}
pub fn create(p: &Path) -> io::Result<File> {
    File::create(p)
}
pub fn stream_path(p: &Path, _name: &str) -> PathBuf {
    p.to_path_buf()
}
pub fn make_dir(p: &Path) -> io::Result<()> {
    fs::create_dir(p)
}
pub fn delete(p: &Path, dir: bool) -> io::Result<()> {
    if dir { fs::remove_dir(p) } else { fs::remove_file(p) }
}
pub fn replace(tmp: &Path, dst: &Path) -> io::Result<()> {
    fs::rename(tmp, dst)
}
pub fn enable_privileges() -> Vec<&'static str> {
    vec![]
}
pub fn free_space(p: &Path) -> Option<(u64, u64)> {
    // Comme sous Windows : un disque absent n'a pas de place.
    p.exists().then(|| crate::engine::space::volume_info(p)).flatten().map(|v| (v.free, v.total))
}
pub fn computer_name() -> String {
    std::env::var("FIDELIS_DEMO_HOST").unwrap_or_else(|_| "NOUVEAU-SRV".into())
}
fn demo() -> Option<PathBuf> {
    std::env::var("FIDELIS_DEMO_MIGRATION").ok().map(PathBuf::from)
}
/// Partages simulés : un fichier `<serveur>.shares.json` dans FIDELIS_DEMO_MIGRATION.
fn share_file(server: &str) -> io::Result<PathBuf> {
    demo().map(|d| d.join(format!("{}.shares.json", server.to_lowercase()))).ok_or_else(|| io::Error::other("les partages ne se lisent que sous Windows"))
}
pub fn shares(server: &str) -> io::Result<Vec<Share>> {
    let f = share_file(server)?;
    if who(server).is_some_and(|u| u.contains("refus")) {
        return Err(io::Error::from_raw_os_error(5));
    }
    Ok(fs::read(f).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default())
}
pub fn put_share(server: &str, s: &Share) -> io::Result<()> {
    let mut v = shares(server)?;
    v.retain(|x| !x.name.eq_ignore_ascii_case(&s.name));
    v.push(s.clone());
    fs::write(share_file(server)?, serde_json::to_vec_pretty(&v)?)
}
pub fn delete_share(server: &str, name: &str) -> io::Result<()> {
    let mut v = shares(server)?;
    v.retain(|x| !x.name.eq_ignore_ascii_case(name));
    fs::write(share_file(server)?, serde_json::to_vec_pretty(&v)?)
}
pub fn sessions(_server: &str) -> io::Result<Vec<String>> {
    Ok(vec![])
}
pub fn server_name(server: &str) -> io::Result<(String, u32, u32)> {
    demo().map(|_| (server.to_uppercase(), 6, 1)).ok_or_else(|| io::Error::other("disponible sous Windows"))
}
pub fn machine_sid(_server: &str) -> Option<String> {
    None
}
/// Comptes simulés : `<serveur>.accounts.json`, une liste de [nom, SID].
pub fn local_accounts(server: &str) -> io::Result<Vec<(String, String)>> {
    Ok(demo().and_then(|d| fs::read(d.join(format!("{}.accounts.json", server.to_lowercase()))).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default())
}
pub fn account(_server: &str, sid: &str) -> Account {
    Account { name: sid.to_string(), kind: AccountKind::Other }
}
pub fn group_members(_server: &str) -> io::Result<Vec<(String, String, Vec<(String, String)>)>> {
    Ok(vec![])
}
/// Essais : le compte est seulement retenu ; un nom contenant « refus » est traité comme non administrateur.
#[derive(Clone)]
pub struct Login(String);
impl Login {
    pub fn user(&self) -> &str {
        &self.0
    }
}
pub fn login(user: &str, _password: &str) -> io::Result<Login> {
    Ok(Login(user.to_string()))
}
pub fn relaunch_as_admin(_exe: Option<&Path>) -> Result<(), String> {
    Err("disponible sous Windows".into())
}
