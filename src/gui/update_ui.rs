//! Mises à jour : recherche sur GitHub (option des Paramètres), bandeau « Nouvelle version »,
//! téléchargement contrôlé par SHA-256 puis lancement de l'installeur. Tout le réseau passe par des threads.
use crate::AppWindow;
use fidelis_copy::settings::{self, Policy};
use fidelis_copy::update::{self, Release};
use slint::ComponentHandle;
use std::sync::{Arc, Mutex};

/// Version installée (FIDELIS_DEMO_CURRENT sert seulement aux captures du manuel).
fn current() -> String {
    std::env::var("FIDELIS_DEMO_CURRENT").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string())
}

fn status(ui: &AppWindow, kind: i32, text: impl Into<slint::SharedString>) {
    ui.set_upd_status_kind(kind);
    ui.set_upd_status(text.into());
}

/// Lance une recherche. `manual` : l'utilisateur a cliqué « Vérifier maintenant » (on affiche aussi « à jour » et les erreurs).
fn check(ui: &AppWindow, found: &Arc<Mutex<Option<Release>>>, manual: bool) {
    if manual {
        status(ui, 0, "Recherche sur GitHub…");
    }
    let (w, found) = (ui.as_weak(), found.clone());
    std::thread::spawn(move || {
        let cur = current();
        let res = update::check(&cur);
        if res.is_ok() {
            let mut s = settings::load_user_settings();
            s.last_update_check = update::now();
            let _ = settings::save_settings(&s);
        }
        let _ = w.upgrade_in_event_loop(move |ui| match res {
            Ok(Some(r)) => {
                status(&ui, 3, format!("Version {} disponible (vous avez la {cur}).", r.version));
                ui.set_upd_version(r.version.clone().into());
                ui.set_upd_found(true);
                ui.set_upd_available(true);
                *found.lock().unwrap() = Some(r);
            }
            Ok(None) => status(&ui, 1, format!("✓ Vous avez la dernière version ({cur}).")),
            Err(e) => {
                if manual {
                    status(&ui, 2, e);
                }
            }
        });
    });
}

pub fn install(ui: &AppWindow, policy: &Policy) {
    let found: Arc<Mutex<Option<Release>>> = Arc::new(Mutex::new(None));
    let user = settings::load_user_settings();
    ui.set_upd_lock(policy.disable_update_check);
    ui.set_upd_check(user.check_updates && !policy.disable_update_check);
    if policy.disable_update_check {
        status(ui, 0, "Recherche désactivée par une stratégie de groupe.");
    }

    let w = ui.as_weak();
    ui.on_upd_check_changed(move || {
        let ui = w.unwrap();
        let mut s = settings::load_user_settings();
        s.check_updates = ui.get_upd_check();
        let _ = settings::save_settings(&s);
    });
    let (w, f) = (ui.as_weak(), found.clone());
    ui.on_upd_check_now(move || check(&w.unwrap(), &f, true));
    let f = found.clone();
    ui.on_upd_notes(move || {
        if let Some(r) = f.lock().unwrap().as_ref() {
            fidelis_copy::shell::open_url(&r.page);
        }
    });
    let w = ui.as_weak();
    ui.on_upd_later(move || w.unwrap().set_upd_available(false));
    let (w, f) = (ui.as_weak(), found.clone());
    ui.on_upd_install(move || {
        let ui = w.unwrap();
        let Some(rel) = f.lock().unwrap().clone() else { return };
        if ui.get_upd_busy() {
            return;
        }
        ui.set_upd_busy(true);
        ui.set_upd_progress(0.0);
        status(&ui, 0, format!("Téléchargement de la version {}…", rel.version));
        let w = ui.as_weak();
        std::thread::spawn(move || {
            let dir = std::env::temp_dir().join("FidelisCopy-mise-a-jour");
            let last = Mutex::new(std::time::Instant::now());
            let wp = w.clone();
            let res = update::download(&rel, &dir, &|got, total| {
                let mut l = last.lock().unwrap();
                if l.elapsed().as_millis() >= 150 && total > 0 {
                    *l = std::time::Instant::now();
                    let p = got as f32 / total as f32;
                    let _ = wp.upgrade_in_event_loop(move |ui| ui.set_upd_progress(p));
                }
            });
            let _ = w.upgrade_in_event_loop(move |ui| {
                ui.set_upd_busy(false);
                match res.and_then(|p| update::run_installer(&p).map(|_| p)) {
                    Ok(_) => {
                        status(&ui, 1, "✓ Installeur vérifié (SHA-256) et lancé. Fidelis Copy se ferme pour la mise à jour.");
                        slint::Timer::single_shot(std::time::Duration::from_millis(1500), || {
                            let _ = slint::quit_event_loop();
                        });
                    }
                    Err(e) => {
                        status(&ui, 2, e.clone());
                        ui.set_toast(e.into());
                    }
                }
            });
        });
    });

    // Au démarrage : une fois par jour au plus.
    if ui.get_upd_check() && update::now().saturating_sub(user.last_update_check) >= 86_400 {
        check(ui, &found, false);
    }
}
