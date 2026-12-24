//! Copie complète vers de vrais serveurs de test (FIDELIS_REMOTE_TESTS=1) : SFTP, WebDAV, FTPS, FTP.
use super::*;
use crate::remote::{self, Connection, Kind};
use std::path::Path;

fn home() -> PathBuf {
    crate::test_home()
}

fn trust(mut c: Connection) -> Connection {
    if let Err(e) = remote::connect(&c, "Mot2Passe!") {
        let m = e.to_string();
        if let Some(i) = m.find("SHA-256") {
            let fp = m[i..].split_whitespace().find(|w| w.matches(':').count() > 20).unwrap().trim_end_matches(['.', ')']).to_string();
            if c.kind == Kind::Sftp {
                c.host_key = fp;
            } else {
                c.cert_pin = fp;
            }
        }
    }
    remote::upsert(&c, Some("Mot2Passe!")).unwrap();
    c
}

fn tree(root: &Path) {
    std::fs::create_dir_all(root.join("a/b")).unwrap();
    std::fs::write(root.join("petit.txt"), "bonjour é à").unwrap();
    std::fs::write(root.join("a/vide.bin"), b"").unwrap();
    std::fs::write(root.join("a/b/x.tmp"), "exclu").unwrap();
    std::fs::write(root.join("a/b/nom avec espaces & accents é.txt"), "ok").unwrap();
    let big: Vec<u8> = (0..5 * 1024 * 1024u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    std::fs::write(root.join("a/b/gros.dat"), &big).unwrap();
}

fn files_under(p: &Path) -> Vec<String> {
    let mut v = vec![];
    let mut st = vec![p.to_path_buf()];
    while let Some(d) = st.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            if e.file_type().unwrap().is_dir() {
                st.push(e.path());
            } else {
                v.push(e.path().strip_prefix(p).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    v.sort();
    v
}

fn full(kind: Kind, port: u16, base: &str, server_root: &str) {
    if std::env::var("FIDELIS_REMOTE_TESTS").is_err() {
        return;
    }
    let h = home();
    let tag = kind.label().split_whitespace().next().unwrap().to_lowercase();
    let c = trust(Connection { name: format!("Serveur {tag}"), kind, host: "127.0.0.1".into(), port, user: "fidelis".into(), base: base.into(), ..Default::default() });
    let work = h.join(format!("w-{tag}"));
    let _ = std::fs::remove_dir_all(&work);
    let src = work.join("Projets");
    tree(&src);
    let server_dir = Path::new(server_root).join(format!("fid-{tag}"));
    let _ = std::fs::remove_dir_all(&server_dir);
    let mut sp = TaskSpec {
        name: format!("Distant {tag}"),
        sources: vec![src.clone()],
        dest: PathBuf::from(format!("/fid-{tag}")),
        remote: c.name.clone(),
        mode: Mode::All,
        excludes: vec!["*.tmp".into()],
        retries: 1,
        ..Default::default()
    };
    let data = work.join("data");
    let s = run_task(&sp, Progress::new(), &data, &work.join("arch")).unwrap();
    assert_eq!((s.files_ok, s.errors), (4, 0), "{tag} : {:?}", std::fs::read_to_string(s.run_dir.join("journal.log")));
    let expected = vec!["Projets/a/b/gros.dat", "Projets/a/b/nom avec espaces & accents é.txt", "Projets/a/vide.bin", "Projets/petit.txt"];
    assert_eq!(files_under(&server_dir), expected, "{tag}");
    assert_eq!(std::fs::read(server_dir.join("Projets/a/b/gros.dat")).unwrap(), std::fs::read(src.join("a/b/gros.dat")).unwrap());
    let log = std::fs::read_to_string(s.run_dir.join("journal.log")).unwrap();
    assert!(log.contains("distant://"), "{log}");

    // Copie en archive vers le serveur (7z découpé, puis ZIP), relue puis envoyée ; revérification depuis le serveur.
    for (fmt, split) in [(pack::PackFormat::SevenZ, 2_000_000u64), (pack::PackFormat::Zip, 0)] {
        let mut ap = sp.clone();
        ap.dest = PathBuf::from(format!("/fid-{tag}-archive"));
        ap.pack = Some(pack::PackOptions { format: fmt, level: 0, name: "Sauvegarde".into(), password: String::new(), split });
        let arch_dir = Path::new(server_root).join(format!("fid-{tag}-archive"));
        let _ = std::fs::remove_dir_all(&arch_dir);
        let s = run_task(&ap, Progress::new(), &data, &work.join("arch")).unwrap();
        let log = std::fs::read_to_string(s.run_dir.join("journal.log")).unwrap();
        assert_eq!((s.files_ok, s.errors), (4, 0), "{tag} archive {fmt:?} : {log}");
        assert!(log.contains("vérifié sur le serveur"), "{log}");
        let on_server = files_under(&arch_dir);
        let ext = fmt.ext();
        if split > 0 {
            assert!(!on_server.is_empty() && on_server.iter().all(|n| n.starts_with(&format!("Sauvegarde.{ext}."))), "{tag} {on_server:?}");
        } else {
            assert_eq!(on_server, vec![format!("Sauvegarde.{ext}")], "{tag}");
        }
        let (ok, bad, probs) = copy::reverify(&s.run_dir, Progress::new()).unwrap();
        assert_eq!((ok, bad), (4, 0), "{tag} revérification archive {fmt:?} {probs:?}");
        // Simulation : rien n'est envoyé.
        let _ = std::fs::remove_dir_all(&arch_dir);
        ap.dry_run = true;
        let s = run_task(&ap, Progress::new(), &data, &work.join("arch")).unwrap();
        assert_eq!(s.errors, 0);
        assert!(!arch_dir.exists() || files_under(&arch_dir).is_empty(), "{tag} simulation");
    }

    // Différentielle : rien à renvoyer.
    sp.mode = Mode::Differential;
    let s2 = run_task(&sp, Progress::new(), &data, &work.join("arch")).unwrap();
    assert_eq!((s2.files_ok, s2.files_same, s2.errors), (0, 4, 0), "{tag}");

    // Revérification d'une exécution distante (copiés puis « identiques » comparés à la source).
    let (ok, bad, probs) = copy::reverify(&s.run_dir, Progress::new()).unwrap();
    assert_eq!((ok, bad), (4, 0), "{tag} {probs:?}");
    let (ok, bad, _) = copy::reverify(&s2.run_dir, Progress::new()).unwrap();
    assert_eq!((ok, bad), (4, 0), "{tag}");
    // Altération sur le serveur : détectée.
    std::fs::write(server_dir.join("Projets/petit.txt"), "ALTÉRÉ!!!!!!").unwrap();
    let (_, bad, probs) = copy::reverify(&s.run_dir, Progress::new()).unwrap();
    assert_eq!(bad, 1, "{tag} {probs:?}");

    // Synchroniser : le fichier en trop sur le serveur part, le fichier exclu reste, petit.txt est recopié.
    std::fs::write(server_dir.join("Projets/en_trop.txt"), "x").unwrap();
    std::fs::write(server_dir.join("Projets/a/garde.tmp"), "exclu côté serveur").unwrap();
    std::fs::remove_file(src.join("a/vide.bin")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(src.join("petit.txt"), "bonjour é à v2").unwrap();
    sp.mode = Mode::Mirror;
    let s3 = run_task(&sp, Progress::new(), &data, &work.join("arch")).unwrap();
    assert_eq!(s3.errors, 0, "{tag} {}", std::fs::read_to_string(s3.run_dir.join("journal.log")).unwrap());
    assert_eq!(s3.files_deleted, 2, "{tag}");
    assert_eq!(std::fs::read_to_string(server_dir.join("Projets/petit.txt")).unwrap(), "bonjour é à v2", "{tag}");
    assert_eq!(files_under(&server_dir), vec!["Projets/a/b/gros.dat", "Projets/a/b/nom avec espaces & accents é.txt", "Projets/a/garde.tmp", "Projets/petit.txt"], "{tag}");

    // Simulation : rien n'est écrit.
    sp.mode = Mode::All;
    sp.dry_run = true;
    let before = files_under(&server_dir);
    let s4 = run_task(&sp, Progress::new(), &data, &work.join("arch")).unwrap();
    assert_eq!(s4.errors, 0);
    // Le test de vitesse a eu lieu sur le serveur, et son fichier a disparu.
    let e = s4.estimate.as_ref().expect("estimation");
    assert!(e.tested && e.write_mbs > 0.0 && e.read_mbs > 0.0 && e.seconds > 0.0, "{tag} : {e:?}");
    assert_eq!(files_under(&server_dir), before);
    sp.dry_run = false;

    // Arrêt d'urgence avec effacement : vers un dossier neuf, tout ce qui a été créé disparaît.
    for i in 0..25 {
        std::fs::write(src.join(format!("n{i:02}.txt")), format!("{i}")).unwrap();
    }
    sp.dest = PathBuf::from(format!("/fid-{tag}-arret"));
    let stop_dir = Path::new(server_root).join(format!("fid-{tag}-arret"));
    let _ = std::fs::remove_dir_all(&stop_dir);
    sp.threads = 1;
    let p = Progress::new();
    let w = {
        let p = p.clone();
        std::thread::spawn(move || {
            while p.done_files.load(Ordering::Relaxed) < 5 && !p.finished.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            p.rollback.store(true, Ordering::Relaxed);
            p.cancel.store(true, Ordering::Relaxed);
        })
    };
    let s5 = run_task(&sp, p, &data, &work.join("arch")).unwrap();
    w.join().unwrap();
    assert!(s5.cancelled);
    assert!(s5.rolled_back >= 4, "{tag} {}", s5.rolled_back);
    assert!(!stop_dir.exists() || files_under(&stop_dir).is_empty(), "{tag} {:?}", files_under(&stop_dir));
}

#[test]
fn remote_sftp_full() {
    full(Kind::Sftp, 2222, "/home/fidelis", "/home/fidelis");
}
#[test]
fn remote_webdav_full() {
    full(Kind::WebDav, 8443, "/dav", "/tmp/srv/dav");
}
#[test]
fn remote_ftps_full() {
    full(Kind::Ftps, 2121, "/", "/tmp/srv/ftp");
}
#[test]
fn remote_ftp_full() {
    full(Kind::Ftp, 2122, "/", "/tmp/srv/ftp");
}
