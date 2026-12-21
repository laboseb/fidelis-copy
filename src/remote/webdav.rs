//! WebDAV (HTTPS) : NAS Synology (WebDAV Server), Infomaniak kDrive, Nextcloud…
//! Client HTTP/1.1 minimal et maîtrisé : connexion persistante, envoi en flux, lecture « chunked ».
use super::tls;
use super::{err, Connection, Entry, Remote};
use base64::Engine;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

const CHUNK: usize = 256 * 1024;

enum Stream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Read for Stream {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(b),
            Stream::Tls(s) => s.read(b),
        }
    }
}
impl Write for Stream {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(b),
            Stream::Tls(s) => s.write(b),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

pub struct WebDav {
    host: String,
    port: u16,
    https: bool,
    /// Préfixe de l'URL (ex. /remote.php/dav/files/moi), sans « / » final.
    base: String,
    auth: String,
    cfg: Arc<rustls::ClientConfig>,
    verifier: Arc<tls::Verifier>,
    conn: Option<BufReader<Stream>>,
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
}

impl Response {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Encode un chemin pour l'URL (« / » conservés).
pub fn encode_path(p: &str) -> String {
    let mut out = String::new();
    for b in p.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn decode_path(p: &str) -> String {
    let b = p.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&p[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn status_err(method: &str, path: &str, st: u16) -> io::Error {
    let why = match st {
        401 => "identifiant ou mot de passe refusé",
        403 => "accès interdit",
        404 => "introuvable",
        405 => "opération refusée par le serveur",
        409 => "dossier parent absent",
        412 => "condition refusée",
        423 => "fichier verrouillé",
        507 => "espace insuffisant sur le serveur",
        _ => "erreur du serveur",
    };
    err(format!("WebDAV {method} {path} : {why} (HTTP {st})"))
}

impl WebDav {
    pub fn connect(c: &Connection, secret: &str) -> io::Result<WebDav> {
        let (cfg, verifier) = tls::client_config(&c.cert_pin);
        let base = super::norm_path(&c.base);
        let mut w = WebDav {
            host: c.host.trim().to_string(),
            port: c.port(),
            https: !c.insecure_http,
            base: if base == "/" { String::new() } else { base },
            auth: format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", c.user, secret))),
            cfg,
            verifier,
            conn: None,
        };
        // Vérifie tout de suite l'accès (identifiants, certificat, dossier de base).
        match w.stat("/")? {
            Some(e) if e.is_dir => Ok(w),
            Some(_) => Err(err("le dossier de base WebDAV n'est pas un dossier")),
            None => Err(err(format!("dossier de base WebDAV introuvable : {}", if w.base.is_empty() { "/" } else { &w.base }))),
        }
    }

    fn open(&mut self) -> io::Result<()> {
        let addr = format!("{}:{}", self.host, self.port);
        let tcp = TcpStream::connect(&addr).map_err(|e| err(format!("connexion impossible à {addr} : {e}")))?;
        let _ = tcp.set_nodelay(true);
        tcp.set_read_timeout(Some(Duration::from_secs(120)))?;
        tcp.set_write_timeout(Some(Duration::from_secs(120)))?;
        let stream = if self.https {
            let name = rustls::pki_types::ServerName::try_from(self.host.clone()).map_err(|_| err("nom de serveur invalide"))?;
            let cc = rustls::ClientConnection::new(self.cfg.clone(), name).map_err(io::Error::other)?;
            let mut s = rustls::StreamOwned::new(cc, tcp);
            // Poignée de main immédiate, pour un message clair en cas de certificat refusé.
            while s.conn.is_handshaking() {
                s.conn.complete_io(&mut s.sock).map_err(|e| tls::explain(&e, &self.verifier))?;
            }
            Stream::Tls(Box::new(s))
        } else {
            Stream::Plain(tcp)
        };
        self.conn = Some(BufReader::with_capacity(256 * 1024, stream));
        Ok(())
    }

    fn url_path(&self, path: &str) -> String {
        encode_path(&format!("{}{}", self.base, super::norm_path(path)))
    }

    fn hostport(&self) -> String {
        let default = if self.https { 443 } else { 80 };
        if self.port == default {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    fn full_url(&self, path: &str) -> String {
        let scheme = if self.https { "https" } else { "http" };
        format!("{scheme}://{}{}", self.hostport(), self.url_path(path))
    }

    /// Envoie une requête. `body` : (longueur, lecteur). Renvoie la réponse, le corps restant à lire.
    fn send(&mut self, method: &str, path: &str, extra: &[(&str, String)], body: Option<(u64, &mut dyn Read)>) -> io::Result<Response> {
        let has_body = body.is_some();
        let fresh = self.conn.is_none();
        match self.send_once(method, path, extra, body) {
            Ok(r) => Ok(r),
            // Connexion réutilisée fermée par le serveur : une nouvelle tentative, sans corps déjà consommé.
            Err(e) if !fresh && !has_body => {
                self.conn = None;
                self.send_once(method, path, extra, None).map_err(|_| e)
            }
            Err(e) => {
                self.conn = None;
                Err(e)
            }
        }
    }

    fn send_once(&mut self, method: &str, path: &str, extra: &[(&str, String)], body: Option<(u64, &mut dyn Read)>) -> io::Result<Response> {
        if self.conn.is_none() {
            self.open()?;
        }
        let url = self.url_path(path);
        let mut head = format!(
            "{method} {url} HTTP/1.1\r\nHost: {}\r\nAuthorization: {}\r\nUser-Agent: FidelisCopy/{}\r\nConnection: keep-alive\r\n",
            self.hostport(),
            self.auth,
            env!("CARGO_PKG_VERSION")
        );
        for (k, v) in extra {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        let len = body.as_ref().map(|b| b.0).unwrap_or(0);
        if body.is_some() || method == "PUT" {
            head.push_str(&format!("Content-Length: {len}\r\n"));
        }
        head.push_str("\r\n");
        let conn = self.conn.as_mut().unwrap();
        {
            let w = conn.get_mut();
            w.write_all(head.as_bytes())?;
            if let Some((len, src)) = body {
                let mut buf = vec![0u8; CHUNK];
                let mut sent = 0u64;
                while sent < len {
                    let n = src.read(&mut buf[..((len - sent).min(CHUNK as u64)) as usize])?;
                    if n == 0 {
                        return Err(err("fichier source raccourci pendant l'envoi"));
                    }
                    w.write_all(&buf[..n])?;
                    sent += n as u64;
                }
            }
            w.flush()?;
        }
        // Ligne d'état (on saute les « 100 Continue »).
        loop {
            let mut line = String::new();
            if conn.read_line(&mut line)? == 0 {
                return Err(err("connexion fermée par le serveur"));
            }
            let status: u16 = line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or_else(|| err(format!("réponse HTTP invalide : {}", line.trim())))?;
            let mut headers = vec![];
            loop {
                let mut h = String::new();
                if conn.read_line(&mut h)? == 0 {
                    return Err(err("en-têtes HTTP tronqués"));
                }
                let h = h.trim_end();
                if h.is_empty() {
                    break;
                }
                if let Some((k, v)) = h.split_once(':') {
                    headers.push((k.trim().to_string(), v.trim().to_string()));
                }
            }
            if status == 100 {
                continue;
            }
            return Ok(Response { status, headers });
        }
    }

    /// Lit le corps de la réponse et le passe à `sink`.
    fn read_body(&mut self, r: &Response, method: &str, sink: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        let conn = self.conn.as_mut().ok_or_else(|| err("connexion perdue"))?;
        let close = r.header("Connection").map(|v| v.eq_ignore_ascii_case("close")).unwrap_or(false);
        let mut buf = vec![0u8; CHUNK];
        if method == "HEAD" || r.status == 204 || r.status == 304 {
            // pas de corps
        } else if r.header("Transfer-Encoding").map(|v| v.to_ascii_lowercase().contains("chunked")).unwrap_or(false) {
            loop {
                let mut line = String::new();
                conn.read_line(&mut line)?;
                let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or("0"), 16).map_err(|_| err("bloc HTTP invalide"))?;
                if size == 0 {
                    // En-têtes de fin éventuels puis ligne vide.
                    loop {
                        let mut t = String::new();
                        if conn.read_line(&mut t)? == 0 || t.trim().is_empty() {
                            break;
                        }
                    }
                    break;
                }
                let mut left = size;
                while left > 0 {
                    let n = conn.read(&mut buf[..left.min(CHUNK)])?;
                    if n == 0 {
                        return Err(err("réponse HTTP tronquée"));
                    }
                    sink(&buf[..n])?;
                    left -= n;
                }
                let mut crlf = [0u8; 2];
                conn.read_exact(&mut crlf)?;
            }
        } else if let Some(len) = r.header("Content-Length").and_then(|v| v.parse::<u64>().ok()) {
            let mut left = len;
            while left > 0 {
                let n = conn.read(&mut buf[..(left.min(CHUNK as u64)) as usize])?;
                if n == 0 {
                    return Err(err("réponse HTTP tronquée"));
                }
                sink(&buf[..n])?;
                left -= n as u64;
            }
        } else {
            // Corps délimité par la fermeture de la connexion.
            loop {
                let n = conn.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                sink(&buf[..n])?;
            }
            self.conn = None;
            return Ok(());
        }
        if close {
            self.conn = None;
        }
        Ok(())
    }

    fn simple(&mut self, method: &str, path: &str, extra: &[(&str, String)], ok: &[u16]) -> io::Result<u16> {
        let r = self.send(method, path, extra, None)?;
        self.read_body(&r, method, &mut |_| Ok(()))?;
        if ok.contains(&r.status) {
            Ok(r.status)
        } else {
            Err(status_err(method, path, r.status))
        }
    }

    fn propfind(&mut self, path: &str, depth: &str) -> io::Result<Option<Vec<(String, Entry)>>> {
        const BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?><D:propfind xmlns:D="DAV:"><D:prop><D:resourcetype/><D:getcontentlength/><D:getlastmodified/></D:prop></D:propfind>"#;
        let hdr = [("Depth", depth.to_string()), ("Content-Type", "application/xml; charset=utf-8".to_string())];
        let mut body = BODY.as_bytes();
        let reused = self.conn.is_some();
        let r = match self.send("PROPFIND", path, &hdr, Some((BODY.len() as u64, &mut body))) {
            Ok(r) => r,
            // Connexion persistante fermée entre-temps par le serveur : une nouvelle tentative.
            Err(_) if reused => {
                self.conn = None;
                let mut body = BODY.as_bytes();
                self.send("PROPFIND", path, &hdr, Some((BODY.len() as u64, &mut body)))?
            }
            Err(e) => return Err(e),
        };
        let mut xml = Vec::new();
        self.read_body(&r, "PROPFIND", &mut |b| {
            xml.extend_from_slice(b);
            Ok(())
        })?;
        if r.status == 404 {
            return Ok(None);
        }
        if r.status != 207 {
            return Err(status_err("PROPFIND", path, r.status));
        }
        Ok(Some(parse_multistatus(&String::from_utf8_lossy(&xml))))
    }

    /// Quota RFC 4331 (kDrive, Nextcloud, Synology WebDAV…).
    fn quota(&mut self, path: &str) -> Option<(u64, Option<u64>)> {
        const BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?><D:propfind xmlns:D="DAV:"><D:prop><D:quota-available-bytes/><D:quota-used-bytes/></D:prop></D:propfind>"#;
        let hdr = [("Depth", "0".to_string()), ("Content-Type", "application/xml; charset=utf-8".to_string())];
        let mut body = BODY.as_bytes();
        let r = self.send("PROPFIND", path, &hdr, Some((BODY.len() as u64, &mut body))).ok()?;
        let mut xml = Vec::new();
        self.read_body(&r, "PROPFIND", &mut |b| {
            xml.extend_from_slice(b);
            Ok(())
        })
        .ok()?;
        if r.status != 207 {
            return None;
        }
        parse_quota(&String::from_utf8_lossy(&xml))
    }

    fn rel_of_href(&self, href: &str) -> String {
        let mut p = decode_path(href);
        // href absolu (http://hôte/…) ou chemin.
        if let Some(i) = p.find("://") {
            let rest = &p[i + 3..];
            p = rest.find('/').map(|j| rest[j..].to_string()).unwrap_or_else(|| "/".into());
        }
        let p = super::norm_path(&p);
        if !self.base.is_empty() {
            if let Some(r) = p.strip_prefix(&self.base) {
                return super::norm_path(r);
            }
        }
        p
    }
}

/// Analyse tolérante d'une réponse 207 (préfixes d'espace de noms quelconques).
/// Lit quota-available-bytes / quota-used-bytes (quel que soit le préfixe d'espace de noms).
fn parse_quota(xml: &str) -> Option<(u64, Option<u64>)> {
    let val = |name: &str| -> Option<i64> {
        let i = xml.find(&format!("{name}>"))?;
        let rest = &xml[i + name.len() + 1..];
        let end = rest.find('<')?;
        rest[..end].trim().parse::<i64>().ok()
    };
    let avail = val("quota-available-bytes").filter(|v| *v >= 0)? as u64;
    let used = val("quota-used-bytes").filter(|v| *v >= 0).map(|u| u as u64);
    Some((avail, used.map(|u| u + avail)))
}

fn parse_multistatus(xml: &str) -> Vec<(String, Entry)> {
    fn local(tag: &str) -> &str {
        let t = tag.trim_start_matches('/');
        let t = t.split_whitespace().next().unwrap_or("").trim_end_matches('/');
        t.rsplit(':').next().unwrap_or(t)
    }
    let mut out = vec![];
    let mut cur: Option<(String, Entry)> = None;
    let mut text_for: Option<String> = None;
    let mut i = 0;
    let b = xml.as_bytes();
    while i < b.len() {
        if b[i] == b'<' {
            let end = match xml[i..].find('>') {
                Some(e) => i + e,
                None => break,
            };
            let tag = &xml[i + 1..end];
            let closing = tag.starts_with('/');
            let selfclose = tag.ends_with('/');
            let name = local(tag).to_ascii_lowercase();
            match (name.as_str(), closing) {
                ("response", false) => cur = Some((String::new(), Entry { name: String::new(), is_dir: false, size: 0, mtime: 0 })),
                ("response", true) => {
                    if let Some(c) = cur.take() {
                        out.push(c);
                    }
                }
                ("collection", false) => {
                    if let Some(c) = cur.as_mut() {
                        c.1.is_dir = true;
                    }
                }
                ("href" | "getcontentlength" | "getlastmodified", false) if !selfclose => text_for = Some(name.clone()),
                (_, true) => text_for = None,
                _ => {}
            }
            i = end + 1;
        } else {
            let end = xml[i..].find('<').map(|e| i + e).unwrap_or(b.len());
            let txt = xml[i..end].trim();
            if let (Some(t), Some(c)) = (text_for.as_deref(), cur.as_mut()) {
                let txt = txt.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'");
                match t {
                    "href" => c.0 = txt,
                    "getcontentlength" => c.1.size = txt.parse().unwrap_or(0),
                    "getlastmodified" => c.1.mtime = chrono::DateTime::parse_from_rfc2822(&txt).map(|d| d.timestamp()).unwrap_or(0),
                    _ => {}
                }
            }
            i = end;
        }
    }
    out
}

impl Remote for WebDav {
    fn space(&mut self, path: &str) -> Option<(u64, Option<u64>)> {
        self.quota(path)
    }
    fn stat(&mut self, path: &str) -> io::Result<Option<Entry>> {
        let Some(list) = self.propfind(path, "0")? else { return Ok(None) };
        Ok(list.into_iter().next().map(|(_, mut e)| {
            e.name = super::norm_path(path).rsplit('/').next().unwrap_or("").to_string();
            e
        }))
    }
    fn list(&mut self, dir: &str) -> io::Result<Vec<Entry>> {
        let me = super::norm_path(dir);
        let Some(list) = self.propfind(dir, "1")? else { return Err(err(format!("dossier introuvable : {me}"))) };
        let mut out = vec![];
        for (href, mut e) in list {
            let rel = self.rel_of_href(&href);
            if rel == me {
                continue;
            }
            e.name = rel.rsplit('/').next().unwrap_or("").to_string();
            if !e.name.is_empty() {
                out.push(e);
            }
        }
        Ok(out)
    }
    fn mkdir(&mut self, path: &str) -> io::Result<()> {
        self.simple("MKCOL", path, &[], &[201, 200, 204]).map(|_| ())
    }
    fn put(&mut self, path: &str, src: &mut dyn Read, len: u64) -> io::Result<()> {
        let r = self.send("PUT", path, &[("Content-Type", "application/octet-stream".into())], Some((len, src)))?;
        self.read_body(&r, "PUT", &mut |_| Ok(()))?;
        if matches!(r.status, 200 | 201 | 204) {
            Ok(())
        } else {
            Err(status_err("PUT", path, r.status))
        }
    }
    fn get(&mut self, path: &str, sink: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        let r = self.send("GET", path, &[("Accept-Encoding", "identity".into())], None)?;
        if r.status != 200 {
            self.read_body(&r, "GET", &mut |_| Ok(()))?;
            return Err(status_err("GET", path, r.status));
        }
        self.read_body(&r, "GET", sink)
    }
    fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
        let dest = self.full_url(to);
        self.simple("MOVE", from, &[("Destination", dest), ("Overwrite", "T".into())], &[201, 204, 200]).map(|_| ())
    }
    fn remove_file(&mut self, path: &str) -> io::Result<()> {
        self.simple("DELETE", path, &[], &[200, 204, 404]).map(|_| ())
    }
    fn remove_dir(&mut self, path: &str) -> io::Result<()> {
        // Sécurité : on ne supprime un dossier distant que s'il est vide.
        if !self.list(path)?.is_empty() {
            return Err(err(format!("dossier non vide : {path}")));
        }
        self.simple("DELETE", path, &[], &[200, 204, 404]).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quota_props() {
        let x = r#"<d:multistatus xmlns:d="DAV:"><d:response><d:propstat><d:prop><d:quota-available-bytes>1000</d:quota-available-bytes><d:quota-used-bytes>500</d:quota-used-bytes></d:prop></d:propstat></d:response></d:multistatus>"#;
        assert_eq!(parse_quota(x), Some((1000, Some(1500))));
        assert_eq!(parse_quota("<D:quota-available-bytes>-3</D:quota-available-bytes>"), None);
        assert_eq!(parse_quota("<x/>"), None);
    }

    #[test]
    fn multistatus_and_paths() {
        let x = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:"><d:response><d:href>/dav/S/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response><d:response><d:href>/dav/S/a%20b.txt</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>12</d:getcontentlength><d:getlastmodified>Sun, 20 Dec 2026 15:00:00 GMT</d:getlastmodified></d:prop></d:propstat></d:response></d:multistatus>"#;
        let v = parse_multistatus(x);
        assert_eq!(v.len(), 2);
        assert!(v[0].1.is_dir);
        assert_eq!(v[1].0, "/dav/S/a%20b.txt");
        assert_eq!(v[1].1.size, 12);
        assert!(v[1].1.mtime > 1_700_000_000);
        assert_eq!(encode_path("/S/a b+é.txt"), "/S/a%20b%2B%C3%A9.txt");
        assert_eq!(decode_path("/S/a%20b%2B%C3%A9.txt"), "/S/a b+é.txt");
    }
}
