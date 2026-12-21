//! Envoi du rapport par email : comptes d'envoi et sécurité (Paramètres), réglage de chaque tâche.
//! L'email d'essai part dans un thread : l'interface ne se fige jamais.
use crate::{AppWindow, ConnRow};
use fidelis_copy::mail::{self, Account, MailOptions, Security, When, PRESETS};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

/// Recharge les comptes (Paramètres et fenêtre de la tâche) et l'état de la sécurité.
pub fn refresh(ui: &AppWindow) {
    let list = mail::accounts();
    let rows: Vec<ConnRow> = list
        .iter()
        .map(|a| ConnRow {
            name: a.name.clone().into(),
            detail: format!("{}{}", a.describe(), if !a.user.is_empty() && !mail::has_password(a) { " · mot de passe à saisir" } else { "" }).into(),
            warn: a.security == Security::None || a.insecure_tls || (!a.user.is_empty() && !mail::has_password(a)),
        })
        .collect();
    ui.set_maccts(ModelRc::new(VecModel::from(rows)));
    let names: Vec<SharedString> = list.iter().map(|a| a.name.clone().into()).collect();
    ui.set_mail_accounts(ModelRc::new(VecModel::from(names)));
    ui.set_mail_policy_account(list.first().map(|a| a.is_policy()).unwrap_or(false));
    let pol = fidelis_copy::settings::Policy::load();
    ui.set_sec_policy_domains(pol.mail_domains.is_some());
    ui.set_sec_policy_pw(pol.mail_internal_sha256.is_some());
    ui.set_sec_default(mail::internal_is_default());
    if !ui.get_sec_unlocked() {
        ui.set_sec_domains(mail::allowed_domains().join("; ").into());
    }
    ui.set_lock_mail_when(pol.mail_when.is_some());
    ui.set_lock_mail_to(pol.mail_recipients.is_some());
}

/// Affiche le réglage email d'une tâche (chargement d'une tâche, nouvelle copie).
pub fn show_task(ui: &AppWindow, app: &Rc<RefCell<crate::App>>, o: &MailOptions) {
    let pol = fidelis_copy::settings::Policy::load();
    let mut o = o.clone();
    if let Some(w) = pol.mail_when {
        o.when = w;
    }
    if let Some(r) = &pol.mail_recipients {
        o.to = r.clone();
    }
    ui.set_mail_when(o.when.index());
    ui.set_mail_summary(o.summary().into());
    app.borrow_mut().mail = o;
}

/// Réglage email de la tâche en cours (avec le choix Jamais / Toujours / Si erreur de l'écran).
pub fn current(ui: &AppWindow, app: &Rc<RefCell<crate::App>>) -> MailOptions {
    let mut o = app.borrow().mail.clone();
    o.when = When::from_index(ui.get_mail_when());
    o
}

fn status(ui: &AppWindow, msg: &str, kind: i32) {
    ui.set_me_status(msg.into());
    ui.set_me_status_kind(kind);
}

fn open_editor(ui: &AppWindow, a: Option<&Account>) {
    let new = a.is_none();
    let a = a.cloned().unwrap_or(Account { preset: 0, host: PRESETS[0].host.into(), port: PRESETS[0].port, security: PRESETS[0].security, ..Default::default() });
    let p = a.preset.min(PRESETS.len() - 1);
    ui.set_me_original(if a.name.is_empty() { "".into() } else { a.name.clone().into() });
    ui.set_me_name(if new { PRESETS[0].label.into() } else { a.name.clone().into() });
    ui.set_me_preset(p as i32);
    ui.set_me_host(a.host.clone().into());
    ui.set_me_port(a.port.to_string().into());
    ui.set_me_sec(a.security.index());
    ui.set_me_user(a.user.clone().into());
    ui.set_me_pass("".into());
    ui.set_me_has_pass(!a.name.is_empty() && mail::has_password(&a));
    ui.set_me_from(a.from.clone().into());
    ui.set_me_insecure(a.insecure_tls);
    ui.set_me_test_to(mail::remembered_test_to(&a.name).unwrap_or_else(|| a.from_address()).into());
    ui.set_me_hint(if a.is_policy() { "Serveur d'envoi imposé par votre administrateur : seul le mot de passe se règle ici (s'il en faut un)." } else { PRESETS[p].hint }.into());
    ui.set_me_locked(a.is_policy());
    ui.set_me_busy(false);
    status(ui, "", 0);
    ui.set_me_open(true);
}

fn from_editor(ui: &AppWindow) -> Account {
    if ui.get_me_locked() {
        return mail::accounts().into_iter().next().unwrap_or_default();
    }
    Account {
        name: ui.get_me_name().trim().to_string(),
        preset: ui.get_me_preset().max(0) as usize,
        host: ui.get_me_host().trim().trim_start_matches("smtp://").trim_start_matches("smtps://").trim_end_matches('/').to_string(),
        port: ui.get_me_port().trim().parse().unwrap_or(0),
        security: Security::from_index(ui.get_me_sec()),
        user: ui.get_me_user().trim().to_string(),
        from: ui.get_me_from().trim().to_string(),
        insecure_tls: ui.get_me_insecure(),
    }
}

/// Mot de passe saisi, sinon celui déjà enregistré.
fn password_for(ui: &AppWindow) -> String {
    let typed = ui.get_me_pass().to_string();
    if !typed.is_empty() {
        return typed;
    }
    let original = ui.get_me_original().to_string();
    if original.is_empty() {
        return String::new();
    }
    let a = Account { name: original, ..Default::default() };
    fidelis_copy::remote::secrets::get(&a.secret_key()).unwrap_or_default()
}

fn refresh_outside(ui: &AppWindow, app: &Rc<RefCell<crate::App>>) {
    let to = ui.get_mail_to().to_string();
    let out = mail::outside(&to);
    ui.set_mail_outside(out.join(", ").into());
    let mut probe = app.borrow().mail.clone();
    probe.to = to;
    ui.set_mail_outside_ok(out.is_empty() || mail::check_recipients(&probe).is_ok());
}

pub fn install(ui: &AppWindow, app: &Rc<RefCell<crate::App>>) {
    refresh(ui);
    // ── Réglage de la tâche ──
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_mail_edit(move || {
            let ui = w.unwrap();
            refresh(&ui);
            let o = current(&ui, &a);
            let names = mail::accounts();
            let i = names.iter().position(|x| x.name.eq_ignore_ascii_case(&o.account)).unwrap_or(0);
            ui.set_mail_account(i as i32);
            ui.set_mail_to(o.to.clone().into());
            ui.set_mail_html(o.attach_html);
            ui.set_mail_zip(o.attach_zip);
            ui.set_mail_pw("".into());
            ui.set_mail_err("".into());
            refresh_outside(&ui, &a);
            ui.set_mail_open(true);
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_mail_to_edited(move || refresh_outside(&w.unwrap(), &a));
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_mail_when_changed(move || {
            let ui = w.unwrap();
            let o = current(&ui, &a);
            ui.set_mail_summary(o.summary().into());
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_mail_ok(move || {
            let ui = w.unwrap();
            let mut o = current(&ui, &a);
            let accts = mail::accounts();
            o.account = accts.get(ui.get_mail_account().max(0) as usize).map(|x| x.name.clone()).unwrap_or_default();
            o.to = ui.get_mail_to().trim().to_string();
            o.attach_html = ui.get_mail_html();
            o.attach_zip = ui.get_mail_zip();
            if o.when != When::Never {
                if let Err(e) = mail::parse_recipients(&o.to) {
                    ui.set_mail_err(e.into());
                    return;
                }
                if accts.is_empty() {
                    ui.set_mail_err("Créez d'abord un compte d'envoi dans Paramètres › Comptes d'envoi d'email.".into());
                    return;
                }
            }
            if !o.to.trim().is_empty() && mail::check_recipients(&o).is_err() {
                // Hors domaine : déjà déverrouillé dans Paramètres, ou mot de passe interne saisi ici.
                let pw = ui.get_mail_pw().to_string();
                let pw = if pw.is_empty() { a.borrow().internal_pw.clone() } else { pw };
                if let Err(e) = mail::authorize_external(&mut o, &pw) {
                    ui.set_mail_err(e.into());
                    return;
                }
            }
            ui.set_mail_summary(o.summary().into());
            a.borrow_mut().mail = o;
            ui.set_mail_open(false);
        });
    }
    // ── Comptes d'envoi ──
    {
        let w = ui.as_weak();
        ui.on_macct_new(move || open_editor(&w.unwrap(), None));
    }
    {
        let w = ui.as_weak();
        ui.on_macct_edit(move |name| {
            let ui = w.unwrap();
            if let Some(a) = mail::accounts().into_iter().find(|a| a.name == name.as_str()) {
                open_editor(&ui, Some(&a));
            }
        });
    }
    {
        let w = ui.as_weak();
        ui.on_macct_delete(move |name| {
            let ui = w.unwrap();
            let _ = mail::delete_account(&name);
            refresh(&ui);
        });
    }
    {
        let w = ui.as_weak();
        ui.on_macct_preset(move |i| {
            let ui = w.unwrap();
            let p = &PRESETS[(i.max(0) as usize).min(PRESETS.len() - 1)];
            ui.set_me_host(p.host.into());
            ui.set_me_port(p.port.to_string().into());
            ui.set_me_sec(p.security.index());
            ui.set_me_hint(p.hint.into());
            if ui.get_me_name().trim().is_empty() || PRESETS.iter().any(|x| x.label == ui.get_me_name().as_str()) {
                ui.set_me_name(p.label.into());
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_macct_test(move || {
            let ui = w.unwrap();
            let acct = from_editor(&ui);
            if acct.host.is_empty() {
                status(&ui, "Indiquez le serveur d'envoi (SMTP).", 2);
                return;
            }
            let pass = password_for(&ui);
            if !acct.user.is_empty() && pass.is_empty() {
                status(&ui, "Saisissez le mot de passe du compte.", 2);
                return;
            }
            let to = ui.get_me_test_to().to_string();
            mail::remember_test_to(acct.name.trim(), &to);
            let unlocked = ui.get_sec_unlocked() || !a.borrow().internal_pw.is_empty();
            ui.set_me_busy(true);
            let w2 = ui.as_weak();
            std::thread::spawn(move || {
                let r = mail::send_test(&acct, &pass, &to, unlocked);
                let _ = w2.upgrade_in_event_loop(move |ui| {
                    ui.set_me_busy(false);
                    match r {
                        Ok(m) => status(&ui, &m, 1),
                        Err(e) => status(&ui, &e, 2),
                    }
                });
            });
        });
    }
    {
        let w = ui.as_weak();
        ui.on_macct_save(move || {
            let ui = w.unwrap();
            let acct = from_editor(&ui);
            let typed = ui.get_me_pass().to_string();
            let original = ui.get_me_original().to_string();
            let pw = if typed.is_empty() && !original.is_empty() { None } else { Some(typed.as_str()) };
            match mail::save_account(&original, &acct, pw) {
                Ok(()) => {
                    mail::remember_test_to(acct.name.trim(), &ui.get_me_test_to());
                    ui.set_me_open(false);
                    refresh(&ui);
                }
                Err(e) => status(&ui, &e, 2),
            }
        });
    }
    // ── Sécurité des envois ──
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_sec_unlock(move || {
            let ui = w.unwrap();
            let pw = ui.get_sec_pw().to_string();
            if mail::check_internal(&pw) {
                a.borrow_mut().internal_pw = pw;
                ui.set_sec_pw("".into());
                ui.set_sec_unlocked(true);
                ui.set_sec_msg("Déverrouillé : vous pouvez modifier les domaines, le mot de passe interne, et autoriser des envois hors domaine.".into());
                ui.set_sec_msg_kind(1);
            } else {
                ui.set_sec_msg("Mot de passe interne incorrect.".into());
                ui.set_sec_msg_kind(2);
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_sec_lock(move || {
            let ui = w.unwrap();
            a.borrow_mut().internal_pw.clear();
            ui.set_sec_unlocked(false);
            ui.set_sec_new1("".into());
            ui.set_sec_new2("".into());
            ui.set_sec_msg("".into());
            refresh(&ui);
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_sec_save_domains(move || {
            let ui = w.unwrap();
            let pw = a.borrow().internal_pw.clone();
            match mail::set_domains(&pw, &ui.get_sec_domains()) {
                Ok(()) => {
                    let d = mail::allowed_domains();
                    ui.set_sec_domains(d.join("; ").into());
                    ui.set_sec_msg(if d.is_empty() { "Aucune restriction : les rapports peuvent partir vers toute adresse.".to_string() } else { format!("Domaines autorisés : {}.", d.join(", ")) }.into());
                    ui.set_sec_msg_kind(1);
                }
                Err(e) => {
                    ui.set_sec_msg(e.into());
                    ui.set_sec_msg_kind(2);
                }
            }
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_sec_change_pw(move || {
            let ui = w.unwrap();
            let (n1, n2) = (ui.get_sec_new1().to_string(), ui.get_sec_new2().to_string());
            if n1 != n2 {
                ui.set_sec_msg("Les deux saisies du nouveau mot de passe ne sont pas identiques.".into());
                ui.set_sec_msg_kind(2);
                return;
            }
            let old = a.borrow().internal_pw.clone();
            match mail::set_internal(&old, &n1) {
                Ok(()) => {
                    a.borrow_mut().internal_pw = n1;
                    ui.set_sec_new1("".into());
                    ui.set_sec_new2("".into());
                    ui.set_sec_default(mail::internal_is_default());
                    ui.set_sec_msg("Mot de passe interne changé. Les autorisations hors domaine déjà données devront être renouvelées.".into());
                    ui.set_sec_msg_kind(1);
                }
                Err(e) => {
                    ui.set_sec_msg(e.into());
                    ui.set_sec_msg_kind(2);
                }
            }
        });
    }
}
