use super::*;
use pass::Kind;

fn vm(l: &str, d: &str) -> VolMap {
    VolMap { letter: l.into(), dest: d.into() }
}
fn share(n: &str, p: &str) -> Share {
    Share { name: n.into(), path: p.into(), max_uses: u32::MAX, ..Default::default() }
}
fn cfg(v: Vec<VolMap>) -> Config {
    Config { source: "SRV-A".into(), target: "SRV-B".into(), volumes: v, ..Default::default() }
}

#[test]
fn entry_folder() {
    let mut c = cfg(vec![vm("E", "E:\\"), vm("F", ""), vm("G", "")]);
    c.set_entry("E:/LIS3/");
    assert_eq!(c.map("G:\\Data\\Labo").as_deref(), Some("E:\\LIS3\\Data\\Labo"));
    assert!(c.validate().is_ok());
    c.set_entry("d:");
    assert_eq!((c.volumes[1].dest.as_str(), c.validate().is_ok()), ("d:\\", true));
    for bad in ["C:\\LIS3", "c:", "E", "LIS3", "E:LIS3", "E:\\a\\..\\b", "E:\\a?", "E:\\a\\\\b", "\\\\nas\\x"] {
        c.set_entry(bad);
        assert!(c.validate().is_err(), "{bad}");
    }
}

#[test]
fn disks_are_merged_without_mixing() {
    let map = |shares: &[&str], owned: &[&str]| {
        let mut c = cfg(vec![vm("E", ""), vm("F", ""), vm("G", "")]);
        c.set_entry("E:\\LIS3");
        let shares: Vec<Share> = shares.iter().map(|p| share(p, p)).collect();
        let st = State { owned: owned.iter().map(|o| o.to_lowercase()).collect(), ..Default::default() };
        separate(&mut c, &st, &shares);
        c.validate().unwrap();
        check_overlap(&c, &shares).unwrap();
        // Refait, le rangement ne bouge plus.
        let st = State { owned: plan(&c, &shares).iter().map(|r| r.dst_local.to_lowercase()).collect(), ..Default::default() };
        let before = c.renames.clone();
        separate(&mut c, &st, &shares);
        assert_eq!(c.renames, before);
        shares.iter().map(|s| c.map(&s.path).unwrap().replace("E:\\LIS3", "~")).collect::<Vec<_>>()
    };
    // Tout est réuni, y compris un dossier parent commun.
    assert_eq!(map(&["E:\\Compta", "F:\\Plans", "E:\\Data\\RH", "G:\\Data\\Labo"], &[]), ["~\\Compta", "~\\Plans", "~\\Data\\RH", "~\\Data\\Labo"]);
    // Même dossier partagé sur deux ou trois disques.
    assert_eq!(map(&["E:\\Data", "F:\\DATA", "G:\\Data", "F:\\Data-G"], &[]), ["~\\Data", "~\\DATA-F", "~\\Data-G2", "~\\Data-G"]);
    // Un dossier partagé en contiendrait un autre, dans un sens ou dans l'autre.
    assert_eq!(map(&["E:\\Data", "F:\\Data\\Plans", "F:\\Data\\Vues"], &[]), ["~\\Data", "~\\Data-F\\Plans", "~\\Data-F\\Vues"]);
    assert_eq!(map(&["E:\\Data\\Plans", "F:\\Data"], &[]), ["~\\Data\\Plans", "~\\Data-F"]);
    assert_eq!(map(&["E:\\Data\\Plans", "F:\\Data\\Plans"], &[]), ["~\\Data\\Plans", "~\\Data\\Plans-F"]);
    // Ce qui est déjà copié garde sa place.
    assert_eq!(map(&["E:\\Data", "F:\\Data\\Plans"], &["E:\\LIS3\\Data\\Plans"]), ["~\\Data-E", "~\\Data\\Plans"]);
    // Disque partagé en entier.
    assert_eq!(map(&["E:\\", "E:\\Compta", "F:\\E\\x", "G:\\Compta"], &[]), ["~\\Disque-E", "~\\Disque-E\\Compta", "~\\E\\x", "~\\Compta"]);
    assert_eq!(map(&["E:\\"], &[]), ["~"]);
}

#[cfg(unix)]
#[test]
fn inherited_rights_are_compared() {
    // Octet des options de la seule entrée : 0x03 = transmise aux dossiers et aux fichiers, 0x10 = elle-même héritée.
    let sd = |mode: u32, flags: u8| {
        let mut b = sd::tests_sd(mode);
        b[41] = flags;
        sd::parse(&b).unwrap().passes_on()
    };
    assert_eq!(sd(7, 3), sd(7, 0x13));
    assert_ne!(sd(7, 3), sd(5, 3));
    assert!(sd(7, 0).is_empty() && !sd(7, 3).is_empty());
}

#[test]
fn code() {
    assert!(!check_code("") && !check_code("fgjh") && !check_code("71642b4c"));
    assert_eq!(CODE_SHA256.len(), 64);
}

#[test]
fn system_disk_is_never_used() {
    let c = cfg(vec![vm("E", "E:\\"), vm("F", "E:\\Disque-F")]);
    // Les deux destinations se recouvrent : refusé.
    assert!(c.validate().unwrap_err().contains("même endroit"));
    assert!(cfg(vec![vm("E", "C:\\Data")]).validate().unwrap_err().contains("C:"));
    assert!(cfg(vec![vm("E", "c:\\")]).validate().is_err());
    assert!(cfg(vec![vm("C", "E:\\")]).validate().is_err());
    assert!(cfg(vec![vm("E", "E:\\x\\..\\..")]).validate().is_err());
    assert!(cfg(vec![vm("E", "E:")]).validate().is_err());
    let c = cfg(vec![vm("E", "E:\\Disque-E"), vm("F", "E:\\Disque-F")]);
    c.validate().unwrap();
    assert_eq!(c.map("C:\\Partage"), None);
    assert_eq!(c.map("c:\\"), None);
    assert_eq!(c.map("G:\\x"), None);
    assert_eq!(c.map("F:\\Plans\\A").unwrap(), "E:\\Disque-F\\Plans\\A");
    assert_eq!(c.map("F:\\").unwrap(), "E:\\Disque-F");
    assert_eq!(cfg(vec![vm("E", "E:\\")]).map("E:\\").unwrap(), "E:\\");
    let shares = [share("Admin", "C:\\Admin"), share("Compta", "E:\\Data\\Compta"), share("Data", "E:\\Data"), share("Data2", "E:\\Data2")];
    let p = plan(&c, &shares);
    // C: est ignoré, Compta est dans Data, Data2 n'est pas dans Data.
    assert_eq!(p.iter().map(|r| r.src_local.as_str()).collect::<Vec<_>>(), ["E:\\Data", "E:\\Data2"]);
    assert_eq!(p[0].shares.len(), 2);
}

#[test]
fn hosts_and_paths() {
    assert!(same_host("LIS3", "lis3.domaine.local"));
    assert!(!same_host("10.0.0.1", "10.0.0.2"));
    assert!(cfg(vec![]).validate().is_ok());
    assert!(Config { target: "srv-a".into(), ..cfg(vec![]) }.validate().is_err());
    assert!(Config { source: "".into(), ..cfg(vec![]) }.validate().is_err());
    assert_eq!(unc("SRV-A", "E:\\Data").to_string_lossy(), r"\\?\UNC\SRV-A\E$\Data");
    assert_eq!(unc("SRV-A", "E:\\").to_string_lossy(), r"\\?\UNC\SRV-A\E$\");
    assert_eq!(unc("", "E:\\").to_string_lossy(), r"\\?\E:\");
    let c = Config { source_after: "SRV-A-OLD".into(), target_after: "SRV-A".into(), ..cfg(vec![]) };
    let mut s = State::default();
    assert_eq!((c.source_host(&s), c.target_host(&s)), ("SRV-A".into(), "SRV-B".into()));
    s.source_renamed = true;
    s.target_renamed = true;
    assert_eq!((c.source_host(&s), c.target_host(&s)), ("SRV-A-OLD".into(), "SRV-A".into()));
}

#[test]
fn time_slots() {
    let s = |a: &str, b: &str, m| Slot { from: a.into(), to: b.into(), mbs: m };
    let c = Config { rest_mbs: 40, slots: vec![s("23:00", "05:00", 80), s("12:00", "13:30", 0), s("04:00", "07:00", -1)], ..Default::default() };
    let at = |h, m| c.rate_at(chrono::NaiveTime::from_hms_opt(h, m, 0).unwrap());
    assert_eq!([at(22, 59), at(23, 0), at(0, 0), at(4, 30)], [(40, None), (80, Some("05:00")), (80, Some("05:00")), (80, Some("05:00"))]);
    assert_eq!([at(5, 0), at(7, 0), at(12, 0), at(13, 30)], [(-1, Some("07:00")), (40, None), (0, Some("13:30")), (40, None)]);
    assert!(s("23:00", "5:00", 1).check().is_ok() && s("23h", "05:00", 1).check().is_err() && s("05:00", "05:00", 1).check().is_err());
    // Réglages d'un essai précédent : relus, avec les créneaux par défaut.
    let old: Config = serde_json::from_str(r#"{"source":"LIS3","target":"NAS_LIS3","day_mbs":20,"night_mbs":0}"#).unwrap();
    assert_eq!((old.source.as_str(), old.rest_mbs, old.slots.len()), ("LIS3", 40, 1));
}

#[test]
fn throttle_and_stop() {
    let p = Prog::default();
    p.rate.store(20, Relaxed);
    let t = Instant::now();
    p.throttle(4 << 20);
    p.throttle(4 << 20);
    let e = t.elapsed().as_millis();
    assert!((350..900).contains(&e), "{e} ms");
    p.rate.store(-1, Relaxed);
    p.cancelled.store(true, Relaxed);
    assert!(!p.go());
}

/// « Pause » suspend vraiment la lecture de l'inventaire, même au milieu d'un gros dossier.
#[test]
fn pause_suspends_inventory() {
    let d = std::env::temp_dir().join(format!("fidelis-pause-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("sous")).unwrap();
    for i in 0..3000 {
        std::fs::write(d.join(if i % 3 == 0 { "sous" } else { "" }).join(format!("{i}.txt")), "x").unwrap();
    }
    let p = Prog::default();
    p.paused.store(true, Relaxed);
    let nap = || std::thread::sleep(Duration::from_millis(300));
    std::thread::scope(|s| {
        let h = s.spawn(|| inventory::scan(d.clone(), false, None, &p));
        nap();
        assert_eq!(p.files.load(Relaxed), 0);
        p.paused.store(false, Relaxed);
        while p.files.load(Relaxed) == 0 {
            std::thread::yield_now();
        }
        p.paused.store(true, Relaxed);
        nap();
        let n = p.files.load(Relaxed);
        nap();
        println!("suspendu à {n} fichiers sur 3000");
        assert_eq!(p.files.load(Relaxed), n);
        p.paused.store(false, Relaxed);
        h.join().unwrap();
    });
    assert_eq!(p.files.load(Relaxed), 3000);
    // « Arrêter » pendant une pause.
    let p = Prog::default();
    p.paused.store(true, Relaxed);
    p.cancelled.store(true, Relaxed);
    inventory::scan(d.clone(), false, None, &p);
    assert_eq!(p.files.load(Relaxed), 0);
    let _ = std::fs::remove_dir_all(&d);
}

#[cfg(not(windows))]
mod passes {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn put(p: &Path, s: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, s).unwrap();
    }

    fn good_points(i: &inventory::Inventory) -> Vec<&inventory::Point> {
        i.points.iter().filter(|p| p.level != inventory::Level::Ok).collect()
    }

    /// Un scénario complet : test, copie, changements, rattrapage, comparaison, garde-fous.
    #[test]
    fn full_scenario() {
        crate::test_home();
        let base = std::env::temp_dir().join(format!("fidelis-migration-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (a, b) = (base.join("a"), base.join("b"));
        fs::create_dir_all(b.join("E")).unwrap();
        std::env::set_var("FIDELIS_DEMO_MIGRATION", &base);
        put(&a.join("E/Data/Compta/bilan.txt"), "bilan 2026");
        put(&a.join("E/Data/Compta/secret/paie.txt"), "paie");
        put(&a.join("E/Data/recycler/garde.txt"), "un dossier ordinaire, pas la corbeille");
        put(&a.join("E/Data/vide.txt"), "");
        fs::create_dir_all(a.join("E/Data/dossier vide")).unwrap();
        put(&a.join("E/hors-partage.txt"), "non partagé");
        fs::write(a.join("E/Data/gros.bin"), vec![7u8; 5_000_001]).unwrap();
        fs::set_permissions(a.join("E/Data/Compta/secret"), fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink("/etc", a.join("E/Data/lien")).unwrap();
        let shares = vec![share("Compta", "E:\\Data\\Compta"), share("Data", "E:\\Data"), share("Perdu", "E:\\Absent"), share("Sys", "C:\\Outils")];
        fs::create_dir_all(b.join("E")).unwrap();
        fs::write(base.join("srv-a.shares.json"), serde_json::to_vec(&shares).unwrap()).unwrap();
        let mut c = Config { test_roots: Some((a.clone(), b.clone())), ..cfg(vec![]) };
        let mut st = State::default();

        let inv = inventory::run(&mut c, &st, &Prog::default()).unwrap();
        // La cible a un seul disque : tout ira dans un dossier d'entrée proposé dessus.
        assert_eq!((c.entry.as_str(), c.volumes.clone()), ("E:\\SRV-A", vec![vm("E", "E:\\SRV-A")]));
        assert_eq!(inv.target_disks.len(), 1);
        c.set_entry("");
        c.volumes[0].dest = "E:\\".into();
        assert_eq!((inv.files, inv.missing.clone(), inv.blocking()), (5, vec!["Perdu".to_string()], 0), "{:?}", inv.points);
        assert!(inv.points.iter().any(|p| p.text.contains("C: ignorés")));
        st.inventory = Some(inv);
        let all = migrated_shares(&c, &st);
        assert_eq!(all.len(), 2);

        // Destination changée : la source n'est pas relue, seule la cible l'est.
        assert_eq!(inventory::how(&c, &st), inventory::How::Changes);
        st.target_changed();
        assert_eq!(inventory::how(&c, &st), inventory::How::Target);
        let first = st.inventory.clone().unwrap();
        put(&a.join("E/Data/recycler/nouveau.txt"), "nouveau");
        let p = Prog::default();
        let inv = inventory::run(&mut c, &st, &p).unwrap();
        assert_eq!((p.files.load(Relaxed), inv.files, inv.stale), (0, 5, false));
        let texts = |i: &inventory::Inventory| i.points.iter().map(|p| p.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&inv), texts(&first));
        c.volumes[0].dest = String::new();
        let bad = inventory::run(&mut c, &st, &p).unwrap();
        assert_eq!(bad.blocking(), 1, "{:?}", texts(&bad));
        // Points à régler : revérifiés sans relire la source, y compris un élément illisible depuis disparu.
        let mut st2 = State { inventory: Some(bad), ..Default::default() };
        let i2 = st2.inventory.as_mut().unwrap();
        i2.points.push(inventory::Point {
            level: inventory::Level::Bloquant,
            text: "2 élément(s) illisibles sur la source".into(),
            list: vec![format!("{} : refus", a.join("E/Data/parti.tmp").display()), format!("{} : refus", a.join("E/Data/vide.txt").display())],
            by: vec![],
        });
        assert_eq!(inventory::how(&c, &st2), inventory::How::Target);
        // Racine d'un disque : déconseillée, sans bloquer.
        c.set_entry("E:\\");
        assert_eq!(c.better_entry().as_deref(), Some("E:\\SRV-A"));
        let root = inventory::run(&mut c, &st2, &p).unwrap();
        assert!(root.blocking() == 0 && root.points.iter().any(|p| p.text.contains("racine d'un disque")), "{:?}", texts(&root));
        // Chaque point dit ce qu'il entraîne ; ce qui est à régler ou à décider dit aussi quoi faire. Le rapport ne cite aucun fichier.
        for p in good_points(&root) {
            let (why, todo) = p.advice();
            assert!(!why.is_empty() && (p.level == inventory::Level::Info || !todo.is_empty()), "{}", p.text);
        }
        let html = fs::read_to_string(dir().join("rapports/inventaire.html")).unwrap();
        assert!(html.contains("À décider") && !html.contains("lien</li>") && !html.contains("vide.txt"), "{html}");
        c.set_entry(" E:/Serveur/ ");
        assert_eq!(c.better_entry(), None);
        let p2 = Prog::default();
        let good = inventory::run(&mut c, &st2, &p2).unwrap();
        assert_eq!((good.blocking(), good.files, p2.files.load(Relaxed)), (0, 5, 0), "{:?}", texts(&good));
        // Comptes locaux : inventaire d'une version précédente, puis compte créé sur la cible, sans relire la source.
        let ids = |v: &[(&str, &str)]| serde_json::to_vec(v).unwrap();
        fs::write(base.join("srv-a.accounts.json"), ids(&[("Medical", "S-1-5-21-1-2-3-1005"), ("Scan", "S-1-5-21-1-2-3-1006")])).unwrap();
        let mut old = good.clone();
        old.stale = true;
        old.points.push(inventory::Point {
            level: inventory::Level::AVoir,
            text: "2 compte(s) local(aux) de la source ont des droits : la cible ne les connaît pas".into(),
            list: vec!["SRV-A\\medical · 373 élément(s), par exemple E:\\Data\\x.pdf".into(), "SRV-A\\Administrateur · 2 élément(s), par exemple E:\\Data".into()],
            by: vec![],
        });
        let mut st3 = State { inventory: Some(old), ..Default::default() };
        // Un droit posé seulement sur un partage compte aussi.
        st3.inventory.as_mut().unwrap().shares[0].sd = sd::tests::make(0, &[32, 544], &[(0, 0, 0x1200A9, &[21, 1, 2, 3, 1006])]);
        let i3 = inventory::run(&mut c, &st3, &p2).unwrap();
        let about = |i: &inventory::Inventory, k: &str| i.points.iter().find(|p| p.text.contains(k)).map(|p| (p.level, p.list.len()));
        assert_eq!((about(&i3, "à recréer"), about(&i3, "retrouvé(s)"), about(&i3, "intégrés à Windows"), about(&i3, "ne les connaît pas")), (Some((inventory::Level::AVoir, 2)), None, Some((inventory::Level::Info, 1)), None), "{:?}", texts(&i3));
        st3.inventory = Some(i3);
        st3.target_changed();
        fs::write(base.join("srv-b.accounts.json"), ids(&[("medical", "S-1-5-21-7-8-9-1010"), ("scan", "S-1-5-21-7-8-9-1011")])).unwrap();
        let i4 = inventory::run(&mut c, &st3, &p2).unwrap();
        assert_eq!((about(&i4, "à recréer"), about(&i4, "retrouvé(s)")), (None, Some((inventory::Level::Info, 2))));
        let m = matching(&c, &st3).unwrap();
        assert_eq!(m.list.len(), 2);
        // Le partage reçoit les droits du nouveau compte.
        let w = pass::wanted(&c, &i4.shares[0], &m).unwrap();
        assert_eq!(sd::parse(&w.sd).unwrap().dacl.unwrap()[0].sid, "S-1-5-21-7-8-9-1011");
        fs::remove_file(base.join("srv-a.accounts.json")).unwrap();
        // Copie de test dans le dossier d'entrée : sans sous-dossier par disque.
        let mut st2 = State { inventory: Some(good), ..Default::default() };
        let only = migrated_shares(&c, &st2);
        let r = pass::run(&c, &mut st2, &only[..1], Kind::Test, &Prog::default()).unwrap();
        assert!(r.clean() && b.join("E/Serveur/Data/Compta/secret/paie.txt").exists(), "{r:?}");
        assert!(compare::run(&c, &st2, &only[..1], true, None, &Prog::default()).unwrap().ok());
        fs::remove_dir_all(b.join("E/Serveur")).unwrap();
        fs::write(base.join("srv-b.shares.json"), "[]").unwrap();
        c.set_entry("");
        c.volumes[0].dest = "E:\\".into();
        // Actualisé : le nouveau fichier est compté.
        st.inventory = Some(inv);
        let inv = inventory::run(&mut c, &st, &Prog::default()).unwrap();
        assert_eq!(inv.files, 6);
        fs::remove_file(a.join("E/Data/recycler/nouveau.txt")).unwrap();
        // Nom de la source mal retapé, puis corrigé : l'inventaire revient.
        st.inventory = Some(inv);
        st.renamed_servers("SRV-A", "SRV-");
        assert!(st.inventory.is_none());
        st.renamed_servers("SRV-", "srv-a");
        assert!(st.inventory.as_ref().is_some_and(|i| i.stale && i.files == 6));
        st.inventory.as_mut().unwrap().stale = false;

        // Test sur un seul partage.
        let r = pass::run(&c, &mut st, &all[..1], Kind::Test, &Prog::default()).unwrap();
        assert!(r.clean(), "{r:?}");
        assert_eq!((r.copied, r.shares), (2, 1));
        assert!(!b.join("E/Data/gros.bin").exists());
        let k = compare::run(&c, &st, &all[..1], true, None, &Prog::default()).unwrap();
        assert!(k.ok(), "{:?}", k.diffs);
        assert_eq!(k.shares[0].files, 2);

        // Copie complète : le dossier parent contient celui du test, sans conflit.
        let r = pass::run(&c, &mut st, &all, Kind::Complete, &Prog::default()).unwrap();
        assert!(r.clean(), "{r:?}");
        assert_eq!((r.copied, r.same, r.shares, r.links.len()), (3, 2, 1, 1));
        // Mêmes documents qu'une copie ordinaire : journal, CSV, HTML, manifeste, sceau.
        let doc = |n: &str| fs::read_to_string(r.report.with_file_name(n)).unwrap();
        // En plusieurs parties, chacune lisible seule.
        let (log, csv) = (doc("journal.log") + &doc("journal-2.log"), doc("rapport.csv") + &doc("rapport-2.csv"));
        assert!(doc("rapport.html").contains("href=journal-2.log"));
        println!("{log}\n{}", doc("SCEAU.txt"));
        let sha = crate::engine::hash::hash_file(crate::engine::HashAlgo::Sha256, &a.join("E/Data/gros.bin")).unwrap();
        let big = log.lines().find(|l| l.contains("gros.bin")).unwrap();
        assert!(big.contains("OK ") && big.contains(&sha) && big.contains("→") && big.contains("droits : repris et vérifiés"), "{big}");
        assert!(log.contains("DOSSIER") && log.contains("PARTAGE") && log.contains("LIEN") && log.contains("IDEM    2 ") && log.contains("FIN "));
        assert_eq!((csv.matches("\r\nOK;").count(), doc("manifeste.sha256").lines().count()), (3, 3));
        for l in doc("SCEAU.txt").lines().skip(1) {
            let (h, n) = l.split_once("  ").unwrap();
            assert_eq!(h, crate::engine::hash::hash_file(crate::engine::HashAlgo::Sha256, &r.report.with_file_name(n)).unwrap());
        }
        assert!(b.join("E/Data/dossier vide").is_dir() && b.join("E/Data/recycler/garde.txt").exists());
        assert!(!b.join("E/Data/lien").exists() && !b.join("E/hors-partage.txt").exists());
        assert_eq!(fs::metadata(b.join("E/Data/Compta/secret")).unwrap().permissions().mode() & 0o777, 0o700);
        let k = compare::run(&c, &st, &all, true, None, &Prog::default()).unwrap();
        assert!(k.ok(), "{:?}", k.diffs);

        // La source vit : modification, suppression, droits, remplacement d'un fichier par un dossier.
        std::thread::sleep(Duration::from_millis(20));
        put(&a.join("E/Data/Compta/bilan.txt"), "bilan 2027");
        fs::remove_file(a.join("E/Data/Compta/secret/paie.txt")).unwrap();
        fs::remove_file(a.join("E/Data/vide.txt")).unwrap();
        put(&a.join("E/Data/vide.txt/x"), "devenu dossier");
        fs::set_permissions(a.join("E/Data/gros.bin"), fs::Permissions::from_mode(0o600)).unwrap();
        let k = compare::run(&c, &st, &all, false, st.mark.as_ref(), &Prog::default()).unwrap();
        assert!(!k.ok() && k.shares[0].content == 2 && k.shares[1].rights == 2, "{k:?}");
        let r = pass::run(&c, &mut st, &all, Kind::Nuit, &Prog::default()).unwrap();
        assert!(r.clean(), "{r:?}");
        assert_eq!((r.copied, r.fixed, r.deleted), (2, 1, 2), "{r:?}");
        assert!(compare::run(&c, &st, &all, true, None, &Prog::default()).unwrap().ok());
        assert!(r.report.is_file());

        // Un partage de même nom, étranger à la migration : gardé jusqu'à la dernière passe, puis il ouvre la copie.
        let compta = || sys::shares("srv-b").unwrap().into_iter().find(|s| s.name == "Compta").unwrap().path;
        put(&b.join("E/Ancien essai/vieux.txt"), "à garder");
        sys::put_share("srv-b", &share("Compta", "E:\\Ancien essai")).unwrap();

        // Rien n'a changé : tout est compté, rien n'est rouvert (le repère est à la seconde près).
        let quiet = || std::thread::sleep(Duration::from_millis(2100));
        quiet();
        assert!(pass::run(&c, &mut st, &all, Kind::Nuit, &Prog::default()).unwrap().clean());
        quiet();
        let r = pass::run(&c, &mut st, &all, Kind::Nuit, &Prog::default()).unwrap();
        assert_eq!((r.copied, r.fixed, r.same, r.skipped, r.deleted), (0, 0, 4, 4, 0), "{r:?}");
        let k = compare::run(&c, &st, &all, false, st.mark.as_ref(), &Prog::default()).unwrap();
        assert!(k.ok() && (k.files, k.skipped, k.later.len()) == (4, 4, 1), "{k:?}");
        assert_eq!(compta(), "E:\\Ancien essai");
        // Seuls les droits changent, sur la source puis sur la cible, puis un dossier : chaque cas est vu.
        quiet();
        fs::set_permissions(a.join("E/Data/recycler/garde.txt"), fs::Permissions::from_mode(0o640)).unwrap();
        fs::set_permissions(b.join("E/Data/Compta/bilan.txt"), fs::Permissions::from_mode(0o666)).unwrap();
        fs::set_permissions(a.join("E/Data/dossier vide"), fs::Permissions::from_mode(0o700)).unwrap();
        let k = compare::run(&c, &st, &all, false, st.mark.as_ref(), &Prog::default()).unwrap();
        // Deux lignes par élément : droit manquant, droit en trop.
        assert_eq!((k.total, k.skipped), (6, 2), "{k:?}");
        let before = st.mark.clone();
        let r = pass::run(&c, &mut st, &all, Kind::Finale, &Prog::default()).unwrap();
        assert!(r.clean() && (r.copied, r.fixed, r.skipped) == (0, 3, 2), "{r:?}");
        assert!(compta() == "E:\\Data\\Compta" && b.join("E/Ancien essai/vieux.txt").exists());
        // La comparaison qui suit la dernière passe relit ce que cette passe a touché.
        assert_eq!(st.mark, before);
        let k = compare::run(&c, &st, &all, false, st.mark.as_ref(), &Prog::default()).unwrap();
        assert!(k.ok() && k.skipped == 2, "{k:?}");
        // Dossier dont un fichier a été remplacé : sa date est remise à l'identique.
        put(&a.join("E/Data/recycler/garde.txt"), "contenu nouveau");
        assert!(pass::run(&c, &mut st, &all, Kind::Nuit, &Prog::default()).unwrap().clean());
        let t = |r: &Path| fs::metadata(r.join("E/Data/recycler")).unwrap().modified().unwrap();
        assert_eq!(sys::stat(&a.join("E/Data/recycler")).unwrap().modified, sys::stat(&b.join("E/Data/recycler")).unwrap().modified, "{:?} {:?}", t(&a), t(&b));
        // Autre correspondance de disques : le repère ne vaut plus.
        let other = Config { volumes: vec![vm("E", "E:\\Ailleurs")], ..c.clone() };
        assert_ne!(Mark::scope(&other, &all), st.mark.as_ref().unwrap().scope);

        // Contenu altéré sur la cible sans changer taille ni date : vu par la comparaison complète.
        let g = b.join("E/Data/gros.bin");
        let t = fs::metadata(&g).unwrap().modified().unwrap();
        let mut d = fs::read(&g).unwrap();
        d[4_000_000] = 8;
        fs::write(&g, d).unwrap();
        fs::File::open(&g).unwrap().set_modified(t).unwrap();
        assert!(compare::run(&c, &st, &all, false, st.mark.as_ref(), &Prog::default()).unwrap().ok());
        let mut k = compare::run(&c, &st, &all, true, None, &Prog::default()).unwrap();
        assert_eq!(k.total, 1);
        // Retenu : la passe suivante le recopie, alors que rien ne le distingue par la taille et la date.
        st.redo(&mut k);
        let r = pass::run(&c, &mut st, &all, Kind::Nuit, &Prog::default()).unwrap();
        assert!(r.clean() && r.copied == 1 && st.again.is_empty(), "{r:?}");
        assert!(compare::run(&c, &st, &all, true, None, &Prog::default()).unwrap().ok());

        // Disque de la source vidé ou démonté : rien n'est supprimé sur la cible.
        fs::rename(a.join("E/Data"), a.join("E/Data-ailleurs")).unwrap();
        fs::create_dir(a.join("E/Data")).unwrap();
        let r = pass::run(&c, &mut st, &all, Kind::Nuit, &Prog::default()).unwrap();
        assert!(!r.clean() && r.deleted == 0 && b.join("E/Data/Compta/bilan.txt").exists(), "{r:?}");
        fs::remove_dir(a.join("E/Data")).unwrap();
        let r = pass::run(&c, &mut st, &all, Kind::Nuit, &Prog::default()).unwrap();
        assert!(!r.clean() && r.deleted == 0 && b.join("E/Data/Compta/bilan.txt").exists());
        fs::rename(a.join("E/Data-ailleurs"), a.join("E/Data")).unwrap();

        // Des données étrangères sur la cible ne sont jamais touchées.
        let mut neuf = State { inventory: st.inventory.clone(), ..Default::default() };
        let e = pass::run(&c, &mut neuf, &all, Kind::Complete, &Prog::default()).unwrap_err();
        assert!(e.contains("Rien n'a été copié"), "{e}");
        two_disks_in_one_folder(&base);
        let _ = fs::remove_dir_all(&base);
    }
}

#[test]
fn firewall_leaves_only_this_server() {
    let c = block_command("192.168.1.20".parse().unwrap());
    assert!(c.ends_with("remoteip=1.0.0.0-192.168.1.19,192.168.1.21-255.255.255.255,2000::/3,fc00::/7,fe80::/10"), "{c}");
    assert_eq!(my_address("127.0.0.1").unwrap().to_string(), "127.0.0.1");
}

/// Essai réel sous Windows, préparé par le workflow GitHub : disques S: (source) et T: (cible), vrais partages.
/// La source est lue par le réseau (\\\\127.0.0.1\\S$), comme pour un autre serveur.
#[cfg(windows)]
#[test]
fn real_windows() {
    let Ok(step) = std::env::var("FIDELIS_TEST_MIGRATION") else { return };
    crate::test_home();
    let mut c = Config { source: "127.0.0.1".into(), share_suffix: "-cible".into(), volumes: vec![vm("S", "T:\\")], ..Default::default() };
    let mut st = State::default();
    let show = |c: &compare::Comparison| {
        for d in &c.diffs {
            println!("{:?} | {} | {} | {}", d.what, d.path, d.source, d.target);
        }
    };
    // De quoi mesurer les durées : 2 000 dossiers, 20 000 petits fichiers.
    for d in 0..2000 {
        let d = format!("S:\\Data\\masse\\{}\\{d}", d % 40);
        std::fs::create_dir_all(&d).unwrap();
        (0..10).for_each(|i| std::fs::write(format!("{d}\\{i}.txt"), "x").unwrap());
    }
    let t = Instant::now();
    let inv = inventory::run(&mut c, &st, &Prog::default()).unwrap();
    println!("DUREE inventaire {:?}", t.elapsed());
    for p in &inv.points {
        println!("{:?} {} {:?}", p.level, p.text, p.list.iter().take(4).collect::<Vec<_>>());
    }
    println!("{} | {}", inv.source_os, inv.target_os);
    assert_eq!(inv.blocking(), 0);
    assert!(inv.shares.iter().all(|s| s.path.starts_with("S:")));
    assert!(inv.points.iter().any(|p| p.text.contains("lien(s)")));
    assert!(inv.points.iter().any(|p| p.text.contains("local(aux)")), "les comptes locaux doivent être signalés");
    assert_eq!(sys::server_name("127.0.0.1").unwrap().0.to_lowercase(), sys::computer_name().to_lowercase());
    assert!(inv.points.iter().any(|p| p.text.contains("fermés aux administrateurs")));
    assert!(!inv.points.iter().any(|p| p.text.contains("audit")), "l'audit doit être lisible");
    st.inventory = Some(inv);
    let all = migrated_shares(&c, &st);
    println!("étape {step}, {} partages", all.len());

    // Un fichier verrouillé est signalé, pas perdu de vue.
    use std::os::windows::fs::OpenOptionsExt;
    let hold = std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open("S:\\Data\\ouvert.txt").unwrap();
    let pass = |st: &mut State, k: Kind| {
        let t = Instant::now();
        let r = pass::run(&c, st, &all, k, &Prog::default()).unwrap();
        println!("DUREE {:?} : {} {:?} {:?}", t.elapsed(), r.summary(), r.errors, r.busy);
        r
    };
    let compare = |st: &State, deep: bool| {
        let t = Instant::now();
        let k = compare::run(&c, st, &all, deep, st.mark.as_ref(), &Prog::default()).unwrap();
        println!("DUREE {:?} : comparaison {}, {} fichiers dont {} non rouverts, {} écart(s)", t.elapsed(), if deep { "complète" } else { "rapide" }, k.files, k.skipped, k.total);
        show(&k);
        k
    };
    let r = pass(&mut st, Kind::Complete);
    assert!(r.errors.is_empty() && r.busy.len() == 1 && !r.no_audit);
    drop(hold);
    let r = pass(&mut st, Kind::Nuit);
    assert!(r.clean() && r.copied == 1 && r.fixed == 0 && r.shares == 0, "seul le fichier verrouillé restait à copier");
    let k = compare(&st, true);
    assert!(k.ok() && k.skipped == 0);
    std::thread::sleep(Duration::from_secs(3));
    assert!(pass(&mut st, Kind::Nuit).clean());
    std::thread::sleep(Duration::from_secs(3));

    // Droits changés sans toucher au contenu, dans un dossier fermé aux administrateurs : Windows date aussi ces changements.
    let icacls = |a: &[&str]| assert!(std::process::Command::new("icacls").args(a).status().unwrap().success());
    icacls(&["S:\\Data\\Compta", "/grant", "*S-1-5-32-546:(OI)(CI)R"]);
    // Un seul fichier, un seul dossier, et un changement fait sur la cible.
    icacls(&["S:\\Data\\masse\\7\\7\\3.txt", "/grant", "*S-1-5-32-546:R"]);
    icacls(&["S:\\Data\\masse\\8\\8", "/setowner", "*S-1-5-32-546"]);
    icacls(&["T:\\Data\\masse\\9\\9\\3.txt", "/grant", "*S-1-5-32-546:R"]);
    let k = compare(&st, false);
    assert!(!k.ok() && k.diffs.iter().all(|d| d.what == compare::What::Droits), "{:?}", k.diffs);
    for x in ["Compta", "7\\7\\3.txt", "8\\8", "9\\9\\3.txt"] {
        assert!(k.diffs.iter().any(|d| d.path.ends_with(x)), "{x}");
    }
    assert!(k.skipped > 19_000, "{}", k.skipped);
    let r = pass(&mut st, Kind::Finale);
    assert!(r.clean() && r.copied == 0 && r.fixed > 3 && r.skipped > 19_000);
    assert!(compare(&st, false).ok());
    assert!(compare(&st, true).ok());
    println!("{}", std::fs::read_to_string(r.report.with_file_name("journal.log")).unwrap());

    // Compte local recréé sur la cible après une première copie : ses droits et sa propriété passent au nouveau compte.
    let net = |u: &str| assert!(std::process::Command::new("net").args(["user", u, "Fid-3l1s!2026", "/add"]).status().unwrap().success());
    net("fid-ancien");
    net("fid-nouveau");
    let l = sys::local_accounts("127.0.0.1").unwrap();
    let sid = |n: &str| l.iter().find(|x| x.0 == n).unwrap().1.clone();
    let (old, new) = (sid("fid-ancien"), sid("fid-nouveau"));
    assert!(matching(&c, &st).unwrap().list.is_empty(), "même serveur : rien à rattacher");
    icacls(&["S:\\Data\\masse\\5\\5", "/grant", "fid-ancien:(OI)(CI)M"]);
    icacls(&["S:\\Data\\masse\\5\\5\\3.txt", "/setowner", "fid-ancien"]);
    std::thread::sleep(Duration::from_secs(3));
    assert!(pass(&mut st, Kind::Nuit).clean());
    c.test_ids = Some(vec![(old.clone(), new.clone(), "fid-ancien".into())]);
    let run = |st: &mut State, k: Kind| pass::run(&c, st, &all, k, &Prog::default());
    assert!(run(&mut st, Kind::Finale).unwrap_err().contains("compte local"));
    let k = compare::run(&c, &st, &all, false, st.mark.as_ref(), &Prog::default()).unwrap();
    assert!(!k.ok() && k.skipped == 0, "l'ancien identifiant est un écart");
    let r = run(&mut st, Kind::Nuit).unwrap();
    println!("{} {:?}", r.summary(), r.errors);
    assert!(r.clean() && r.copied == 0 && r.fixed > 0);
    let there = sd::parse(&sys::read_meta(std::path::Path::new("T:\\Data\\masse\\5\\5\\3.txt")).unwrap().sd).unwrap();
    assert_eq!(there.owner, new);
    let aces = there.dacl.unwrap();
    assert!(aces.iter().any(|a| a.sid == new) && !aces.iter().any(|a| a.sid == old));
    assert!(compare::run(&c, &st, &all, true, None, &Prog::default()).unwrap().ok());
}

#[test]
fn server_names_and_accounts() {
    for (a, b) in [(r"\\LIS3", "LIS3"), ("LIS3", "LIS3"), (r" \\lis3.dom.fr\Compta\ ", "lis3.dom.fr"), ("//srv/", "srv"), (r"\\?\UNC\srv\x", "srv"), ("NAS_LIS3", "NAS_LIS3"), ("", ""), (r"\\", "")] {
        assert_eq!(connect::clean_host(a), b, "{a}");
    }
    assert!(Config { source: "LIS3".into(), target: "NAS_LIS3".into(), ..cfg(vec![]) }.validate().is_ok());
    let e = Config { source: "LIS 3".into(), ..cfg(vec![]) }.validate().unwrap_err();
    assert!(e.contains("« LIS 3 »"), "{e}");
    for (a, b) in [("admin", "DOM\\admin"), (" admin@dom.fr ", "admin@dom.fr"), ("AUTRE\\admin", "AUTRE\\admin"), (".\\administrateur", "SRV\\administrateur"), ("", "")] {
        assert_eq!(connect::full_account(a, "DOM", "SRV"), b);
    }
    let no = std::io::Error::from_raw_os_error(5);
    assert!(connect::why(&no, "LIS3").contains("n'y est pas administrateur"));
}

/// Vrais comptes et vrai réseau, préparés par le workflow GitHub : ce programme tourne dans un conteneur, comme sur
/// un PC, et joint un serveur par deux adresses (la source et la cible), chacune avec son compte.
#[cfg(windows)]
#[test]
fn real_accounts() {
    let (Ok(pw), Ok(ips)) = (std::env::var("FIDELIS_TEST_COMPTES"), std::env::var("FIDELIS_TEST_SERVEURS")) else { return };
    crate::test_home();
    let (a, b) = ips.split_once(',').unwrap();
    let mut c = Config { source: a.into(), target: b.into(), share_suffix: "-cible".into(), volumes: vec![vm("D", "D:\\Cible")], ..Default::default() };
    c.set_entry("D:\\Cible");
    let mut st = State::default();
    let who = |u: &str, p: &str| connect::Typed { user: format!("SERVEUR\\{u}"), password: p.into() };
    let mut go = |x: connect::Typed, y: connect::Typed| {
        let (l, r) = connect::connect(&mut c, &State::default(), &[x, y], false);
        println!("{l:?}\n{r:?}");
        (l.iter().map(|x| x.ok).collect::<Vec<_>>(), r.err().unwrap_or_default())
    };
    // La session Windows du « PC » n'est connue de personne.
    let r = go(Default::default(), Default::default());
    assert_eq!(r.0, [false, false]);
    let r = go(who("mig_admin", "faux mot de passe"), who("mig_admin2", &pw));
    assert!(r.0 == [false, true] && r.1.contains("mot de passe incorrect"), "{r:?}");
    let r = go(who("mig_admin", &pw), who("mig_simple", &pw));
    assert!(r.0 == [true, false] && r.1.contains("administrateur"), "{r:?}");
    let r = go(who("mig_admin", &pw), who("mig_admin2", &pw));
    assert!(r.0 == [true, true] && r.1.is_empty(), "{r:?}");
    // Déjà connus : pas de mot de passe à ressaisir.
    let r = go(who("mig_admin", ""), who("mig_admin2", ""));
    assert!(r.0 == [true, true] && r.1.is_empty(), "{r:?}");
    // Chaque adresse voit l'autre compte : les deux servent en même temps.
    let (x, y) = (sys::sessions(a).unwrap().join(" "), sys::sessions(b).unwrap().join(" "));
    println!("sessions : {x} | {y}");
    assert!(x.contains("mig_admin2 ") && y.contains("mig_admin "));

    let inv = inventory::run(&mut c, &st, &Prog::default()).unwrap();
    for p in &inv.points {
        println!("{:?} {} {:?}", p.level, p.text, p.list.iter().take(4).collect::<Vec<_>>());
    }
    assert_eq!(inv.blocking(), 0);
    assert!(inv.points.iter().any(|p| p.text.contains("ni la source ni la cible")));
    st.inventory = Some(inv);
    let all = migrated_shares(&c, &st);
    assert_eq!(all.len(), 1);
    let r = pass::run(&c, &mut st, &all, Kind::Complete, &Prog::default()).unwrap();
    println!("{} {:?}", r.summary(), r.errors);
    assert!(r.clean() && r.copied == 2);
    let k = compare::run(&c, &st, &all, true, None, &Prog::default()).unwrap();
    for d in &k.diffs {
        println!("{:?} | {} | {} | {}", d.what, d.path, d.source, d.target);
    }
    assert!(k.ok());
    let absent = Config { source: "192.0.2.1".into(), ..c };
    let l = connect::check(&absent, &State::default());
    println!("{l:?}");
    assert!(!l[0].ok && l[0].text.contains("introuvable"));
}

/// Deux disques réunis : copie, droits du dossier commun.
#[cfg(unix)]
fn two_disks_in_one_folder(base: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let (a, b) = (base.join("deux/a"), base.join("deux/b"));
    for (f, t) in [("E/Data/RH/un.txt", "un"), ("E/Commun/e.txt", "de E"), ("F/Data/Plans/deux.txt", "deux"), ("F/Commun/f.txt", "de F")] {
        std::fs::create_dir_all(a.join(f).parent().unwrap()).unwrap();
        std::fs::write(a.join(f), t).unwrap();
    }
    std::fs::set_permissions(a.join("F/Data"), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(a.join("E/Data"), std::fs::Permissions::from_mode(0o750)).unwrap();
    std::fs::create_dir_all(b.join("E")).unwrap();
    let mut c = Config { test_roots: Some((a, b.clone())), ..cfg(vec![vm("E", ""), vm("F", "")]) };
    c.set_entry("E:\\LIS3");
    let shares = [share("RH", "E:\\Data\\RH"), share("Plans", "F:\\Data\\Plans"), share("Commun", "E:\\Commun"), share("Commun2", "F:\\Commun")];
    let mut st = State::default();
    assert!(pass::run(&c, &mut st, &shares, Kind::Test, &Prog::default()).unwrap_err().contains("même endroit"));
    assert!(!b.join("E/LIS3").exists());
    separate(&mut c, &st, &shares);
    let r = pass::run(&c, &mut st, &shares, Kind::Complete, &Prog::default()).unwrap();
    assert_eq!(r.copied, 4, "{r:?}");
    // Essai 6 : un sous-dossier par disque. À l'ouverture, le rangement change et le reste est gardé.
    let mut old = c.clone();
    old.volumes = vec![vm("E", "E:\\LIS3\\E"), vm("F", "E:\\LIS3\\F")];
    let mut s6 = State { stage: Stage::Test, inventory: Some(Default::default()), ..Default::default() };
    assert!(upgrade(&mut old, &mut s6).unwrap() && !upgrade(&mut old, &mut s6).unwrap());
    assert_eq!((old.map("F:\\Plans").unwrap().as_str(), s6.stage, s6.inventory.unwrap().stale), ("E:\\LIS3\\Plans", Stage::Inventaire, true));
    let read = |p: &str| std::fs::read_to_string(b.join("E/LIS3").join(p)).unwrap();
    assert_eq!((read("Data/RH/un.txt"), read("Data/Plans/deux.txt"), read("Commun/e.txt"), read("Commun-F/f.txt")), ("un".into(), "deux".into(), "de E".into(), "de F".into()));
    // Le dossier commun a les droits du premier disque, et les garde d'une passe à l'autre.
    let mode = || std::fs::metadata(b.join("E/LIS3/Data")).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(), 0o750);
    let r = pass::run(&c, &mut st, &shares, Kind::Complete, &Prog::default()).unwrap();
    assert_eq!((r.copied, r.fixed, mode()), (0, 0, 0o750));
}
