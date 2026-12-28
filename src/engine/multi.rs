//! Plusieurs copies en même temps (version 1.7) : plusieurs destinations pour une tâche,
//! et file d'attente exécutée en parallèle.
//!
//! Chaque copie garde son propre moteur, sa vérification, son journal et son rapport ;
//! ce module ne fait que les lancer, les ordonner (deux copies qui écrivent sur le même
//! disque ne tournent pas en même temps) et additionner leurs compteurs pour l'interface.
use super::{copy::run_task, Progress, RunSummary, Slot, TaskSpec};
use std::collections::HashSet;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Motifs d'exclusion réellement appliqués : ceux de la tâche, plus ceux de ses listes enregistrées.
pub fn resolved(spec: &TaskSpec) -> TaskSpec {
    let mut t = spec.clone();
    if !t.exclude_lists.is_empty() {
        for p in crate::settings::exclusion_patterns(&t.exclude_lists) {
            if !t.excludes.iter().any(|e| e.eq_ignore_ascii_case(&p)) {
                t.excludes.push(p);
            }
        }
    }
    t
}

/// Une tâche par destination (la tâche elle-même s'il n'y en a qu'une).
pub fn split(spec: &TaskSpec) -> Vec<TaskSpec> {
    let mut first = spec.clone();
    first.more_dests.clear();
    let mut out = vec![first.clone()];
    for d in &spec.more_dests {
        let mut t = first.clone();
        t.dest = d.dest.clone();
        t.remote = d.remote.clone();
        t.pre_note = String::new(); // l'effacement d'une clé USB ne concerne que la première destination
        out.push(t);
    }
    out
}

/// Disque (ou serveur) d'un chemin, pour ne pas faire travailler deux copies sur le même support.
pub fn disk_key(p: &Path, remote: &str) -> String {
    if !remote.is_empty() {
        return format!("serveur:{}", remote.to_lowercase());
    }
    let mut parts = vec![];
    for c in p.components() {
        match c {
            Component::Prefix(x) => {
                // C: ou \\serveur\partage
                return x.as_os_str().to_string_lossy().to_lowercase().trim_start_matches(r"\\?\").trim_start_matches(r"UNC\").to_string();
            }
            Component::RootDir => continue,
            Component::Normal(n) => {
                parts.push(n.to_string_lossy().to_lowercase());
                if parts.len() == 2 {
                    break;
                }
            }
            _ => {}
        }
    }
    format!("/{}", parts.join("/"))
}

/// Supports sur lesquels une copie écrit.
fn write_keys(t: &TaskSpec) -> HashSet<String> {
    let mut k = HashSet::new();
    k.insert(disk_key(&t.dest, &t.remote));
    if t.pack.is_some() {
        // La compression occupe déjà tout le processeur : une archive à la fois.
        k.insert("archive".into());
    }
    k
}

/// Supports qu'une copie lit ou écrit (file d'attente en parallèle : pas deux copies sur le même disque).
pub fn all_keys(t: &TaskSpec) -> HashSet<String> {
    let mut k = write_keys(t);
    for s in &t.sources {
        k.insert(disk_key(s, ""));
    }
    k
}

/// Exécute une tâche avec toutes ses destinations : en parallèle, une copie par destination.
/// Le premier résumé est celui de la destination principale.
pub fn run_all(spec: &TaskSpec, progress: Arc<Progress>, data_dir: &Path, archive_dir: &Path) -> io::Result<Vec<RunSummary>> {
    let spec = resolved(spec);
    if spec.more_dests.is_empty() {
        return run_task(&spec, progress, data_dir, archive_dir).map(|s| vec![s]);
    }
    // Un seul cliché (et une seule demande de droits) pour toutes les destinations.
    let mut spec = spec;
    spec.vss = Some(super::vss::Session::of(&spec));
    let tasks = split(&spec);
    let keys: Vec<HashSet<String>> = tasks.iter().map(write_keys).collect();
    let res = run_parallel(tasks, keys, progress, data_dir, archive_dir, &|_| {}, &|_, _| {});
    let mut out = vec![];
    for r in res {
        out.push(r?);
    }
    Ok(out)
}

/// Lance des tâches en même temps, en respectant leurs supports : une tâche ne démarre que si
/// aucun de ses supports n'est déjà utilisé par une tâche en cours. Les compteurs de toutes les
/// copies sont additionnés dans `progress` ; pause, arrêt et effacement s'appliquent à toutes.
#[allow(clippy::too_many_arguments)]
pub fn run_parallel(
    tasks: Vec<TaskSpec>,
    keys: Vec<HashSet<String>>,
    progress: Arc<Progress>,
    data_dir: &Path,
    archive_dir: &Path,
    on_start: &(dyn Fn(usize) + Sync),
    on_done: &(dyn Fn(usize, &io::Result<RunSummary>) + Sync),
) -> Vec<io::Result<RunSummary>> {
    let n = tasks.len();
    let children: Vec<Arc<Progress>> = (0..n).map(|_| Progress::new()).collect();
    let results: Mutex<Vec<Option<io::Result<RunSummary>>>> = Mutex::new((0..n).map(|_| None).collect());
    let state = Mutex::new((vec![false; n], HashSet::<String>::new())); // (démarrée, supports occupés)
    let done = std::sync::atomic::AtomicUsize::new(0);
    let (data_dir, archive_dir): (PathBuf, PathBuf) = (data_dir.into(), archive_dir.into());
    progress.scanning.store(true, Ordering::Relaxed);
    std::thread::scope(|scope| {
        for _ in 0..n {
            scope.spawn(|| loop {
                // Prendre la première tâche dont les supports sont libres.
                let pick = {
                    let mut st = state.lock().unwrap();
                    if st.0.iter().all(|x| *x) {
                        return;
                    }
                    let mut pick = None;
                    for i in 0..n {
                        if !st.0[i] && keys[i].is_disjoint(&st.1) {
                            pick = Some(i);
                            break;
                        }
                    }
                    if let Some(i) = pick {
                        st.0[i] = true;
                        for k in &keys[i] {
                            st.1.insert(k.clone());
                        }
                    }
                    pick
                };
                let Some(i) = pick else {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                };
                let r = if progress.cancelled() {
                    Err(io::Error::new(io::ErrorKind::Interrupted, "arrêtée avant de commencer"))
                } else {
                    on_start(i);
                    run_task(&tasks[i], children[i].clone(), &data_dir, &archive_dir)
                };
                children[i].finished.store(true, Ordering::Relaxed);
                on_done(i, &r);
                results.lock().unwrap()[i] = Some(r);
                {
                    let mut st = state.lock().unwrap();
                    for k in &keys[i] {
                        st.1.remove(k);
                    }
                }
                done.fetch_add(1, Ordering::Relaxed);
            });
        }
        // Synchronisation des compteurs avec l'interface.
        loop {
            let finished = done.load(Ordering::Relaxed) == n;
            sync(&progress, &children);
            if finished {
                break;
            }
            std::thread::sleep(Duration::from_millis(120));
        }
    });
    progress.scanning.store(false, Ordering::Relaxed);
    progress.finished.store(true, Ordering::Relaxed);
    results.into_inner().unwrap().into_iter().map(|r| r.unwrap_or_else(|| Err(io::Error::other("copie non exécutée")))).collect()
}

fn sync(parent: &Progress, children: &[Arc<Progress>]) {
    let (pause, cancel, rollback) = (parent.pause.load(Ordering::Relaxed), parent.cancel.load(Ordering::Relaxed), parent.rollback.load(Ordering::Relaxed));
    let mut sums = [0u64; 7];
    let mut scanning = false;
    let mut slots: Vec<Slot> = vec![];
    for (i, c) in children.iter().enumerate() {
        c.pause.store(pause, Ordering::Relaxed);
        c.rollback.store(rollback, Ordering::Relaxed);
        if cancel {
            c.cancel.store(true, Ordering::Relaxed);
        }
        for (k, v) in [&c.total_files, &c.total_bytes, &c.done_files, &c.copied_bytes, &c.verified_bytes, &c.skipped_files, &c.errors].iter().enumerate() {
            sums[k] += v.load(Ordering::Relaxed);
        }
        let running = !c.finished.load(Ordering::Relaxed);
        scanning |= running && c.scanning.load(Ordering::Relaxed);
        if running {
            if let Ok(s) = c.slots.lock() {
                for sl in s.iter() {
                    slots.push(Slot { file: if sl.file.is_empty() { String::new() } else { format!("[{}] {}", i + 1, sl.file) }, step: sl.step.clone(), pct: sl.pct });
                }
            }
        }
        if let Ok(mut m) = c.messages.lock() {
            for x in m.drain(..) {
                parent.log(format!("[{}] {x}", i + 1));
            }
        }
    }
    for (k, v) in [&parent.total_files, &parent.total_bytes, &parent.done_files, &parent.copied_bytes, &parent.verified_bytes, &parent.skipped_files, &parent.errors].iter().enumerate() {
        v.store(sums[k], Ordering::Relaxed);
    }
    parent.scanning.store(scanning, Ordering::Relaxed);
    if let Ok(mut s) = parent.slots.lock() {
        *s = slots;
    }
}
