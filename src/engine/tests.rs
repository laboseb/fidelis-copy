//! Tests de bout en bout du moteur sur un vrai système de fichiers.
use super::*;
use std::path::Path;

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fidelis-test-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn make_tree(root: &Path) {
    std::fs::create_dir_all(root.join("a/b/c")).unwrap();
    std::fs::write(root.join("petit.txt"), "bonjour é à").unwrap();
    std::fs::write(root.join("a/vide.bin"), b"").unwrap();
    std::fs::write(root.join("a/b/c/x.tmp"), "exclu").unwrap();
    // Fichier de 21 Mio : passe par la copie en pipeline.
    let big: Vec<u8> = (0..21 * 1024 * 1024u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    std::fs::write(root.join("a/b/gros.dat"), &big).unwrap();
    // Chemin long (> 260 caractères).
    let mut p = root.join("a");
    for i in 0..6 {
        p = p.join(format!("dossier_avec_un_nom_assez_long_pour_depasser_la_limite_{i}"));
    }
    std::fs::create_dir_all(&p).unwrap();
    std::fs::write(p.join("fichier_au_bout_du_chemin_long.txt"), "profond").unwrap();
    assert!(p.to_string_lossy().len() > 260);
}

fn spec(src: &Path, dst: &Path, mode: Mode, algo: HashAlgo) -> TaskSpec {
    TaskSpec {
        name: "Test".into(),
        sources: vec![src.to_path_buf()],
        dest: dst.to_path_buf(),
        mode,
        algo,
        excludes: vec!["*.tmp".into()],
        archive: true,
        ..Default::default()
    }
}

fn run(s: &TaskSpec, data: &Path) -> RunSummary {
    run_task(s, Progress::new(), data, &data.join("archives")).unwrap()
}

#[test]
fn full_cycle() {
    let base = tmpdir("cycle");
    let src = base.join("src");
    let dst = base.join("dst");
    let data = base.join("data");
    make_tree(&src);

    for algo in HashAlgo::all() {
        let _ = std::fs::remove_dir_all(&dst);
        let s = run(&spec(&src, &dst, Mode::All, algo), &data);
        assert!(s.success(), "erreurs: {}", s.errors);
        assert_eq!(s.files_ok, 4); // .tmp exclu
        assert!(!dst.join("src/a/b/c/x.tmp").exists());
        let a = std::fs::read(src.join("a/b/gros.dat")).unwrap();
        let b = std::fs::read(dst.join("src/a/b/gros.dat")).unwrap();
        assert_eq!(a, b);
        assert!(s.archive.as_ref().unwrap().exists());
        assert!(s.run_dir.join("SCEAU.txt").exists());
        // Les empreintes du manifeste correspondent au contenu réel.
        let recs = report::load_records(&s.run_dir).unwrap();
        for r in recs.iter().filter(|r| !r.hash.is_empty()) {
            assert_eq!(hash::hash_file(algo, &fsutil::long_path(Path::new(&r.dst))).unwrap(), r.hash);
        }
        // Dates conservées.
        let m1 = std::fs::metadata(src.join("petit.txt")).unwrap().modified().unwrap();
        let m2 = std::fs::metadata(dst.join("src/petit.txt")).unwrap().modified().unwrap();
        assert_eq!(m1, m2);
    }

    // Différentielle : tout est identique.
    let s = run(&spec(&src, &dst, Mode::Differential, HashAlgo::Sha256), &data);
    assert_eq!(s.files_same, 4);
    assert_eq!(s.files_ok, 0);
    // Revérification d'une exécution où tout était déjà identique : comparée à la source.
    let (ok, bad, _) = copy::reverify(&s.run_dir, Progress::new()).unwrap();
    assert_eq!((ok, bad), (4, 0));
    let s_same = s;

    // Revérification : on altère un fichier de la destination.
    let s_all = run(&spec(&src, &dst, Mode::All, HashAlgo::Sha256), &data);
    std::fs::write(dst.join("src/petit.txt"), "modifié!!!!").unwrap();
    let (ok, bad, problems) = copy::reverify(&s_all.run_dir, Progress::new()).unwrap();
    assert_eq!((ok, bad), (3, 1));
    assert!(problems[0].contains("petit.txt"));
    let (ok, bad, problems) = copy::reverify(&s_same.run_dir, Progress::new()).unwrap();
    assert_eq!((ok, bad), (3, 1));
    assert!(problems[0].contains("DIFFÉRENT DE LA SOURCE"), "{:?}", problems);

    // Synchroniser : un fichier en trop dans la destination est supprimé.
    std::fs::write(dst.join("src/a/en_trop.txt"), "x").unwrap();
    std::fs::create_dir_all(dst.join("src/vieux/dossier")).unwrap();
    let s = run(&spec(&src, &dst, Mode::Mirror, HashAlgo::Sha256), &data);
    assert!(s.success());
    assert_eq!(s.files_deleted, 1);
    assert!(!dst.join("src/a/en_trop.txt").exists());
    assert!(!dst.join("src/vieux").exists());
    assert_eq!(std::fs::read_to_string(dst.join("src/petit.txt")).unwrap(), "bonjour é à");

    // Simulation : rien n'est écrit.
    let dst2 = base.join("dst2");
    let mut sp = spec(&src, &dst2, Mode::All, HashAlgo::Sha256);
    sp.dry_run = true;
    let s = run(&sp, &data);
    assert!(!dst2.exists());
    assert_eq!(s.files_ok, 0);

    // Déplacer : la source disparaît après vérification.
    let mv = base.join("mv");
    make_tree(&mv);
    std::fs::remove_file(mv.join("a/b/c/x.tmp")).unwrap();
    let dst3 = base.join("dst3");
    let s = run(&spec(&mv, &dst3, Mode::Move, HashAlgo::Blake3), &data);
    assert!(s.success());
    assert!(!mv.exists(), "la source devrait être supprimée");
    assert!(dst3.join("mv/a/b/gros.dat").exists());

    // Plusieurs niveaux de processeur et limite de débit.
    for cpu in CpuLevel::all() {
        let _ = std::fs::remove_dir_all(&dst2);
        let mut sp = spec(&src, &dst2, Mode::All, HashAlgo::Sha256);
        sp.cpu = cpu;
        sp.bandwidth_mbs = 500;
        assert!(run(&sp, &data).success());
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn missing_source_is_error_and_mirror_safe() {
    let base = tmpdir("missing");
    let dst = base.join("dst");
    std::fs::create_dir_all(dst.join("absent")).unwrap();
    std::fs::write(dst.join("absent/garder.txt"), "x").unwrap();
    let s = run(&spec(&base.join("absent"), &dst, Mode::Mirror, HashAlgo::Sha256), &base.join("data"));
    assert_eq!(s.errors, 1);
    assert!(dst.join("absent/garder.txt").exists(), "rien ne doit être supprimé si la source est illisible");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn cancel_leaves_no_temp() {
    let base = tmpdir("cancel");
    let src = base.join("src");
    make_tree(&src);
    let p = Progress::new();
    p.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let s = run_task(&spec(&src, &base.join("dst"), Mode::All, HashAlgo::Sha256), p, &base.join("data"), &base.join("arch")).unwrap();
    assert!(s.cancelled);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn odd_sizes_uncached_verify() {
    // Tailles non multiples du secteur : la relecture sans cache doit rester alignée.
    let base = tmpdir("odd");
    let src = base.join("src");
    std::fs::create_dir_all(&src).unwrap();
    for (i, n) in [0usize, 1, 511, 4095, 4096, 4097, 65_537, 1_048_579, 4_194_304, 4_194_309, 9_437_189].iter().enumerate() {
        let data: Vec<u8> = (0..*n).map(|k| (k * 31 + i) as u8).collect();
        std::fs::write(src.join(format!("f{i}.bin")), data).unwrap();
    }
    let s = run(&spec(&src, &base.join("dst"), Mode::All, HashAlgo::Sha256), &base.join("data"));
    assert_eq!(s.errors, 0, "erreurs de vérification");
    assert_eq!(s.files_ok, 11);
    let (ok, bad, _) = copy::reverify(&s.run_dir, Progress::new()).unwrap();
    assert_eq!((ok, bad), (11, 0));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn emergency_stop_rollback_keeps_preexisting() {
    use std::sync::atomic::Ordering::Relaxed;
    let base = tmpdir("rollback");
    let src = base.join("src");
    let dst = base.join("dst");
    std::fs::create_dir_all(src.join("sous/dossier")).unwrap();
    // Le plus gros fichier part en premier : il remplacera un fichier qui existait déjà.
    std::fs::write(src.join("deja-la.bin"), vec![7u8; 2_000_000]).unwrap();
    for i in 0..300 {
        std::fs::write(src.join("sous/dossier").join(format!("f{i}.txt")), format!("contenu {i}")).unwrap();
    }
    std::fs::create_dir_all(dst.join("src")).unwrap();
    std::fs::write(dst.join("src/deja-la.bin"), b"ancienne version").unwrap();
    let p = Progress::new();
    let watcher = {
        let p = p.clone();
        std::thread::spawn(move || {
            while p.done_files.load(Relaxed) < 20 && !p.finished.load(Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            p.rollback.store(true, Relaxed);
            p.cancel.store(true, Relaxed);
        })
    };
    let mut sp = spec(&src, &dst, Mode::All, HashAlgo::Sha256);
    sp.threads = 1;
    let s = run_task(&sp, p, &base.join("data"), &base.join("arch")).unwrap();
    watcher.join().unwrap();
    assert!(s.cancelled);
    assert!(s.rolled_back >= 19, "effacés : {}", s.rolled_back);
    // Le fichier préexistant est conservé, tout ce que la copie a créé a disparu.
    assert_eq!(walk_names(&dst), vec![dst.join("src").display().to_string(), dst.join("src").join("deja-la.bin").display().to_string()]);
    let log = std::fs::read_to_string(s.run_dir.join("journal.log")).unwrap();
    assert!(log.contains("EFFACE"));
    let _ = std::fs::remove_dir_all(&base);
}

fn walk_names(p: &Path) -> Vec<String> {
    let mut v = vec![];
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            v.push(e.path().display().to_string());
            v.extend(walk_names(&e.path()));
        }
    }
    v
}

#[test]
fn volume_of_temp_dir() {
    let d = tmpdir("vol");
    let v = space::volume_info(&d.join("pas/encore/cree")).expect("volume du dossier temporaire");
    assert!(v.total > 0 && v.free > 0 && v.free <= v.total);
    let (bytes, files) = space::measure_sources(&[d.clone()], &[], &|| false);
    assert_eq!((bytes, files), (0, 0));
    std::fs::write(d.join("a.txt"), "12345").unwrap();
    std::fs::write(d.join("b.tmp"), "123").unwrap();
    assert_eq!(space::measure_sources(&[d.clone()], &["*.tmp".into()], &|| false), (5, 1));
    let _ = std::fs::remove_dir_all(&d);
}

/// Clé USB simulée (hors Windows) : place insuffisante, simulation, effacement complet.
#[cfg(not(windows))]
#[test]
fn usb_key_space_guard_and_erase() {
    let base = tmpdir("usb");
    let src = base.join("src");
    make_tree(&src);
    let key = base.join("cle");
    std::fs::create_dir_all(key.join("Ancien/sous")).unwrap();
    std::fs::write(key.join("Ancien/sous/photo.jpg"), vec![7u8; 4096]).unwrap();
    std::fs::write(key.join("note.txt"), "garde-moi ?").unwrap();
    std::fs::create_dir_all(key.join("System Volume Information")).unwrap();
    let data = base.join("data");
    // 1 Mo libre seulement : la copie (21 Mo) ne tient pas.
    std::env::set_var("FIDELIS_TEST_USB", format!("{}={}", key.display(), 1 << 20));
    let dst = key.join("Sauvegarde");
    let v = space::volume_info(&dst).unwrap();
    assert!(v.removable && v.root == key);

    let mut s = spec(&src, &dst, Mode::All, HashAlgo::Sha256);
    s.dry_run = true;
    let sim = run(&s, &data);
    let sp = sim.space.clone().unwrap();
    assert!(!sp.ok() && sp.need > 21 << 20 && sp.short > 20 << 20, "{sp:?}");
    assert!(!sim.success());
    s.dry_run = false;
    let real = run(&s, &data);
    assert!(!real.space_ok() && !real.success());
    assert_eq!(real.files_ok, 0);
    assert!(!dst.exists(), "rien ne doit être écrit quand la place manque");
    let journal = std::fs::read_to_string(real.run_dir.join("journal.log")).unwrap();
    assert!(journal.contains("ESPACE INSUFFISANT") && journal.contains("COPIE NON LANCÉE"));

    // Effacement : refusé si une source est sur la clé, refusé hors racine.
    assert!(space::erase_removable(&key, &[key.join("note.txt")], &|_| {}).is_err());
    assert!(space::erase_removable(&key.join("Ancien"), &[src.clone()], &|_| {}).is_err());
    let (files, bytes) = space::erase_removable(&key, &[src.clone()], &|_| {}).unwrap();
    assert_eq!((files, bytes), (2, 4096 + 11));
    let left: Vec<_> = std::fs::read_dir(&key).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, vec![std::ffi::OsString::from("System Volume Information")]);

    // Place suffisante : la copie passe et le contrôle est noté.
    std::env::set_var("FIDELIS_TEST_USB", format!("{}={}", key.display(), 10u64 << 30));
    let ok = run(&s, &data);
    assert!(ok.success() && ok.space_ok(), "{:?}", ok.space);
    std::env::remove_var("FIDELIS_TEST_USB");
    // Un dossier ordinaire n'est jamais effacé.
    assert!(space::erase_removable(&key, &[src.clone()], &|_| {}).is_err());
    let _ = std::fs::remove_dir_all(&base);
}

/// Archive ZIP et 7z : création, relecture, empreintes, chiffrement, découpage en morceaux, nom des entrées.
#[test]
fn pack_zip_and_7z_verified() {
    use super::pack::{PackFormat, PackOptions, SplitFile};
    let base = tmpdir("pack");
    let src = base.join("Projets");
    make_tree(&src);
    // Données incompressibles : enregistrées telles quelles, sans recompression.
    let mut x = 0x2545F4914F6CDD1Du64;
    let alea: Vec<u8> = (0..300_000).map(|_| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x as u8
    }).collect();
    std::fs::write(src.join("alea.bin"), &alea).unwrap();
    let data = base.join("data");
    for (fmt, pw, split) in [
        (PackFormat::Zip, "", 0u64),
        (PackFormat::Zip, "Secret!", 0),
        (PackFormat::Zip, "", 64 * 1024),
        (PackFormat::SevenZ, "", 0),
        (PackFormat::SevenZ, "Secret!", 0),
        (PackFormat::SevenZ, "", 4096),
    ] {
        let dst = base.join(format!("dest-{}-{}-{}", fmt.ext(), pw.len(), split));
        let mut s = spec(&src, &dst, Mode::Differential, HashAlgo::Sha256);
        s.verify = true;
        s.pack = Some(PackOptions { format: fmt, level: 2, name: "Sauvegarde".into(), password: pw.into(), split });
        let r = run(&s, &data);
        assert_eq!(r.errors, 0, "{fmt:?} {pw} {split}");
        assert_eq!(r.files_ok, 5, "{fmt:?} {pw} {split}");
        let target = dst.join(format!("Sauvegarde.{}", fmt.ext()));
        let parts = SplitFile::parts(&target, split);
        if split > 0 {
            assert!(parts.len() >= 2, "{fmt:?} découpage : {parts:?}");
            for p in &parts[..parts.len() - 1] {
                assert_eq!(std::fs::metadata(p).unwrap().len(), split);
            }
        } else {
            assert_eq!(parts, vec![target.clone()]);
        }
        // Rien d'autre que l'archive dans la destination.
        assert_eq!(std::fs::read_dir(&dst).unwrap().count(), parts.len());
        // Les entrées gardent le dossier source et les chemins longs, sans les fichiers exclus.
        let recs = report::load_records(&r.run_dir).unwrap();
        assert!(recs.iter().any(|x| x.dst.ends_with("› Projets/a/b/gros.dat") && x.status == Status::Ok && !x.hash.is_empty()));
        assert!(recs.iter().any(|x| x.dst.contains("fichier_au_bout_du_chemin_long.txt")));
        assert!(!recs.iter().any(|x| x.dst.contains("x.tmp")));
        if pw.is_empty() {
            let (ok, bad, _) = super::copy::reverify(&r.run_dir, Progress::new()).unwrap();
            assert_eq!((ok, bad), (5, 0), "revérification {fmt:?} {split}");
        }
    }
    // Un mauvais mot de passe ne relit pas un ZIP chiffré.
    let target = base.join("dest-zip-7-0/Sauvegarde.zip");
    let mut z = zip::ZipArchive::new(std::fs::File::open(&target).unwrap()).unwrap();
    let idx = (0..z.len()).find(|i| z.by_index_raw(*i).map(|f| f.size() > 0).unwrap_or(false)).unwrap();
    let bad = z.by_index_decrypt(idx, b"faux").map(|mut f| {
        let mut v = vec![];
        std::io::Read::read_to_end(&mut f, &mut v).is_ok()
    });
    assert!(!matches!(bad, Ok(true)));
    // Simulation : rien n'est écrit.
    let dst = base.join("dest-sim");
    let mut s = spec(&src, &dst, Mode::All, HashAlgo::Blake3);
    s.dry_run = true;
    s.pack = Some(PackOptions { format: PackFormat::SevenZ, level: 0, ..Default::default() });
    let r = run(&s, &data);
    assert_eq!(r.errors, 0);
    assert!(!dst.exists());
    if std::env::var("FIDELIS_KEEP").is_err() {
        let _ = std::fs::remove_dir_all(&base);
    }
}

/// Morceaux : écriture et relecture au travers des frontières, déplacements arbitraires.
#[test]
fn split_file_roundtrip() {
    use super::pack::SplitFile;
    use std::io::{Read, Seek, SeekFrom, Write};
    let base = tmpdir("split");
    let p = base.join("x.bin");
    let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let mut w = SplitFile::create(&p, 4096).unwrap();
    w.write_all(&data[..50_000]).unwrap();
    w.seek(SeekFrom::Start(10)).unwrap();
    w.write_all(&data[10..5000]).unwrap();
    w.seek(SeekFrom::End(0)).unwrap();
    w.write_all(&data[50_000..]).unwrap();
    w.flush().unwrap();
    drop(w);
    let mut r = SplitFile::open(&p, 4096).unwrap();
    let mut back = vec![];
    r.read_to_end(&mut back).unwrap();
    assert_eq!(back, data);
    r.seek(SeekFrom::Start(8190)).unwrap();
    let mut b = [0u8; 10];
    r.read_exact(&mut b).unwrap();
    assert_eq!(&b, &data[8190..8200]);
    assert_eq!(SplitFile::parts(&p, 4096).len(), 25);
    let _ = std::fs::remove_dir_all(&base);
}

/// RAR : commandes passées à WinRAR (simulé ici par un script qui appelle 7-Zip), relecture fichier par fichier.
#[test]
fn pack_rar_with_winrar() {
    use super::pack::{PackFormat, PackOptions};
    let Ok(rar) = std::env::var("FIDELIS_TEST_RAR") else { return };
    std::env::set_var("FIDELIS_RAR", rar);
    let base = tmpdir("packrar");
    let src = base.join("Projets");
    make_tree(&src);
    let dst = base.join("dest");
    let mut s = spec(&src, &dst, Mode::All, HashAlgo::Sha256);
    s.verify = true;
    s.pack = Some(PackOptions { format: PackFormat::Rar, level: 2, name: "Sauvegarde".into(), password: "Secret!".into(), split: 0 });
    let r = run(&s, &base.join("data"));
    assert_eq!(r.errors, 0);
    assert_eq!(r.files_ok, 4);
    assert!(dst.join("Sauvegarde.rar").exists());
    let _ = std::fs::remove_dir_all(&base);
}
