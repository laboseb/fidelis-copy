//! Rubrique « Connexions » (Paramètres) et choix d'un dossier sur un serveur distant.
//! Toute opération réseau tourne dans un thread : l'interface ne se fige jamais.
use crate::{AppWindow, ConnRow, PickRow};
use fidelis_copy::engine::report::human_bytes;
use fidelis_copy::remote::{self, secrets, Connection, Kind};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

/// Recharge la liste des connexions (Paramètres et sélecteur).
pub fn refresh(ui: &AppWindow) {
    let list = remote::load_all();
    let rows: Vec<ConnRow> = list
        .iter()
        .map(|c| ConnRow {
            name: c.name.clone().into(),
            detail: c.describe().into(),
            warn: c.kind == Kind::Ftp || (c.kind == Kind::WebDav && c.insecure_http),
        })
        .collect();
    ui.set_conns(ModelRc::new(VecModel::from(rows)));
    let names: Vec<SharedString> = list.iter().map(|c| c.name.clone().into()).collect();
    ui.set_pick_conns(ModelRc::new(VecModel::from(names)));
}

fn kind_of(i: i32) -> Kind {
    Kind::all()[i.clamp(0, 3) as usize]
}

/// Connexion telle que saisie dans l'éditeur (empreintes reprises de la version enregistrée).
fn from_editor(ui: &AppWindow) -> Connection {
    let kind = kind_of(ui.get_ce_kind());
    let original = ui.get_ce_original().to_string();
    let saved = if original.is_empty() { None } else { remote::find(&original) };
    let host = ui.get_ce_host().trim().to_string();
    let mut c = Connection {
        name: ui.get_ce_name().trim().to_string(),
        kind,
        host: host.trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("sftp://").trim_end_matches('/').to_string(),
        port: ui.get_ce_port().trim().parse().unwrap_or(0),
        user: ui.get_ce_user().trim().to_string(),
        base: ui.get_ce_base().trim().to_string(),
        key_file: if kind == Kind::Sftp { ui.get_ce_key().trim().trim_matches('"').to_string() } else { String::new() },
        insecure_http: kind == Kind::WebDav && ui.get_ce_http(),
        ..Default::default()
    };
    // Les empreintes déjà acceptées restent valables tant que le serveur ne change pas.
    if let Some(s) = saved {
        if s.kind == c.kind && s.host == c.host && s.port() == c.port() {
            c.host_key = s.host_key;
            c.cert_pin = s.cert_pin;
        }
    }
    c
}

/// Mot de passe saisi, sinon celui déjà enregistré.
fn secret_for(ui: &AppWindow) -> Option<String> {
    let typed = ui.get_ce_pass().to_string();
    if !typed.is_empty() {
        return Some(typed);
    }
    let original = ui.get_ce_original().to_string();
    // « Changer de type » oublie le mot de passe enregistré : il faut le ressaisir.
    if original.is_empty() || !ui.get_ce_has_pass() {
        return None;
    }
    remote::find(&original).and_then(|c| secrets::get(&c.secret_key()))
}

fn validate(c: &Connection) -> Result<(), String> {
    if c.name.is_empty() {
        return Err("Donnez un nom à la connexion (ex. NAS bureau).".into());
    }
    if c.name.contains(['/', '\\']) {
        return Err("Le nom ne peut pas contenir « / » ni « \\ ».".into());
    }
    if c.host.is_empty() {
        return Err("Indiquez l'adresse du serveur.".into());
    }
    if c.user.is_empty() {
        return Err("Indiquez le nom d'utilisateur.".into());
    }
    Ok(())
}

fn status(ui: &AppWindow, msg: &str, kind: i32) {
    ui.set_ce_status(msg.into());
    ui.set_ce_status_kind(kind);
}

/// Extrait l'empreinte proposée par un message « EMPREINTE SSH INCONNUE » ou « CERTIFICAT NON RECONNU ».
fn proposed_fp(msg: &str) -> Option<String> {
    if !(msg.contains("EMPREINTE SSH INCONNUE") || msg.contains("CERTIFICAT NON RECONNU")) {
        return None;
    }
    let i = msg.rfind(" : ")?;
    let fp = msg[i + 3..].trim().to_string();
    (!fp.is_empty()).then_some(fp)
}

fn explain(msg: &str) -> String {
    if msg.contains("EMPREINTE SSH INCONNUE") || msg.contains("CERTIFICAT NON RECONNU") {
        format!(
            "{msg}\n\nC'est normal à la première connexion (ou avec un certificat auto-signé de NAS). \
             Si cette empreinte est bien celle de votre serveur, cliquez sur « Faire confiance à ce serveur »."
        )
    } else if msg.contains("EMPREINTE SSH DIFFÉRENTE") {
        format!("{msg}\n\nLa clé du serveur a changé depuis la dernière fois : cela peut être une réinstallation du NAS, ou une interception. Vérifiez avant de continuer.")
    } else {
        msg.to_string()
    }
}

/// Lance le test de connexion dans un thread ; `save` enregistre ensuite si tout va bien.
fn run_test(ui: &AppWindow, save: bool) {
    let c = from_editor(ui);
    if let Err(e) = validate(&c) {
        status(ui, &e, 2);
        return;
    }
    let original = ui.get_ce_original().to_string();
    if c.name != original && remote::find(&c.name).is_some() {
        status(ui, &format!("Une connexion « {} » existe déjà.", c.name), 2);
        return;
    }
    let secret = secret_for(ui);
    let typed = !ui.get_ce_pass().is_empty();
    ui.set_ce_busy(true);
    ui.set_ce_trust_fp("".into());
    let w = ui.as_weak();
    std::thread::spawn(move || {
        let res = (|| -> std::io::Result<String> {
            let mut r = remote::connect(&c, secret.as_deref().unwrap_or(""))?;
            let base = if c.base.trim().is_empty() { "/".to_string() } else { remote::norm_path(&c.base) };
            match r.list("/") {
                Ok(v) => Ok(format!("Connexion réussie. Le dossier de base « {base} » contient {} élément(s).", v.len())),
                Err(e) => Err(remote::err(format!(
                    "Adresse, utilisateur et mot de passe corrects, mais le dossier de base « {base} » est inaccessible ({e}). \
                     Vérifiez qu'il existe sur le serveur et que ce compte y a accès, ou laissez ce champ vide."
                ))),
            }
        })();
        let saved = if save && res.is_ok() {
            Some(save_conn(&c, &original, secret.as_deref(), typed))
        } else {
            None
        };
        let _ = w.upgrade_in_event_loop(move |ui| {
            ui.set_ce_busy(false);
            match (res, saved) {
                (Ok(_), Some(Ok(()))) => {
                    ui.set_conn_open(false);
                    refresh(&ui);
                }
                (Ok(_), Some(Err(e))) => status(&ui, &format!("Enregistrement impossible : {e}"), 2),
                (Ok(m), None) => status(&ui, &m, 1),
                (Err(e), _) => {
                    let m = e.to_string();
                    if let Some(fp) = proposed_fp(&m) {
                        ui.set_ce_trust_fp(fp.into());
                    }
                    status(&ui, &explain(&m), 2);
                }
            }
        });
    });
}

fn save_conn(c: &Connection, original: &str, secret: Option<&str>, typed: bool) -> std::io::Result<()> {
    let renamed = !original.is_empty() && original != c.name;
    // Nouveau mot de passe saisi, ou renommage (le secret change de clé).
    let to_store = if typed || renamed { secret } else { None };
    remote::upsert(c, to_store)?;
    if renamed {
        remote::remove(original)?;
    }
    Ok(())
}

pub fn install(ui: &AppWindow, app: &Rc<RefCell<crate::App>>) {
    refresh(ui);
    {
        let w = ui.as_weak();
        ui.on_conn_new(move || {
            let ui = w.unwrap();
            ui.set_ce_original("".into());
            ui.set_ce_name("".into());
            ui.set_ce_kind(0);
            ui.set_ce_host("".into());
            ui.set_ce_port("22".into());
            ui.set_ce_user("".into());
            ui.set_ce_pass("".into());
            ui.set_ce_has_pass(false);
            ui.set_ce_base("".into());
            ui.set_ce_key("".into());
            ui.set_ce_http(false);
            ui.set_ce_trust_fp("".into());
            status(&ui, "", 0);
            ui.set_conn_open(true);
        });
    }
    {
        let w = ui.as_weak();
        ui.on_conn_edit(move |name| {
            let ui = w.unwrap();
            let Some(c) = remote::find(&name) else { return };
            ui.set_ce_original(c.name.clone().into());
            ui.set_ce_name(c.name.clone().into());
            ui.set_ce_kind(Kind::all().iter().position(|k| *k == c.kind).unwrap_or(0) as i32);
            ui.set_ce_host(c.host.clone().into());
            ui.set_ce_port(c.port().to_string().into());
            ui.set_ce_user(c.user.clone().into());
            ui.set_ce_pass("".into());
            ui.set_ce_has_pass(secrets::get(&c.secret_key()).is_some());
            ui.set_ce_base(c.base.clone().into());
            ui.set_ce_key(c.key_file.clone().into());
            ui.set_ce_http(c.insecure_http);
            ui.set_ce_trust_fp("".into());
            status(&ui, "", 0);
            ui.set_conn_open(true);
        });
    }
    {
        let (w, a) = (ui.as_weak(), app.clone());
        ui.on_conn_delete(move |name| {
            let ui = w.unwrap();
            match remote::remove(&name) {
                Ok(()) => crate::toast(&ui, &a, &format!("Connexion « {name} » supprimée (mot de passe effacé du Gestionnaire d'identification).")),
                Err(e) => crate::toast(&ui, &a, &format!("Suppression impossible : {e}")),
            }
            refresh(&ui);
        });
    }
    {
        let w = ui.as_weak();
        ui.on_conn_test(move || run_test(&w.unwrap(), false));
    }
    {
        let w = ui.as_weak();
        ui.on_conn_save(move || run_test(&w.unwrap(), true));
    }
    {
        let w = ui.as_weak();
        ui.on_conn_trust(move || {
            let ui = w.unwrap();
            let fp = ui.get_ce_trust_fp().to_string();
            if fp.is_empty() {
                return;
            }
            // Mémoriser l'empreinte dans la connexion enregistrée (ou la créer), puis retester.
            let mut c = from_editor(&ui);
            if let Err(e) = validate(&c) {
                status(&ui, &e, 2);
                return;
            }
            match c.kind {
                Kind::Sftp => c.host_key = fp,
                _ => c.cert_pin = fp,
            }
            let original = ui.get_ce_original().to_string();
            let secret = secret_for(&ui);
            let typed = !ui.get_ce_pass().is_empty();
            match save_conn(&c, &original, secret.as_deref(), typed || original.is_empty()) {
                Ok(()) => {
                    ui.set_ce_original(c.name.clone().into());
                    ui.set_ce_has_pass(secret.is_some());
                    ui.set_ce_pass("".into());
                    refresh(&ui);
                    run_test(&ui, false);
                }
                Err(e) => status(&ui, &format!("Enregistrement impossible : {e}"), 2),
            }
        });
    }
    {
        let w = ui.as_weak();
        ui.on_conn_close(move || w.unwrap().set_conn_open(false));
    }

    // ── Sélecteur de dossier distant ──
    {
        let w = ui.as_weak();
        ui.on_browse_remote(move || {
            let ui = w.unwrap();
            refresh(&ui);
            let names = remote::load_all();
            // Reprendre la destination distante déjà saisie, sinon la première connexion.
            let cur = remote::parse_display(ui.get_dest().trim());
            let (idx, path) = match &cur {
                Some((c, p)) => (names.iter().position(|x| &x.name == c).map(|i| i as i32).unwrap_or(-1), p.clone()),
                None => (if names.is_empty() { -1 } else { 0 }, "/".to_string()),
            };
            let idx = if idx < 0 && !names.is_empty() { 0 } else { idx };
            ui.set_pick_conn(idx);
            ui.set_pick_path(path.into());
            ui.set_pick_dirs(ModelRc::new(VecModel::from(Vec::<PickRow>::new())));
            ui.set_pick_info("".into());
            ui.set_pick_status("".into());
            ui.set_pick_open(true);
            if idx >= 0 {
                list_dir(&ui, false);
            }
        });
    }
    {
        let w = ui.as_weak();
        ui.on_pick_select(move |i| {
            let ui = w.unwrap();
            ui.set_pick_conn(i);
            ui.set_pick_path("/".into());
            list_dir(&ui, false);
        });
    }
    {
        let w = ui.as_weak();
        ui.on_pick_enter(move |d| {
            let ui = w.unwrap();
            let p = remote::join(&ui.get_pick_path(), &d);
            ui.set_pick_path(p.into());
            list_dir(&ui, false);
        });
    }
    {
        let w = ui.as_weak();
        ui.on_pick_up(move || {
            let ui = w.unwrap();
            if let Some(p) = remote::parent(&ui.get_pick_path()) {
                ui.set_pick_path(p.into());
            }
            list_dir(&ui, false);
        });
    }
    {
        let w = ui.as_weak();
        ui.on_pick_go(move || list_dir(&w.unwrap(), false));
    }
    {
        let w = ui.as_weak();
        ui.on_pick_mkdir(move || list_dir(&w.unwrap(), true));
    }
    {
        let w = ui.as_weak();
        ui.on_pick_ok(move || {
            let ui = w.unwrap();
            let list = remote::load_all();
            let Some(c) = list.get(ui.get_pick_conn().max(0) as usize) else { return };
            if ui.get_pick_extra() {
                // Destination supplémentaire (version 1.7)
                ui.set_pick_extra(false);
                ui.set_pick_open(false);
                ui.invoke_extra_dest_picked(remote::display(&c.name, &ui.get_pick_path()).into());
                return;
            }
            ui.set_dest(remote::display(&c.name, &ui.get_pick_path()).into());
            ui.set_dest_info(ui.get_pick_info());
            ui.set_dest_info_for(ui.get_dest());
            ui.set_pick_open(false);
        });
    }
    {
        let w = ui.as_weak();
        ui.on_go_connections(move || {
            let ui = w.unwrap();
            ui.set_pick_open(false);
            ui.set_page(3);
        });
    }
}

/// Liste (ou crée puis liste) le dossier courant du sélecteur, dans un thread.
fn list_dir(ui: &AppWindow, create: bool) {
    let list = remote::load_all();
    let Some(c) = list.get(ui.get_pick_conn().max(0) as usize).cloned() else { return };
    let path = remote::norm_path(&ui.get_pick_path());
    ui.set_pick_path(path.clone().into());
    ui.set_pick_busy(true);
    let w = ui.as_weak();
    std::thread::spawn(move || {
        let res = (|| -> std::io::Result<(Vec<remote::Entry>, String)> {
            let mut r = remote::open(&c)?;
            let mut note = String::new();
            if create {
                let made = remote::mkdir_all(r.as_mut(), &path)?;
                note = if made.is_empty() { "Ce dossier existe déjà. ".into() } else { "Dossier créé. ".into() };
            }
            let mut items = r.list(&path)?;
            items.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
            Ok((items, note))
        })();
        let full = if c.base.trim_matches('/').is_empty() { path.clone() } else { format!("{}{}", remote::norm_path(&c.base), if path == "/" { String::new() } else { path.clone() }) };
        let _ = w.upgrade_in_event_loop(move |ui| {
            ui.set_pick_busy(false);
            match res {
                Ok((items, note)) => {
                    let nd = items.iter().filter(|e| e.is_dir).count();
                    let nf = items.len() - nd;
                    let bytes: u64 = items.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
                    let names: Vec<String> = items.iter().take(3).map(|e| e.name.clone()).collect();
                    ui.set_pick_info(content_info(nd, nf, bytes, &names, items.len() > 3).into());
                    let rows: Vec<PickRow> = items
                        .into_iter()
                        .map(|e| PickRow { name: e.name.into(), dir: e.is_dir, detail: if e.is_dir { "DOSSIER".into() } else { human_bytes(e.size).into() } })
                        .collect();
                    ui.set_pick_dirs(ModelRc::new(VecModel::from(rows)));
                    ui.set_pick_status(
                        format!(
                            "{note}{nd} sous-dossier(s), {nf} fichier(s). La copie ira dans « {} » sur « {} »{}.",
                            path,
                            c.name,
                            if full != path { format!(" (chemin complet sur le serveur : {full})") } else { String::new() }
                        )
                        .into(),
                    );
                }
                Err(e) => {
                    ui.set_pick_dirs(ModelRc::new(VecModel::from(Vec::<PickRow>::new())));
                    ui.set_pick_info("".into());
                    let m = e.to_string();
                    let ml = m.to_lowercase();
                    let hint = if ml.contains("introuvable") || ml.contains("no such") || m.contains("404") || m.contains("550") {
                        if full != path {
                            format!(" Les chemins sont comptés à partir du dossier de base de la connexion (« {} ») : « {} » désigne donc « {full} » sur le serveur. Pour copier dans le dossier de base lui-même, revenez à « / » avec « ↑ ». Sinon cliquez sur « Créer », ou choisissez-le quand même (il sera créé à la copie).", remote::norm_path(&c.base), path)
                        } else {
                            " Ce dossier n'existe pas sur le serveur (sur un NAS Synology, le chemin commence par le nom du dossier partagé, par exemple /Sauvegardes). Cliquez sur « ↑ » pour voir les dossiers disponibles, sur « Créer », ou choisissez-le quand même (il sera créé à la copie).".to_string()
                        }
                    } else if ml.contains("permission") || m.contains("403") || ml.contains("refus") {
                        " Ce compte n'a pas le droit d'écrire ici : choisissez un dossier de votre espace (sur un NAS Synology, un dossier partagé comme /home ou /Sauvegardes).".to_string()
                    } else if m.contains("EMPREINTE") || m.contains("CERTIFICAT") {
                        " Ouvrez Paramètres › Connexions › Modifier puis « Tester » pour accepter le serveur.".to_string()
                    } else {
                        String::new()
                    };
                    ui.set_pick_status(format!("{m}.{hint}").into());
                }
            }
        });
    });
}

/// Infobulle de la mention « des informations sont présentes dans la destination » (vide si le dossier est vide).
pub fn content_info(dirs: usize, files: usize, bytes: u64, names: &[String], more: bool) -> String {
    if dirs + files == 0 {
        return String::new();
    }
    let mut parts = vec![];
    if dirs > 0 {
        parts.push(format!("{dirs} dossier{}", if dirs > 1 { "s" } else { "" }));
    }
    if files > 0 {
        parts.push(format!("{files} fichier{} ({})", if files > 1 { "s" } else { "" }, human_bytes(bytes)));
    }
    format!(
        "Ce dossier contient déjà {} : {}{}.\nTout copier et Différentielle les conservent (un fichier de même nom est remplacé ou, s'il est identique, ignoré). Synchroniser supprime ceux qui ne sont pas dans les sources. Lancez une simulation pour voir le détail.",
        parts.join(" et "),
        names.join(", "),
        if more { ", …" } else { "" }
    )
}
