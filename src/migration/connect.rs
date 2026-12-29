//! Connexion aux deux serveurs : un compte facultatif pour chacun, contrôle des droits, causes d'échec en clair.
//! Ces comptes ne servent qu'aux accès réseau de la migration ; Fidelis garde par ailleurs la session Windows ouverte.
use super::*;
use crate::remote::secrets;
use std::io;

const SECRETS: [&str; 2] = ["FidelisCopy:migration-source", "FidelisCopy:migration-cible"];
/// Comptes en cours : source, cible.
static LOGINS: Mutex<[Option<sys::Login>; 2]> = Mutex::new([None, None]);

/// Résultat du contrôle d'un serveur.
#[derive(Clone, Debug)]
pub struct Access {
    pub server: String,
    pub ok: bool,
    pub text: String,
}

/// « \\SRV\partage », « //srv/ », « srv » : garde seulement le nom du serveur.
pub fn clean_host(s: &str) -> String {
    let t = s.trim().trim_matches('"').trim();
    let t = t.strip_prefix(r"\\?\UNC\").unwrap_or(t).trim_start_matches(['\\', '/']);
    t.split(['\\', '/']).next().unwrap_or("").trim().to_string()
}

/// Compte complet : « DOMAINE\compte », « SERVEUR\compte » ou « compte@domaine ».
/// Sans domaine, celui de la session est ajouté ; « .\compte » désigne un compte local du serveur.
pub fn full_account(s: &str, domain: &str, host: &str) -> String {
    let s = s.trim();
    if let Some(n) = s.strip_prefix(".\\") {
        return format!("{host}\\{n}");
    }
    if s.is_empty() || s.contains(['\\', '@']) || domain.is_empty() { s.to_string() } else { format!("{domain}\\{s}") }
}

/// Cause d'un échec réseau, et quoi faire.
pub fn why(e: &io::Error, host: &str) -> String {
    let login = sys::who(host);
    // « SERVEUR\compte » : compte local, que Windows bride à distance.
    let local = login.as_ref().and_then(|u| u.split_once('\\')).is_some_and(|(d, _)| same_host(d, host));
    let who = login.map_or_else(|| "le compte de votre session Windows".to_string(), |u| format!("le compte {u}"));
    match e.raw_os_error().unwrap_or(0) {
        5 if local => format!("{host} répond, mais refuse les droits administrateur à distance pour {who}. Windows les retire aux comptes locaux, sauf au compte « Administrateur » intégré. Utilisez celui-ci ou un compte du domaine administrateur, ou lancez Fidelis directement sur {host}."),
        5 => format!("{host} répond, mais {who} n'y est pas administrateur. Utilisez un compte membre du groupe Administrateurs de ce serveur."),
        53 | 67 | 1231 | 1232 | 1722 | 2250 => format!("{host} est introuvable sur le réseau. Vérifiez l'orthographe du nom, que le serveur est allumé et que son pare-feu autorise le partage de fichiers."),
        86 | 1326 => format!("{host} refuse {who} : nom de compte ou mot de passe incorrect. Écrivez le compte sous la forme DOMAINE\\compte, ou SERVEUR\\compte pour un compte local."),
        1219 => format!("Windows est déjà connecté à {host} avec un autre compte. Fermez les fenêtres et lecteurs réseau ouverts sur ce serveur, puis recommencez."),
        1327 | 1328 | 1329 | 1385 => format!("{host} refuse {who} : une règle du domaine limite ce compte (horaires, postes autorisés ou type d'ouverture de session)."),
        1330 | 1907 => format!("{host} refuse {who} : son mot de passe a expiré ou doit être changé."),
        1331 => format!("{host} refuse {who} : ce compte est désactivé."),
        1909 => format!("{host} refuse {who} : ce compte est verrouillé après trop d'essais. Faites-le déverrouiller avant de recommencer."),
        1311 | 1355 | 1396 => format!("{host} ne peut pas vérifier {who} : aucun contrôleur du domaine n'est joignable, ou le nom du serveur ne correspond pas à celui du domaine. ({e})"),
        384 => format!("{host} ne parle que l'ancien protocole SMB 1, désactivé dans Windows. ({e})"),
        _ => format!("{host} ne répond pas comme prévu : {e}"),
    }
}

fn one(host: &str, name: &str) -> Access {
    let r = || -> Result<String, String> {
        let (_, a, b) = sys::server_name(host).map_err(|e| why(&e, name))?;
        // Windows ne donne cette liste détaillée qu'à un administrateur du serveur.
        let n = sys::shares(host).map_err(|e| why(&e, name))?.len();
        if host.is_empty() && cfg!(windows) && !crate::elevate::is_elevated() {
            return Err("Fidelis est sur ce serveur, mais sans droits administrateur : relancez-le en administrateur.".into());
        }
        Ok(format!("{}droits administrateur confirmés · {} · {n} partage(s)", if host.is_empty() { "c'est cet ordinateur, " } else { "" }, inventory::os_name((a, b))))
    }();
    let (ok, text) = match r {
        Ok(t) => (true, t),
        Err(t) => (false, t),
    };
    Access { server: name.to_string(), ok, text }
}

/// Contrôle les deux serveurs avec le compte en cours. Lecture seule.
pub fn check(cfg: &Config, st: &State) -> Vec<Access> {
    let name = |renamed: bool, a: &str, b: &str| if renamed { b.to_string() } else { a.to_string() };
    vec![
        one(&cfg.source_host(st), &name(st.source_renamed, &cfg.source, &cfg.source_after)),
        one(&cfg.target_host(st), &name(st.target_renamed, &cfg.target, &cfg.target_after)),
    ]
}

fn bind(cfg: &Config, l: &[Option<sys::Login>; 2], source_renamed: bool, target_renamed: bool) {
    // Pendant la bascule, le nom de la source passe à la cible : son compte change avec lui.
    let src: &[&String] = if source_renamed { &[&cfg.source_after] } else { &[&cfg.source, &cfg.source_after] };
    let tgt: &[&String] = if source_renamed || target_renamed { &[&cfg.target_after, &cfg.target] } else { &[&cfg.target] };
    let mut v = vec![];
    for (names, l) in [(src, &l[0]), (tgt, &l[1])] {
        if let Some(l) = l {
            v.extend(names.iter().filter(|n| !n.is_empty()).map(|n| (n.trim().to_string(), l.clone())));
        }
    }
    sys::bind(v);
}

/// Reprend les comptes choisis, si leurs mots de passe sont connus. Erreur claire sinon.
pub fn resume(cfg: &Config, st: &State) -> Result<(), String> {
    resume_as(cfg, st.source_renamed, st.target_renamed)
}
/// Comme `resume`, avec les noms d'avant la bascule (retour en arrière).
pub fn resume_original(cfg: &Config) -> Result<(), String> {
    resume_as(cfg, false, false)
}
fn resume_as(cfg: &Config, source_renamed: bool, target_renamed: bool) -> Result<(), String> {
    let mut l = LOGINS.lock().unwrap();
    let mut lost = vec![];
    for i in 0..2 {
        let u = &cfg.accounts[i];
        if u.is_empty() {
            l[i] = None;
        } else if !l[i].as_ref().is_some_and(|x| x.user() == u) {
            l[i] = match secrets::get(SECRETS[i]) {
                Some(p) => Some(sys::login(u, &p).map_err(|e| format!("Connexion avec {u} impossible : {e}"))?),
                None => {
                    lost.push(u.clone());
                    None
                }
            };
        }
    }
    bind(cfg, &l, source_renamed, target_renamed);
    if lost.is_empty() { Ok(()) } else { Err(format!("Ressaisissez le mot de passe de {} dans la carte « Connexion aux serveurs » : il n'a pas été gardé.", lost.join(" et de "))) }
}

/// Compte saisi pour un serveur. Compte vide : session Windows. Mot de passe vide : celui déjà connu pour ce compte.
#[derive(Clone, Default)]
pub struct Typed {
    pub user: String,
    pub password: String,
}

/// Essaie les comptes saisis sur les deux serveurs. Ils ne sont retenus que si les deux acceptent.
pub fn connect(cfg: &mut Config, st: &State, typed: &[Typed; 2], keep: bool) -> (Vec<Access>, Result<(), String>) {
    let old = LOGINS.lock().unwrap().clone();
    let mut new = [None, None];
    for i in 0..2 {
        let t = &typed[i];
        if t.user.is_empty() {
            continue;
        }
        let known = old[i].clone().filter(|l| l.user() == t.user);
        new[i] = Some(match known {
            Some(l) if t.password.is_empty() => l,
            _ => {
                let saved = if t.password.is_empty() && cfg.accounts[i] == t.user { secrets::get(SECRETS[i]) } else { None };
                let p = saved.unwrap_or_else(|| t.password.clone());
                if p.is_empty() {
                    return (vec![], Err(format!("Indiquez le mot de passe de {}.", t.user)));
                }
                match sys::login(&t.user, &p) {
                    Ok(l) => l,
                    Err(e) => return (vec![], Err(format!("Windows refuse le compte {} : {e}", t.user))),
                }
            }
        });
    }
    bind(cfg, &new, st.source_renamed, st.target_renamed);
    let l = check(cfg, st);
    let bad: Vec<_> = l.iter().filter(|a| !a.ok).map(|a| a.text.clone()).collect();
    if !bad.is_empty() {
        bind(cfg, &old, st.source_renamed, st.target_renamed);
        return (l, Err(bad.join("\n")));
    }
    *LOGINS.lock().unwrap() = new;
    let mut save = || -> Result<(), String> {
        for i in 0..2 {
            let (t, k) = (&typed[i], SECRETS[i]);
            let same = cfg.accounts[i] == t.user;
            cfg.accounts[i] = t.user.clone();
            if !keep || t.user.is_empty() || (!same && t.password.is_empty()) {
                secrets::delete(k)
            } else if !t.password.is_empty() {
                secrets::set(k, &t.user, &t.password)
            } else {
                Ok(())
            }
            .map_err(|e| format!("Coffre de Windows : {e}"))?;
        }
        save_config(cfg)
    };
    let r = save();
    (l, r)
}

/// Mots de passe encore demandés pour travailler sans personne devant l'écran.
pub fn not_kept(cfg: &Config) -> Vec<String> {
    (0..2).filter(|i| !cfg.accounts[*i].is_empty() && secrets::get(SECRETS[*i]).is_none()).map(|i| cfg.accounts[i].clone()).collect()
}
