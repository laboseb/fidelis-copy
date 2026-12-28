//! Fidelis Copy – application graphique.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod conns;
mod dialogs;
mod find_ui;
mod help;
mod mail_ui;
mod migration_ui;
mod multi_ui;
mod space_ui;
mod update_ui;

use fidelis_copy::engine::pack::{PackFormat, PackOptions};
use fidelis_copy::engine::{self, report, CpuLevel, HashAlgo, Mode, Progress, RunSummary, TaskSpec};

/// Résultat d'une exécution : une entrée par tâche (0 = formulaire, sinon numéro dans la file), avec un résumé par destination.
type JobResult = Vec<(u64, Result<Vec<RunSummary>, String>)>;
use fidelis_copy::settings::{self, Policy, Settings};
use fidelis_copy::{schedule, cli, shell};
use slint::{Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::io;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

slint::include_modules!();

pub(crate) const MODES: [Mode; 4] = [Mode::All, Mode::Differential, Mode::Mirror, Mode::Move];
const ALGOS: [HashAlgo; 3] = [HashAlgo::Sha256, HashAlgo::Sha512, HashAlgo::Blake3];
const CPUS: [CpuLevel; 3] = [CpuLevel::Discret, CpuLevel::Equilibre, CpuLevel::Maximal];

type Shared<T> = Arc<Mutex<Option<T>>>;

struct App {
    settings: Settings,
    policy: Policy,
    sources: Vec<PathBuf>,
    progress: Option<Arc<Progress>>,
    result: Shared<JobResult>,
    reverify_result: Shared<Result<(u64, u64, Vec<String>), String>>,
    last: Option<RunSummary>,
    samples: VecDeque<f64>,
    last_sample: (Instant, u64),
    started: Instant,
    /// Lignes affichées dans l'historique, après filtre et recherche.
    history: Vec<RunSummary>,
    history_all: Vec<RunSummary>,
    find: Vec<Vec<fidelis_copy::find::Criterion>>,
    toast_until: Option<Instant>,
    /// Pause en cours avant l'arrêt d'urgence (pour la rétablir si l'utilisateur reprend).
    was_paused: bool,
    cpu_key: String,
    /// Réglage email de la tâche en cours (avec l'autorisation hors domaine éventuelle).
    mail: fidelis_copy::mail::MailOptions,
    /// Mot de passe interne saisi pendant cette session (déverrouillage), jamais enregistré.
    internal_pw: String,
    /// Taille des sources, volume de destination, clé USB.
    space: space_ui::SpaceState,
    /// Destinations supplémentaires de la tâche en cours (version 1.7).
    more_dests: Vec<engine::DestTarget>,
    /// Listes d'exclusion cochées pour la tâche en cours.
    excl_on: Vec<String>,
    /// File d'attente.
    queue: Vec<multi_ui::QueueItem>,
    queue_running: bool,
    queue_stop_after: bool,
    /// File en parallèle : pour chaque copie de la file, (parties démarrées, parties terminées, parties).
    pub(crate) queue_live: Arc<Mutex<std::collections::HashMap<u64, (usize, usize, usize)>>>,
    pub(crate) queue_live_seen: String,
    /// La confirmation « Déplacer » en cours est demandée pour un ajout à la file.
    confirm_for_queue: bool,
}

fn idx<T: PartialEq + Copy>(arr: &[T], v: T) -> i32 {
    arr.iter().position(|x| *x == v).unwrap_or(0) as i32
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = fidelis_copy::engine::vss::helper_main(&args) {
        std::process::exit(code);
    }
    if let Some(first) = args.first() {
        let f = first.to_lowercase();
        if ["copy", "run", "list", "history", "verify", "help", "--help", "-h", "/?"].contains(&f.as_str()) {
            attach_console();
            std::process::exit(cli::main(args));
        }
    }
    if let Err(e) = gui(args) {
        eprintln!("{e}");
    }
}

#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
#[cfg(not(windows))]
fn attach_console() {}

fn gui(args: Vec<String>) -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;
    if let Some(r) = fidelis_copy::engine::pack::find_rar() {
        ui.set_arc_rar_ok(true);
        ui.set_arc_rar_path(r.display().to_string().into());
    }
    let settings = settings::load_settings();
    let policy = Policy::load();
    let app = Rc::new(RefCell::new(App {
        settings: settings.clone(),
        policy: policy.clone(),
        sources: vec![],
        progress: None,
        result: Arc::new(Mutex::new(None)),
        reverify_result: Arc::new(Mutex::new(None)),
        last: None,
        samples: VecDeque::new(),
        last_sample: (Instant::now(), 0),
        started: Instant::now(),
        history: vec![],
        history_all: vec![],
        find: vec![],
        toast_until: None,
        was_paused: false,
        cpu_key: String::new(),
        mail: Default::default(),
        internal_pw: String::new(),
        space: Default::default(),
        more_dests: vec![],
        excl_on: vec![],
        queue: vec![],
        queue_running: false,
        queue_stop_after: false,
        queue_live: Arc::new(Mutex::new(Default::default())),
        queue_live_seen: String::new(),
        confirm_for_queue: false,
    }));

    ui.set_version(env!("CARGO_PKG_VERSION").into());
    ui.set_portable(std::env::var_os("FIDELIS_HOME").is_none() && fidelis_copy::portable::portable_home().is_some());
    ui.set_dark(settings.dark_theme);
    ui.set_cpu_info(format!("Processeur : {} cœurs logiques", engine::fsutil::cpu_cores()).into());
    ui.set_archive_dir(settings.archive_dir.display().to_string().into());
    ui.set_help(ModelRc::new(VecModel::from(
        help::SECTIONS.iter().map(|(t, b)| HelpSection { title: (*t).into(), body: help::spaced(b).into() }).collect::<Vec<_>>(),
    )));
    apply_policy_ui(&ui, &policy);
    apply_settings_ui(&ui, &settings);
    refresh_tasks(&ui);
    conns::install(&ui, &app);
    mail_ui::install(&ui, &app);
    update_ui::install(&ui, &policy);
    space_ui::install(&ui, &app);
    multi_ui::install(&ui, &app);
    migration_ui::install(&ui);

    // Arguments venant de l'Explorateur : « paste <dossier> », « sendto <fichiers…> », « open <chemin> ».
    let mut autostart = false;
    match args.first().map(|s| s.to_lowercase()) {
        Some(c) if c == "paste" => {
            if let Some(dir) = args.get(1) {
                ui.set_dest(dir.trim_end_matches('"').into());
            }
            if let Some((files, cut)) = shell::clipboard_files() {
                app.borrow_mut().sources = files;
                if cut && !policy.disable_move {
                    ui.set_mode(idx(&MODES, Mode::Move));
                }
                ui.set_task_name(format!("Collage du {}", chrono::Local::now().format("%d/%m/%Y %H:%M")).into());
                autostart = true;
            } else {
                toast(&ui, &app, "Le presse-papiers ne contient pas de fichiers copiés depuis l'Explorateur.");
            }
        }
        Some(c) if c == "sendto" || c == "open" => {
            app.borrow_mut().sources = args[1..].iter().map(PathBuf::from).collect();
        }
        _ => {}
    }
    refresh_sources(&ui, &app);

    // ── Sources ──
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_add_files(move || {
            let a = a.clone();
            dialogs::pick_files(&w.unwrap(), "Fichiers à copier", move |ui, files| {
                add_sources(&a, files);
                refresh_sources(ui, &a);
            });
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_add_folder(move || {
            let a = a.clone();
            dialogs::pick_folders(&w.unwrap(), "Dossiers à copier", move |ui, dirs| {
                add_sources(&a, dirs);
                refresh_sources(ui, &a);
            });
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_paste_clipboard(move || {
            let ui = w.unwrap();
            match shell::clipboard_files() {
                Some((files, _)) => {
                    add_sources(&a, files);
                    refresh_sources(&ui, &a);
                }
                None => toast(&ui, &a, "Aucun fichier dans le presse-papiers : sélectionnez-les dans l'Explorateur puis Ctrl+C."),
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        {
            let (w, a) = (w.clone(), a.clone());
            ui.on_src_filter_changed(move || refresh_sources(&w.unwrap(), &a));
        }
        {
            let (w, a) = (ui.as_weak(), app.clone());
            ui.on_src_sort_changed(move || refresh_sources(&w.unwrap(), &a));
        }
        ui.on_remove_source(move |i| {
            let ui = w.unwrap();
            let mut app = a.borrow_mut();
            if (i as usize) < app.sources.len() {
                app.sources.remove(i as usize);
            }
            drop(app);
            refresh_sources(&ui, &a);
        });
    }
    {
        let w = ui.as_weak();
        ui.on_browse_dest(move || {
            let ui = w.unwrap();
            let typed = unshown(ui.get_dest().trim().trim_matches('"'));
            let set = |ui: &AppWindow, d: PathBuf| ui.set_dest(shown(&d.display().to_string()).into());
            if typed.is_empty() || typed.starts_with(fidelis_copy::remote::SCHEME) {
                dialogs::pick_folder(&ui, "Dossier de destination", None, set);
            } else if Path::new(&typed).is_dir() {
                // Partir du dossier déjà saisi.
                dialogs::pick_folder(&ui, "Dossier de destination", Some(PathBuf::from(&typed)), set);
            } else {
                ui.set_info_title("Destination introuvable".into());
                ui.set_info_text(format!("Le dossier « {typed} » n'existe pas ou n'est pas accessible (disque débranché, partage réseau indisponible, faute de frappe).\n\nL'explorateur va s'ouvrir sur le disque C: du PC pour choisir une autre destination.").into());
                ui.set_info_ok_text("Ouvrir sur C:".into());
                ui.set_info_open(true);
            }
        });
    }

    {
        let w = ui.as_weak();
        ui.on_info_ok(move || {
            dialogs::pick_folder(&w.unwrap(), "Dossier de destination", Some(PathBuf::from("C:\\")), |ui, d| ui.set_dest(shown(&d.display().to_string()).into()));
        });
    }

    // ── Copier Fidelis sur la clé USB ──
    {
        let drives: Rc<RefCell<Vec<fidelis_copy::engine::space::VolumeInfo>>> = Rc::new(RefCell::new(Vec::new()));
        let (w, d) = (ui.as_weak(), drives.clone());
        ui.on_copy_to_usb(move || {
            let ui = w.unwrap();
            let list = fidelis_copy::portable::removable_drives();
            let rows: Vec<slint::SharedString> = list
                .iter()
                .map(|v| format!("{}   ·   {} libres sur {}", v.badge(), report::human_bytes(v.free), report::human_bytes(v.total)).into())
                .collect();
            ui.set_appusb_drives(ModelRc::new(VecModel::from(rows)));
            if ui.get_appusb_sel() as usize >= list.len() {
                ui.set_appusb_sel(0);
            }
            ui.set_appusb_status(
                if list.is_empty() {
                    String::new()
                } else {
                    format!("Les fichiers seront copiés dans le dossier {} de la clé choisie, puis relus et vérifiés.", fidelis_copy::portable::DIR)
                }
                .into(),
            );
            ui.set_appusb_done(false);
            ui.set_appusb_busy(false);
            *d.borrow_mut() = list;
            ui.set_appusb_open(true);
        });
        let (w, d) = (ui.as_weak(), drives);
        ui.on_appusb_go(move |i| {
            let ui = w.unwrap();
            let Some(v) = d.borrow().get(i as usize).cloned() else { return };
            ui.set_appusb_busy(true);
            ui.set_appusb_status(format!("Copie et vérification sur {} en cours…", v.badge()).into());
            let w = ui.as_weak();
            std::thread::spawn(move || {
                let res = fidelis_copy::portable::copy_app_to(&v.root);
                let _ = w.upgrade_in_event_loop(move |ui| {
                    ui.set_appusb_busy(false);
                    ui.set_appusb_done(true);
                    match res {
                        Ok((dest, files)) => {
                            ui.set_appusb_ok(true);
                            let mut t = format!("✓ Copie fidèle : {} fichier(s) copiés et vérifiés (SHA-256) dans {}\n", files.len(), dest.display());
                            for f in &files {
                                t.push_str(&format!("   {}  ·  {}  ·  {}…\n", f.name, report::human_bytes(f.size), &f.sha256[..16]));
                            }
                            t.push_str("Sur un autre PC, ouvrez la clé et lancez FidelisCopy\\fidelis.exe : vos réglages restent sur la clé.");
                            ui.set_appusb_status(t.into());
                        }
                        Err(e) => {
                            ui.set_appusb_ok(false);
                            ui.set_appusb_status(format!("✗ {e}").into());
                        }
                    }
                });
            });
        });
    }

    // ── Lancement ──
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_start(move || {
            let ui = w.unwrap();
            if !ask_confirmation(&ui) {
                space_ui::begin(&ui, &a, None);
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_confirm(move |choice| {
            let ui = w.unwrap();
            // Double contrôle côté programme : la phrase doit être exacte.
            if choice == 2 && !ui.get_confirm_phrase().is_empty() && ui.get_confirm_input().trim() != ui.get_confirm_phrase().as_str() {
                return;
            }
            ui.set_confirm_open(false);
            ui.set_confirm_input("".into());
            if std::mem::take(&mut a.borrow_mut().confirm_for_queue) {
                if choice == 2 {
                    multi_ui::add_current_to_queue(&ui, &a);
                }
                return;
            }
            match choice {
                1 => start_copy(&ui, &a, Some(true), None),
                2 => space_ui::begin(&ui, &a, Some(false)),
                _ => {}
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_pause_resume(move || {
            let ui = w.unwrap();
            if let Some(p) = &a.borrow().progress {
                let now = !p.pause.load(Ordering::Relaxed);
                p.pause.store(now, Ordering::Relaxed);
                ui.set_paused(now);
                ui.set_phase(if now { "En pause".into() } else { running_phase(&ui).into() });
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_emergency_stop(move || {
            let ui = w.unwrap();
            let mut app = a.borrow_mut();
            let Some(p) = app.progress.clone() else { return };
            // Fige immédiatement tous les threads (au bloc de 4 Mo près).
            app.was_paused = p.pause.swap(true, Ordering::Relaxed);
            let dry = ui.get_run_sim();
            if dry {
                p.cancel.store(true, Ordering::Relaxed);
                p.pause.store(false, Ordering::Relaxed);
                ui.set_phase("Arrêt de la simulation…".into());
                return;
            }
            ui.set_phase("Figé (arrêt d'urgence)".into());
            ui.set_stop_text(
                format!(
                    "La copie est figée. {} fichier(s) déjà traité(s).\n\n« Arrêter et conserver » garde les fichiers déjà copiés et vérifiés.\n« Arrêter et effacer la copie » supprime de la destination tous les fichiers et dossiers créés par cette copie. Les fichiers qui existaient déjà avant ne sont jamais effacés. Le journal garde la trace de tout.",
                    group(p.done_files.load(Ordering::Relaxed))
                )
                .into(),
            );
            ui.set_stop_open(true);
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_stop_choice(move |choice| {
            let ui = w.unwrap();
            ui.set_stop_open(false);
            let app = a.borrow();
            let Some(p) = &app.progress else { return };
            if choice == 0 {
                p.pause.store(app.was_paused, Ordering::Relaxed);
                ui.set_paused(app.was_paused);
                ui.set_phase(if app.was_paused { "En pause".into() } else { running_phase(&ui).into() });
                return;
            }
            p.rollback.store(choice == 2, Ordering::Relaxed);
            p.cancel.store(true, Ordering::Relaxed);
            p.pause.store(false, Ordering::Relaxed);
            ui.set_phase(if choice == 2 { "Arrêt et effacement de la copie…".into() } else { "Arrêt…".into() });
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_cancel(move || {
            if let Some(p) = &a.borrow().progress {
                p.cancel.store(true, Ordering::Relaxed);
                p.pause.store(false, Ordering::Relaxed);
                w.unwrap().set_phase("Annulation…".into());
            }
        });
    }

    // ── Tâches ──
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_new_task(move || {
            let ui = w.unwrap();
            a.borrow_mut().sources.clear();
            a.borrow_mut().more_dests.clear();
            let dl = a.borrow().settings.default_excl_lists.clone();
            a.borrow_mut().excl_on = dl;
            multi_ui::refresh_dests(&ui, &a);
            multi_ui::refresh_excl(&ui, &a);
            ui.set_src_filter("".into());
            ui.set_task_name("".into());
            ui.set_dest("".into());
            ui.set_has_result(false);
            let s = a.borrow().settings.clone();
            apply_settings_ui(&ui, &s);
            reset_progress(&ui);
            refresh_sources(&ui, &a);
            mail_ui::show_task(&ui, &a, &Default::default());
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_save_task(move || {
            let ui = w.unwrap();
            let t = task_from_ui(&ui, &a);
            if t.name.trim().is_empty() {
                toast(&ui, &a, "Donnez d'abord un nom à la tâche.");
                return;
            }
            match settings::save_task(&t) {
                Ok(()) => {
                    toast(&ui, &a, &format!("Tâche « {} » enregistrée.", t.name));
                    refresh_tasks(&ui);
                }
                Err(e) => toast(&ui, &a, &format!("Enregistrement impossible : {e}")),
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_load_task(move |name| {
            let ui = w.unwrap();
            if let Some(t) = settings::find_task(&name) {
                load_task_ui(&ui, &a, &t);
                ui.set_page(0);
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_run_task(move |name| {
            let ui = w.unwrap();
            if let Some(t) = settings::find_task(&name) {
                load_task_ui(&ui, &a, &t);
                ui.set_page(0);
                if !ask_confirmation(&ui) {
                    space_ui::begin(&ui, &a, None);
                }
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_delete_task(move |name| {
            let ui = w.unwrap();
            let _ = settings::delete_task(&name);
            // La planification Windows de cette tâche est retirée aussi : sinon elle échouerait chaque jour.
            let msg = match schedule::remove(&name) {
                Ok(true) => format!("Tâche « {name} » supprimée, ainsi que sa planification (retirée du Planificateur de tâches Windows)."),
                Ok(false) => format!("Tâche « {name} » supprimée."),
                Err(e) => format!("Tâche « {name} » supprimée, mais Windows a refusé de retirer sa planification : {e}"),
            };
            refresh_tasks(&ui);
            toast(&ui, &a, &msg);
        });
    }
    {
        let w = ui.as_weak();
        ui.on_refresh_tasks(move || refresh_tasks(&w.unwrap()));
    }
    {
        let w = ui.as_weak();
        ui.on_sched_edit(move |name| {
            let ui = w.unwrap();
            let st = schedule::status(&name);
            let s = match &st {
                schedule::Status::Active(s, _) | schedule::Status::Missing(s) => s.clone(),
                _ => schedule::Schedule { admin: settings::find_task(&name).is_some_and(|t| t.open_files), ..schedule::Schedule::new(&name) },
            };
            ui.set_sched_admin(s.admin);
            ui.set_sched_task(name.clone());
            ui.set_sched_enabled(s.enabled);
            ui.set_sched_freq(match s.freq {
                schedule::Freq::Daily => 0,
                schedule::Freq::Weekly => 1,
                schedule::Freq::Monthly => 2,
            });
            ui.set_sched_time(s.time.clone().into());
            ui.set_sched_dom(s.day_of_month.to_string().into());
            ui.set_sched_catchup(s.catch_up);
            let d = s.days;
            ui.set_sd0(d[0]);
            ui.set_sd1(d[1]);
            ui.set_sd2(d[2]);
            ui.set_sd3(d[3]);
            ui.set_sd4(d[4]);
            ui.set_sd5(d[5]);
            ui.set_sd6(d[6]);
            ui.set_sched_exists(!matches!(st, schedule::Status::None));
            ui.set_sched_in_windows(matches!(st, schedule::Status::Active(..) | schedule::Status::Orphan(_)));
            ui.set_sched_state_text(state_text(&st).into());
            ui.set_sched_error("".into());
            ui.set_sched_open(true);
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_sched_save(move || {
            let ui = w.unwrap();
            let s = schedule::Schedule {
                task: ui.get_sched_task().to_string(),
                freq: [schedule::Freq::Daily, schedule::Freq::Weekly, schedule::Freq::Monthly][ui.get_sched_freq().clamp(0, 2) as usize],
                time: normalize_time(&ui.get_sched_time()),
                days: [ui.get_sd0(), ui.get_sd1(), ui.get_sd2(), ui.get_sd3(), ui.get_sd4(), ui.get_sd5(), ui.get_sd6()],
                day_of_month: ui.get_sched_dom().trim().parse().unwrap_or(0),
                enabled: ui.get_sched_enabled(),
                catch_up: ui.get_sched_catchup(),
                admin: ui.get_sched_admin(),
            };
            match schedule::apply(&s) {
                Ok(_) => {
                    ui.set_sched_open(false);
                    refresh_tasks(&ui);
                    toast(&ui, &a, &format!("Planification de « {} » enregistrée et confirmée par le Planificateur de tâches Windows : {}.", s.task, s.describe()));
                }
                Err(e) => ui.set_sched_error(format!("Non enregistrée : {e}").into()),
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_sched_remove(move || {
            let ui = w.unwrap();
            let name = ui.get_sched_task().to_string();
            match schedule::remove(&name) {
                Ok(_) => {
                    ui.set_sched_open(false);
                    refresh_tasks(&ui);
                    toast(&ui, &a, &format!("Planification de « {name} » supprimée (retirée du Planificateur de tâches Windows). La tâche reste enregistrée."));
                }
                Err(e) => ui.set_sched_error(format!("Suppression refusée par Windows : {e}").into()),
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_sched_test(move || {
            let ui = w.unwrap();
            let name = ui.get_sched_task().to_string();
            match schedule::run_now(&name) {
                Ok(()) => {
                    ui.set_sched_open(false);
                    toast(&ui, &a, &format!("Windows lance « {name} » maintenant. Le résultat apparaîtra dans Historique & rapports dès la fin de la copie."));
                }
                Err(e) => ui.set_sched_error(format!("Test impossible : {e}").into()),
            }
        });
    }
    {
        let w = ui.as_weak();
        ui.on_sched_close(move || w.unwrap().set_sched_open(false));
    }
    ui.on_open_scheduler(shell::open_scheduler);

    // ── Résultats ──
    {
        let a = app.clone();
        ui.on_open_log(move || {
            if let Some(s) = &a.borrow().last {
                shell::open_path(&s.run_dir.join("journal.log"));
            }
        });
    }
    {
        let a = app.clone();
        ui.on_open_report(move || {
            if let Some(s) = &a.borrow().last {
                shell::open_path(&s.run_dir.join("rapport.html"));
            }
        });
    }
    {
        let a = app.clone();
        ui.on_open_archives(move || {
            let d = a.borrow().settings.archive_dir.clone();
            let _ = std::fs::create_dir_all(&d);
            shell::open_path(&d);
        });
    }

    // ── Historique ──
    {
        let (w, a) = (ui.as_weak(), app.clone());
        find_ui::wire(&ui, &app);
        ui.on_refresh_history(move || refresh_history(&w.unwrap(), &a));
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_hist_select(move |i| {
            let ui = w.unwrap();
            let app = a.borrow();
            if let Some(s) = app.history.get(i as usize) {
                let log = std::fs::read_to_string(s.run_dir.join("journal.log")).unwrap_or_default();
                let log = log.trim_start_matches('\u{feff}');
                set_lines(&ui, log.lines().map(|l| l.to_string()).collect());
                ui.set_hist_title(s.task.name.clone().into());
                ui.set_hist_verdict(verdict(s).into());
                ui.set_hist_ok(s.success());
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_hist_archive(move || {
            let ui = w.unwrap();
            let (dir, arch) = {
                let app = a.borrow();
                match app.history.get(ui.get_hist_sel() as usize) {
                    Some(s) => (s.run_dir.clone(), app.settings.archive_dir.clone()),
                    None => return,
                }
            };
            match report::archive_run(&dir, &arch) {
                Ok(z) => {
                    toast(&ui, &a, &format!("Archive créée : {}", z.display()));
                    refresh_history(&ui, &a);
                }
                Err(e) => toast(&ui, &a, &format!("Archivage impossible : {e}")),
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_hist_open_report(move || {
            let ui = w.unwrap();
            if let Some(s) = a.borrow().history.get(ui.get_hist_sel() as usize) {
                shell::open_path(&s.run_dir.join("rapport.html"));
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_hist_open_folder(move || {
            let ui = w.unwrap();
            if let Some(s) = a.borrow().history.get(ui.get_hist_sel() as usize) {
                shell::open_path(&s.run_dir);
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_hist_reverify(move || {
            let ui = w.unwrap();
            let dir = match a.borrow().history.get(ui.get_hist_sel() as usize) {
                Some(s) => s.run_dir.clone(),
                None => return,
            };
            let slot = a.borrow().reverify_result.clone();
            let p = Progress::new();
            std::thread::spawn(move || {
                let r = engine::copy::reverify(&dir, p).map_err(|e| e.to_string());
                *slot.lock().unwrap() = Some(r);
            });
            ui.set_hist_verdict("Revérification en cours…".into());
        });
    }

    // ── Paramètres ──
    {
        let w = ui.as_weak();
        ui.on_browse_archive(move || {
            dialogs::pick_folder(&w.unwrap(), "Dossier des archives", None, |ui, d| ui.set_archive_dir(d.display().to_string().into()));
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_save_defaults(move || {
            let ui = w.unwrap();
            let t = task_from_ui(&ui, &a);
            let mut app = a.borrow_mut();
            let s = &mut app.settings;
            s.mode = t.mode;
            s.algo = t.algo;
            s.cpu = t.cpu;
            s.threads = t.threads;
            s.verify = t.verify;
            s.flush = t.flush;
            s.copy_acl = t.copy_acl;
            s.open_files = t.open_files;
            s.archive = t.archive;
            s.excludes = t.excludes.clone();
            s.bandwidth_mbs = t.bandwidth_mbs;
            s.dark_theme = ui.get_dark();
            s.archive_dir = PathBuf::from(ui.get_archive_dir().to_string());
            let s = s.clone();
            let pol = app.policy.clone();
            drop(app);
            let mut s2 = s.clone();
            pol.apply(&mut s2);
            a.borrow_mut().settings = s2;
            match settings::save_settings(&s) {
                Ok(()) => toast(&ui, &a, "Valeurs par défaut enregistrées."),
                Err(e) => toast(&ui, &a, &format!("Enregistrement impossible : {e}")),
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_theme_changed(move || {
            let ui = w.unwrap();
            let mut app = a.borrow_mut();
            app.settings.dark_theme = ui.get_dark();
            let mut on_disk = settings::load_settings();
            on_disk.dark_theme = ui.get_dark();
            let _ = settings::save_settings(&on_disk);
        });
    }

    // ── Rafraîchissement périodique ──
    let timer = slint::Timer::default();
    {
        let (w, a) = (ui.as_weak(), app.clone());
        timer.start(slint::TimerMode::Repeated, Duration::from_millis(250), move || {
            if let Some(ui) = w.upgrade() {
                tick(&ui, &a);
            }
        });
    }

    #[cfg(windows)]
    let _selftest = std::env::var("FIDELIS_SELFTEST_DIALOGS").ok().map(|_| dialogs::selftest(&ui));
    if autostart {
        let (w, a) = (ui.as_weak(), app.clone());
        slint::Timer::single_shot(Duration::from_millis(300), move || {
            if let Some(ui) = w.upgrade() {
                space_ui::begin(&ui, &a, None);
            }
        });
    }
    ui.run()
}

pub(crate) fn toast(ui: &AppWindow, app: &Rc<RefCell<App>>, msg: &str) {
    ui.set_toast(msg.into());
    app.borrow_mut().toast_until = Some(Instant::now() + Duration::from_secs(7));
}

fn add_sources(app: &Rc<RefCell<App>>, v: Vec<PathBuf>) {
    let mut a = app.borrow_mut();
    for p in v {
        if !a.sources.contains(&p) {
            a.sources.push(p);
        }
    }
}

/// Réécriture d'affichage pour les captures du manuel (variable FIDELIS_DEMO_PATHS="avant=>après;…").
pub(crate) fn shown(s: &str) -> String {
    let mut out = s.to_string();
    if let Ok(map) = std::env::var("FIDELIS_DEMO_PATHS") {
        for pair in map.split(';') {
            if let Some((a, b)) = pair.split_once("=>") {
                if out.starts_with(a) {
                    out = format!("{}{}", b, &out[a.len()..]).replace('/', "\\");
                }
            }
        }
    }
    out
}

pub(crate) fn unshown(s: &str) -> String {
    if let Ok(map) = std::env::var("FIDELIS_DEMO_PATHS") {
        for pair in map.split(';') {
            if let Some((a, b)) = pair.split_once("=>") {
                let b = b.replace('/', "\\");
                if let Some(rest) = s.strip_prefix(&b) {
                    return format!("{}{}", a, rest.replace('\\', "/"));
                }
            }
        }
    }
    s.to_string()
}

fn shown_line(l: &str) -> String {
    let mut out = l.to_string();
    if let Ok(map) = std::env::var("FIDELIS_DEMO_PATHS") {
        for pair in map.split(';') {
            if let Some((a, b)) = pair.split_once("=>") {
                while let Some(i) = out.find(a) {
                    let end = out[i..].find("  ").map(|e| i + e).unwrap_or(out.len());
                    let seg = format!("{}{}", b, &out[i + a.len()..end]).replace('/', "\\");
                    out.replace_range(i..end, &seg);
                }
            }
        }
    }
    out
}

/// Calcule, pour chaque niveau de processeur, le nombre de copies simultanées sur cette machine
/// (selon les cœurs et le type des disques source et destination).
fn refresh_cpu_threads(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    if ui.get_running() {
        return;
    }
    let dest = unshown(ui.get_dest().trim().trim_matches('"'));
    let src = app.borrow().sources.first().cloned();
    let key = format!("{:?}|{}", src, dest);
    if app.borrow().cpu_key == key {
        return;
    }
    app.borrow_mut().cpu_key = key;
    let kind = |p: &std::path::Path| {
        if p.as_os_str().is_empty() {
            engine::fsutil::DriveKind::Unknown
        } else {
            engine::fsutil::drive_kind(p)
        }
    };
    let sk = src.as_deref().map(kind).unwrap_or(engine::fsutil::DriveKind::Unknown);
    let dk = kind(std::path::Path::new(&dest));
    let max = app.borrow().policy.max_threads.unwrap_or(0);
    let v: Vec<i32> = CPUS
        .iter()
        .map(|c| {
            let t = engine::fsutil::auto_threads(sk, dk, *c);
            (if max > 0 { t.min(max) } else { t }) as i32
        })
        .collect();
    ui.set_cpu_threads(ModelRc::new(VecModel::from(v)));
}

/// Ligne de la liste des sources : chemin, dossier ou fichier, et un détail lisible.
fn source_row(p: &PathBuf, size: Option<(u64, u64)>) -> SourceRow {
    let path = shown(&engine::fsutil::display(p));
    match std::fs::metadata(engine::fsutil::long_path(p)) {
        Ok(m) if m.is_dir() => SourceRow {
            path: path.into(),
            dir: true,
            detail: match size {
                Some((b, f)) => format!("DOSSIER · {} · {} fichier{}", report::human_bytes(b), group(f), if f > 1 { "s" } else { "" }),
                None => "DOSSIER · tout son contenu".into(),
            }
            .into(),
            idx: 0,
        },
        Ok(m) => SourceRow { path: path.into(), dir: false, detail: format!("FICHIER · {}", report::human_bytes(m.len())).into(), idx: 0 },
        Err(_) => SourceRow { path: path.into(), dir: false, detail: "INTROUVABLE".into(), idx: 0 },
    }
}

/// Liste des sources, filtrée par la recherche rapide (nom de fichier ou de dossier, sans casse).
/// Tri : 0 = ordre d'ajout, 1 = nom A→Z, 2 = nom Z→A, 3 = taille décroissante, 4 = taille croissante.
pub(crate) fn refresh_sources(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let filter = ui.get_src_filter().trim().to_lowercase();
    let sort = ui.get_src_sort();
    let (all, each) = {
        let a = app.borrow();
        (a.sources.clone(), a.space.src_each.clone())
    };
    let size_of = |p: &PathBuf| -> u64 {
        match each.get(p) {
            Some((b, _)) => *b,
            None => std::fs::metadata(engine::fsutil::long_path(p)).map(|m| if m.is_dir() { 0 } else { m.len() }).unwrap_or(0),
        }
    };
    let name_of = |p: &PathBuf| -> String {
        p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| engine::fsutil::display(p)).to_lowercase()
    };
    let mut items: Vec<(usize, &PathBuf)> = all
        .iter()
        .enumerate()
        .filter(|(_, p)| filter.is_empty() || engine::fsutil::display(p).to_lowercase().contains(&filter))
        .collect();
    match sort {
        1 => items.sort_by(|a, b| name_of(a.1).cmp(&name_of(b.1)).then(a.0.cmp(&b.0))),
        2 => items.sort_by(|a, b| name_of(b.1).cmp(&name_of(a.1)).then(a.0.cmp(&b.0))),
        3 => items.sort_by(|a, b| size_of(b.1).cmp(&size_of(a.1)).then(a.0.cmp(&b.0))),
        4 => items.sort_by(|a, b| size_of(a.1).cmp(&size_of(b.1)).then(a.0.cmp(&b.0))),
        _ => {}
    }
    let v: Vec<SourceRow> = items
        .into_iter()
        .map(|(i, p)| {
            let mut r = source_row(p, each.get(p).copied());
            r.idx = i as i32;
            r
        })
        .collect();
    ui.set_sources_total(all.len() as i32);
    ui.set_sources(ModelRc::new(VecModel::from(v)));
}

fn refresh_tasks(ui: &AppWindow) {
    let v: Vec<TaskRow> = settings::load_tasks()
        .iter()
        .map(|t| {
            let st = schedule::status(&t.name);
            let (state, text, sub, ok) = match &st {
                schedule::Status::None => (0, String::new(), String::new(), 0),
                schedule::Status::Active(s, w) => {
                    let ok = match w.last_ok {
                        Some(true) => 1,
                        Some(false) => 2,
                        None => 0,
                    };
                    let sub = format!("Dernière exécution : {} ({})", w.last_run, w.last_result);
                    if s.enabled {
                        (1, format!("⏰ {} · prochaine : {}", s.describe(), w.next_run), sub, ok)
                    } else {
                        (4, format!("⏸ Planification désactivée ({})", s.describe_base()), sub, ok)
                    }
                }
                schedule::Status::Missing(s) => (
                    2,
                    format!("⚠ {} : absente du Planificateur de tâches Windows. Cliquez sur « Réparer… » puis « Enregistrer ».", s.describe()),
                    String::new(),
                    0,
                ),
                schedule::Status::Orphan(w) => (
                    3,
                    format!("⏰ Planifiée par une version précédente · prochaine : {} · ouvrez « Planification… » pour la reprendre en main", w.next_run),
                    String::new(),
                    0,
                ),
            };
            TaskRow {
                name: t.name.clone().into(),
                detail: format!(
                    "{} · {} · {} source(s) → {}",
                    t.mode.label(),
                    t.algo.label(),
                    t.sources.len(),
                    shown(&engine::fsutil::display(&t.dest))
                )
                .into(),
                sched_state: state,
                sched_text: text.into(),
                sched_sub: sub.into(),
                sched_ok: ok,
            }
        })
        .collect();
    ui.set_tasks(ModelRc::new(VecModel::from(v)));
}

/// État lu dans le Planificateur de tâches Windows, en clair.
fn state_text(st: &schedule::Status) -> String {
    match st {
        schedule::Status::None => "Pas encore planifiée. Choisissez les réglages puis « Enregistrer ».".into(),
        schedule::Status::Active(s, w) => format!(
            "Enregistrée dans Windows ({}{}).\nProchaine exécution : {}\nDernière exécution : {} ({})",
            schedule::entry_name(&s.task),
            if s.enabled { "" } else { ", désactivée" },
            w.next_run,
            w.last_run,
            w.last_result
        ),
        schedule::Status::Missing(_) => "Absente de Windows : elle a été supprimée en dehors de Fidelis Copy. « Enregistrer » la rétablit.".into(),
        schedule::Status::Orphan(w) => format!(
            "Créée par une version précédente. Prochaine exécution : {}. « Enregistrer » la remplace par ces réglages.",
            w.next_run
        ),
    }
}

/// « 7:5 » → « 07:05 » ; une valeur invalide est laissée telle quelle (la validation la refusera).
fn normalize_time(t: &str) -> String {
    match schedule::parse_time(t) {
        Some((h, m)) => format!("{h:02}:{m:02}"),
        None => t.trim().to_string(),
    }
}

fn verdict(s: &RunSummary) -> String {
    if s.cancelled && s.rolled_back > 0 {
        "Arrêtée, copie effacée".into()
    } else if s.cancelled {
        "Arrêtée".into()
    } else if s.task.dry_run {
        "Simulation".into()
    } else if s.errors > 0 {
        format!("{} erreur(s)", s.errors)
    } else if s.task.verify {
        "Fidèle à 100 %".into()
    } else {
        "Copié (non vérifié)".into()
    }
}

pub(crate) fn refresh_history(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    app.borrow_mut().history_all = settings::history();
    show_history(ui, app);
}

/// Applique le filtre d'origine et la recherche à l'historique déjà lu.
fn show_history(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let f = ui.get_hist_filter();
    let quick = ui.get_find_quick();
    let a = app.borrow();
    let total = a.history_all.len();
    let h: Vec<RunSummary> = a
        .history_all
        .iter()
        .filter(|s| fidelis_copy::find::keep(&quick, &a.find, s))
        .filter(|s| match f {
            1 => s.task.origin.is_empty(),
            2 => s.task.origin == "file",
            3 => s.task.origin == "planifiee",
            _ => true,
        })
        .cloned()
        .collect();
    drop(a);
    ui.set_find_count(if h.len() == total { format!("{total} copie(s)") } else { format!("{} sur {total}", h.len()) }.into());
    let rows: Vec<HistRow> = h
        .iter()
        .map(|s| HistRow {
            name: s.task.name.clone().into(),
            date: s.started.clone().into(),
            files: group(s.files_ok + s.files_same).into(),
            volume: report::human_bytes(s.bytes).into(),
            duration: report::hms(s.seconds).into(),
            algo: s.task.algo.label().into(),
            result: format!("{}{}", verdict(s), if s.archive.is_some() { " · archivé" } else { "" }).into(),
            ok: s.success(),
            dest: shown(&s.task.dest_display()).into(),
            origin: match s.task.origin.as_str() {
                "file" => 1,
                "planifiee" => 2,
                "commande" => 3,
                _ => 0,
            },
        })
        .collect();
    ui.set_history(ModelRc::new(VecModel::from(rows)));
    app.borrow_mut().history = h;
    ui.set_hist_sel(-1);
    set_lines(ui, vec![]);
    ui.set_hist_title("".into());
    ui.set_hist_verdict("".into());
}

fn set_lines(ui: &AppWindow, lines: Vec<String>) {
    let v: Vec<LogLine> = lines
        .into_iter()
        .map(|l| {
            let body = l.get(11..).unwrap_or("");
            let kind = if body.starts_with("OK") || body.starts_with("DEPLACE") {
                1
            } else if body.starts_with("ERREUR") || l.starts_with("MODIFI") || l.starts_with("ILLISIBLE") {
                2
            } else if body.starts_with("SIMUL") || body.starts_with("SUPPR") || body.starts_with("ATTENTION") {
                3
            } else if body.starts_with("IDEM") || body.starts_with("LIEN") {
                4
            } else {
                0
            };
            LogLine { text: shown_line(&l).into(), kind }
        })
        .collect();
    ui.set_hist_lines(ModelRc::new(VecModel::from(v)));
}

fn apply_settings_ui(ui: &AppWindow, s: &Settings) {
    ui.set_mode(idx(&MODES, s.mode));
    ui.set_algo(idx(&ALGOS, s.algo));
    ui.set_cpu(idx(&CPUS, s.cpu));
    ui.set_threads_text(s.threads.to_string().into());
    ui.set_verify(s.verify);
    ui.set_acl(s.copy_acl);
    ui.set_open_files(s.open_files);
    ui.set_flush(s.flush);
    ui.set_archive(s.archive);
    ui.set_dry_run(false);
    ui.set_excludes(s.excludes.join("; ").into());
    ui.set_limit_text(s.bandwidth_mbs.to_string().into());
}

fn apply_policy_ui(ui: &AppWindow, p: &Policy) {
    ui.set_lock_algo(p.algo.is_some());
    ui.set_lock_verify(p.force_verify.is_some());
    ui.set_lock_cpu(p.cpu.is_some());
    ui.set_lock_archive(p.force_archive.is_some() || p.archive_dir.is_some());
    ui.set_lock_open_files(p.open_files.is_some());
    ui.set_no_mirror(p.disable_mirror);
    ui.set_no_move(p.disable_move);
    if p.any() {
        let mut parts = vec![];
        if let Some(a) = p.algo {
            parts.push(format!("empreinte {}", a.label()));
        }
        if let Some(v) = p.force_verify {
            parts.push(if v { "vérification obligatoire".into() } else { "vérification désactivée".into() });
        }
        if let Some(c) = p.cpu {
            parts.push(format!("processeur {}", c.label()));
        }
        if let Some(m) = p.max_threads {
            parts.push(format!("{m} threads maximum"));
        }
        if let Some(b) = p.bandwidth_mbs {
            parts.push(format!("débit limité à {b} Mo/s"));
        }
        if p.archive_dir.is_some() || p.force_archive.is_some() {
            parts.push("archivage imposé".into());
        }
        if p.disable_mirror {
            parts.push("mode Synchroniser désactivé".into());
        }
        if p.disable_move {
            parts.push("mode Déplacer désactivé".into());
        }
        if p.mail_host.is_some() {
            parts.push("serveur d'envoi d'email imposé".into());
        }
        if p.mail_recipients.is_some() || p.mail_when.is_some() {
            parts.push("envoi des rapports par email imposé".into());
        }
        if p.mail_domains.is_some() || p.mail_internal_sha256.is_some() {
            parts.push("sécurité des envois par email imposée".into());
        }
        if p.disable_update_check {
            parts.push("recherche des mises à jour désactivée".into());
        }
        if let Some(o) = p.open_files {
            parts.push(if o { "copie des fichiers ouverts imposée".into() } else { "copie des fichiers ouverts interdite".into() });
        }
        ui.set_policy_note(format!("Réglages imposés par votre administrateur : {}.", parts.join(", ")).into());
    }
}

pub(crate) fn load_task_ui(ui: &AppWindow, app: &Rc<RefCell<App>>, t: &TaskSpec) {
    ui.set_task_name(t.name.clone().into());
    ui.set_dest(shown(&t.dest_display()).into());
    ui.set_mode(idx(&MODES, t.mode));
    ui.set_algo(idx(&ALGOS, t.algo));
    ui.set_cpu(idx(&CPUS, t.cpu));
    ui.set_threads_text(t.threads.to_string().into());
    ui.set_verify(t.verify);
    ui.set_acl(t.copy_acl);
    ui.set_open_files(t.open_files);
    ui.set_flush(t.flush);
    ui.set_archive(t.archive);
    ui.set_dry_run(t.dry_run);
    ui.set_excludes(t.excludes.join("; ").into());
    ui.set_limit_text(t.bandwidth_mbs.to_string().into());
    app.borrow_mut().sources = t.sources.clone();
    app.borrow_mut().more_dests = t.more_dests.clone();
    app.borrow_mut().excl_on = t.exclude_lists.clone();
    refresh_sources(ui, app);
    multi_ui::refresh_dests(ui, app);
    multi_ui::refresh_excl(ui, app);
    mail_ui::show_task(ui, app, &t.mail);
    pack_to_ui(ui, &t.pack);
}

pub(crate) fn task_from_ui(ui: &AppWindow, app: &Rc<RefCell<App>>) -> TaskSpec {
    let a = app.borrow();
    let dest_text = unshown(ui.get_dest().trim().trim_matches('"'));
    // « distant://NAS bureau/Sauvegardes » : destination sur un serveur distant.
    let (remote, dest) = match fidelis_copy::remote::parse_display(&dest_text) {
        Some((c, p)) => (c, PathBuf::from(p)),
        None => (String::new(), PathBuf::from(dest_text)),
    };
    TaskSpec {
        name: ui.get_task_name().trim().to_string(),
        sources: a.sources.clone(),
        dest,
        remote,
        mode: MODES[ui.get_mode().clamp(0, 3) as usize],
        algo: ALGOS[ui.get_algo().clamp(0, 2) as usize],
        threads: ui.get_threads_text().trim().parse().unwrap_or(0),
        verify: ui.get_verify(),
        preserve_times: true,
        preserve_attrs: true,
        copy_acl: ui.get_acl(),
        open_files: ui.get_open_files(),
        vss: None,
        flush: ui.get_flush(),
        dry_run: ui.get_dry_run(),
        bandwidth_mbs: ui.get_limit_text().trim().parse().unwrap_or(0),
        excludes: ui.get_excludes().split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        retries: a.settings.retries,
        archive: ui.get_archive(),
        cpu: CPUS[ui.get_cpu().clamp(0, 2) as usize],
        max_threads: 0,
        mail: {
            drop(a);
            mail_ui::current(ui, app)
        },
        pre_note: String::new(),
        pack: pack_from_ui(ui),
        more_dests: app.borrow().more_dests.clone(),
        origin: String::new(),
        exclude_lists: {
            // Dans l'ordre des listes enregistrées, sans doublon.
            let a = app.borrow();
            a.settings.excl_lists.iter().filter(|l| a.excl_on.iter().any(|x| x.eq_ignore_ascii_case(&l.name))).map(|l| l.name.clone()).collect()
        },
    }
}

const PACK_SPLITS: [u64; 4] = [0, 650 * 1024 * 1024, 4_000_000_000, 25_000_000_000];

fn pack_from_ui(ui: &AppWindow) -> Option<PackOptions> {
    if !ui.get_arc_on() {
        return None;
    }
    Some(PackOptions {
        format: [PackFormat::Zip, PackFormat::SevenZ, PackFormat::Rar][ui.get_arc_format().clamp(0, 2) as usize],
        level: ui.get_arc_level().clamp(0, 2) as u8,
        name: ui.get_arc_name().trim().to_string(),
        password: ui.get_arc_pass().to_string(),
        split: PACK_SPLITS[ui.get_arc_split().clamp(0, 3) as usize],
    })
}

fn pack_to_ui(ui: &AppWindow, p: &Option<PackOptions>) {
    ui.set_arc_on(p.is_some());
    if let Some(p) = p {
        ui.set_arc_format(match p.format {
            PackFormat::Zip => 0,
            PackFormat::SevenZ => 1,
            PackFormat::Rar => 2,
        });
        ui.set_arc_level(p.level as i32);
        ui.set_arc_name(p.name.clone().into());
        ui.set_arc_pass("".into());
        ui.set_arc_split(PACK_SPLITS.iter().position(|s| *s == p.split).unwrap_or(0) as i32);
    }
}

/// Refuse une destination située à l'intérieur d'une source (copie sans fin).
pub(crate) fn check_task(t: &TaskSpec) -> Result<(), String> {
    if t.sources.is_empty() {
        return Err("Ajoutez au moins une source.".into());
    }
    if let Some(p) = &t.pack {
        if p.format == PackFormat::Rar && fidelis_copy::engine::pack::find_rar().is_none() {
            return Err("WinRAR n'est pas installé sur ce PC : choisissez le format ZIP ou 7z dans « Archive… ».".into());
        }
    }
    if t.dest.as_os_str().is_empty() {
        return Err("Choisissez un dossier de destination.".into());
    }
    if !t.more_dests.is_empty() && t.mode == Mode::Move {
        return Err("Le mode Déplacer n'accepte qu'une seule destination : retirez les autres, ou choisissez « Tout copier » ou « Différentielle ».".into());
    }
    let main = engine::DestTarget { dest: t.dest.clone(), remote: t.remote.clone() };
    for (i, d) in std::iter::once(&main).chain(t.more_dests.iter()).enumerate() {
        check_dest(t, d).map_err(|e| if t.more_dests.is_empty() { e } else { format!("Destination {} : {e}", i + 1) })?;
    }
    Ok(())
}

fn check_dest(t: &TaskSpec, d: &engine::DestTarget) -> Result<(), String> {
    if !d.remote.is_empty() {
        // Destination sur un serveur : la connexion doit exister.
        return match fidelis_copy::remote::find(&d.remote) {
            Some(_) => Ok(()),
            None => Err(format!("la connexion « {} » n'existe plus. Choisissez la destination avec « Serveur… ».", d.remote)),
        };
    }
    let norm = |p: &Path| engine::fsutil::display(&engine::fsutil::long_path(p)).to_lowercase().trim_end_matches('\\').trim_end_matches('/').to_string();
    let dn = norm(&d.dest);
    for s in &t.sources {
        let sn = norm(s);
        if s.is_dir() && (dn == sn || dn.starts_with(&format!("{sn}\\")) || dn.starts_with(&format!("{sn}/"))) {
            return Err(format!("la destination est à l'intérieur de la source {} : la copie ne finirait jamais.", engine::fsutil::display(s)));
        }
    }
    Ok(())
}

fn reset_progress(ui: &AppWindow) {
    ui.set_pct_copied(0.0);
    ui.set_pct_verified(0.0);
    ui.set_pct_text("0".into());
    ui.set_volume_text("".into());
    ui.set_speed_text("–".into());
    ui.set_eta_text("–".into());
    ui.set_elapsed_text("0:00:00".into());
    ui.set_files_text("0".into());
    ui.set_files_sub(" ".into());
    ui.set_errors(0);
    ui.set_speed_path("M 0 69 L 400 69".into());
    ui.set_phase("Prêt".into());
}

/// Lance la tâche du formulaire. `erase` : racine d'une clé USB à effacer entièrement juste avant (confirmation déjà donnée).
fn start_copy(ui: &AppWindow, app: &Rc<RefCell<App>>, force_dry: Option<bool>, erase: Option<PathBuf>) {
    if app.borrow().progress.is_some() {
        return;
    }
    let mut t = task_from_ui(ui, app);
    if let Some(d) = force_dry {
        t.dry_run = d;
    }
    if t.name.is_empty() {
        t.name = format!("Copie du {}", chrono::Local::now().format("%d-%m-%Y %H:%M"));
        ui.set_task_name(t.name.clone().into());
    }
    if let Err(e) = check_task(&t) {
        toast(ui, app, &e);
        return;
    }
    run_job(ui, app, vec![(0, t)], erase);
}

/// Lance des copies de la file d'attente (une, ou plusieurs en parallèle).
pub(crate) fn start_job(ui: &AppWindow, app: &Rc<RefCell<App>>, batch: Vec<(u64, TaskSpec)>) {
    run_job(ui, app, batch, None);
}

fn run_job(ui: &AppWindow, app: &Rc<RefCell<App>>, batch: Vec<(u64, TaskSpec)>, erase: Option<PathBuf>) {
    if app.borrow().progress.is_some() || batch.is_empty() {
        return;
    }
    let policy = app.borrow().policy.clone();
    let mut jobs = vec![];
    let mut refused: JobResult = vec![];
    for (id, mut t) in batch {
        match policy.apply_task(&mut t) {
            Ok(()) => jobs.push((id, t)),
            Err(e) => refused.push((id, Err(e))),
        }
    }
    if jobs.is_empty() {
        if refused.iter().all(|(id, _)| *id == 0) {
            if let Some((_, Err(e))) = refused.first() {
                toast(ui, app, e);
            }
        } else {
            multi_ui::after_run(ui, app, &refused);
        }
        return;
    }
    let p = Progress::new();
    let archive_dir = PathBuf::from(ui.get_archive_dir().to_string());
    let slot = app.borrow().result.clone();
    let p2 = p.clone();
    let live = app.borrow().queue_live.clone();
    live.lock().unwrap().clear();
    let dry = jobs.iter().all(|(_, t)| t.dry_run);
    ui.set_run_sim(dry);
    ui.set_run_verify(jobs.iter().any(|(_, t)| t.verify) && !dry);
    let erasing = erase.is_some();
    std::thread::spawn(move || {
        let mut jobs = jobs;
        if let Some(root) = erase.filter(|_| !jobs[0].1.dry_run) {
            let p3 = p2.clone();
            match engine::space::erase_removable(&root, &jobs[0].1.sources, &move |n| p3.done_files.store(n, Ordering::Relaxed)) {
                Ok((n, b)) => {
                    p2.done_files.store(0, Ordering::Relaxed);
                    jobs[0].1.pre_note = format!("EFFACEMENT de la clé USB {} avant la copie : {} fichier(s), {} libérés", engine::fsutil::display(&root), n, engine::space::human(b));
                }
                Err(e) => {
                    *slot.lock().unwrap() = Some(vec![(jobs[0].0, Err(format!("Effacement de la clé USB impossible : {e}. La copie n'a pas été lancée.")))]);
                    return;
                }
            }
        }
        let mail = |r: io::Result<Vec<RunSummary>>| -> Result<Vec<RunSummary>, String> {
            r.map(|mut v| {
                for s in v.iter_mut() {
                    fidelis_copy::mail::after_run(s);
                }
                v
            })
            .map_err(|e| e.to_string())
        };
        let mut out: JobResult = refused;
        if jobs.len() == 1 {
            let (id, t) = jobs.remove(0);
            out.push((id, mail(engine::run_all(&t, p2, &settings::data_dir(), &archive_dir))));
        } else {
            // File en parallèle : chaque destination de chaque tâche est une copie ; une seule copie à la fois par disque.
            let mut flat = vec![];
            let mut owner = vec![];
            for (k, (_, t)) in jobs.iter().enumerate() {
                for part in engine::multi::split(&engine::multi::resolved(t)) {
                    flat.push(part);
                    owner.push(k);
                }
            }
            let keys = flat.iter().map(engine::multi::all_keys).collect();
            {
                let mut l = live.lock().unwrap();
                for (k, (id, _)) in jobs.iter().enumerate() {
                    l.insert(*id, (0, 0, owner.iter().filter(|o| **o == k).count()));
                }
            }
            let ids: Vec<u64> = owner.iter().map(|k| jobs[*k].0).collect();
            let on_start = |i: usize| {
                if let Some(e) = live.lock().unwrap().get_mut(&ids[i]) {
                    e.0 += 1;
                }
            };
            let on_done = |i: usize, _: &io::Result<RunSummary>| {
                if let Some(e) = live.lock().unwrap().get_mut(&ids[i]) {
                    e.1 += 1;
                }
            };
            let res = engine::multi::run_parallel(flat, keys, p2, &settings::data_dir(), &archive_dir, &on_start, &on_done);
            let mut per: Vec<io::Result<Vec<RunSummary>>> = jobs.iter().map(|_| Ok(vec![])).collect();
            for (r, k) in res.into_iter().zip(owner) {
                match (r, &mut per[k]) {
                    (Ok(s), Ok(v)) => v.push(s),
                    (Err(e), slot) => *slot = Err(e),
                    _ => {}
                }
            }
            for ((id, _), r) in jobs.iter().zip(per) {
                out.push((*id, mail(r)));
            }
        }
        *slot.lock().unwrap() = Some(out);
    });
    {
        let mut a = app.borrow_mut();
        a.progress = Some(p);
        a.samples.clear();
        a.last_sample = (Instant::now(), 0);
        a.started = Instant::now();
    }
    reset_progress(ui);
    ui.set_has_result(false);
    ui.set_running(true);
    ui.set_paused(false);
    ui.set_phase(if erasing { "Effacement de la clé USB…".into() } else { "Analyse des sources…".into() });
    ui.set_log_path("".into());
}

fn fmt_eta(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "–".into();
    }
    let s = secs.round() as u64;
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min {:02}", s / 60, s % 60)
    } else {
        format!("{} h {:02}", s / 3600, (s % 3600) / 60)
    }
}

fn fmt_speed(bps: f64) -> String {
    if bps >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.2} Go/s", bps / 1073741824.0).replace('.', ",")
    } else {
        format!("{:.0} Mo/s", bps / 1048576.0)
    }
}

fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('\u{202f}');
        }
        out.push(c);
    }
    out
}

fn tick(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    refresh_cpu_threads(ui, app);
    // File en parallèle : état de chaque copie (en cours, ou en attente de son disque).
    let seen = {
        let a = app.borrow();
        let l = a.queue_live.lock().unwrap();
        if l.is_empty() { String::new() } else { format!("{:?}", l.iter().collect::<std::collections::BTreeMap<_, _>>()) }
    };
    if seen != app.borrow().queue_live_seen {
        app.borrow_mut().queue_live_seen = seen;
        multi_ui::refresh_queue(ui, app);
    }
    space_ui::poll(ui, app);
    if let Some(t) = app.borrow().toast_until {
        if Instant::now() > t {
            ui.set_toast("".into());
        }
    }
    // Revérification terminée ?
    let rv = app.borrow().reverify_result.lock().unwrap().take();
    if let Some(r) = rv {
        match r {
            Ok((ok, 0, _)) => {
                ui.set_hist_verdict(if ok == 0 { "Revérification : aucun fichier à revérifier dans cette exécution".to_string() } else { format!("Revérification : {} fichiers conformes", group(ok)) }.into());
                ui.set_hist_ok(true);
            }
            Ok((ok, bad, problems)) => {
                ui.set_hist_verdict(format!("Revérification : {} fichier(s) en écart, {} conformes", group(bad), group(ok)).into());
                ui.set_hist_ok(false);
                set_lines(ui, problems);
            }
            Err(e) => {
                ui.set_hist_verdict(format!("Revérification impossible : {e}").into());
                ui.set_hist_ok(false);
            }
        }
    }

    let Some(p) = app.borrow().progress.clone() else { return };
    let verify = ui.get_verify();
    let total = p.total_bytes.load(Ordering::Relaxed);
    let copied = p.copied_bytes.load(Ordering::Relaxed);
    let verified = if verify { p.verified_bytes.load(Ordering::Relaxed) } else { copied };
    let scanning = p.scanning.load(Ordering::Relaxed);
    let tot_files = p.total_files.load(Ordering::Relaxed);
    let done_files = p.done_files.load(Ordering::Relaxed);
    let work_total = (total as f64) * if verify { 2.0 } else { 1.0 };
    let work = copied as f64 + if verify { verified as f64 } else { 0.0 };
    let frac = if work_total > 0.0 { (work / work_total).min(1.0) } else { 0.0 };

    {
        let mut a = app.borrow_mut();
        let (t0, b0) = a.last_sample;
        let dt = t0.elapsed().as_secs_f64();
        if dt >= 1.0 {
            let speed = (copied.saturating_sub(b0)) as f64 / dt;
            a.samples.push_back(speed);
            if a.samples.len() > 60 {
                a.samples.pop_front();
            }
            a.last_sample = (Instant::now(), copied);
        }
    }
    let a = app.borrow();
    let recent: Vec<f64> = a.samples.iter().rev().take(5).copied().collect();
    let speed = if recent.is_empty() { 0.0 } else { recent.iter().sum::<f64>() / recent.len() as f64 };
    let elapsed = a.started.elapsed().as_secs_f64().max(0.001);
    let work_rate = work / elapsed;
    let eta = if work_rate > 0.0 { (work_total - work) / work_rate } else { f64::NAN };
    if !a.samples.is_empty() {
        let max = a.samples.iter().cloned().fold(1.0, f64::max);
        let n = a.samples.len();
        let mut path = String::new();
        for (i, v) in a.samples.iter().enumerate() {
            let x = if n == 1 { 400.0 } else { i as f64 * 400.0 / (n - 1) as f64 };
            let y = 66.0 - v / max * 58.0;
            path.push_str(&format!("{} {:.1} {:.1} ", if i == 0 { "M" } else { "L" }, x, y));
        }
        if n == 1 {
            path = format!("M 0 {0:.1} L 400 {0:.1}", 66.0 - 58.0);
        }
        ui.set_speed_path(path.into());
    }
    drop(a);

    ui.set_pct_copied(if total > 0 { copied as f32 / total as f32 } else { 0.0 });
    ui.set_pct_verified(if total > 0 { verified as f32 / total as f32 } else { 0.0 });
    ui.set_pct_text(format!("{}", (frac * 100.0).floor() as u32).into());
    ui.set_volume_text(format!("{} sur {}", report::human_bytes(copied), report::human_bytes(total)).into());
    ui.set_speed_text(if speed > 0.0 { fmt_speed(speed).into() } else { "–".into() });
    ui.set_eta_text(fmt_eta(eta).into());
    ui.set_elapsed_text(report::hms(elapsed).into());
    ui.set_files_text(group(done_files).into());
    ui.set_files_sub(format!("sur {}", group(tot_files)).into());
    ui.set_errors(p.errors.load(Ordering::Relaxed) as i32);
    if !p.pause.load(Ordering::Relaxed) && !p.cancelled() {
        ui.set_phase(if scanning { format!("Analyse… {} fichiers trouvés", group(tot_files)).into() } else { running_phase(&ui).into() });
    }
    let rows: Vec<ThreadRow> = p
        .slots
        .lock()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(i, s)| ThreadRow {
            id: format!("{:02}", i + 1).into(),
            file: if s.file.is_empty() { "—".into() } else { shorten(&shown(&s.file)).into() },
            step: if s.step.is_empty() { "libre".into() } else { s.step.clone().into() },
            pct: s.pct,
        })
        .take(10)
        .collect();
    let current = ui.get_thread_rows();
    if current.row_count() != rows.len() {
        ui.set_thread_rows(ModelRc::new(VecModel::from(rows)));
    } else if let Some(vm) = current.as_any().downcast_ref::<VecModel<ThreadRow>>() {
        for (i, r) in rows.into_iter().enumerate() {
            vm.set_row_data(i, r);
        }
    } else {
        ui.set_thread_rows(ModelRc::new(VecModel::from(rows)));
    }

    // Fin de tâche ?
    let res = app.borrow().result.lock().unwrap().take();
    if let Some(job) = res {
        // Plusieurs copies (destinations, ou file en parallèle) : un résumé global et une ligne par copie.
        let mut all: Vec<RunSummary> = vec![];
        let mut errs: Vec<String> = vec![];
        for (_, r) in &job {
            match r {
                Ok(v) => all.extend(v.iter().cloned()),
                Err(e) => errs.push(e.clone()),
            }
        }
        let by_task = job.len() > 1;
        let multi_lines = if all.len() > 1 || (by_task && !all.is_empty()) { Some(multi_ui::detail_lines(&all, by_task)) } else { None };
        let n_runs = all.len();
        let r: Result<RunSummary, String> = if all.is_empty() { Err(errs.join("\n")) } else { Ok(multi_ui::combine(&all)) };
        app.borrow_mut().progress = None;
        ui.set_stop_open(false);
        ui.set_running(false);
        ui.set_paused(false);
        ui.set_has_result(true);
        match r {
            Ok(s) => {
                ui.set_elapsed_text(report::hms(s.seconds).into());
                if !s.cancelled {
                    ui.set_pct_copied(1.0);
                    ui.set_pct_verified(if s.errors == 0 && ui.get_run_verify() { 1.0 } else { 0.0 });
                }
                ui.set_result_ok(s.success());
                ui.set_result_title(
                    if !s.space_ok() && !s.task.dry_run {
                        "Copie non lancée : place insuffisante"
                    } else if !s.space_ok() {
                        "Simulation : la copie ne tiendrait pas"
                    } else if s.cancelled && s.rolled_back > 0 {
                        "Copie arrêtée et effacée"
                    } else if s.cancelled {
                        "Copie arrêtée"
                    } else if s.task.dry_run {
                        "Simulation terminée"
                    } else if s.errors > 0 {
                        "Terminée avec erreurs"
                    } else if s.task.verify {
                        "Copie fidèle ✓"
                    } else {
                        "Copie terminée"
                    }
                    .into(),
                );
                let mut text = format!(
                    "{} fichiers copiés{}{} · {} identiques ignorés · {} supprimés · {} erreur(s)\n{} en {} · {:.0} Mo/s moyens · {} threads",
                    group(s.files_ok),
                    if s.task.verify { " et vérifiés" } else { "" },
                    if s.files_snapshot > 0 { format!(" (dont {} ouvert(s), depuis un cliché)", s.files_snapshot) } else { String::new() },
                    group(s.files_same),
                    s.files_deleted,
                    s.errors,
                    report::human_bytes(s.bytes),
                    report::human_duration(s.seconds),
                    s.speed_mbs(),
                    s.threads
                );
                if s.cancelled && s.rolled_back > 0 {
                    text = format!("Arrêt d'urgence : {} fichier(s) créés par cette copie ont été effacés de la destination. Les fichiers qui existaient déjà avant ont été conservés. Le journal détaille chaque fichier.", group(s.rolled_back));
                }
                ui.set_dur_sub("".into());
                ui.set_speed_sub("".into());
                if s.task.dry_run {
                    // En simulation, le débit d'analyse n'a pas de sens pour l'utilisateur :
                    // on affiche le débit moyen estimé de la vraie copie, cohérent avec la durée.
                    ui.set_speed_text("–".into());
                    ui.set_speed_sub("non estimé".into());
                    text = "Rien n'a été écrit (le fichier du test de vitesse a été supprimé). Ouvrez le journal pour voir ce qui serait copié, ignoré ou supprimé.".into();
                    if let Some(e) = &s.estimate {
                        ui.set_elapsed_text(e.short().into());
                        ui.set_dur_sub("durée estimée".into());
                        if e.seconds > 0.0 && e.bytes > 0 {
                            ui.set_speed_text(fmt_speed(e.bytes as f64 / e.seconds).into());
                            ui.set_speed_sub("débit moyen estimé".into());
                        }
                        text = format!(
                            "Durée estimée de la vraie copie : {} pour {} fichier(s), {}{}.\n{}\n{}",
                            report::human_duration(e.seconds),
                            group(e.files),
                            report::human_bytes(e.bytes),
                            if e.verify { ", vérification comprise" } else { "" },
                            e.detail(),
                            text
                        );
                    }
                }
                if let Some(sp) = &s.space {
                    if !sp.ok() {
                        text = format!(
                            "{} à écrire, {} libres : il manque {}.{}",
                            engine::space::human(sp.need),
                            engine::space::human(sp.free.unwrap_or(0)),
                            engine::space::human(sp.short),
                            if s.task.dry_run { " La copie réelle serait refusée." } else { " Rien n'a été écrit." }
                        );
                    } else if sp.free.is_none() && !s.task.remote.is_empty() {
                        text.push_str("\nEspace libre du serveur non vérifiable (le serveur ne l'indique pas).");
                    }
                }
                if let Some(z) = &s.archive {
                    text.push_str(&format!("\nArchive : {}", shown(&z.display().to_string())));
                }
                if !s.mail_status.is_empty() {
                    text.push_str(&format!("\n{}", s.mail_status));
                }
                if let Some(l) = &multi_lines {
                    text.push_str(&format!("\n{}", l));
                }
                for e in &errs {
                    text.push_str(&format!("\n✗ {e}"));
                }
                if n_runs > 1 {
                    ui.set_result_title(format!("{} · {} {}", ui.get_result_title(), n_runs, if by_task { "copies" } else { "destinations" }).into());
                    if !errs.is_empty() {
                        ui.set_result_ok(false);
                    }
                }
                ui.set_result_text(text.into());
                ui.set_phase(if s.cancelled { "Arrêté".into() } else if s.success() { "Terminé".into() } else { "Terminé avec erreurs".into() });
                ui.set_pct_text(if s.cancelled { ui.get_pct_text() } else { "100".into() });
                if !s.space_ok() && !s.task.dry_run {
                    // Rien n'a été écrit : la progression reste à zéro.
                    ui.set_pct_copied(0.0);
                    ui.set_pct_verified(0.0);
                    ui.set_pct_text("0".into());
                    ui.set_phase("Non lancée : place insuffisante".into());
                }
                ui.set_log_path(shown(&s.run_dir.join("journal.log").display().to_string()).into());
                space_ui::after_result(ui, app, &s);
                space_ui::refresh_dest(app);
                app.borrow_mut().last = Some(s);
            }
            Err(e) => {
                ui.set_result_ok(false);
                ui.set_result_title("Échec".into());
                ui.set_result_text(e.into());
                ui.set_phase("Échec".into());
            }
        }
        if job.iter().any(|(id, _)| *id != 0) {
            multi_ui::after_run(ui, app, &job);
        }
    }
}

fn shorten(s: &str) -> String {
    let n = s.chars().count();
    if n > 70 {
        let tail: String = s.chars().skip(n - 66).collect();
        format!("…{tail}")
    } else {
        s.to_string()
    }
}

fn running_phase(ui: &AppWindow) -> &'static str {
    if ui.get_run_sim() {
        "Simulation en cours : rien n'est copié"
    } else {
        "Copie et vérification en cours"
    }
}

/// Phrase à taper pour autoriser un déplacement réel.
const MOVE_PHRASE: &str = "OUI JE VEUX DEPLACER";

/// Ouvre la fenêtre de confirmation pour les modes à risque. Renvoie true si elle a été ouverte.
pub(crate) fn ask_confirmation(ui: &AppWindow) -> bool {
    if ui.get_dry_run() {
        return false;
    }
    match MODES[ui.get_mode().clamp(0, 3) as usize] {
        Mode::Mirror => {
            ui.set_confirm_phrase("".into());
            ui.set_confirm_text("La synchronisation supprime de la destination les fichiers qui n'existent plus dans la source. Voulez-vous d'abord lancer une simulation pour voir ce qui serait supprimé ?".into());
        }
        Mode::Move => {
            ui.set_confirm_phrase(MOVE_PHRASE.into());
            ui.set_confirm_text("Le mode Déplacer SUPPRIME les fichiers de la source une fois copiés et vérifiés. Les originaux ne seront plus à leur emplacement actuel.\nFaites d'abord une simulation si vous avez un doute.".into());
        }
        _ => return false,
    }
    ui.set_confirm_input("".into());
    ui.set_confirm_open(true);
    true
}
