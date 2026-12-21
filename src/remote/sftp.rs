//! SFTP (SSH) : NAS Synology, serveurs Linux, hébergeurs.
use super::{err, Connection, Entry, Remote};
use ssh2::{FileStat, HashType, OpenFlags, OpenType, RenameFlags, Session};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

pub struct Sftp {
    sess: Session,
    sftp: ssh2::Sftp,
    /// Dossier de base sur le serveur (vide = racine).
    base: String,
    /// Faux dès qu'un calcul d'empreinte côté serveur a échoué (pas d'accès shell).
    can_exec: bool,
}

fn ssh_err(e: ssh2::Error) -> io::Error {
    io::Error::other(format!("SFTP : {}", e.message()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(":")
}

fn quote(p: &str) -> String {
    format!("'{}'", p.replace('\'', "'\\''"))
}

impl Sftp {
    pub fn connect(c: &Connection, secret: &str) -> io::Result<Sftp> {
        let addr = format!("{}:{}", c.host, c.port());
        let tcp = TcpStream::connect(&addr).map_err(|e| err(format!("connexion impossible à {addr} : {e}")))?;
        let _ = tcp.set_nodelay(true);
        let mut sess = Session::new().map_err(ssh_err)?;
        sess.set_tcp_stream(tcp);
        sess.set_timeout(60_000);
        sess.handshake().map_err(ssh_err)?;
        let fp = sess.host_key_hash(HashType::Sha256).map(hex).unwrap_or_default();
        if c.host_key.is_empty() {
            return Err(err(format!("EMPREINTE SSH INCONNUE : première connexion à ce serveur. Empreinte SHA-256 : {fp}")));
        }
        if !fp.eq_ignore_ascii_case(c.host_key.trim()) {
            return Err(err(format!(
                "EMPREINTE SSH DIFFÉRENTE : la clé du serveur a changé (attendue {}, reçue {fp}). Copie arrêtée par sécurité.",
                c.host_key
            )));
        }
        if !c.key_file.trim().is_empty() {
            let pass = if secret.is_empty() { None } else { Some(secret) };
            sess.userauth_pubkey_file(&c.user, None, Path::new(c.key_file.trim()), pass).map_err(ssh_err)?;
        } else {
            sess.userauth_password(&c.user, secret).map_err(|e| err(format!("identifiant ou mot de passe refusé ({})", e.message())))?;
        }
        if !sess.authenticated() {
            return Err(err("authentification refusée"));
        }
        let sftp = sess.sftp().map_err(ssh_err)?;
        let base = super::norm_path(&c.base);
        Ok(Sftp { sess, sftp, base: if base == "/" { String::new() } else { base }, can_exec: true })
    }

    /// Empreinte du serveur, pour la première connexion (avant confiance).
    pub fn probe_host_key(host: &str, port: u16) -> io::Result<String> {
        let tcp = TcpStream::connect_timeout(
            &format!("{host}:{port}").parse().or_else(|_| {
                use std::net::ToSocketAddrs;
                format!("{host}:{port}").to_socket_addrs()?.next().ok_or_else(|| err("adresse introuvable"))
            })?,
            Duration::from_secs(15),
        )?;
        let mut sess = Session::new().map_err(ssh_err)?;
        sess.set_tcp_stream(tcp);
        sess.handshake().map_err(ssh_err)?;
        Ok(sess.host_key_hash(HashType::Sha256).map(hex).unwrap_or_default())
    }
}

fn entry(name: String, st: &FileStat) -> Entry {
    Entry { name, is_dir: st.is_dir(), size: st.size.unwrap_or(0), mtime: st.mtime.unwrap_or(0) as i64 }
}

fn not_found(e: &ssh2::Error) -> bool {
    // LIBSSH2_FX_NO_SUCH_FILE = 2, LIBSSH2_FX_NO_SUCH_PATH = 10
    matches!(e.code(), ssh2::ErrorCode::SFTP(2) | ssh2::ErrorCode::SFTP(10))
}

impl Sftp {
    fn p(&self, path: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(format!("{}{}", self.base, super::norm_path(path)))
    }
}

impl Remote for Sftp {
    fn stat(&mut self, path: &str) -> io::Result<Option<Entry>> {
        match self.sftp.stat(&self.p(path)) {
            Ok(st) => Ok(Some(entry(path.rsplit('/').next().unwrap_or("").into(), &st))),
            Err(e) if not_found(&e) => Ok(None),
            Err(e) => Err(ssh_err(e)),
        }
    }
    fn list(&mut self, dir: &str) -> io::Result<Vec<Entry>> {
        let items = self.sftp.readdir(&self.p(dir)).map_err(ssh_err)?;
        Ok(items
            .into_iter()
            .filter_map(|(p, st)| {
                let name = p.file_name()?.to_string_lossy().to_string();
                if name == "." || name == ".." {
                    return None;
                }
                Some(entry(name, &st))
            })
            .collect())
    }
    fn mkdir(&mut self, path: &str) -> io::Result<()> {
        self.sftp.mkdir(&self.p(path), 0o755).map_err(ssh_err)
    }
    fn put(&mut self, path: &str, src: &mut dyn Read, _len: u64) -> io::Result<()> {
        let target = self.p(path);
        let mut f = self
            .sftp
            .open_mode(&target, OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE, 0o644, OpenType::File)
            .map_err(ssh_err)?;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            f.write_all(&buf[..n])?;
        }
        f.fsync().ok();
        Ok(())
    }
    fn get(&mut self, path: &str, sink: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        let mut f = self.sftp.open(&self.p(path)).map_err(ssh_err)?;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                return Ok(());
            }
            sink(&buf[..n])?;
        }
    }
    fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
        let flags = Some(RenameFlags::OVERWRITE | RenameFlags::ATOMIC | RenameFlags::NATIVE);
        match self.sftp.rename(&self.p(from), &self.p(to), flags) {
            Ok(()) => Ok(()),
            Err(_) => {
                // Certains serveurs refusent d'écraser : on supprime d'abord la cible.
                let _ = self.sftp.unlink(&self.p(to));
                self.sftp.rename(&self.p(from), &self.p(to), None).map_err(ssh_err)
            }
        }
    }
    fn remove_file(&mut self, path: &str) -> io::Result<()> {
        self.sftp.unlink(&self.p(path)).map_err(ssh_err)
    }
    fn remove_dir(&mut self, path: &str) -> io::Result<()> {
        self.sftp.rmdir(&self.p(path)).map_err(ssh_err)
    }
    fn set_mtime(&mut self, path: &str, mtime: i64) -> io::Result<()> {
        let st = FileStat { size: None, uid: None, gid: None, perm: None, atime: Some(mtime as u64), mtime: Some(mtime as u64) };
        self.sftp.setstat(&self.p(path), st).map_err(ssh_err)
    }
    /// Place libre via « df » sur le serveur (NAS Synology, QNAP, Linux) quand l'accès SSH le permet.
    fn space(&mut self, path: &str) -> Option<(u64, Option<u64>)> {
        if !self.can_exec {
            return None;
        }
        // Le dossier visé n'existe peut-être pas encore : on remonte jusqu'à un dossier existant.
        let mut p = format!("{}{}", self.base, super::norm_path(path));
        let out = loop {
            let mut ch = self.sess.channel_session().ok()?;
            ch.exec(&format!("df -Pk -- {}", quote(&p))).ok()?;
            let mut out = String::new();
            ch.read_to_string(&mut out).ok()?;
            ch.wait_close().ok()?;
            if ch.exit_status().ok()? == 0 {
                break out;
            }
            match p.rfind('/') {
                Some(0) if p.len() > 1 => p = "/".into(),
                Some(i) if i > 0 => p.truncate(i),
                _ => return None,
            }
        };
        parse_df(&out)
    }

    fn server_sha256(&mut self, path: &str) -> Option<String> {
        if !self.can_exec {
            return None;
        }
        let full = format!("{}{}", self.base, super::norm_path(path));
        let res = (|| -> Option<String> {
            let mut ch = self.sess.channel_session().ok()?;
            ch.exec(&format!("sha256sum -- {}", quote(&full))).ok()?;
            let mut out = String::new();
            ch.read_to_string(&mut out).ok()?;
            ch.wait_close().ok()?;
            if ch.exit_status().ok()? != 0 {
                return None;
            }
            let h = out.split_whitespace().next()?.trim_start_matches('\\').to_lowercase();
            (h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())).then_some(h)
        })();
        if res.is_none() {
            self.can_exec = false;
        }
        res
    }
}

/// Dernière ligne de « df -Pk » : système, blocs de 1 Ko, utilisés, disponibles, …
fn parse_df(out: &str) -> Option<(u64, Option<u64>)> {
    let line = out.lines().filter(|l| !l.trim().is_empty()).last()?;
    let f: Vec<&str> = line.split_whitespace().collect();
    if f.len() < 4 {
        return None;
    }
    let total = f[1].parse::<u64>().ok()? * 1024;
    let avail = f[3].parse::<u64>().ok()? * 1024;
    Some((avail, Some(total)))
}

#[cfg(test)]
mod df_tests {
    #[test]
    fn df() {
        let o = "Filesystem     1024-blocks      Used Available Capacity Mounted on\n/dev/md2        3842680004 1500000000 2342680004      40% /volume1\n";
        assert_eq!(super::parse_df(o), Some((2342680004 * 1024, Some(3842680004 * 1024))));
        assert_eq!(super::parse_df("rien"), None);
    }
}
