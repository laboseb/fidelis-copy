//! FTPS (FTP chiffré par TLS explicite) et FTP non chiffré.
use super::tls;
use super::{err, Connection, Entry, Kind, Remote};
use std::io::{self, Read, Write};
use suppaftp::list::ListParser;
use suppaftp::{FtpError, RustlsConnector, RustlsFtpStream};

pub struct Ftp {
    s: RustlsFtpStream,
}

fn ftp_err(e: FtpError) -> io::Error {
    io::Error::other(format!("FTP : {e}"))
}

fn is_550(e: &FtpError) -> bool {
    matches!(e, FtpError::UnexpectedResponse(r) if r.status.code() == 550)
}

impl Ftp {
    pub fn connect(c: &Connection, secret: &str) -> io::Result<Ftp> {
        let addr = format!("{}:{}", c.host, c.port());
        let mut s = RustlsFtpStream::connect(&addr).map_err(|e| err(format!("connexion impossible à {addr} : {e}")))?;
        if c.kind == Kind::Ftps {
            let (cfg, verifier) = tls::client_config(&c.cert_pin);
            s = s
                .into_secure(RustlsConnector::from(cfg), c.host.trim())
                .map_err(|e| tls::explain(&ftp_err(e), &verifier))?;
        }
        s.login(c.user.as_str(), secret).map_err(|e| err(format!("identifiant ou mot de passe refusé ({e})")))?;
        s.transfer_type(suppaftp::types::FileType::Binary).map_err(ftp_err)?;
        let mut f = Ftp { s };
        let base = super::norm_path(&c.base);
        if base != "/" {
            f.s.cwd(&base).map_err(|e| err(format!("dossier de base introuvable {base} : {e}")))?;
        }
        Ok(f)
    }

    fn rel(&self, p: &str) -> String {
        // Chemins relatifs au dossier de base (le « cwd » de la session).
        let n = super::norm_path(p);
        if n == "/" {
            ".".into()
        } else {
            n.trim_start_matches('/').to_string()
        }
    }
}

impl Remote for Ftp {
    fn stat(&mut self, path: &str) -> io::Result<Option<Entry>> {
        let rel = self.rel(path);
        if rel == "." {
            return Ok(Some(Entry { name: String::new(), is_dir: true, size: 0, mtime: 0 }));
        }
        let name = rel.rsplit('/').next().unwrap_or("").to_string();
        let parent = super::parent(path).unwrap_or_else(|| "/".into());
        match self.list(&parent) {
            Ok(list) => Ok(list.into_iter().find(|e| e.name == name)),
            Err(_) => Ok(None),
        }
    }
    fn list(&mut self, dir: &str) -> io::Result<Vec<Entry>> {
        let rel = self.rel(dir);
        // MLSD (normalisé) si le serveur le connaît, sinon LIST.
        let (lines, mlsd) = match self.s.mlsd(Some(&rel)) {
            Ok(l) => (l, true),
            Err(e) if is_550(&e) => return Err(err(format!("dossier introuvable : {dir}"))),
            Err(_) => (self.s.list(Some(&rel)).map_err(ftp_err)?, false),
        };
        let mut out = vec![];
        for l in lines {
            let f = if mlsd { ListParser::parse_mlsd(&l) } else { ListParser::parse_posix(&l).or_else(|_| ListParser::parse_dos(&l)) };
            let Ok(f) = f else { continue };
            let name = f.name().to_string();
            if name == "." || name == ".." || name.is_empty() {
                continue;
            }
            let mtime = f.modified().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
            out.push(Entry { name, is_dir: f.is_directory(), size: f.size() as u64, mtime });
        }
        Ok(out)
    }
    fn mkdir(&mut self, path: &str) -> io::Result<()> {
        let rel = self.rel(path);
        self.s.mkdir(&rel).map_err(ftp_err)
    }
    fn put(&mut self, path: &str, src: &mut dyn Read, _len: u64) -> io::Result<()> {
        let rel = self.rel(path);
        let mut w = self.s.put_with_stream(&rel).map_err(ftp_err)?;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            w.write_all(&buf[..n])?;
        }
        w.flush()?;
        w.finish().map_err(ftp_err)
    }
    fn get(&mut self, path: &str, sink: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        let rel = self.rel(path);
        let mut r = self.s.retr_as_stream(&rel).map_err(ftp_err)?;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = r.read(&mut buf)?;
            if n == 0 {
                break;
            }
            sink(&buf[..n])?;
        }
        r.finish().map_err(ftp_err)
    }
    fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
        let (f, t) = (self.rel(from), self.rel(to));
        match self.s.rename(&f, &t) {
            Ok(()) => Ok(()),
            Err(_) => {
                // Certains serveurs refusent de remplacer un fichier existant.
                let _ = self.s.rm(&t);
                self.s.rename(&f, &t).map_err(ftp_err)
            }
        }
    }
    fn remove_file(&mut self, path: &str) -> io::Result<()> {
        let rel = self.rel(path);
        self.s.rm(&rel).map_err(ftp_err)
    }
    fn remove_dir(&mut self, path: &str) -> io::Result<()> {
        let rel = self.rel(path);
        self.s.rmdir(&rel).map_err(ftp_err)
    }
}
