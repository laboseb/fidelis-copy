//! Tests de la version 1.7 : plusieurs destinations, listes d'exclusion, copies en parallèle.
use super::multi::*;
use super::*;
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fidelis-multi-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn tree(root: &Path) {
    std::fs::create_dir_all(root.join("docs/sous")).unwrap();
    std::fs::write(root.join("docs/a.txt"), "alpha").unwrap();
    std::fs::write(root.join("docs/sous/b.txt"), "beta é").unwrap();
    std::fs::write(root.join("docs/brouillon.tmp"), "exclu par la liste Temporaires").unwrap();
    std::fs::write(root.join("docs/garder.old"), "exclu par motif de tâche").unwrap();
    let big: Vec<u8> = (0..3 * 1024 * 1024u32).map(|i| (i.wrapping_mul(2654435761) >> 11) as u8).collect();
    std::fs::write(root.join("docs/gros.bin"), &big).unwrap();
}

fn base(src: &Path, dst: &Path) -> TaskSpec {
    TaskSpec {
        name: "Multi".into(),
        sources: vec![src.to_path_buf()],
        dest: dst.to_path_buf(),
        mode: Mode::All,
        algo: HashAlgo::Sha256,
        excludes: vec!["*.old".into()],
        exclude_lists: vec!["Temporaires".into()],
        ..Default::default()
    }
}

#[test]
fn resolved_merges_lists_and_task_patterns() {
    let t = resolved(&base(Path::new("/x"), Path::new("/y")));
    assert!(t.excludes.iter().any(|e| e == "*.old"));
    assert!(t.excludes.iter().any(|e| e == "*.tmp"));
    // Pas de doublon si le motif est déjà dans la tâche.
    let mut s = base(Path::new("/x"), Path::new("/y"));
    s.excludes.push("*.TMP".into());
    let t = resolved(&s);
    assert_eq!(t.excludes.iter().filter(|e| e.eq_ignore_ascii_case("*.tmp")).count(), 1);
}

/// Des copies de même nom lancées dans la même seconde gardent chacune leur journal.
#[test]
fn parallel_runs_never_share_a_run_dir() {
    let d = tmpdir("dossiers");
    let spec = base(Path::new("/x"), Path::new("/y"));
    let now = chrono::Local::now();
    let start = std::sync::Barrier::new(16);
    let ids: HashSet<String> = std::thread::scope(|s| {
        let v: Vec<_> = (0..16)
            .map(|_| {
                s.spawn(|| {
                    start.wait();
                    super::copy::new_run_dir(&spec, &now, &d).unwrap().0
                })
            })
            .collect();
        v.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(ids.len(), 16);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn split_gives_one_task_per_destination() {
    let mut s = base(Path::new("/src"), Path::new("/d1"));
    s.pre_note = "effacement".into();
    s.more_dests = vec![
        DestTarget { dest: "/d2".into(), remote: String::new() },
        DestTarget { dest: "/Atelier".into(), remote: "NAS".into() },
    ];
    let v = split(&s);
    assert_eq!(v.len(), 3);
    assert!(v.iter().all(|t| t.more_dests.is_empty()));
    assert_eq!(v[0].pre_note, "effacement");
    assert_eq!(v[1].dest, PathBuf::from("/d2"));
    assert!(v[1].pre_note.is_empty());
    assert_eq!(v[2].remote, "NAS");
}

#[test]
fn disk_keys() {
    assert_eq!(disk_key(Path::new("/srv/demo/a/b"), ""), "/srv/demo");
    assert_eq!(disk_key(Path::new("/x"), "NAS Synology"), "serveur:nas synology");
    assert_ne!(disk_key(Path::new("/srv/a/x"), ""), disk_key(Path::new("/srv/b/x"), ""));
    #[cfg(windows)]
    {
        assert_eq!(disk_key(Path::new(r"D:\Clients\X"), ""), "d:");
        assert_eq!(disk_key(Path::new(r"\\?\D:\Clients"), ""), "d:");
        assert_eq!(disk_key(Path::new(r"\\NAS\Partage\dossier"), ""), disk_key(Path::new(r"\\nas\partage\autre"), ""));
    }
}

#[test]
fn copy_to_three_destinations_all_verified() {
    let root = tmpdir("three");
    let src = root.join("src");
    tree(&src);
    let d: Vec<PathBuf> = (1..=3).map(|i| root.join(format!("dest{i}"))).collect();
    let mut s = base(&src, &d[0]);
    s.more_dests = d[1..].iter().map(|p| DestTarget { dest: p.clone(), remote: String::new() }).collect();
    let data = root.join("data");
    let arch = root.join("arch");
    let p = Progress::new();
    let res = run_all(&s, p.clone(), &data, &arch).unwrap();
    assert_eq!(res.len(), 3);
    for (i, r) in res.iter().enumerate() {
        assert_eq!(r.errors, 0, "destination {i}");
        assert_eq!(r.task.dest, d[i]);
        let base = d[i].join("src/docs");
        assert_eq!(std::fs::read_to_string(base.join("sous/b.txt")).unwrap(), "beta é");
        assert_eq!(std::fs::metadata(base.join("gros.bin")).unwrap().len(), 3 * 1024 * 1024);
        assert!(!base.join("brouillon.tmp").exists(), "liste Temporaires non appliquée");
        assert!(!base.join("garder.old").exists(), "motif de tâche non appliqué");
    }
    // Les compteurs des trois copies sont additionnés pour l'interface.
    assert_eq!(p.errors.load(Ordering::Relaxed), 0);
    assert_eq!(p.total_files.load(Ordering::Relaxed), 3 * res[0].files_total);
    assert!(p.finished.load(Ordering::Relaxed));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn parallel_respects_shared_disk() {
    let root = tmpdir("keys");
    let src = root.join("src");
    tree(&src);
    let tasks: Vec<TaskSpec> = (0..3).map(|i| base(&src, &root.join(format!("q{i}")))).collect();
    // Les tâches 0 et 1 partagent un support : jamais en même temps. La 2 est libre.
    let keys: Vec<HashSet<String>> = vec![
        ["disque-a".to_string()].into(),
        ["disque-a".to_string()].into(),
        ["disque-b".to_string()].into(),
    ];
    let running = std::sync::Mutex::new(HashSet::<usize>::new());
    let overlap = AtomicUsize::new(0);
    let started = AtomicUsize::new(0);
    let res = run_parallel(
        tasks,
        keys,
        Progress::new(),
        &root.join("data"),
        &root.join("arch"),
        &|i| {
            started.fetch_add(1, Ordering::Relaxed);
            let mut r = running.lock().unwrap();
            if (i == 0 && r.contains(&1)) || (i == 1 && r.contains(&0)) {
                overlap.fetch_add(1, Ordering::Relaxed);
            }
            r.insert(i);
        },
        &|i, _| {
            running.lock().unwrap().remove(&i);
        },
    );
    assert_eq!(started.load(Ordering::Relaxed), 3);
    assert_eq!(overlap.load(Ordering::Relaxed), 0);
    assert!(res.iter().all(|r| r.as_ref().map(|s| s.errors == 0).unwrap_or(false)));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cancel_before_start_stops_remaining() {
    let root = tmpdir("cancel");
    let src = root.join("src");
    tree(&src);
    let tasks: Vec<TaskSpec> = (0..2).map(|i| base(&src, &root.join(format!("c{i}")))).collect();
    let p = Progress::new();
    p.cancel.store(true, Ordering::Relaxed);
    let res = run_parallel(tasks, vec![HashSet::new(), HashSet::new()], p, &root.join("data"), &root.join("arch"), &|_| {}, &|_, _| {});
    assert_eq!(res.len(), 2);
    assert!(res.iter().all(|r| r.is_err()));
    assert!(!root.join("c0").exists() && !root.join("c1").exists());
    let _ = std::fs::remove_dir_all(&root);
}
