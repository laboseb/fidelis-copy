//! Copie des fichiers ouverts : verrou réel et cliché instantané sous Windows, verrou simulé ailleurs.
use super::*;
use std::fs;
use std::path::Path;

const PATTERN: &str = "verrou-*.dat";

/// Verrou exclusif réel sous Windows ; ailleurs, le motif de nom suffit.
struct Lock {
    #[cfg(windows)]
    _f: fs::File,
}

fn lock(p: &Path) -> Lock {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        Lock { _f: fs::OpenOptions::new().read(true).write(true).share_mode(0).open(p).unwrap() }
    }
    #[cfg(not(windows))]
    {
        std::env::set_var("FIDELIS_DEMO_LOCKED", PATTERN);
        let _ = p;
        Lock {}
    }
}

/// Sous Windows, créer un cliché exige un administrateur. Sans ce droit, le test est passé : sinon Windows
/// afficherait une demande d'autorisation et la compilation resterait en attente de la réponse.
fn no_snapshot() -> bool {
    let skip = cfg!(windows) && !crate::elevate::is_elevated();
    if skip {
        println!("essai du cliché passé : terminal sans droits administrateur");
    }
    skip
}

/// Windows ne crée qu'un cliché à la fois : les essais passent l'un après l'autre.
fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Windows a refusé le cliché sur ce PC (disque saturé, service arrêté…) : ce n'est pas un défaut du programme.
/// On vérifie seulement que l'original est intact et l'erreur signalée. Sur GitHub, un refus reste un échec.
fn refused(c: &Case, s: &RunSummary) -> bool {
    let j = Case::journal(s);
    let Some(l) = j.lines().find(|l| l.contains("cliché instantané du disque") && l.contains("impossible")) else { return false };
    assert!(std::env::var_os("GITHUB_ACTIONS").is_none(), "{j}");
    assert!(s.errors > 0 && j.contains(vss::LOCKED) && fs::metadata(&c.locked).unwrap().len() == c.data.len() as u64, "{j}");
    println!("essai du cliché passé : {l}");
    true
}

struct Case {
    root: PathBuf,
    src: PathBuf,
    locked: PathBuf,
    data: Vec<u8>,
}

fn case(name: &str) -> Case {
    let _ = PATTERN;
    let root = std::env::temp_dir().join(format!("fidelis-ouvert-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let src = root.join("Source");
    fs::create_dir_all(src.join("sous dossier")).unwrap();
    fs::write(src.join("libre.txt"), b"fichier libre").unwrap();
    let locked = src.join("sous dossier").join("verrou-é.dat");
    // Plus de 8 Mio : passe par la lecture et l'écriture simultanées.
    let data: Vec<u8> = (0..9_000_000u32).map(|i| (i * 7 + i / 251) as u8).collect();
    fs::write(&locked, &data).unwrap();
    Case { root, src, locked, data }
}

impl Case {
    fn spec(&self) -> TaskSpec {
        TaskSpec { name: "Fichiers ouverts".into(), sources: vec![self.src.clone()], dest: self.root.join("Dest"), mode: Mode::All, archive: false, flush: false, retries: 1, ..Default::default() }
    }
    fn run(&self, t: &TaskSpec) -> Vec<RunSummary> {
        run_all(t, Progress::new(), &self.root.join("data"), &self.root.join("arch")).unwrap()
    }
    fn out(&self, dest: &str) -> PathBuf {
        self.root.join(dest).join("Source").join("sous dossier").join("verrou-é.dat")
    }
    fn journal(s: &RunSummary) -> String {
        fs::read_to_string(s.run_dir.join("journal.log")).unwrap()
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn open_file_is_copied_from_snapshot_to_all_destinations() {
    if no_snapshot() {
        return;
    }
    let _one = one_at_a_time();
    let c = case("multi");
    let _l = lock(&c.locked);
    let mut t = c.spec();
    t.more_dests = vec![DestTarget { dest: c.root.join("Dest2"), remote: String::new() }];
    let r = c.run(&t);
    assert_eq!(r.len(), 2);
    if refused(&c, &r[0]) {
        return;
    }
    for (s, d) in r.iter().zip(["Dest", "Dest2"]) {
        let j = Case::journal(s);
        assert_eq!((s.errors, s.files_ok, s.files_snapshot), (0, 2, 1), "{j}");
        assert_eq!(fs::read(c.out(d)).unwrap(), c.data);
        assert!(j.contains("COPIÉ DEPUIS LE CLICHÉ DE "), "{j}");
        assert!(j.contains("CLICHÉ disque"), "{j}");
        assert!(s.task.vss.is_none());
        // La date d'origine est conservée : la copie différentielle suivante la reconnaît.
        let recs = report::load_records(&s.run_dir).unwrap();
        assert_eq!(recs.iter().filter(|r| !r.snapshot.is_empty()).count(), 1);
        assert!(fs::read_to_string(s.run_dir.join("rapport.html")).unwrap().contains("copié depuis le cliché de"));
    }
    let mut again = c.spec();
    again.mode = Mode::Differential;
    assert_eq!(c.run(&again)[0].files_same, 2);
}

#[test]
fn option_off_reports_a_clear_error() {
    let c = case("sans");
    let _l = lock(&c.locked);
    let t = TaskSpec { open_files: false, ..c.spec() };
    let s = &c.run(&t)[0];
    assert_eq!((s.errors, s.files_ok, s.files_snapshot), (1, 1, 0));
    assert!(Case::journal(s).contains(vss::LOCKED));
    assert!(!c.out("Dest").exists());
}

#[test]
fn move_keeps_an_open_source() {
    if no_snapshot() {
        return;
    }
    let _one = one_at_a_time();
    let c = case("deplacer");
    let l = lock(&c.locked);
    let t = TaskSpec { mode: Mode::Move, ..c.spec() };
    let s = &c.run(&t)[0];
    if refused(&c, s) {
        drop(l);
        assert_eq!(fs::read(&c.locked).unwrap(), c.data);
        return;
    }
    let j = Case::journal(s);
    assert_eq!(s.errors, 1, "{j}");
    assert!(j.contains("source conservée"), "{j}");
    assert_eq!(fs::read(c.out("Dest")).unwrap(), c.data);
    drop(l);
    assert_eq!(fs::read(&c.locked).unwrap(), c.data);
    assert!(!c.src.join("libre.txt").exists());
}

#[test]
fn simulation_announces_open_files() {
    let c = case("simulation");
    let _l = lock(&c.locked);
    let t = TaskSpec { dry_run: true, ..c.spec() };
    let j = Case::journal(&c.run(&t)[0]);
    assert!(j.contains("cliché instantané du disque (fichier ouvert)"), "{j}");
    assert!(!j.contains("CLICHÉ disque"), "la simulation ne crée pas de cliché : {j}");
    let t = TaskSpec { dry_run: true, open_files: false, ..c.spec() };
    assert!(Case::journal(&c.run(&t)[0]).contains("ÉCHEC PRÉVU"));
}

#[test]
fn archive_contains_open_files() {
    if no_snapshot() {
        return;
    }
    let _one = one_at_a_time();
    let c = case("archive");
    let _l = lock(&c.locked);
    for format in [pack::PackFormat::Zip, pack::PackFormat::SevenZ] {
        let mut t = c.spec();
        t.pack = Some(pack::PackOptions { format, level: 0, ..Default::default() });
        let s = &c.run(&t)[0];
        if refused(&c, s) {
            return;
        }
        let j = Case::journal(s);
        assert_eq!((s.errors, s.files_ok, s.files_snapshot), (0, 2, 1), "{j}");
        // Sans l'option, le reste de l'archive est créé et le fichier est signalé.
        t.open_files = false;
        let s = &c.run(&t)[0];
        assert_eq!((s.errors, s.files_ok, s.files_total), (1, 1, 2), "{}", Case::journal(s));
    }
}

/// Le cliché est créé en administrateur, mais lu par Fidelis Copy avec les droits ordinaires de l'utilisateur.
#[cfg(windows)]
#[test]
fn snapshot_is_readable_without_admin_rights() {
    if no_snapshot() {
        return;
    }
    let _one = one_at_a_time();
    let c = case("droits");
    let _l = lock(&c.locked);
    let session = vss::Session::new(true, true);
    let sh = match session.resolve(&c.locked) {
        Err(e) if std::env::var_os("GITHUB_ACTIONS").is_none() => return println!("essai du cliché passé : {e}"),
        r => r.unwrap(),
    };
    assert_eq!(fs::read(&sh.path).unwrap(), c.data);
    let bat = c.root.join("lire.cmd");
    let out = c.root.join("lu.dat");
    fs::write(&bat, format!("@chcp 65001 >nul\r\n@copy /b \"{}\" \"{}\" > \"{}\" 2>&1\r\n@echo fini>\"{}\"\r\n", sh.path.display(), out.display(), c.root.join("lire.txt").display(), c.root.join("fini.txt").display())).unwrap();
    let r = std::process::Command::new("runas").args(["/trustlevel:0x20000", &bat.display().to_string()]).output().unwrap();
    for _ in 0..100 {
        if c.root.join("fini.txt").exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let msg = fs::read(c.root.join("lire.txt")).map(|b| String::from_utf8_lossy(&b).to_string());
    assert_eq!(fs::read(&out).map(|d| d == c.data).unwrap_or(false), true, "{msg:?} {r:?}");
    // Le cliché disparaît avec la session.
    drop(session);
    assert!(fs::metadata(&sh.path).is_err());
}
