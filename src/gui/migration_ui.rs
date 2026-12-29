//! Volet « Migration de serveur », masqué et ouvert par un code.
//! Chaque action est d'abord expliquée, puis validée par l'utilisateur, puis exécutée et vérifiée dans un fil séparé.
//! L'état est relu sur le disque avant et après chaque action : la passe de nuit utilise les mêmes fichiers.
use crate::{AppWindow, Mig, MigAccess, MigBar, MigCmp, MigDiff, MigLine, MigPass, MigPoint, MigShare, MigSlot, MigStep, MigTrial, MigVol};
use fidelis_copy::engine::report::{human_bytes, human_duration};
use fidelis_copy::migration::{self as m, compare, connect, inventory, pass, sys, Config, Prog, Stage, State};
use fidelis_copy::{elevate, portable, schedule, shell};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// Numéros des actions, partagés avec app.slint.
const INVENTORY: i32 = 1;
const INVENTORY_OK: i32 = 2;
const TEST: i32 = 3;
const TEST_OK: i32 = 4;
const FULL: i32 = 5;
const CATCH_UP: i32 = 6;
const COMPARE: i32 = 7;
const PLAN: i32 = 8;
const UNPLAN: i32 = 9;
const COPY_OK: i32 = 10;
/// Les sept étapes de la bascule : 11 à 17.
const CUT: i32 = 11;
const ROLLBACK: i32 = 18;
const CHANGES: i32 = 19;
const REOPEN: i32 = 20;
const ADMIN: i32 = 21;
const PORTABLE: i32 = 22;
const CONNECT: i32 = 23;


/// Bilan d'une action : (1 réussie, 2 à voir, 3 échec), phrase, rapport.
type Outcome = (i32, String, PathBuf);

#[derive(Default)]
struct Panel {
    cfg: Config,
    st: State,
    asked: i32,
    /// Action en cours, son avancement et l'heure de départ.
    run: Option<(i32, Arc<Prog>, Instant)>,
    samples: Vec<(Instant, u64)>,
    out: Arc<Mutex<Option<Outcome>>>,
    report: PathBuf,
    /// Comparaison faite pendant l'action (écarts à afficher dans la bascule).
    shown: Arc<Mutex<Option<compare::Comparison>>>,
    disks: Vec<String>,
    /// Dernier contrôle des accès aux deux serveurs.
    access: Arc<Mutex<Vec<connect::Access>>>,
}
/// Comptes saisis pour la source et la cible, et mots de passe à garder ou non.
type Login = ([connect::Typed; 2], bool);
type Shared = Rc<RefCell<Panel>>;

fn list(v: Vec<String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.into_iter().map(SharedString::from).collect::<Vec<_>>()))
}
fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}
/// 86420 → « 86 420 ».
fn num(n: u64) -> String {
    let s = n.to_string();
    let mut o = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            o.push('\u{a0}');
        }
        o.push(c);
    }
    o
}
fn stage_no(s: Stage) -> i32 {
    match s {
        Stage::Inventaire => 0,
        Stage::Test => 1,
        Stage::Copie => 2,
        Stage::Bascule => 3,
    }
}
/// Compte de la session Windows ouverte.
fn session_user() -> String {
    let v = |k: &str| std::env::var(k).unwrap_or_default();
    connect::full_account(&v("USERNAME"), &v("USERDOMAIN"), "")
}
fn demo() -> bool {
    !cfg!(windows) && std::env::var_os("FIDELIS_DEMO_MIGRATION").is_some()
}
/// Disques de ce serveur, sauf C:, où Fidelis peut s'installer.
fn other_disks() -> Vec<String> {
    if !cfg!(windows) {
        return vec![];
    }
    ('D'..='Z').map(|c| format!("{c}:\\")).filter(|d| sys::free_space(Path::new(d)).is_some_and(|(free, _)| free > 1 << 30)).collect()
}
fn renamed(st: &State) -> bool {
    st.source_renamed || st.target_renamed
}
/// Noms Windows : 15 caractères au plus pour rester joignable partout.
fn bad_name(n: &str) -> bool {
    n.is_empty() || n.chars().count() > 15 || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') || n.chars().all(|c| c.is_ascii_digit())
}
fn same_name(a: &str, b: &str) -> bool {
    let short = |s: &str| s.trim().split('.').next().unwrap_or("").to_lowercase().chars().take(15).collect::<String>();
    short(a) == short(b)
}

pub fn install(ui: &AppWindow) {
    let p: Shared = Rc::new(RefCell::new(Panel::default()));
    let g = ui.global::<Mig>();

    let (w, s) = (ui.as_weak(), p.clone());
    g.on_try_code(move || {
        let ui = w.unwrap();
        let g = ui.global::<Mig>();
        if m::check_code(&g.get_code()) {
            g.set_code("".into());
            g.set_code_open(false);
            g.set_unlocked(true);
            reload(&ui, &s);
            // Mots de passe gardés : les comptes sont repris sans rien redemander.
            {
                let p = s.borrow();
                let _ = connect::resume(&p.cfg, &p.st);
                g.set_acc_user1(p.cfg.accounts[0].as_str().into());
                g.set_acc_user2(p.cfg.accounts[1].as_str().into());
                g.set_acc_keep(p.cfg.accounts.iter().any(|a| !a.is_empty()) && connect::not_kept(&p.cfg).is_empty());
            }
            g.set_view(g.get_stage());
            show(&ui, &s, false);
            ui.set_page(7);
        } else {
            g.set_code("".into());
            g.set_code_err("Code incorrect.".into());
        }
    });

    // Noms et destinations : enregistrés à la frappe, seulement quand ils sont modifiables.
    let (w, s) = (ui.as_weak(), p.clone());
    g.on_names_edited(move || {
        let ui = w.unwrap();
        let g = ui.global::<Mig>();
        {
            let mut p = s.borrow_mut();
            let (a, b) = (connect::clean_host(&g.get_src()), connect::clean_host(&g.get_tgt()));
            if g.get_editable() && (a != p.cfg.source || b != p.cfg.target) {
                let before = std::mem::replace(&mut p.cfg.source, a.clone());
                p.st.renamed_servers(&before, &a);
                p.cfg.target = b;
                p.cfg.source_after = String::new();
                p.cfg.target_after = String::new();
                p.cfg.volumes.clear();
                p.cfg.set_entry("");
                g.set_entry("".into());
                g.set_entry_err("".into());
                p.cfg.test.clear();
                p.access.lock().unwrap().clear();
                g.set_vols(model(vec![]));
            } else if g.get_names_editable() {
                p.cfg.source_after = g.get_src_after().trim().to_string();
                p.cfg.target_after = g.get_tgt_after().trim().to_string();
            }
            store(&g, &p);
        }
        show(&ui, &s, false);
    });
    let (w, s) = (ui.as_weak(), p.clone());
    g.on_entry_edited(move |t| {
        let ui = w.unwrap();
        let g = ui.global::<Mig>();
        {
            let mut p = s.borrow_mut();
            p.cfg.set_entry(&t);
            p.st.target_changed();
            g.set_entry_err(p.cfg.check_entry().err().unwrap_or_default().into());
            g.set_entry_tip(p.cfg.better_entry().unwrap_or_default().into());
            store(&g, &p);
            show_vols(&g, &p);
        }
        show(&ui, &s, false);
    });
    // La cible a pu changer sans Fidelis (compte créé, place libérée) : elle seule est revérifiée.
    let (w, s) = (ui.as_weak(), p.clone());
    g.on_recheck(move || {
        let ui = w.unwrap();
        let g = ui.global::<Mig>();
        {
            let mut p = s.borrow_mut();
            p.st.target_changed();
            store(&g, &p);
        }
        show(&ui, &s, false);
        g.invoke_ask(INVENTORY);
    });
    let (w, s) = (ui.as_weak(), p.clone());
    g.on_dest_edited(move |i, t| {
        let ui = w.unwrap();
        let g = ui.global::<Mig>();
        {
            let mut p = s.borrow_mut();
            let Some(v) = p.cfg.volumes.get_mut(i as usize) else { return };
            v.dest = t.trim().to_string();
            // La cible est à revérifier ; ce qui a été lu sur la source reste valable.
            p.st.target_changed();
            store(&g, &p);
        }
        // Le tableau n'est pas reconstruit, pour garder le curseur dans le champ.
        show(&ui, &s, false);
    });
    // Créneaux : ligne -1 = le reste du temps ; champ 0 début, 1 fin, 2 type (pause, limité, sans limite), 3 débit.
    let (w, s) = (ui.as_weak(), p.clone());
    g.on_slot_edited(move |i, field, text, n| {
        let ui = w.unwrap();
        let g = ui.global::<Mig>();
        let mut p = s.borrow_mut();
        let mut c = p.cfg.clone();
        let speed = |t: &str| t.trim().parse::<i64>().ok().filter(|v| (1..=10_000).contains(v)).ok_or_else(|| "Débit invalide : écrivez un nombre de Mo/s, par exemple 80.".to_string());
        let kind = |n: i32| [-1, 40, 0][n.clamp(0, 2) as usize];
        let r = (|| match (usize::try_from(i).ok(), field) {
            (None, 2) => Ok(c.rest_mbs = kind(n)),
            (None, _) => speed(&text).map(|v| c.rest_mbs = v),
            (Some(i), f) => {
                let x = c.slots.get_mut(i).ok_or("Créneau introuvable.")?;
                match f {
                    0 => x.from = text.trim().into(),
                    1 => x.to = text.trim().into(),
                    2 => x.mbs = kind(n),
                    _ => x.mbs = speed(&text)?,
                }
                x.check()
            }
        })();
        // Pendant une action, seule la configuration change : le fil de copie n'écrit que l'état.
        // Une saisie incomplète n'est pas enregistrée : le réglage précédent reste en vigueur.
        let r = r.and_then(|_| m::save_config(&c));
        if r.is_ok() {
            p.cfg = c;
            if field == 2 {
                show_slots(&g, &p.cfg);
            }
        }
        g.set_slot_err(r.err().map(|e| format!("{e} Le réglage précédent reste en vigueur.")).unwrap_or_default().into());
    });
    let (w, s) = (ui.as_weak(), p.clone());
    g.on_slot_count(move |del| {
        let ui = w.unwrap();
        let g = ui.global::<Mig>();
        let mut p = s.borrow_mut();
        if del < 0 {
            p.cfg.slots.push(m::Slot { from: "12:00".into(), to: "13:00".into(), mbs: 60 });
        } else if (del as usize) < p.cfg.slots.len() {
            p.cfg.slots.remove(del as usize);
        }
        g.set_slot_err(m::save_config(&p.cfg).err().unwrap_or_default().into());
        show_slots(&g, &p.cfg);
    });

    let (w, s) = (ui.as_weak(), p.clone());
    g.on_view_changed(move || show(&w.unwrap(), &s, false));
    let (w, s) = (ui.as_weak(), p.clone());
    g.on_point(move |i| {
        let ui = w.unwrap();
        let p = s.borrow();
        if let Some(x) = p.st.inventory.as_ref().and_then(|v| v.points.get(i as usize)) {
            open_list(&ui.global::<Mig>(), &x.text, x.list.clone());
        }
    });
    let (w, s) = (ui.as_weak(), p.clone());
    g.on_how(move |i| {
        let ui = w.unwrap();
        let p = s.borrow();
        let (t, l) = how(&p.cfg, i);
        open_list(&ui.global::<Mig>(), &t, l);
    });

    let (w, s) = (ui.as_weak(), p.clone());
    g.on_pick(move |name| {
        let ui = w.unwrap();
        let g = ui.global::<Mig>();
        {
            let mut p = s.borrow_mut();
            let n = name.to_string();
            match p.cfg.test.iter().position(|x| *x == n) {
                Some(i) => {
                    p.cfg.test.remove(i);
                }
                None => p.cfg.test.push(n.clone()),
            }
            // Un autre choix de partages demande un nouveau test.
            p.st.last_test = None;
            store(&g, &p);
            // Seule la ligne cliquée change, pour garder la position dans la liste.
            let rows = g.get_picks();
            for k in 0..rows.row_count() {
                if let Some(mut r) = rows.row_data(k).filter(|r| r.name == name) {
                    r.on = p.cfg.test.contains(&n);
                    rows.set_row_data(k, r);
                }
            }
        }
        show(&ui, &s, false);
    });
    let (w, s) = (ui.as_weak(), p.clone());
    g.on_pick_filtered(move || picks(&w.unwrap().global::<Mig>(), &s.borrow()));

    let (w, s) = (ui.as_weak(), p.clone());
    g.on_trial_add(move || {
        let ui = w.unwrap();
        let g = ui.global::<Mig>();
        {
            let mut p = s.borrow_mut();
            let result = ["S'ouvre", "Refusé, normal", "Problème"][g.get_trial_res().clamp(0, 2) as usize].to_string();
            p.st.trials.push(m::Trial { user: g.get_trial_user().trim().into(), share: g.get_trial_share().trim().into(), result });
            store(&g, &p);
        }
        g.set_trial_user("".into());
        show(&ui, &s, false);
    });
    let (w, s) = (ui.as_weak(), p.clone());
    g.on_trial_del(move |i| {
        let ui = w.unwrap();
        let g = ui.global::<Mig>();
        if g.get_busy() {
            return;
        }
        {
            let mut p = s.borrow_mut();
            if (i as usize) < p.st.trials.len() {
                p.st.trials.remove(i as usize);
            }
            store(&g, &p);
        }
        show(&ui, &s, false);
    });

    let s = p.clone();
    g.on_report(move || shell::open_path(&s.borrow().report));
    let s = p.clone();
    g.on_pass_report(move |i| {
        let p = s.borrow();
        if let Some(r) = p.st.passes.iter().rev().nth(i as usize) {
            shell::open_path(&r.report);
        }
    });
    let s = p.clone();
    g.on_pass_log(move |i| {
        let p = s.borrow();
        if let Some(r) = p.st.passes.iter().rev().nth(i as usize) {
            // Les essais antérieurs n'avaient pas de journal texte : le dossier s'ouvre à la place.
            let l = r.report.with_file_name("journal.log");
            shell::open_path(if l.is_file() { &l } else { r.report.parent().unwrap_or(&r.report) });
        }
    });

    let s = p.clone();
    let w = ui.as_weak();
    g.on_pause(move || {
        if let Some((_, prog, _)) = &s.borrow().run {
            let on = !prog.paused.load(Relaxed);
            prog.paused.store(on, Relaxed);
            w.unwrap().global::<Mig>().set_paused(on);
        }
    });
    let s = p.clone();
    g.on_stop(move || {
        if let Some((_, prog, _)) = &s.borrow().run {
            prog.cancelled.store(true, Relaxed);
            prog.set_phase("Arrêt en cours");
        }
    });

    let (w, s) = (ui.as_weak(), p.clone());
    g.on_ask(move |k| {
        let ui = w.unwrap();
        let g = ui.global::<Mig>();
        if s.borrow().run.is_some() {
            return;
        }
        // Une passe de nuit a pu avancer entre-temps.
        if k != ADMIN && k != PORTABLE {
            reload(&ui, &s);
        }
        let mut p = s.borrow_mut();
        if k == PLAN && schedule::parse_time(&g.get_nightly()).is_none() {
            tell(&g, 3, "Heure invalide : écrivez par exemple 22:00.".into());
            return;
        }
        if k == CONNECT || k == INVENTORY {
            // Écrit les comptes en entier, pour que chacun voie lequel sera présenté à quel serveur.
            let d = std::env::var("USERDOMAIN").unwrap_or_default();
            g.set_acc_user1(connect::full_account(&g.get_acc_user1(), &d, &p.cfg.source).into());
            g.set_acc_user2(connect::full_account(&g.get_acc_user2(), &d, &p.cfg.target).into());
        }
        // Nom oublié ou mal écrit : dit tout de suite, avant toute explication.
        if k == CONNECT || k == INVENTORY {
            if let Err(e) = p.cfg.validate() {
                fail(&g, "Serveurs à corriger", &e);
                return;
            }
        }
        let a = explain(&p, k, &g);
        p.asked = k;
        g.set_ask_title(a.title.into());
        g.set_ask_does(list(a.does));
        g.set_ask_safe(a.safe.into());
        g.set_ask_check(a.check.into());
        g.set_ask_go(a.go.into());
        g.set_ask_ok(false);
        g.set_ask_open(true);
    });
    let (w, s) = (ui.as_weak(), p.clone());
    g.on_go(move || {
        let ui = w.unwrap();
        ui.global::<Mig>().set_ask_open(false);
        start(&ui, &s);
    });
}

fn tell(g: &Mig, kind: i32, text: String) {
    g.set_res_kind(kind);
    g.set_res_text(text.into());
}
/// Un échec s'affiche dans une fenêtre, en plus du bandeau : il ne doit jamais passer inaperçu.
fn fail(g: &Mig, title: &str, text: &str) {
    tell(g, 3, text.to_string());
    open_list(g, title, text.split('\n').map(String::from).collect());
    g.set_list_fail(true);
}
fn open_list(g: &Mig, title: &str, l: Vec<String>) {
    g.set_list_title(title.into());
    // « > » marque une commande à copier.
    g.set_list(model(l.iter().map(|x| MigLine { text: x.trim_start_matches("> ").into(), cmd: x.starts_with("> ") }).collect()));
    g.set_list_fail(false);
    g.set_list_open(true);
}
/// Enregistre ce que l'interface vient de changer. Jamais pendant une action : c'est elle qui écrit l'état.
fn store(g: &Mig, p: &Panel) {
    if p.run.is_some() {
        return;
    }
    let r = m::lock().and_then(|_l| m::save_config(&p.cfg).and_then(|_| m::save_state(&p.st)));
    if let Err(e) = r {
        tell(g, 3, format!("Enregistrement impossible : {e}"));
    }
}

fn reload(ui: &AppWindow, s: &Shared) {
    let g = ui.global::<Mig>();
    let r = m::load_config().and_then(|mut c| {
        let mut st = m::load_state()?;
        // Pendant un rattrapage de nuit, le changement attend la prochaine ouverture.
        if let Ok(_l) = m::lock() {
            if m::upgrade(&mut c, &mut st)? {
                tell(&g, 2, format!("Nouveau rangement : tous les disques sont réunis directement dans {}. Votre inventaire est gardé, cliquez sur « Vérifier la cible… ».", c.entry));
            }
        }
        Ok((c, st))
    });
    {
        let mut p = s.borrow_mut();
        match r {
            Ok((c, st)) => {
                p.cfg = c;
                p.st = st;
                g.set_fatal("".into());
            }
            Err(e) => g.set_fatal(format!("{e} Rien n'a été modifié. Remettez ce fichier en état, ou renommez-le pour repartir de zéro.").into()),
        }
        g.set_on_c(m::runs_on_system_disk());
        g.set_need_admin(!demo() && !elevate::is_elevated());
        if g.get_on_c() {
            p.disks = other_disks();
            g.set_disks(list(p.disks.clone()));
        }
    }
    show(ui, s, true);
}

fn picks(g: &Mig, p: &Panel) {
    let f = g.get_pick_filter().to_lowercase();
    g.set_picks(model(
        m::migrated_shares(&p.cfg, &p.st)
            .iter()
            .filter(|x| f.is_empty() || x.name.to_lowercase().contains(&f) || x.path.to_lowercase().contains(&f))
            .map(|x| MigShare { name: x.name.as_str().into(), path: x.path.as_str().into(), on: p.cfg.test.contains(&x.name) })
            .collect(),
    ));
}

/// Tableau des disques : destination de chacun et place.
fn show_vols(g: &Mig, p: &Panel) {
    let inv = p.st.inventory.as_ref();
    let stale = inv.is_some_and(|i| i.stale);
    let disks: Vec<String> = inv.map(|i| i.target_disks.iter().map(|(d, f)| format!("{d}: {} libres", human_bytes(*f))).collect()).unwrap_or_default();
    g.set_target_disks(disks.join("  ·  ").into());
    g.set_vols(model(
        p.cfg
            .volumes
            .iter()
            .map(|v| {
                let i = inv.and_then(|i| i.volumes.iter().find(|x| x.letter.eq_ignore_ascii_case(&v.letter)));
                let free = i.and_then(|x| x.target_free).filter(|_| !stale);
                let short = i.is_some_and(|x| x.short || x.target_free.is_some_and(|f| f < x.bytes) && p.st.owned.is_empty());
                MigVol {
                    letter: v.letter.as_str().into(),
                    shares: i.map(|x| num(x.shares)).unwrap_or_default().into(),
                    files: i.map(|x| num(x.files)).unwrap_or_default().into(),
                    size: i.map(|x| human_bytes(x.bytes)).unwrap_or_default().into(),
                    dest: v.dest.as_str().into(),
                    place: match free {
                        Some(f) if short => format!("insuffisante : {} libres", human_bytes(f)),
                        Some(f) => format!("{} libres", human_bytes(f)),
                        None => "à vérifier".into(),
                    }
                    .into(),
                    ok: free.is_some() && !short,
                }
            })
            .collect(),
    ));
}

/// Affiche l'état. `all` : aussi les champs que l'utilisateur est peut-être en train de remplir.
fn show(ui: &AppWindow, s: &Shared, all: bool) {
    let g = ui.global::<Mig>();
    let p = s.borrow();
    let (cfg, st) = (&p.cfg, &p.st);
    let stage = stage_no(st.stage);
    g.set_stage(stage);
    let inv = st.inventory.as_ref();
    let known = [0, 1].map(|i| {
        let h = if i == 0 { cfg.source_host(st) } else { cfg.target_host(st) };
        cfg.accounts[i].is_empty() || sys::who(&h).is_some_and(|u| u == cfg.accounts[i]) || h.is_empty()
    });
    g.set_acc_lost(known.contains(&false));
    g.set_acc_known1(!cfg.accounts[0].is_empty() && known[0]);
    g.set_acc_known2(!cfg.accounts[1].is_empty() && known[1]);
    g.set_acc_local(!cfg.target.is_empty() && cfg.target_host(st).is_empty());
    g.set_acc_session(session_user().into());
    g.set_access(model(p.access.lock().unwrap().iter().map(|a| MigAccess { server: a.server.as_str().into(), ok: a.ok, text: a.text.as_str().into() }).collect()));
    g.set_editable(st.stage == Stage::Inventaire);
    g.set_names_editable(st.stage == Stage::Bascule && !renamed(st));
    if all {
        g.set_src(cfg.source.as_str().into());
        g.set_tgt(cfg.target.as_str().into());
        g.set_src_after(cfg.source_after.as_str().into());
        g.set_tgt_after(cfg.target_after.as_str().into());
        g.set_nightly(cfg.nightly.as_str().into());
        show_slots(&g, cfg);
        let sched = schedule::status(m::TASK);
        g.set_planned(!matches!(sched, schedule::Status::None));
        g.set_plan_text(
            match sched {
                schedule::Status::Active(x, _) => format!("Programmé dans Windows : {}. La session Windows de votre compte doit rester ouverte (déconnectée, elle convient).", x.describe().to_lowercase()),
                schedule::Status::None => "Pas encore programmé. Chaque nuit, Fidelis reprend seulement ce qui a changé dans la journée.".into(),
                _ => "La programmation ne correspond plus à celle de Windows : cliquez sur « Modifier… » pour la rétablir.".to_string(),
            }
            .into(),
        );
        g.set_entry(cfg.entry.as_str().into());
        g.set_entry_err(cfg.check_entry().err().unwrap_or_default().into());
        g.set_entry_tip(cfg.better_entry().unwrap_or_default().into());
        show_vols(&g, &p);
        picks(&g, &p);
    }
    g.set_title(
        match g.get_view() {
            0 if cfg.source.is_empty() => "Inventaire".to_string(),
            0 => format!("Inventaire de {}", cfg.source),
            1 => "Copie de test".into(),
            2 => "Copie complète".into(),
            _ => "Bascule".into(),
        }
        .into(),
    );
    g.set_inv(inv.is_some());
    g.set_inv_stale(inventory::how(cfg, st) == inventory::How::Target);
    if let Some(i) = inv {
        g.set_inv_date(i.date.as_str().into());
        g.set_src_os(i.source_os.as_str().into());
        g.set_tgt_os(i.target_os.as_str().into());
        g.set_n_shares(num(i.shares.len() as u64).into());
        g.set_n_files(num(i.files).into());
        g.set_n_size(human_bytes(i.bytes).into());
        g.set_n_block(i.blocking() as i32);
        let rows = |info: bool| {
            model(
            i.points
                .iter()
                .enumerate()
                .filter(|(_, x)| matches!(x.level, inventory::Level::Info | inventory::Level::Ok) == info)
                .map(|(id, x)| MigPoint {
                    id: id as i32,
                    why: x.advice().0.into(),
                    todo: x.advice().1.into(),
                    level: match x.level {
                        inventory::Level::Bloquant => 0,
                        inventory::Level::AVoir => 1,
                        inventory::Level::Info => 2,
                        inventory::Level::Ok => 3,
                    },
                    text: x.text.as_str().into(),
                    more: !x.list.is_empty(),
                })
                .collect(),
            )
        };
        g.set_points(rows(false));
        g.set_infos(rows(true));
    } else {
        g.set_src_os("".into());
        g.set_tgt_os("".into());
    }
    g.set_picked(cfg.test.len() as i32);
    g.set_trials(model(
        st.trials.iter().map(|t| MigTrial { user: t.user.as_str().into(), share: t.share.as_str().into(), result: t.result.as_str().into(), ok: t.result != "Problème" }).collect(),
    ));
    g.set_full_done(full_done(st));
    g.set_passes(model(
        st.passes
            .iter()
            .rev()
            .map(|r| {
                let (state, t) = if r.cancelled {
                    (1, "ARRÊTÉE".to_string())
                } else if !r.errors.is_empty() {
                    (2, format!("{} ERREUR(S)", r.errors.len()))
                } else if !r.busy.is_empty() {
                    (1, format!("{} À REPRENDRE", r.busy.len()))
                } else {
                    (0, "VÉRIFIÉE".into())
                };
                MigPass {
                    date: r.started.as_str().into(),
                    what: r.kind.label().into(),
                    detail: format!("{} copié(s) ({}), {} droit(s) ou date(s), {} supprimé(s) · {}", num(r.copied), human_bytes(r.bytes), num(r.fixed), num(r.deleted), human_duration(r.seconds as f64)).into(),
                    state,
                    state_text: t.into(),
                }
            })
            .collect(),
    ));

    // Comparaison affichée selon l'écran.
    let shown = p.shown.lock().unwrap().clone();
    let c = match g.get_view() {
        1 => st.last_test.clone(),
        2 => st.last_full.clone(),
        3 => shown,
        _ => None,
    };
    g.set_cmp_date(c.as_ref().map(|c| c.date.clone()).unwrap_or_default().into());
    let rows = c.as_ref().map(|c| {
        // Les partages en écart d'abord ; sur des centaines de partages, le reste est dans le rapport.
        let mut v: Vec<_> = c.shares.iter().collect();
        v.sort_by_key(|x| x.ok());
        v.truncate(40);
        v.into_iter().map(|x| MigCmp { name: x.name.as_str().into(), files: num(x.files).into(), content: x.content as i32, rights: x.rights as i32, share: x.share as i32 }).collect::<Vec<_>>()
    });
    g.set_cmp(model(rows.unwrap_or_default()));
    let diffs = c.as_ref().map(|c| c.diffs.iter().take(50).map(|d| MigDiff { path: d.path.as_str().into(), source: d.source.as_str().into(), target: d.target.as_str().into() }).collect::<Vec<_>>()).unwrap_or_default();
    let more = c.as_ref().map(|c| c.total as usize).unwrap_or(0).saturating_sub(diffs.len());
    g.set_diff_more(if more > 0 { format!("Et {} autre(s) écart(s), dans le rapport.", num(more as u64)) } else { String::new() }.into());
    g.set_diffs(model(diffs));

    // Passage à l'étape suivante.
    let (t, why) = gate(cfg, st, g.get_view());
    g.set_next_text(t.into());
    g.set_next_ok(why.is_empty());
    g.set_next_why(why.into());
    g.set_has_report(!p.report.as_os_str().is_empty());

    // Bascule.
    g.set_renamed(renamed(st));
    let steps = steps(cfg, st);
    g.set_steps(model(
        steps
            .iter()
            .enumerate()
            .map(|(i, x)| {
                let state = (i as i32 - st.cutover as i32).clamp(-1, 1) + 1;
                MigStep {
                    title: x.0.as_str().into(),
                    detail: x.1.as_str().into(),
                    state,
                    badge: ["VALIDÉE", "À FAIRE", "EN ATTENTE"][state as usize].into(),
                    go: x.2.into(),
                    how: [1, 3, 4, 6].contains(&i),
                }
            })
            .collect(),
    ));
    g.set_cut_start(if st.cutover_start.is_empty() { "pas encore".to_string() } else { st.cutover_start.clone() }.into());
    g.set_cut_sub(if st.cutover >= 7 { "bascule terminée" } else { "de l'étape 2 à l'étape 5" }.into());
    let last = st.passes.last();
    g.set_last_pass(last.map(|r| human_duration(r.seconds as f64)).unwrap_or_else(|| "–".into()).into());
    g.set_last_sub(last.map(|r| format!("{} fichier(s) repris, le {}", num(r.copied), r.started)).unwrap_or_default().into());
    g.set_back_text(
        if renamed(st) {
            format!("{} a gardé toutes ses données au moment de la bascule. Avant de revenir en arrière, listez ce que les utilisateurs ont changé depuis, pour le recopier à la main.", cfg.source_after)
        } else {
            format!("Les données de {} sont intactes. À ce stade, il suffit de rouvrir ses accès : « Annuler la bascule… » explique comment.", cfg.source)
        }
        .into(),
    );
}

fn show_slots(g: &Mig, cfg: &Config) {
    let row = |from: &str, to: &str, mbs: i64| MigSlot {
        from: from.into(),
        to: to.into(),
        kind: if mbs < 0 { 0 } else if mbs == 0 { 2 } else { 1 },
        mbs: if mbs > 0 { mbs.to_string() } else { String::new() }.into(),
    };
    g.set_slots(model(cfg.slots.iter().map(|s| row(&s.from, &s.to, s.mbs)).collect()));
    g.set_rest(row("", "", cfg.rest_mbs));
}

fn full_done(st: &State) -> bool {
    st.passes.iter().any(|p| p.kind == pass::Kind::Complete && !p.cancelled)
}

/// Libellé du bouton de validation, et ce qui empêche encore de valider (vide = rien).
fn gate(cfg: &Config, st: &State, view: i32) -> (&'static str, String) {
    match view {
        0 => (
            "Valider l'inventaire",
            match &st.inventory {
                None => "Faites d'abord l'inventaire.".into(),
                Some(i) if i.stale => "Vérifiez d'abord la cible : un serveur ou une destination a changé.".into(),
                Some(i) if i.blocking() > 0 => format!("{} point(s) à régler, puis relancez la vérification.", i.blocking()),
                _ => String::new(),
            },
        ),
        1 => (
            "Valider le test",
            match &st.last_test {
                None => "Lancez d'abord le test sur quelques partages.".into(),
                Some(c) if !c.ok() => "Le test montre des écarts : corrigez-les en relançant le test.".into(),
                _ if st.trials.iter().any(|t| t.result == "Problème") => "Un essai d'utilisateur signale un problème : réglez-le, puis retirez cette ligne.".into(),
                _ if cfg.test.is_empty() => "Choisissez des partages.".into(),
                _ => String::new(),
            },
        ),
        _ => (
            "Préparer la bascule",
            match st.passes.last() {
                _ if !full_done(st) => "Faites d'abord la copie complète.".into(),
                Some(r) if r.cancelled => "La dernière passe a été arrêtée : relancez un rattrapage.".into(),
                Some(r) if !r.errors.is_empty() => format!("La dernière passe a {} erreur(s) : réglez-les, puis relancez un rattrapage.", r.errors.len()),
                _ if st.last_full.as_ref().is_none_or(|c| c.cancelled) => "Lancez « Tout comparer… » au moins une fois.".into(),
                _ => String::new(),
            },
        ),
    }
}

/// Étapes de la bascule : titre, détail, bouton.
fn steps(cfg: &Config, st: &State) -> Vec<(String, String, &'static str)> {
    let (s, t, sa, ta) = (&cfg.source, &cfg.target, &cfg.source_after, &cfg.target_after);
    let n = m::migrated_shares(cfg, st).len();
    vec![
        ("Contrôler la dernière passe".into(), "Fidelis vérifie qu'un rattrapage sans erreur a eu lieu dans les dernières 36 heures".into(), "Contrôler…"),
        (format!("Couper les accès des utilisateurs sur {s}"), "À faire par vous, à l'heure annoncée · Fidelis vérifie ensuite qu'il ne reste aucune session".into(), "C'est fait, vérifier…"),
        (format!("Dernière passe et comparaison avec {s}"), "Reprend les derniers changements, puis compare fichiers, droits et partages : 0 écart exigé".into(), "Lancer…"),
        (format!("Renommer {s} en {sa}, puis redémarrer"), format!("À faire par vous sur {s} · Fidelis vérifie que {sa} répond sous son nouveau nom"), "C'est fait, vérifier…"),
        (format!("Renommer {t} en {ta}, puis redémarrer"), "À faire par vous · les utilisateurs retrouvent leurs accès dès le redémarrage · rouvrez ensuite Fidelis et ce volet".into(), "C'est fait, vérifier…"),
        (format!("Contrôler les {n} partages par \\\\{ta}"), "Fidelis vérifie le nom, chaque partage et tous les droits".into(), "Contrôler…"),
        ("Essayer depuis un poste et terminer".into(), format!("À faire par vous : ouvrir quelques partages par \\\\{ta} depuis un poste habituel"), "Tout fonctionne, terminer…"),
    ]
}

/// Marche à suivre pour les gestes faits par l'utilisateur.
fn how(cfg: &Config, i: i32) -> (String, Vec<String>) {
    let (s, t, sa, ta) = (&cfg.source, &cfg.target, &cfg.source_after, &cfg.target_after);
    let v = |l: &[String]| l.to_vec();
    let me = if i == 1 { m::my_address(s) } else { None };
    match i {
        1 => (
            format!("Couper les accès des utilisateurs sur {s}"),
            v(&[
                format!("1. Prévenez les utilisateurs, puis ouvrez une session sur {s} avec un compte administrateur."),
                "2. Ouvrez une invite de commandes en administrateur (clic droit, « Exécuter en tant qu'administrateur »).".into(),
                "3. Vérifiez que le pare-feu Windows est actif, sinon la commande suivante n'aurait aucun effet :".into(),
                "> netsh advfirewall show currentprofile state".into(),
                format!("4. Fermez le partage de fichiers à tout le monde, sauf à ce serveur ({}) :", me.map_or("adresse introuvable".into(), |a| a.to_string())),
                me.map_or_else(|| format!("Fidelis n'a pas pu déterminer l'adresse de ce serveur vers {s}. Vérifiez que {s} répond, puis rouvrez cette fenêtre."), |a| format!("> {}", m::block_command(a))),
                "5. Fermez les connexions encore ouvertes. Un document non enregistré serait perdu : prévenez avant.".into(),
                "> net session /delete /y".into(),
                "6. Revenez ici et cliquez sur « C'est fait, vérifier… ». Vérifiez aussi, depuis un poste, qu'un partage ne s'ouvre plus.".into(),
                "Pour rouvrir les accès à tout moment :".into(),
                format!("> {}", m::unblock_command()),
                "Si le pare-feu est désactivé, ne l'activez pas en pleine production : fermez alors les sessions et demandez que personne ne se reconnecte. La comparaison qui suit détecte tout fichier modifié avant elle.".into(),
            ]),
        ),
        3 => (
            format!("Renommer {s} en {sa}"),
            v(&[
                format!("1. Sur {s}, ouvrez Panneau de configuration, Système, puis « Modifier les paramètres »."),
                format!("2. Cliquez sur « Modifier… », tapez {sa} comme nom d'ordinateur, sans toucher au domaine, validez, puis redémarrez."),
                "    Windows demande un compte qui a le droit de renommer un ordinateur du domaine.".into(),
                format!("    Autre façon, si les outils Active Directory sont installés, avec votre compte à la place de DOMAINE\\compte :"),
                format!("> netdom renamecomputer {s} /newname:{sa} /userd:DOMAINE\\compte /passwordd:* /reboot:10"),
                format!("3. Attendez la fin du redémarrage, puis vérifiez depuis ce serveur que \\\\{sa} s'ouvre. Les postes n'y ont plus accès : la règle de pare-feu reste en place."),
                "4. Revenez ici et cliquez sur « C'est fait, vérifier… ».".into(),
                "Si le nouveau nom n'est pas trouvé, attendez quelques minutes (Active Directory et DNS), ou tapez sur ce serveur :".into(),
                "> ipconfig /flushdns".into(),
            ]),
        ),
        4 => (
            format!("Renommer {t} en {ta}"),
            v(&[
                format!("1. Attendez que l'étape précédente soit validée : le nom {ta} doit être libre dans tout le domaine."),
                format!("2. Sur {t}, ouvrez PowerShell en administrateur et tapez, avec votre compte à la place de DOMAINE\\compte :"),
                format!("> Rename-Computer -NewName {ta} -DomainCredential DOMAINE\\compte -Restart"),
                "    Le serveur redémarre. Si Windows répond que le nom existe déjà, attendez quelques minutes que les contrôleurs de domaine se mettent à jour.".into(),
                "3. Rouvrez Fidelis en administrateur, puis ce volet avec son code : il reprend à cette étape.".into(),
                "4. Cliquez sur « C'est fait, vérifier… ».".into(),
                format!("Si {s} avait une adresse IP utilisée directement par une imprimante ou un logiciel, pensez à la reprendre ou à la corriger : l'IP ne suit pas le nom."),
            ]),
        ),
        _ => (
            "Essayer depuis un poste".into(),
            v(&[
                format!("1. Sur un poste habituel, fermez puis rouvrez la session Windows, et ouvrez \\\\{ta}."),
                "2. Ouvrez un partage courant, créez un fichier, modifiez-le, supprimez-le.".into(),
                "3. Vérifiez un partage qui doit être refusé à cette personne.".into(),
                "4. Vérifiez un lecteur réseau existant et un logiciel qui utilise le serveur.".into(),
                format!("5. Gardez {sa} éteint ou en lecture seule quelques semaines avant de vous en séparer."),
            ]),
        ),
    }
}

/// Quel compte est présenté à quel serveur.
fn presents(cfg: &Config, g: &Mig) -> String {
    let who = |u: SharedString| if u.trim().is_empty() { format!("votre session Windows ({})", session_user()) } else { format!("le compte {}", u.trim()) };
    format!("Fidelis se connecte à {} avec {}, et à {} avec {}.", cfg.source, who(g.get_acc_user1()), cfg.target, if g.get_acc_local() { "vos droits sur cet ordinateur".into() } else { who(g.get_acc_user2()) })
}

struct Ask {
    title: String,
    does: Vec<String>,
    safe: String,
    check: String,
    go: &'static str,
}
fn explain(p: &Panel, k: i32, g: &Mig) -> Ask {
    let (cfg, st) = (&p.cfg, &p.st);
    let (s, t, sa, ta) = (&cfg.source, &cfg.target, &cfg.source_after, &cfg.target_after);
    let read_only = format!("{s} est seulement lu : aucun fichier, aucun droit, aucun partage n'y est modifié. Les disques C: ne sont pas concernés.");
    let a = |title: String, does: Vec<String>, safe: &str, check: &str, go| Ask { title, does, safe: safe.into(), check: check.into(), go };
    match k {
        INVENTORY if inventory::how(cfg, st) == inventory::How::Target => a(
            format!("Vérifier la cible {t}"),
            vec![presents(cfg, g), format!("Il contrôle sur {t} les disques, la place disponible et les partages de même nom."), format!("L'inventaire de {s} est gardé : seuls les éléments qui étaient illisibles y sont relus. C'est en général très court.")],
            &format!("{read_only} Rien n'est écrit non plus sur {t}."),
            "Destination de chaque disque, place disponible, partages en double, membres des groupes.",
            "Vérifier la cible",
        ),
        INVENTORY if inventory::how(cfg, st) == inventory::How::Changes => a(
            format!("Actualiser l'inventaire de {s}"),
            vec![presents(cfg, g), format!("Il relit la liste des partages de {s} et parcourt tous les dossiers pour recompter les fichiers."), "Il ne relit que les droits changés depuis le dernier inventaire : c'est bien plus court que la première fois.".into(), "Il revérifie ensuite la cible.".into()],
            &format!("{read_only} Rien n'est écrit non plus sur {t}. Le rapport est rangé dans le dossier de Fidelis."),
            "Les mêmes points que le premier inventaire.",
            "Actualiser",
        ),
        INVENTORY => a(
            format!("Faire l'inventaire de {s}"),
            vec![presents(cfg, g), format!("Il lit la liste des partages de {s}, sauf ceux de C:."), "Il parcourt leurs dossiers pour compter les fichiers et lire les droits. Cela peut durer sur un gros serveur.".into(), "Il propose un dossier d'entrée sur la cible et liste les points à régler.".into()],
            &format!("{read_only} Rien n'est écrit non plus sur {t}. Le rapport est rangé dans le dossier de Fidelis."),
            "Place disponible, partages en double, dossiers illisibles, comptes locaux, membres des groupes, liens et fichiers chiffrés.",
            "Faire l'inventaire",
        ),
        INVENTORY_OK => a(
            "Valider l'inventaire et passer au test".into(),
            vec!["Les serveurs et les destinations des disques sont figés.".into(), "L'étape Test s'ouvre : vous y choisirez quelques partages.".into()],
            "Rien n'est copié à ce stade. Vous pourrez rouvrir l'inventaire jusqu'à la bascule.",
            &match st.inventory.as_ref().map(|i| i.points.iter().filter(|x| x.level == inventory::Level::AVoir).count()).unwrap_or(0) {
                0 => "Aucun point bloquant et rien à décider.".to_string(),
                n => format!("Aucun point bloquant. Il reste {n} point(s) « À DÉCIDER » : assurez-vous de les avoir lus."),
            },
            "Valider l'inventaire",
        ),
        TEST => a(
            format!("Tester sur {} partage(s)", cfg.test.len()),
            vec![format!("Fidelis copie sur {t} : {}.", cfg.test.join(", ")), "Chaque fichier est relu sur la cible et son empreinte SHA-256 est contrôlée avant d'être mis en place.".into(), "Les droits, propriétaires, dates et partages sont reproduits.".into(), "Tout est ensuite relu des deux côtés et comparé, contenu et droits.".into()],
            &format!("{read_only} Sur {t}, Fidelis ne touche qu'aux dossiers qu'il crée lui-même."),
            "0 écart entre la source et la cible. Sinon, les écarts sont affichés et l'étape ne peut pas être validée.",
            "Lancer le test",
        ),
        TEST_OK => a(
            "Valider le test et passer à la copie complète".into(),
            vec!["L'étape Copie et rattrapage s'ouvre.".into(), "La copie complète ne part pas toute seule : vous la lancerez quand vous voudrez.".into()],
            "Les partages de test restent sur la cible : ils ne seront pas recopiés.",
            &format!("La dernière comparaison donne 0 écart. {}", if st.trials.is_empty() { "Aucun essai d'utilisateur n'est noté : il est conseillé d'en faire au moins un.".into() } else { format!("{} essai(s) d'utilisateur noté(s), sans problème.", st.trials.len()) }),
            "Valider le test",
        ),
        FULL => a(
            "Lancer la copie complète".into(),
            vec![
                format!("Fidelis copie {} partages, {} fichiers, {}.", m::migrated_shares(cfg, st).len(), num(st.inventory.as_ref().map_or(0, |i| i.files)), human_bytes(st.inventory.as_ref().map_or(0, |i| i.bytes))),
                "Chaque fichier est relu et contrôlé (SHA-256), avec ses droits, son propriétaire et ses dates.".into(),
                "Le débit suit vos créneaux horaires, que vous pouvez changer pendant la copie.".into(),
                "Les fichiers ouverts par les utilisateurs sont notés et repris au rattrapage suivant.".into(),
            ],
            &format!("{read_only} Les utilisateurs continuent de travailler sur {s}. Laissez Fidelis ouvert pendant la copie."),
            "Un rapport liste chaque fichier copié avec son empreinte, et chaque erreur.",
            "Lancer la copie",
        ),
        CATCH_UP => a(
            "Rattraper les changements maintenant".into(),
            vec![format!("Fidelis parcourt tous les dossiers de {s} et copie ce qui a changé depuis la dernière passe."), "Windows date chaque changement, droits compris : seuls les fichiers changés sont rouverts, ce qui rend la passe bien plus courte.".into(), "Il met à jour les droits, les dates et les partages.".into(), format!("Il supprime de {t} ce qui a été supprimé de {s}, uniquement dans les dossiers de la migration.")],
            &read_only,
            "Chaque fichier repris est relu et contrôlé (SHA-256). Si un dossier de la source est illisible, rien n'y est supprimé sur la cible.",
            "Rattraper",
        ),
        COMPARE => a(
            "Tout comparer".into(),
            vec!["Fidelis relit entièrement le contenu des deux serveurs et calcule les empreintes SHA-256.".into(), "Il compare aussi les droits, les propriétaires et les partages.".into(), "Comptez à peu près la durée de la copie complète ; le débit suit vos réglages.".into()],
            "Rien n'est modifié, ni sur la source, ni sur la cible.",
            "Un fichier modifié par un utilisateur depuis la dernière passe apparaît comme un écart : c'est normal, le rattrapage suivant le reprendra.",
            "Comparer",
        ),
        PLAN => a(
            format!("Programmer le rattrapage chaque nuit à {}", g.get_nightly()),
            vec!["Fidelis crée une tâche dans le Planificateur de tâches Windows de ce serveur, avec les droits administrateur.".into(), "Chaque nuit, elle reprend les fichiers, droits, partages et suppressions de la journée.".into(), "Votre session Windows doit rester ouverte : vous pouvez vous déconnecter du bureau à distance, sans fermer la session.".into()],
            &format!("{read_only} La tâche s'arrête d'elle-même quand la bascule commence."),
            "Fidelis relit la tâche dans Windows pour confirmer qu'elle existe.",
            "Programmer",
        ),
        UNPLAN => a("Déprogrammer le rattrapage de nuit".into(), vec!["Fidelis supprime la tâche du Planificateur de tâches Windows.".into()], "Les fichiers déjà copiés restent en place.", "Fidelis relit Windows pour confirmer que la tâche n'existe plus.", "Déprogrammer"),
        COPY_OK => a(
            "Valider la copie et préparer la bascule".into(),
            vec!["Le rattrapage de nuit est déprogrammé, pour ne jamais écraser le nouveau serveur après la bascule.".into(), "L'étape Bascule s'ouvre, avec ses sept étapes à valider une par une.".into(), "Faites-le le jour de la bascule, ou lancez un rattrapage juste avant.".into()],
            &format!("{s} reste en service. Rien n'est coupé tant que vous ne le faites pas vous-même."),
            &match st.last_full.as_ref().map_or(0, |c| c.total) {
                0 => "La dernière passe est sans erreur et la comparaison complète donne 0 écart.".to_string(),
                n => format!("La dernière passe est sans erreur. La comparaison du {} montrait {} écart(s), normaux si des utilisateurs ont travaillé entre-temps. La dernière passe les reprendra, et la bascule exigera 0 écart.", st.last_full.as_ref().map(|c| c.date.clone()).unwrap_or_default(), num(n)),
            },
            "Valider la copie",
        ),
        11 => a("Contrôler la dernière passe".into(), vec!["Fidelis relit le résultat de la dernière passe et sa date.".into(), "Il vérifie que les deux serveurs répondent et que les noms prévus après la bascule sont corrects.".into()], "Rien n'est modifié.", "Une passe sans erreur dans les dernières 36 heures, pour que la coupure soit la plus courte possible.", "Contrôler"),
        12 => a(format!("Vérifier que plus personne n'utilise {s}"), vec![format!("Vous avez coupé les accès sur {s} (bouton « Voir comment »)."), format!("Fidelis demande à {s} la liste des sessions ouvertes.")], &format!("Fidelis ne coupe rien lui-même. Les accès se rouvrent à tout moment sur {s} avec la commande donnée par « Voir comment »."), "Aucune session d'utilisateur. L'heure de début de la coupure est notée.", "Vérifier"),
        13 => a(
            "Dernière passe et comparaison".into(),
            vec![format!("Fidelis vérifie encore qu'aucun utilisateur n'est connecté à {s}."), "Il reprend les derniers changements, à pleine vitesse, et contrôle chaque fichier copié (SHA-256).".into(), "Les partages qui existaient déjà sur la cible sous le même nom ouvrent maintenant la nouvelle copie ; leurs anciens dossiers restent en place.".into(), "Il compare ensuite tous les fichiers (présence, taille et date exacte), tous les partages, et relit les droits de tout ce qui a changé depuis le dernier contrôle.".into()],
            &read_only,
            "0 erreur, 0 fichier en attente et 0 écart. Sinon la bascule n'avance pas.",
            "Lancer la dernière passe",
        ),
        14 => a(format!("Vérifier que {s} est devenu {sa}"), vec![format!("Vous avez renommé et redémarré {s} (bouton « Voir comment »)."), format!("Fidelis se connecte à \\\\{sa} et lui demande son nom."), format!("Il vérifie que plus aucun serveur ne répond au nom {s}.")], "Rien n'est modifié.", &format!("{sa} répond sous ce nom et ses partages sont toujours là."), "Vérifier"),
        15 => a(format!("Vérifier que {t} est devenu {ta}"), vec![format!("Vous avez renommé et redémarré {t} (bouton « Voir comment »)."), format!("Fidelis se connecte à \\\\{ta} et lui demande son nom.")], "Rien n'est modifié.", &format!("{ta} est bien le nouveau serveur, avec les partages de la migration."), "Vérifier"),
        16 => a(format!("Contrôler les partages par \\\\{ta}"), vec![format!("Fidelis lit les partages de {ta} et de {sa}."), "Il compare les partages, puis les fichiers et leurs droits.".into(), "Les utilisateurs peuvent déjà travailler pendant ce contrôle.".into()], "Rien n'est modifié.", "Tous les partages et leurs droits sont identiques. Un fichier modifié par un utilisateur depuis la bascule est signalé, sans bloquer.", "Contrôler"),
        17 => a("Terminer la migration".into(), vec!["Vous confirmez que l'essai depuis un poste est bon.".into(), "Fidelis marque la migration comme terminée et ne copiera plus rien.".into()], &format!("{sa} garde toutes ses données. Conservez-le quelques semaines."), "", "Terminer"),
        ROLLBACK if renamed(st) => a(
            "Revenir en arrière".into(),
            vec![
                "Listez d'abord les changements des utilisateurs (bouton « Lister les changements… ») et mettez ces fichiers de côté.".into(),
                format!("Renommez {ta} en {t}, puis redémarrez-le."),
                format!("Renommez {sa} en {s}, puis redémarrez-le : les utilisateurs retrouvent l'ancien serveur."),
                format!("Sur {s}, rouvrez les accès en tapant en administrateur : {}", m::unblock_command()),
                "Rouvrez ce volet et validez ici : Fidelis vérifie les deux noms et revient à l'étape Copie.".into(),
            ],
            &format!("Fidelis ne renomme rien et ne copie rien. Attention : un rattrapage lancé après ce retour remettra {t} à l'image de {s} et effacera les changements faits depuis la bascule."),
            &format!("{s} et {t} répondent sous leur nom d'origine."),
            "C'est fait, vérifier",
        ),
        ROLLBACK => a(
            "Annuler la bascule".into(),
            vec![format!("Sur {s}, si vous aviez coupé les accès, tapez en administrateur : {}", m::unblock_command()), "Les utilisateurs retrouvent aussitôt leurs partages habituels.".into(), "Fidelis revient à l'étape Copie et rattrapage. Pensez à reprogrammer le rattrapage de nuit.".into()],
            "Aucune donnée n'est modifiée, d'un côté comme de l'autre.",
            &format!("{s} répond toujours sous son nom."),
            "Annuler la bascule",
        ),
        CHANGES => a("Lister les changements depuis la bascule".into(), vec![format!("Fidelis compare {sa} et {} : fichiers ajoutés, modifiés, supprimés, droits changés.", if st.target_renamed { ta } else { t })], "Rien n'est modifié.", "La liste complète est dans le rapport.", "Lister"),
        REOPEN => a(
            "Rouvrir l'inventaire".into(),
            vec!["Fidelis revient à la première étape : serveurs et destinations redeviennent modifiables.".into(), "Le test et la comparaison complète seront à refaire.".into(), "Le rattrapage de nuit est déprogrammé.".into()],
            "Ce qui est déjà copié reste sur la cible. Si vous changez une destination, l'ancienne copie y restera aussi : à vous de la supprimer.",
            "",
            "Rouvrir",
        ),
        CONNECT => a(
            "Se connecter aux deux serveurs".into(),
            vec![
                presents(cfg, g),
                "Il demande à chacun son nom et la liste de ses partages : Windows ne la donne en détail qu'à un administrateur.".into(),
                "Il affiche le résultat serveur par serveur. Si l'un des deux refuse, la cause est indiquée et ces comptes ne sont pas retenus.".into(),
                if g.get_acc_keep() { "Les mots de passe sont gardés dans le Gestionnaire d'identification de Windows, chiffrés pour votre session." } else { "Les mots de passe restent en mémoire et disparaissent quand vous fermez Fidelis." }.into(),
            ],
            "Rien n'est modifié sur les serveurs. Ces comptes ne servent qu'à ce volet : votre session Windows et vos lecteurs réseau ne changent pas.",
            "Les droits administrateur sur la source et sur la cible, chacune avec son compte.",
            "Se connecter",
        ),
        ADMIN => a("Relancer Fidelis en administrateur".into(), vec!["Windows demande votre accord.".into(), "Fidelis se ferme et se rouvre : ressaisissez le code pour revenir ici.".into()], "Rien n'est copié ni modifié.", "", "Relancer"),
        _ => {
            let d = p.disks.get(g.get_disk().max(0) as usize).cloned().unwrap_or_default();
            a(
                format!("Installer Fidelis sur {d}"),
                vec![format!("Fidelis se copie dans {d}FidelisCopy et contrôle chaque fichier copié (SHA-256)."), "Il se ferme et redémarre de là, en administrateur : ressaisissez le code pour revenir ici.".into(), "Ses réglages, rapports et journaux de migration seront rangés dans ce même dossier.".into()],
                "Rien n'est écrit sur C:, et la version installée reste en place. Les dossiers de la migration ne toucheront jamais à celui de Fidelis.",
                "",
                "Installer et relancer",
            )
        }
    }
}

/// Lance l'action validée dans un fil, et suit son avancement.
fn start(ui: &AppWindow, s: &Shared) {
    let g = ui.global::<Mig>();
    let mut p = s.borrow_mut();
    if p.run.is_some() {
        return;
    }
    let k = p.asked;
    let prog = Arc::new(Prog::default());
    let bytes = p.st.inventory.as_ref().map_or(0, |i| i.bytes);
    if [FULL, CATCH_UP, COMPARE, 13, 16, CHANGES].contains(&k) {
        prog.total_bytes.store(bytes, Relaxed);
    }
    p.run = Some((k, prog.clone(), Instant::now()));
    p.samples.clear();
    let out = p.out.clone();
    *out.lock().unwrap() = None;
    let shown = p.shown.clone();
    let access = p.access.clone();
    // Cible = cet ordinateur : aucun compte réseau n'est nécessaire.
    let typed = |u: SharedString, p: SharedString| connect::Typed { user: u.trim().into(), password: p.into() };
    let second = if g.get_acc_local() { Default::default() } else { typed(g.get_acc_user2(), g.get_acc_pw2()) };
    let login: Login = ([typed(g.get_acc_user1(), g.get_acc_pw1()), second], g.get_acc_keep());
    let (time, disk) = (g.get_nightly().to_string(), p.disks.get(g.get_disk().max(0) as usize).cloned().unwrap_or_default());
    g.set_res_kind(0);
    g.set_busy(true);
    g.set_paused(false);
    g.set_op(
        match k {
            CONNECT => "CONNEXION EN COURS",
            INVENTORY => "INVENTAIRE EN COURS",
            TEST => "TEST EN COURS",
            FULL => "COPIE COMPLÈTE EN COURS",
            CATCH_UP => "RATTRAPAGE EN COURS",
            13 => "DERNIÈRE PASSE EN COURS",
            COMPARE | 16 | CHANGES => "COMPARAISON EN COURS",
            _ => "VÉRIFICATION EN COURS",
        }
        .into(),
    );
    drop(p);
    let pr = prog.clone();
    std::thread::spawn(move || {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(k, &pr, &shown, &time, &disk, &login, &access)));
        *out.lock().unwrap() = Some(match r {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => (3, e, PathBuf::new()),
            Err(_) => (3, "Arrêt inattendu de l'opération. Relancez-la : ce qui est déjà copié et vérifié est conservé.".into(), PathBuf::new()),
        });
    });
    tick(ui, s);
    let timer = Rc::new(slint::Timer::default());
    let (w, s, t) = (ui.as_weak(), s.clone(), timer.clone());
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(400), move || {
        let Some(ui) = w.upgrade() else { return };
        if tick(&ui, &s) {
            t.stop();
        }
    });
}

/// Met à jour l'avancement. Vrai quand l'action est finie.
fn tick(ui: &AppWindow, s: &Shared) -> bool {
    let g = ui.global::<Mig>();
    let done = s.borrow().out.lock().unwrap().take();
    if let Some((kind, text, report)) = done {
        let k = s.borrow().asked;
        {
            let mut p = s.borrow_mut();
            p.run = None;
            if !report.as_os_str().is_empty() {
                p.report = report;
            }
        }
        g.set_busy(false);
        if (k == ADMIN || k == PORTABLE) && kind == 1 {
            let _ = slint::quit_event_loop();
            return true;
        }
        let before = g.get_stage();
        reload(ui, s);
        // Une étape validée ouvre la suivante.
        if g.get_stage() != before {
            g.set_view(g.get_stage());
            show(ui, s, false);
        }
        if (k == CONNECT || k == INVENTORY) && kind != 3 {
            g.set_acc_pw1("".into());
            g.set_acc_pw2("".into());
        }
        if kind == 3 {
            fail(&g, "L'opération n'a pas abouti", &text);
        } else {
            tell(&g, kind, text);
        }
        return true;
    }
    let mut p = s.borrow_mut();
    let Some((k, prog, t0)) = p.run.clone() else { return true };
    // La dernière passe se fait accès coupés : pleine vitesse. L'inventaire, lancé à la main, ne lit pas le contenu des fichiers. Les autres suivent les réglages, modifiables en route.
    prog.rate.store(if k == 13 || k == INVENTORY { 0 } else { p.cfg.rate_now() }, Relaxed);
    let (total, done, files) = (prog.total_bytes.load(Relaxed), prog.done_bytes.load(Relaxed), prog.files.load(Relaxed));
    let now = Instant::now();
    p.samples.push((now, done));
    p.samples.retain(|x| now.duration_since(x.0) < Duration::from_secs(20));
    // Une nouvelle phase remet le compteur à zéro.
    if p.samples.first().is_some_and(|x| x.1 > done) {
        p.samples.clear();
    }
    let speed = p.samples.first().map(|x| (done.saturating_sub(x.1)) as f64 / now.duration_since(x.0).as_secs_f64().max(0.4)).unwrap_or(0.0);
    let pct = if total > 0 { (done as f64 / total as f64).min(1.0) } else { 0.0 };
    g.set_pct(pct as f32);
    g.set_pct_text(if total > 0 { format!("{} %", (pct * 100.0) as u32) } else { format!("{} fichiers", num(files)) }.into());
    g.set_done_text(if total > 0 { format!("{} sur {}, {} fichiers", human_bytes(done.min(total)), human_bytes(total), num(files)) } else { human_bytes(done) }.into());
    let rate = prog.rate.load(Relaxed);
    let paused = prog.paused.load(Relaxed);
    let speed = if paused { 0.0 } else { speed };
    g.set_rate_text(format!("{}/s", human_bytes(speed as u64)).into());
    let sub = match rate {
        _ if paused => "en pause".to_string(),
        r if r < 0 => "en pause selon vos horaires".to_string(),
        0 => "sans limite".into(),
        r => format!("copie limitée à {r} Mo/s"),
    };
    // Fin du créneau en cours, sauf quand les créneaux ne s'appliquent pas.
    let sub = match p.cfg.rate_at(chrono::Local::now().time()).1 {
        Some(t) if !paused && k != 13 && k != INVENTORY => format!("{sub} jusqu'à {t}"),
        _ => sub,
    };
    g.set_rate_sub(sub.into());
    let eta = if total > done && speed > 1000.0 { human_duration((total - done) as f64 / speed) } else { "–".into() };
    g.set_eta(eta.into());
    g.set_eta_sub(format!("écoulé : {}", human_duration(t0.elapsed().as_secs_f64())).into());
    g.set_errors(prog.errors.load(Relaxed) as i32);
    let phase = if paused && !prog.stopped() { "En pause".to_string() } else { prog.phase.lock().unwrap().clone() };
    g.set_phase(phase.into());
    g.set_current(prog.current.lock().unwrap().as_str().into());
    let by = prog.by_volume.lock().unwrap().clone();
    let bars = match &p.st.inventory {
        Some(i) if [FULL, CATCH_UP, 13].contains(&k) => i
            .volumes
            .iter()
            .map(|v| {
                let d = by.get(&v.letter).copied().unwrap_or(0);
                let pct = if v.bytes == 0 { 1.0 } else { (d as f64 / v.bytes as f64).min(1.0) };
                MigBar { name: format!("{}:", v.letter).into(), detail: format!("{} partage(s), {} sur {}", num(v.shares), human_bytes(d.min(v.bytes)), human_bytes(v.bytes)).into(), pct: pct as f32 }
            })
            .collect(),
        _ => vec![],
    };
    g.set_bars(model(bars));
    false
}

/// Âge de la dernière passe, d'après sa date de départ.
fn hours_ago(started: &str) -> Option<i64> {
    let d = chrono::NaiveDateTime::parse_from_str(started, "%d/%m/%Y %H:%M:%S").ok()?;
    Some((chrono::Local::now().naive_local() - d).num_hours())
}

fn pass_outcome(r: &pass::PassResult) -> Outcome {
    let kind = if !r.errors.is_empty() { 3 } else if r.cancelled || !r.busy.is_empty() { 2 } else { 1 };
    (kind, format!("{}.", r.summary()), r.report.clone())
}

fn work(k: i32, prog: &Prog, shown: &Mutex<Option<compare::Comparison>>, time: &str, disk: &str, login: &Login, access: &Mutex<Vec<connect::Access>>) -> Result<Outcome, String> {
    let ok = |t: String| Ok((1, t, PathBuf::new()));
    if k == ADMIN {
        sys::relaunch_as_admin(None)?;
        return ok(String::new());
    }
    if k == PORTABLE {
        let root = Path::new(disk);
        if !root.is_dir() || m::is_system(disk) {
            return Err("Choisissez un autre disque que C:.".into());
        }
        let (dir, _) = portable::copy_app_to(root)?;
        sys::relaunch_as_admin(Some(&dir.join("fidelis.exe")))?;
        return ok(String::new());
    }
    if m::runs_on_system_disk() {
        return Err("Fidelis est installé sur C: : installez-le d'abord sur un autre disque.".into());
    }
    let _l = m::lock()?;
    let (mut cfg, mut st) = (m::load_config()?, m::load_state()?);
    if k == CONNECT || k == INVENTORY {
        cfg.validate()?;
        prog.set_phase("Connexion aux serveurs");
        let (l, r) = connect::connect(&mut cfg, &st, &login.0, login.1);
        *access.lock().unwrap() = l;
        r?;
        if k == CONNECT {
            return ok(format!("Connexion réussie : droits administrateur confirmés sur {} et sur {}.", cfg.source, cfg.target));
        }
    } else if k == ROLLBACK {
        connect::resume_original(&cfg)?;
    } else if ![INVENTORY_OK, TEST_OK, UNPLAN, REOPEN].contains(&k) {
        connect::resume(&cfg, &st)?;
    }
    prog.rate.store(if k == 13 || k == INVENTORY { 0 } else { cfg.rate_now() }, Relaxed);
    let need = |s: Stage| if st.stage == s { Ok(()) } else { Err("Cette action n'appartient pas à l'étape ouverte.".to_string()) };
    let all = m::migrated_shares(&cfg, &st);
    let done = |v: &str| Err::<Outcome, String>(format!("{v} : arrêté avant la fin."));
    match k {
        INVENTORY => {
            if st.stage == Stage::Bascule {
                return Err("L'inventaire ne se refait plus pendant la bascule.".into());
            }
            let key = format!("{} > {}", cfg.source.to_lowercase(), cfg.target.to_lowercase());
            if st.owned_source != key {
                st.owned.clear();
                st.owned_source = key;
            }
            let how = inventory::how(&cfg, &st);
            let i = inventory::run(&mut cfg, &st, prog)?;
            let what = if how == inventory::How::Target { "Cible vérifiée" } else { "Inventaire terminé" };
            let (n, b) = (i.shares.len(), i.blocking());
            cfg.test.retain(|t| i.shares.iter().any(|s| s.name == *t));
            st.inventory = Some(i);
            // Un point bloquant découvert après coup ramène à l'inventaire.
            if b > 0 {
                st.stage = Stage::Inventaire;
            }
            m::save_config(&cfg)?;
            m::save_state(&st)?;
            Ok(if b == 0 { (1, format!("{what} : {n} partage(s) hors C:, aucun point bloquant."), PathBuf::new()) } else { (2, format!("{what} : {n} partage(s) hors C:, {b} point(s) bloquant(s) à régler avant de continuer."), PathBuf::new()) })
        }
        INVENTORY_OK | TEST_OK | COPY_OK => {
            let (from, to) = match k {
                INVENTORY_OK => (Stage::Inventaire, Stage::Test),
                TEST_OK => (Stage::Test, Stage::Copie),
                _ => (Stage::Copie, Stage::Bascule),
            };
            need(from)?;
            let why = gate(&cfg, &st, stage_no(from)).1;
            if !why.is_empty() {
                return Err(why);
            }
            if k == COPY_OK {
                schedule::remove(m::TASK).map_err(|e| format!("Le rattrapage de nuit n'a pas pu être déprogrammé : {e}"))?;
                st.cutover = 0;
                st.cutover_start = String::new();
                if cfg.source_after.is_empty() && cfg.source.parse::<std::net::IpAddr>().is_err() {
                    let short = cfg.source.split('.').next().unwrap_or("").to_string();
                    cfg.source_after = format!("{}-old", short.chars().take(11).collect::<String>());
                    cfg.target_after = short;
                    m::save_config(&cfg)?;
                }
            }
            st.stage = to;
            m::save_state(&st)?;
            ok(["Inventaire validé. Choisissez maintenant quelques partages à tester.", "Test validé. Réglez les débits, puis lancez la copie complète.", "Copie validée. Suivez les étapes de la bascule dans l'ordre."][(k / 2 - 1).min(2) as usize].into())
        }
        TEST => {
            need(Stage::Test)?;
            let pick: Vec<_> = all.into_iter().filter(|s| cfg.test.contains(&s.name)).collect();
            st.last_test = None;
            let r = pass::run(&cfg, &mut st, &pick, pass::Kind::Test, prog)?;
            if r.cancelled {
                return done("Test");
            }
            if !r.errors.is_empty() {
                return Ok(pass_outcome(&r));
            }
            prog.done_bytes.store(0, Relaxed);
            let c = compare::run(&cfg, &st, &pick, true, None, prog)?;
            let o = (if c.ok() { 1 } else { 2 }, compared(&c), c.report.clone());
            let stopped = c.cancelled;
            st.last_test = (!stopped).then_some(c);
            m::save_state(&st)?;
            if stopped { done("Test") } else { Ok(o) }
        }
        FULL | CATCH_UP => {
            need(Stage::Copie)?;
            let kind = if k == FULL { pass::Kind::Complete } else { pass::Kind::Nuit };
            Ok(pass_outcome(&pass::run(&cfg, &mut st, &all, kind, prog)?))
        }
        COMPARE => {
            need(Stage::Copie)?;
            let mut c = compare::run(&cfg, &st, &all, true, None, prog)?;
            st.redo(&mut c);
            let o = (if c.ok() { 1 } else { 2 }, compared(&c), c.report.clone());
            if c.cancelled {
                return done("Comparaison");
            }
            st.last_full = Some(c);
            m::save_state(&st)?;
            Ok(o)
        }
        PLAN => {
            need(Stage::Copie)?;
            let lost = connect::not_kept(&cfg);
            if !lost.is_empty() {
                return Err(format!("La nuit, personne ne peut saisir le mot de passe de {}. Reconnectez-vous en cochant « Garder les mots de passe », puis programmez le rattrapage.", lost.join(" ni de ")));
            }
            cfg.nightly = time.trim().to_string();
            let s = schedule::Schedule { time: cfg.nightly.clone(), admin: true, ..schedule::Schedule::new(m::TASK) };
            schedule::apply(&s)?;
            m::save_config(&cfg)?;
            ok(format!("Rattrapage programmé chaque nuit à {}, et relu dans Windows.", cfg.nightly))
        }
        UNPLAN => {
            schedule::remove(m::TASK)?;
            ok("Le rattrapage de nuit est déprogrammé.".into())
        }
        REOPEN => {
            if st.stage == Stage::Bascule {
                return Err("Annulez d'abord la bascule.".into());
            }
            schedule::remove(m::TASK).map_err(|e| format!("Le rattrapage de nuit n'a pas pu être déprogrammé : {e}"))?;
            st.stage = Stage::Inventaire;
            st.last_test = None;
            st.last_full = None;
            m::save_state(&st)?;
            ok("L'inventaire est rouvert.".into())
        }
        ROLLBACK => {
            need(Stage::Bascule)?;
            for (now, name) in [(&cfg.source, "source"), (&cfg.target, "cible")] {
                let n = sys::server_name(now).map_err(|e| format!("{now} ne répond pas : {e}. Rien n'a été changé."))?.0;
                if now.parse::<std::net::IpAddr>().is_err() && !same_name(&n, now) {
                    return Err(format!("Le serveur {name} répond sous le nom {n} au lieu de {now}. Rien n'a été changé."));
                }
            }
            if renamed(&st) {
                let n = sys::shares(&cfg.source).map_err(|e| e.to_string())?;
                // Les partages de la source pointent vers ses propres disques, pas vers les destinations.
                let mine = all.iter().filter(|s| n.iter().any(|x| x.name.eq_ignore_ascii_case(&s.name) && x.path.eq_ignore_ascii_case(&s.path))).count();
                if mine < all.len() {
                    return Err(format!("{} ne présente pas tous ses partages d'origine : est-ce bien l'ancien serveur ? Rien n'a été changé.", cfg.source));
                }
            }
            st.stage = Stage::Copie;
            st.cutover = 0;
            st.cutover_start = String::new();
            st.source_renamed = false;
            st.target_renamed = false;
            m::save_state(&st)?;
            Ok((2, format!("Retour à l'étape Copie. Vérifiez depuis un poste que \\\\{} s'ouvre, puis reprogrammez le rattrapage de nuit.", cfg.source), PathBuf::new()))
        }
        CHANGES => {
            need(Stage::Bascule)?;
            let c = compare::run(&cfg, &st, &all, false, st.mark.as_ref(), prog)?;
            if c.cancelled {
                return done("Comparaison");
            }
            let o = (if c.ok() { 1 } else { 2 }, if c.ok() { "Aucun changement depuis la bascule.".into() } else { format!("{} changement(s) depuis la bascule : la liste complète est dans le rapport.", num(c.total)) }, c.report.clone());
            *shown.lock().unwrap() = Some(c);
            Ok(o)
        }
        _ => {
            need(Stage::Bascule)?;
            let step = k - CUT;
            if step != st.cutover as i32 {
                return Err("Les étapes se valident dans l'ordre.".into());
            }
            let r = cutover(step, &cfg, &mut st, prog, shown)?;
            if r.0 != 3 {
                st.cutover += 1;
                m::save_state(&st)?;
            }
            Ok(r)
        }
    }
}

fn compared(c: &compare::Comparison) -> String {
    if c.ok() {
        let quick = if c.skipped > 0 { format!(" {} fichiers n'ont connu aucun changement depuis le dernier contrôle : leurs droits n'ont pas été relus.", num(c.skipped)) } else { String::new() };
        format!("Comparaison terminée : {} fichiers et {} partage(s) identiques, droits compris.{quick}", num(c.files), c.shares.len())
    } else {
        format!("Comparaison terminée : {} écart(s) sur {} fichiers. Ils sont listés plus bas et dans le rapport.", num(c.total), num(c.files))
    }
}

/// Étapes de la bascule. Un bilan de niveau 3 laisse l'étape ouverte.
fn cutover(step: i32, cfg: &Config, st: &mut State, prog: &Prog, shown: &Mutex<Option<compare::Comparison>>) -> Result<Outcome, String> {
    let none = PathBuf::new;
    let shares = m::migrated_shares(cfg, st);
    let nobody = |st: &State| -> Result<(), String> {
        let l = sys::sessions(&cfg.source_host(st)).map_err(|e| format!("Les sessions de {} ne sont pas lisibles : {e}", cfg.source))?;
        if l.is_empty() {
            return Ok(());
        }
        let first: Vec<_> = l.iter().take(5).cloned().collect();
        Err(format!("{} session(s) encore ouverte(s) sur {} : {}{}.", l.len(), cfg.source, first.join(", "), if l.len() > 5 { "…" } else { "" }))
    };
    match step {
        0 => {
            if bad_name(&cfg.source_after) || bad_name(&cfg.target_after) {
                return Err("Noms après la bascule : 15 caractères au plus, lettres sans accent, chiffres et tirets.".into());
            }
            if same_name(&cfg.source_after, &cfg.target_after) || same_name(&cfg.source_after, &cfg.source) {
                return Err(format!("L'ancien serveur doit recevoir un nom nouveau, différent de {} et de {}.", cfg.source, cfg.target_after));
            }
            for h in [&cfg.source, &cfg.target] {
                sys::server_name(h).map_err(|e| format!("{h} ne répond pas : {e}"))?;
            }
            if !same_name(&cfg.source_after, &cfg.target) && sys::server_name(&cfg.source_after).is_ok() && !demo() {
                return Err(format!("Un ordinateur répond déjà au nom {} : choisissez un autre nom.", cfg.source_after));
            }
            let r = st.passes.last().ok_or("Aucune passe enregistrée.")?;
            let age = hours_ago(&r.started).unwrap_or(i64::MAX);
            if r.cancelled || !r.errors.is_empty() || age > 36 {
                return Err(format!("La dernière passe ({}) est trop ancienne ou incomplète. Annulez la bascule, lancez un rattrapage, puis revenez.", r.started));
            }
            Ok((1, format!("Dernière passe du {} sans erreur. Vous pouvez couper les accès à l'heure annoncée.", r.started), none()))
        }
        1 => {
            nobody(st)?;
            st.cutover_start = chrono::Local::now().format("%H h %M").to_string();
            Ok((1, format!("Plus aucune session d'utilisateur sur {}.", cfg.source), none()))
        }
        2 => {
            nobody(st)?;
            let r = pass::run(cfg, st, &shares, pass::Kind::Finale, prog)?;
            if !r.clean() {
                return Ok((3, format!("{}. La bascule n'avance pas tant que cette passe n'est pas parfaite.", r.summary()), r.report));
            }
            prog.done_bytes.store(0, Relaxed);
            let mut c = compare::run(cfg, st, &shares, false, st.mark.as_ref(), prog)?;
            st.redo(&mut c);
            m::save_state(st)?;
            let o = (if c.ok() { 1 } else { 3 }, compared(&c), c.report.clone());
            *shown.lock().unwrap() = Some(c);
            Ok(o)
        }
        3 => {
            let n = sys::server_name(&cfg.source_after).map_err(|e| format!("{} ne répond pas encore : {e}. Attendez la fin du redémarrage.", cfg.source_after))?.0;
            if !same_name(&n, &cfg.source_after) {
                return Err(format!("Ce serveur s'appelle encore {n}. Vérifiez le renommage et le redémarrage."));
            }
            let there = sys::shares(&cfg.source_after).map_err(|e| e.to_string())?;
            let miss = shares.iter().filter(|s| !there.iter().any(|x| x.name.eq_ignore_ascii_case(&s.name) && x.path.eq_ignore_ascii_case(&s.path))).count();
            if miss > 0 {
                return Err(format!("{} ne présente pas {miss} des partages attendus : est-ce bien l'ancien serveur ?", cfg.source_after));
            }
            if !demo() && sys::server_name(&cfg.target_after).is_ok_and(|x| same_name(&x.0, &cfg.target_after)) && !same_name(&cfg.target_after, &cfg.target) {
                return Err(format!("Un serveur répond encore au nom {}. Attendez quelques minutes, puis recommencez.", cfg.target_after));
            }
            st.source_renamed = true;
            Ok((1, format!("{} répond sous son nouveau nom, avec tous ses partages.", cfg.source_after), none()))
        }
        4 => {
            let n = sys::server_name(&cfg.target_after).map_err(|e| format!("{} ne répond pas encore : {e}", cfg.target_after))?.0;
            if !same_name(&n, &cfg.target_after) {
                return Err(format!("Ce serveur s'appelle encore {n}. Vérifiez le renommage et le redémarrage."));
            }
            let there = sys::shares(&cfg.target_after).map_err(|e| e.to_string())?;
            // Les partages doivent viser les dossiers créés par la migration : c'est bien le nouveau serveur.
            let miss = shares.iter().filter(|s| !there.iter().any(|x| x.name.eq_ignore_ascii_case(&s.name) && cfg.map(&s.path).is_some_and(|d| m::under(&x.path, &d)))).count();
            if miss > 0 {
                return Err(format!("{} ne présente pas {miss} des partages de la migration.", cfg.target_after));
            }
            st.target_renamed = true;
            Ok((1, format!("Le nouveau serveur répond au nom {} : les utilisateurs peuvent revenir.", cfg.target_after), none()))
        }
        5 => {
            let c = compare::run(cfg, st, &shares, false, st.mark.as_ref(), prog)?;
            if c.cancelled {
                return Err("Contrôle arrêté avant la fin.".into());
            }
            let bad: u64 = c.shares.iter().map(|s| s.share).sum();
            let (total, rep) = (c.total, c.report.clone());
            *shown.lock().unwrap() = Some(c);
            Ok(if bad > 0 {
                (3, format!("{bad} écart(s) sur les partages : voyez la liste plus bas."), rep)
            } else if total > 0 {
                (2, format!("Les {} partages et leurs droits sont en place. {} différence(s) sur des fichiers ou des droits depuis la bascule : normal si des utilisateurs travaillent déjà, à vérifier dans le rapport.", shares.len(), num(total)), rep)
            } else {
                (1, format!("Les {} partages, leurs fichiers et leurs droits sont identiques.", shares.len()), rep)
            })
        }
        _ => Ok((1, format!("Migration terminée. Conservez {} quelques semaines avant de vous en séparer.", cfg.source_after), none())),
    }
}
