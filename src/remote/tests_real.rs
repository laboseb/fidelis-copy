//! Essais réels contre des serveurs de test (FIDELIS_REMOTE_TESTS=1) :
//! SFTP 127.0.0.1:2222, WebDAV https://127.0.0.1:8443/dav (certificat auto-signé), FTPS :2121, FTP :2122.
use super::*;
use sha2::{Digest, Sha256};

fn enabled() -> bool {
    std::env::var("FIDELIS_REMOTE_TESTS").is_ok()
}

fn fp_from(msg: &str) -> String {
    let i = msg.find("SHA-256").expect("empreinte dans le message");
    msg[i..].split_whitespace().find(|w| w.contains(':') && w.len() > 60).unwrap().trim_end_matches(['.', ')']).to_string()
}

/// Première connexion : refus avec empreinte, puis confiance explicite.
fn trusted(mut c: Connection) -> (Connection, Box<dyn Remote>) {
    let e = connect(&c, "Mot2Passe!").err().expect("la première connexion doit demander une confirmation");
    let msg = e.to_string();
    if c.kind == Kind::Sftp {
        assert!(msg.contains("EMPREINTE SSH INCONNUE"), "{msg}");
        c.host_key = fp_from(&msg);
    } else {
        assert!(msg.contains("CERTIFICAT NON RECONNU"), "{msg}");
        c.cert_pin = fp_from(&msg);
    }
    let r = connect(&c, "Mot2Passe!").unwrap_or_else(|e| panic!("{}: {e}", c.kind.label()));
    (c, r)
}

fn cycle(r: &mut dyn Remote, kind: Kind) {
    let root = format!("/essai-{}", kind.label().split_whitespace().next().unwrap().to_lowercase());
    let _ = r.remove_file(&format!("{root}/a b/é.bin"));
    let created = mkdir_all(r, &format!("{root}/a b")).unwrap();
    assert!(!created.is_empty() || r.stat(&format!("{root}/a b")).unwrap().unwrap().is_dir);
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    let tmp = format!("{root}/a b/é.bin.fidelis-tmp");
    let fin = format!("{root}/a b/é.bin");
    r.put(&tmp, &mut &data[..], data.len() as u64).unwrap();
    r.rename(&tmp, &fin).unwrap();
    let st = r.stat(&fin).unwrap().expect("fichier envoyé");
    assert_eq!(st.size, data.len() as u64, "{}", kind.label());
    assert!(r.stat(&tmp).unwrap().is_none());
    let mut h = Sha256::new();
    let mut n = 0u64;
    r.get(&fin, &mut |b| {
        h.update(b);
        n += b.len() as u64;
        Ok(())
    })
    .unwrap();
    assert_eq!(n, data.len() as u64);
    assert_eq!(h.finalize()[..], Sha256::digest(&data)[..]);
    let names: Vec<String> = r.list(&format!("{root}/a b")).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names, vec!["é.bin".to_string()], "{}", kind.label());
    r.set_mtime(&fin, 1_600_000_000).unwrap();
    if kind == Kind::Sftp {
        assert_eq!(r.stat(&fin).unwrap().unwrap().mtime, 1_600_000_000);
        let sh = r.server_sha256(&fin).expect("sha256sum côté serveur");
        assert_eq!(sh, format!("{:x}", Sha256::digest(&data)));
    }
    // Remplacement d'un fichier existant par renommage.
    r.put(&tmp, &mut &b"v2"[..], 2).unwrap();
    r.rename(&tmp, &fin).unwrap();
    assert_eq!(r.stat(&fin).unwrap().unwrap().size, 2);
    r.remove_file(&fin).unwrap();
    r.remove_dir(&format!("{root}/a b")).unwrap();
    r.remove_dir(&root).unwrap();
    assert!(r.stat(&root).unwrap().is_none());
}

fn conn(kind: Kind, port: u16, base: &str) -> Connection {
    Connection { name: format!("test {}", kind.label()), kind, host: "127.0.0.1".into(), port, user: "fidelis".into(), base: base.into(), ..Default::default() }
}

#[test]
fn sftp_real() {
    if !enabled() {
        return;
    }
    let (c, mut r) = trusted(conn(Kind::Sftp, 2222, "/home/fidelis"));
    cycle(r.as_mut(), Kind::Sftp);
    // Mauvaise empreinte : refus net.
    let mut bad = c.clone();
    bad.host_key = "00:11".into();
    assert!(connect(&bad, "Mot2Passe!").err().unwrap().to_string().contains("DIFFÉRENTE"));
    // Mauvais mot de passe.
    assert!(connect(&c, "faux").is_err());
}

#[test]
fn webdav_real() {
    if !enabled() {
        return;
    }
    let (c, mut r) = trusted(conn(Kind::WebDav, 8443, "/dav"));
    cycle(r.as_mut(), Kind::WebDav);
    assert!(connect(&c, "faux").err().unwrap().to_string().contains("401"));
}

#[test]
fn ftps_real() {
    if !enabled() {
        return;
    }
    let (_c, mut r) = trusted(conn(Kind::Ftps, 2121, "/"));
    cycle(r.as_mut(), Kind::Ftps);
}

#[test]
fn ftp_real() {
    if !enabled() {
        return;
    }
    let c = conn(Kind::Ftp, 2122, "/");
    let mut r = connect(&c, "Mot2Passe!").unwrap();
    cycle(r.as_mut(), Kind::Ftp);
}
