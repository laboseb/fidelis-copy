//! Taille des sources, espace libre de la destination, clé USB (badge, effacement) et fenêtre « espace insuffisant ».
use super::{start_copy, unshown, App, AppWindow};
use fidelis_copy::engine::space::{self, human, VolumeInfo};
use fidelis_copy::engine::RunSummary;
use slint::ComponentHandle;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct SpaceState {
    src_key: String,
    dest_key: String,
    gen_src: Arc<AtomicU64>,
    gen_dest: Arc<AtomicU64>,
    /// Taille et nombre de fichiers des sources (None = calcul en cours).
    src_total: Option<(u64, u64)>,
    /// Taille et nombre de fichiers de chaque source (pour l'affichage et le tri par taille).
    pub src_each: std::collections::HashMap<PathBuf, (u64, u64)>,
    dest_vol: Option<VolumeInfo>,
    /// Lancement en attente de la réponse à la fenêtre « clé USB » : Some(forçage simulation).
    pending: Option<Option<bool>>,
    /// Racine de la clé proposée à l'effacement.
    usb_root: Option<PathBuf>,
    /// Résultats des calculs en arrière-plan, relevés par la minuterie (génération, valeur).
    src_res: Arc<Mutex<Option<(u64, Vec<(PathBuf, (u64, u64))>)>>>,
    dest_res: Arc<Mutex<Option<(u64, Option<VolumeInfo>, String)>>>,
}

/// Destination locale saisie (None pour un serveur distant ou un champ vide).
fn local_dest(ui: &AppWindow) -> Option<PathBuf> {
    let t = unshown(ui.get_dest().trim().trim_matches('"'));
    if t.is_empty() || fidelis_copy::remote::parse_display(&t).is_some() {
        None
    } else {
        Some(PathBuf::from(t))
    }
}

fn excludes(ui: &AppWindow) -> Vec<String> {
    ui.get_excludes().split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// Appelé par la minuterie de l'interface : relance les calculs quand les sources ou la destination changent.
pub fn poll(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let sources = app.borrow().sources.clone();
    let ex = excludes(ui);
    let src_key = format!("{:?}|{:?}", sources, ex);
    let dest = local_dest(ui);
    let dest_key = format!("{:?}", dest);
    let mut a = app.borrow_mut();
    if a.space.src_key != src_key {
        a.space.src_key = src_key;
        a.space.src_total = None;
        let g = a.space.gen_src.fetch_add(1, Ordering::SeqCst) + 1;
        let gen = a.space.gen_src.clone();
        if sources.is_empty() {
            a.space.src_total = Some((0, 0));
        } else {
            ui.set_src_size_text("Calcul de la taille…".into());
            ui.set_src_size_detail("".into());
            let out = a.space.src_res.clone();
            std::thread::spawn(move || {
                let each = space::measure_each(&sources, &ex, &|| gen.load(Ordering::SeqCst) != g);
                let r: Vec<(PathBuf, (u64, u64))> = sources.into_iter().zip(each).collect();
                if gen.load(Ordering::SeqCst) == g {
                    *out.lock().unwrap() = Some((g, r));
                }
            });
        }
    }
    if a.space.dest_key != dest_key {
        a.space.dest_key = dest_key;
        a.space.dest_vol = None;
        let g = a.space.gen_dest.fetch_add(1, Ordering::SeqCst) + 1;
        let gen = a.space.gen_dest.clone();
        if let Some(d) = dest {
            ui.set_dest_info("".into());
            ui.set_dest_info_for("".into());
            let out = a.space.dest_res.clone();
            // Un partage réseau injoignable peut bloquer plusieurs secondes : jamais sur le fil de l'interface.
            std::thread::spawn(move || {
                let v = space::volume_info(&d);
                let info = local_content(&d);
                if gen.load(Ordering::SeqCst) == g {
                    *out.lock().unwrap() = Some((g, v, info));
                }
            });
        } else if ui.get_dest_info_for() != ui.get_dest() {
            // Serveur distant : la mention vient du sélecteur « Serveur… », valable pour ce chemin seulement.
            ui.set_dest_info("".into());
        }
    }
    // Résultats arrivés depuis le dernier passage.
    let src = a.space.src_res.lock().unwrap().take();
    let mut sizes_arrived = false;
    if let Some((g, r)) = src {
        if g == a.space.gen_src.load(Ordering::SeqCst) {
            let total = r.iter().fold((0u64, 0u64), |t, (_, (b, f))| (t.0 + b, t.1 + f));
            a.space.src_total = Some(total);
            a.space.src_each = r.into_iter().collect();
            sizes_arrived = true;
        }
    }
    let dst = a.space.dest_res.lock().unwrap().take();
    if let Some((g, v, info)) = dst {
        if g == a.space.gen_dest.load(Ordering::SeqCst) {
            a.space.dest_vol = v;
            ui.set_dest_info(info.into());
        }
    }
    drop(a);
    if sizes_arrived {
        super::refresh_sources(ui, app);
    }
    show(ui, app);
}

/// Après une copie, la place libre a changé : relire le volume.
pub fn refresh_dest(app: &Rc<RefCell<App>>) {
    app.borrow_mut().space.dest_key.clear();
}

/// Met à jour le total des sources, le badge clé USB et la jauge d'espace libre.
fn show(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let a = app.borrow();
    match a.space.src_total {
        Some((b, f)) if f > 0 || b > 0 => {
            ui.set_src_size_text(format!("Total à copier : {}", human(b)).into());
            ui.set_src_size_detail(format!("{} octets · {} fichier{}", space::group(b), space::group(f), if f > 1 { "s" } else { "" }).into());
        }
        Some(_) => {
            ui.set_src_size_text("Total à copier : 0 octet".into());
            ui.set_src_size_detail("aucun fichier".into());
        }
        None => {}
    }
    match &a.space.dest_vol {
        Some(v) => {
            ui.set_dest_usb(if v.removable { v.badge().into() } else { "".into() });
            let need = a.space.src_total.map(|t| t.0).unwrap_or(0);
            let total = v.total.max(1) as f64;
            let used = v.total.saturating_sub(v.free);
            let ok = need + space::reserve(v.total) <= v.free;
            ui.set_dest_free_ok(ok);
            ui.set_dest_used_pct((used as f64 / total) as f32);
            ui.set_dest_need_pct((need as f64 / total) as f32);
            ui.set_dest_free_text(
                if ok {
                    format!("{} libres", human(v.free))
                } else {
                    format!("Il manque {}", human((need + space::reserve(v.total)).saturating_sub(v.free)))
                }
                .into(),
            );
            ui.set_dest_free_tip(
                format!(
                    "{} : {} libres sur {}.{}\nLe total des sources est un maximum : en Différentielle, seuls les fichiers nouveaux ou modifiés sont écrits. Le contrôle exact est fait au lancement.",
                    if v.letter.is_empty() { "Destination".to_string() } else { v.letter.clone() },
                    human(v.free),
                    human(v.total),
                    if need > 0 { format!(" Après copie de tout : {} libres.", human(v.free.saturating_sub(need))) } else { String::new() }
                )
                .into(),
            );
        }
        None => {
            ui.set_dest_usb("".into());
            ui.set_dest_free_text("".into());
        }
    }
}

/// Lancement : propose d'abord l'effacement si la destination est une clé USB (copie réelle seulement).
pub fn begin(ui: &AppWindow, app: &Rc<RefCell<App>>, force_dry: Option<bool>) {
    let dry = force_dry.unwrap_or_else(|| ui.get_dry_run());
    let dest = local_dest(ui);
    let vol = if dry { None } else { dest.as_ref().and_then(|d| space::volume_info(d)) };
    match vol {
        Some(v) if v.removable => open_usb(ui, app, &v, force_dry, false),
        _ => start_copy(ui, app, force_dry, None),
    }
}

fn open_usb(ui: &AppWindow, app: &Rc<RefCell<App>>, v: &VolumeInfo, force_dry: Option<bool>, erase: bool) {
    let sources = app.borrow().sources.clone();
    let allowed = !space::sources_on(&sources, &v.root);
    ui.set_usb_drive(if v.letter.is_empty() { "USB".into() } else { v.letter.clone().into() });
    ui.set_usb_label(if v.label.is_empty() { "Clé USB sans nom".into() } else { v.label.clone().into() });
    ui.set_usb_detail(format!("Clé USB amovible · {} utilisés sur {} · {} libres", human(v.total.saturating_sub(v.free)), human(v.total), human(v.free)).into());
    ui.set_usb_erase_allowed(allowed);
    ui.set_usb_erase(erase && allowed);
    ui.set_usb_input("".into());
    {
        let mut a = app.borrow_mut();
        a.space.pending = Some(force_dry);
        a.space.usb_root = Some(v.root.clone());
    }
    ui.set_usb_open(true);
}

/// Après une exécution : fenêtre « espace insuffisant » si le contrôle a échoué.
pub fn after_result(ui: &AppWindow, app: &Rc<RefCell<App>>, s: &RunSummary) {
    let Some(sp) = s.space.as_ref().filter(|sp| !sp.ok()) else { return };
    let free = sp.free.unwrap_or(0);
    ui.set_space_title(if s.task.dry_run { "SIMULATION : LA COPIE NE TIENDRAIT PAS".into() } else { "ESPACE INSUFFISANT SUR LA DESTINATION".into() });
    ui.set_space_need(human(sp.need).into());
    ui.set_space_free(human(free).into());
    ui.set_space_miss(human(sp.short).into());
    let mut text = if s.task.dry_run {
        format!("La copie réelle serait refusée : elle ne tiendrait pas sur {}. ", sp.target)
    } else {
        format!("La copie ne tiendrait pas sur {}. Rien n'a été écrit. ", sp.target)
    };
    text.push_str("Retirez des sources, choisissez une autre destination, ou libérez de la place. Une petite marge de sécurité est gardée libre.");
    // Clé USB : l'effacer libérerait-il assez de place ?
    let mut fix = false;
    if sp.removable && s.task.remote.is_empty() {
        if let Some(v) = space::volume_info(&s.task.dest) {
            let used = v.total.saturating_sub(v.free);
            if v.removable && !space::sources_on(&s.task.sources, &v.root) && v.free + used >= sp.need + space::reserve(v.total) {
                fix = true;
                text.push_str(&format!("\nLa clé contient {} de fichiers : l'effacer libérerait assez de place.", human(used)));
                app.borrow_mut().space.usb_root = Some(v.root.clone());
            }
        }
    }
    ui.set_space_text(text.into());
    ui.set_space_usb_fix(fix);
    ui.set_space_open(true);
}

pub fn install(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_usb_choice(move |choice| {
            let ui = w.unwrap();
            let (pending, root) = {
                let s = &a.borrow().space;
                (s.pending, s.usb_root.clone())
            };
            match choice {
                1 => {
                    ui.set_usb_open(false);
                    start_copy(&ui, &a, pending.unwrap_or(None), None);
                }
                2 => {
                    let Some(root) = root else { return };
                    // Double contrôle côté programme : phrase exacte et effacement autorisé.
                    let phrase = format!("EFFACER {}", ui.get_usb_drive());
                    if !ui.get_usb_erase_allowed() || ui.get_usb_input().trim() != phrase {
                        return;
                    }
                    ui.set_usb_open(false);
                    start_copy(&ui, &a, Some(false), Some(root));
                }
                _ => ui.set_usb_open(false),
            }
            let mut a = a.borrow_mut();
            a.space.pending = None;
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_space_choice(move |choice| {
            let ui = w.unwrap();
            ui.set_space_open(false);
            if choice == 2 {
                if let Some(d) = local_dest(&ui) {
                    if let Some(v) = space::volume_info(&d).filter(|v| v.removable) {
                        open_usb(&ui, &a, &v, Some(false), true);
                    }
                }
            }
        });
    }
}

/// Contenu déjà présent dans une destination locale (vide si le dossier est vide ou n'existe pas encore).
fn local_content(d: &std::path::Path) -> String {
    let Ok(rd) = std::fs::read_dir(fidelis_copy::engine::fsutil::long_path(d)) else { return String::new() };
    let (mut dirs, mut files, mut bytes, mut names, mut more) = (0usize, 0usize, 0u64, Vec::new(), false);
    for e in rd.flatten().take(5000) {
        let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            dirs += 1;
        } else {
            files += 1;
            bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
        }
        if names.len() < 3 {
            names.push(e.file_name().to_string_lossy().to_string());
        } else {
            more = true;
        }
    }
    names.sort_by_key(|n| n.to_lowercase());
    super::conns::content_info(dirs, files, bytes, &names, more)
}
