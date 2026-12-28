//! Version 1.7 : plusieurs destinations, listes d'exclusion et file d'attente.
use super::{shown, toast, unshown, App, AppWindow, DestRow, ExclRow, QueueRow};
use fidelis_copy::engine::{self, report, DestTarget, RunSummary, TaskSpec};
use fidelis_copy::settings::{self, ExclList};
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

// ───────────────────────── Destinations supplémentaires ─────────────────────────

/// Texte saisi ou choisi → destination (« distant://connexion/dossier » = serveur).
pub fn parse_dest(text: &str) -> DestTarget {
    let t = unshown(text.trim().trim_matches('"'));
    match fidelis_copy::remote::parse_display(&t) {
        Some((c, p)) => DestTarget { dest: PathBuf::from(p), remote: c },
        None => DestTarget { dest: PathBuf::from(t), remote: String::new() },
    }
}

pub fn refresh_dests(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let rows: Vec<DestRow> = app
        .borrow()
        .more_dests
        .iter()
        .map(|d| {
            if !d.remote.is_empty() {
                return DestRow { text: shown(&d.display()).into(), kind: 1, info: "serveur".into(), ok: true };
            }
            match engine::space::volume_info(&d.dest) {
                Some(v) => DestRow {
                    text: shown(&d.display()).into(),
                    kind: if v.removable { 2 } else { 0 },
                    info: format!("{}{} libres", if v.removable { format!("CLÉ USB {} · ", v.letter) } else { String::new() }, report::human_bytes(v.free)).into(),
                    ok: true,
                },
                None => DestRow { text: shown(&d.display()).into(), kind: 0, info: "introuvable".into(), ok: false },
            }
        })
        .collect();
    ui.set_more_dests(ModelRc::new(VecModel::from(rows)));
}

pub fn add_dest(ui: &AppWindow, app: &Rc<RefCell<App>>, d: DestTarget) {
    {
        let a = app.borrow();
        let main = parse_dest(&ui.get_dest());
        if d.dest.as_os_str().is_empty() {
            return;
        }
        if main == d || a.more_dests.contains(&d) {
            drop(a);
            toast(ui, app, "Cette destination est déjà dans la liste.");
            return;
        }
    }
    app.borrow_mut().more_dests.push(d);
    refresh_dests(ui, app);
}

pub fn install(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_add_dest_folder(move || {
            let a = a.clone();
            super::dialogs::pick_folder(&w.unwrap(), "Autre destination", None, move |ui, d| {
                add_dest(ui, &a, DestTarget { dest: d, remote: String::new() });
            });
        });
    }
    {
        let w = ui.as_weak();
        ui.on_add_dest_server(move || {
            let ui = w.unwrap();
            ui.set_pick_extra(true);
            ui.invoke_browse_remote();
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_extra_dest_picked(move |text| {
            let ui = w.unwrap();
            add_dest(&ui, &a, parse_dest(&text));
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_remove_dest(move |i| {
            let ui = w.unwrap();
            let mut b = a.borrow_mut();
            if (i as usize) < b.more_dests.len() {
                b.more_dests.remove(i as usize);
            }
            drop(b);
            refresh_dests(&ui, &a);
        });
    }

    // ── Listes d'exclusion ──
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_excl_toggle(move |i| {
            let ui = w.unwrap();
            let lists = a.borrow().settings.excl_lists.clone();
            let Some(l) = lists.get(i as usize) else { return };
            let mut b = a.borrow_mut();
            if let Some(p) = b.excl_on.iter().position(|x| x.eq_ignore_ascii_case(&l.name)) {
                b.excl_on.remove(p);
            } else {
                b.excl_on.push(l.name.clone());
            }
            drop(b);
            refresh_excl(&ui, &a);
        });
    }
    {
        let w = ui.as_weak();
        ui.on_excl_new(move || {
            let ui = w.unwrap();
            ui.set_excl_index(-1);
            ui.set_excl_name("".into());
            ui.set_excl_patterns("".into());
            ui.set_excl_error("".into());
            ui.set_excl_open(true);
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_excl_edit(move |i| {
            let ui = w.unwrap();
            let Some(l) = a.borrow().settings.excl_lists.get(i as usize).cloned() else { return };
            ui.set_excl_index(i);
            ui.set_excl_name(l.name.clone().into());
            ui.set_excl_patterns(l.patterns.join("\n").into());
            ui.set_excl_error("".into());
            ui.set_excl_open(true);
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_excl_save(move || {
            let ui = w.unwrap();
            let name = ui.get_excl_name().trim().to_string();
            let patterns: Vec<String> = ui.get_excl_patterns().split(['\n', ';']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            let idx = ui.get_excl_index();
            let mut s = a.borrow().settings.clone();
            let err = if name.is_empty() {
                Some("Donnez un nom à la liste.")
            } else if patterns.is_empty() {
                Some("Ajoutez au moins un motif.")
            } else if s.excl_lists.iter().enumerate().any(|(k, l)| k as i32 != idx && l.name.eq_ignore_ascii_case(&name)) {
                Some("Une autre liste porte déjà ce nom.")
            } else if idx >= 0 && s.excl_lists.get(idx as usize).is_some_and(|l| l.builtin && l.name != name) {
                Some("Les listes fournies avec Fidelis ne se renomment pas : créez plutôt une nouvelle liste.")
            } else {
                None
            };
            if let Some(e) = err {
                ui.set_excl_error(e.into());
                return;
            }
            if idx >= 0 {
                let old = s.excl_lists[idx as usize].name.clone();
                s.excl_lists[idx as usize].name = name.clone();
                s.excl_lists[idx as usize].patterns = patterns;
                // Les tâches et la copie en cours suivent le nouveau nom.
                let mut b = a.borrow_mut();
                for x in b.excl_on.iter_mut() {
                    if *x == old {
                        *x = name.clone();
                    }
                }
            } else {
                s.excl_lists.push(ExclList { name: name.clone(), patterns, builtin: false });
            }
            if let Err(e) = settings::save_settings(&s) {
                ui.set_excl_error(format!("Enregistrement impossible : {e}").into());
                return;
            }
            a.borrow_mut().settings = s;
            ui.set_excl_open(false);
            refresh_excl(&ui, &a);
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_excl_delete(move |i| {
            let ui = w.unwrap();
            let mut s = a.borrow().settings.clone();
            let Some(l) = s.excl_lists.get(i as usize).cloned() else { return };
            if l.builtin {
                return;
            }
            s.excl_lists.remove(i as usize);
            s.default_excl_lists.retain(|x| *x != l.name);
            if let Err(e) = settings::save_settings(&s) {
                toast(&ui, &a, &format!("Suppression impossible : {e}"));
                return;
            }
            let mut b = a.borrow_mut();
            b.settings = s;
            b.excl_on.retain(|x| *x != l.name);
            drop(b);
            refresh_excl(&ui, &a);
        });
    }

    // ── File d'attente ──
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_queue_add(move || {
            let ui = w.unwrap();
            if !ui.get_dry_run() && super::MODES[ui.get_mode().clamp(0, 3) as usize] == engine::Mode::Move {
                // Le déplacement supprime les originaux : même confirmation écrite que pour un lancement direct.
                a.borrow_mut().confirm_for_queue = true;
                super::ask_confirmation(&ui);
                return;
            }
            add_current_to_queue(&ui, &a);
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_queue_report(move |n| {
            let ui = w.unwrap();
            let run = a.borrow().queue.get(n as usize).and_then(|q| q.runs.first().cloned());
            ui.set_hist_filter(0);
            super::find_ui::clear(&ui, &a);
            ui.set_page(2);
            super::refresh_history(&ui, &a);
            let Some(run) = run else {
                toast(&ui, &a, "Cette copie n'a pas encore de rapport (elle n'a pas été exécutée).");
                return;
            };
            let idx = a.borrow().history.iter().position(|s| s.id == run);
            match idx {
                Some(i) => {
                    ui.set_hist_sel(i as i32);
                    ui.invoke_hist_select(i as i32);
                }
                None => toast(&ui, &a, "Le rapport de cette copie est introuvable dans l'Historique."),
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_queue_add_task(move |name| {
            let ui = w.unwrap();
            if let Some(t) = settings::find_task(&name) {
                if t.mode == engine::Mode::Move && !t.dry_run {
                    toast(&ui, &a, "Une tâche « Déplacer » s'ajoute depuis l'écran Nouvelle copie (bouton « + File »), avec la confirmation écrite.");
                    return;
                }
                push_queue(&ui, &a, t);
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_queue_start(move || {
            let ui = w.unwrap();
            if a.borrow().queue.iter().all(|q| q.state != 0) {
                toast(&ui, &a, "Aucune copie en attente dans la file.");
                return;
            }
            {
                let mut b = a.borrow_mut();
                b.queue_running = true;
                b.queue_stop_after = false;
            }
            ui.set_queue_running(true);
            ui.set_queue_status("".into());
            next(&ui, &a);
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_queue_stop(move || {
            let ui = w.unwrap();
            a.borrow_mut().queue_stop_after = true;
            ui.set_queue_status("La file s'arrêtera après la copie en cours.".into());
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_queue_clear_done(move || {
            let ui = w.unwrap();
            a.borrow_mut().queue.retain(|q| q.state == 0 || q.state == 1);
            save_queue(&a);
            refresh_queue(&ui, &a);
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_queue_move(move |i, d| {
            let ui = w.unwrap();
            let mut b = a.borrow_mut();
            let (i, j) = (i as usize, (i + d) as usize);
            if i < b.queue.len() && j < b.queue.len() && b.queue[i].state == 0 && b.queue[j].state == 0 {
                b.queue.swap(i, j);
            }
            drop(b);
            save_queue(&a);
            refresh_queue(&ui, &a);
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_queue_remove(move |i| {
            let ui = w.unwrap();
            let mut b = a.borrow_mut();
            if (i as usize) < b.queue.len() && b.queue[i as usize].state != 1 {
                b.queue.remove(i as usize);
            }
            drop(b);
            save_queue(&a);
            refresh_queue(&ui, &a);
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_queue_settings_changed(move || {
            let ui = w.unwrap();
            let mut s = a.borrow().settings.clone();
            s.queue_parallel = ui.get_queue_parallel().clamp(0, 1) as u8;
            s.queue_end = ui.get_queue_end().clamp(0, 2) as u8;
            let _ = settings::save_settings(&s);
            a.borrow_mut().settings = s;
        });
    }
    {
        let w = ui.as_weak();
        ui.on_cancel_shutdown(move || {
            let ui = w.unwrap();
            cancel_shutdown();
            ui.set_shutdown_pending(false);
            ui.set_queue_status("Arrêt du PC annulé.".into());
        });
    }

    // État de départ
    {
        let s = app.borrow().settings.clone();
        app.borrow_mut().excl_on = s.default_excl_lists.clone();
        ui.set_queue_parallel(s.queue_parallel as i32);
        ui.set_queue_end(s.queue_end as i32);
        let mut q = load_queue();
        // Une copie « en cours » à la fermeture n'a pas été terminée : elle repasse en attente.
        for x in q.iter_mut() {
            if x.state == 1 {
                x.state = 0;
                x.note.clear();
            }
        }
        app.borrow_mut().queue = q;
    }
    refresh_excl(ui, app);
    refresh_queue(ui, app);
}

pub fn refresh_excl(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let a = app.borrow();
    let rows: Vec<ExclRow> = a
        .settings
        .excl_lists
        .iter()
        .map(|l| ExclRow {
            name: l.name.clone().into(),
            patterns: l.patterns.join("  ·  ").into(),
            on: a.excl_on.iter().any(|x| x.eq_ignore_ascii_case(&l.name)),
            builtin: l.builtin,
        })
        .collect();
    ui.set_excl_lists(ModelRc::new(VecModel::from(rows)));
}

// ───────────────────────── File d'attente ─────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QueueItem {
    pub id: u64,
    pub spec: TaskSpec,
    /// 0 en attente, 1 en cours, 2 réussie, 3 erreurs, 4 arrêtée.
    pub state: u8,
    #[serde(default)]
    pub note: String,
    /// Identifiants des exécutions dans l'Historique (une par destination).
    #[serde(default)]
    pub runs: Vec<String>,
}

fn queue_file() -> PathBuf {
    settings::config_dir().join("file-attente.json")
}

fn load_queue() -> Vec<QueueItem> {
    std::fs::read(queue_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_queue(app: &Rc<RefCell<App>>) {
    let q = app.borrow().queue.clone();
    let p = queue_file();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(b) = serde_json::to_vec_pretty(&q) {
        let _ = std::fs::write(&p, b);
    }
}

pub fn add_current_to_queue(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let mut t = super::task_from_ui(ui, app);
    if t.name.is_empty() {
        t.name = format!("Copie du {}", chrono::Local::now().format("%d-%m-%Y %H:%M"));
    }
    push_queue(ui, app, t);
}

fn push_queue(ui: &AppWindow, app: &Rc<RefCell<App>>, t: TaskSpec) {
    if let Err(e) = super::check_task(&t) {
        toast(ui, app, &e);
        return;
    }
    let name = t.name.clone();
    {
        let mut b = app.borrow_mut();
        let id = b.queue.iter().map(|q| q.id).max().unwrap_or(0) + 1;
        b.queue.push(QueueItem { id, spec: t, state: 0, note: String::new(), runs: vec![] });
    }
    save_queue(app);
    refresh_queue(ui, app);
    let running = app.borrow().queue_running;
    toast(
        ui,
        app,
        &if running { format!("« {name} » ajoutée à la file : elle partira après les copies en cours.") } else { format!("« {name} » ajoutée à la file d'attente ({} en attente).", app.borrow().queue.iter().filter(|q| q.state == 0).count()) },
    );
}

pub fn refresh_queue(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let a = app.borrow();
    let live = a.queue_live.lock().unwrap().clone();
    let rows: Vec<QueueRow> = a
        .queue
        .iter()
        .map(|q| {
            let t = &q.spec;
            let mut dests = vec![shown(&t.dest_display())];
            dests.extend(t.more_dests.iter().map(|d| shown(&d.display())));
            let detail = format!(
                "{}{} · {} source(s) → {}",
                t.mode.label(),
                if t.dry_run { " (simulation)" } else { "" },
                t.sources.len(),
                dests.join("  +  ")
            );
            let st = match q.state {
                1 => match live.get(&q.id) {
                    Some((0, _, _)) => "ATTENTE DU DISQUE".to_string(),
                    Some((_, d, n)) if *n > 1 => format!("EN COURS · {d}/{n} destinations"),
                    _ => "EN COURS".to_string(),
                },
                2 => if q.note.is_empty() { "RÉUSSIE".into() } else { format!("RÉUSSIE · {}", q.note) },
                3 => if q.note.is_empty() { "ERREURS".into() } else { format!("ERREURS · {}", q.note) },
                4 => "ARRÊTÉE".into(),
                _ => "EN ATTENTE".into(),
            };
            let waiting = q.state == 1 && matches!(live.get(&q.id), Some((0, _, _)));
            QueueRow { name: q.spec.name.clone().into(), detail: detail.into(), state: if waiting { 5 } else { q.state as i32 }, state_text: st.into() }
        })
        .collect();
    ui.set_queue(ModelRc::new(VecModel::from(rows)));
}

/// Démarre la (ou les) copie(s) suivante(s) de la file, ou termine la file.
pub fn next(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    if !app.borrow().queue_running || app.borrow().progress.is_some() {
        return;
    }
    ui.set_run_title("".into());
    let stop = app.borrow().queue_stop_after;
    let pending: Vec<(u64, TaskSpec)> = app.borrow().queue.iter().filter(|q| q.state == 0).map(|q| (q.id, q.spec.clone())).collect();
    if pending.is_empty() || stop {
        finish(ui, app, stop && !pending.is_empty());
        return;
    }
    let parallel = app.borrow().settings.queue_parallel == 1;
    let mut batch: Vec<(u64, TaskSpec)> = if parallel { pending } else { pending.into_iter().take(1).collect() };
    for (_, t) in batch.iter_mut() {
        t.origin = "file".into();
    }
    {
        let mut b = app.borrow_mut();
        for q in b.queue.iter_mut() {
            if batch.iter().any(|(id, _)| *id == q.id) {
                q.state = 1;
            }
        }
    }
    save_queue(app);
    refresh_queue(ui, app);
    let total = app.borrow().queue.len();
    let pos = app.borrow().queue.iter().position(|q| q.id == batch[0].0).map(|p| p + 1).unwrap_or(1);
    if batch.len() == 1 {
        // Le formulaire montre la copie en cours.
        super::load_task_ui(ui, app, &batch[0].1);
        ui.set_queue_status(format!("File d'attente : copie {pos} sur {total} en cours.").into());
    } else {
        ui.set_queue_status(format!("File d'attente : {} copies en parallèle (une seule à la fois par disque).", batch.len()).into());
        ui.set_run_title(format!("{} copies en parallèle", batch.len()).into());
    }
    super::start_job(ui, app, batch);
}

/// Résultats d'une exécution lancée par la file : met à jour les copies, puis enchaîne.
pub fn after_run(ui: &AppWindow, app: &Rc<RefCell<App>>, done: &[(u64, Result<Vec<RunSummary>, String>)]) {
    {
        let mut b = app.borrow_mut();
        for (id, r) in done {
            if let Some(q) = b.queue.iter_mut().find(|q| q.id == *id) {
                match r {
                    Ok(v) => {
                        q.runs = v.iter().map(|s| s.id.clone()).collect();
                        let ok = v.iter().all(|s| s.success());
                        let cancelled = v.iter().any(|s| s.cancelled);
                        q.state = if cancelled { 4 } else if ok { 2 } else { 3 };
                        let files: u64 = v.iter().map(|s| s.files_ok).sum();
                        let same: u64 = v.iter().map(|s| s.files_same).sum();
                        let errors: u64 = v.iter().map(|s| s.errors).sum();
                        let sim = v.iter().all(|s| s.task.dry_run);
                        q.note = if errors > 0 {
                            format!("{errors} erreur(s)")
                        } else if sim {
                            "simulation : rien n'est copié".into()
                        } else if files == 0 && same > 0 {
                            "déjà à jour".into()
                        } else if same > 0 {
                            format!("{files} copié(s) · {same} déjà à jour")
                        } else {
                            format!("{files} fichier(s) copié(s)")
                        };
                    }
                    Err(e) => {
                        q.state = 3;
                        q.note = e.chars().take(80).collect();
                    }
                }
            }
        }
        // Arrêt d'urgence pendant la file : on n'enchaîne pas.
        if done.iter().any(|(_, r)| r.as_ref().map(|v| v.iter().any(|s| s.cancelled)).unwrap_or(false)) {
            b.queue_stop_after = true;
        }
    }
    save_queue(app);
    refresh_queue(ui, app);
    next(ui, app);
}

fn finish(ui: &AppWindow, app: &Rc<RefCell<App>>, stopped: bool) {
    let (ok, bad) = {
        let b = app.borrow();
        (b.queue.iter().filter(|q| q.state == 2).count(), b.queue.iter().filter(|q| q.state == 3 || q.state == 4).count())
    };
    {
        let mut b = app.borrow_mut();
        b.queue_running = false;
        b.queue_stop_after = false;
    }
    ui.set_queue_running(false);
    let mut msg = if stopped {
        "File arrêtée. Les copies restantes sont toujours en attente.".to_string()
    } else {
        format!("File terminée : {ok} copie(s) réussie(s){}.", if bad > 0 { format!(", {bad} avec erreurs ou arrêtée(s)") } else { String::new() })
    };
    if !stopped {
        match app.borrow().settings.queue_end {
            1 => {
                msg.push_str(" Mise en veille du PC…");
                sleep_pc();
            }
            2 => {
                if shutdown_pc() {
                    msg.push_str(" Le PC s'éteindra dans 60 secondes.");
                    ui.set_shutdown_pending(true);
                } else {
                    msg.push_str(" L'arrêt automatique du PC a échoué.");
                }
            }
            _ => {}
        }
    }
    ui.set_queue_status(msg.into());
}

#[cfg(windows)]
fn sleep_pc() {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("rundll32.exe").args(["powrprof.dll,SetSuspendState", "0,1,0"]).creation_flags(0x0800_0000).spawn();
}
#[cfg(not(windows))]
fn sleep_pc() {}

#[cfg(windows)]
fn shutdown_pc() -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("shutdown.exe")
        .args(["/s", "/t", "60", "/c", "Fidelis Copy : la file d'attente est terminée, le PC va s'éteindre. Ouvrez Fidelis Copy pour annuler."])
        .creation_flags(0x0800_0000)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}
#[cfg(not(windows))]
fn shutdown_pc() -> bool {
    // Hors Windows (tests) : rien n'est éteint.
    std::env::var("FIDELIS_FAKE_SHUTDOWN").is_ok()
}

#[cfg(windows)]
fn cancel_shutdown() {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("shutdown.exe").arg("/a").creation_flags(0x0800_0000).status();
}
#[cfg(not(windows))]
fn cancel_shutdown() {}

// ───────────────────────── Résultat de plusieurs copies ─────────────────────────

/// Résumé global de plusieurs copies (destinations ou file en parallèle), pour l'affichage.
pub fn combine(v: &[RunSummary]) -> RunSummary {
    let mut s = v[0].clone();
    if v.len() == 1 {
        return s;
    }
    s.files_total = v.iter().map(|x| x.files_total).sum();
    s.files_ok = v.iter().map(|x| x.files_ok).sum();
    s.files_same = v.iter().map(|x| x.files_same).sum();
    s.files_deleted = v.iter().map(|x| x.files_deleted).sum();
    s.errors = v.iter().map(|x| x.errors).sum();
    s.bytes = v.iter().map(|x| x.bytes).sum();
    s.rolled_back = v.iter().map(|x| x.rolled_back).sum();
    s.threads = v.iter().map(|x| x.threads).sum();
    s.cancelled = v.iter().any(|x| x.cancelled);
    s.seconds = v.iter().map(|x| x.seconds).fold(0.0, f64::max);
    if let Some(bad) = v.iter().find(|x| !x.space_ok()) {
        s.space = bad.space.clone();
    }
    s.estimate = None;
    s.mail_status = v.iter().map(|x| x.mail_status.clone()).filter(|m| !m.is_empty()).collect::<Vec<_>>().join(" · ");
    s
}

/// Une ligne par copie, sous le résultat.
pub fn detail_lines(v: &[RunSummary], by_task: bool) -> String {
    v.iter()
        .map(|x| {
            let who = if by_task { x.task.name.clone() } else { shown(&x.task.dest_display()) };
            let what = if !x.space_ok() {
                "place insuffisante".to_string()
            } else if x.cancelled {
                "arrêtée".to_string()
            } else if x.task.dry_run {
                x.estimate.as_ref().map(|e| format!("simulation, durée estimée {}", report::human_duration(e.seconds))).unwrap_or_else(|| "simulation".into())
            } else if x.errors > 0 {
                format!("{} erreur(s)", x.errors)
            } else {
                format!("{} fichier(s) {} · {}", x.files_ok, if x.task.verify { "vérifiés" } else { "copiés" }, report::human_duration(x.seconds))
            };
            format!("{} {}  :  {}", if x.success() { "✓" } else { "✗" }, who, what)
        })
        .collect::<Vec<_>>()
        .join("\n")
}
