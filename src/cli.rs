//! Ligne de commande : copies scriptées, tâches planifiées, Windows Server.
use crate::engine::{self, report, CpuLevel, HashAlgo, Mode, Progress};
use crate::settings;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;

pub const USAGE: &str = "Fidelis Copy 1.9.0 - copie de fichiers rapide et vérifiée

UTILISATION
  fidelisc copy <source>... --to <destination> [options]
  fidelisc run \"<nom de tâche enregistrée>\" [--dry-run]
  fidelisc list                      Liste les tâches enregistrées
  fidelisc history                   Liste les 20 dernières exécutions
  fidelisc connexions                Liste les connexions aux serveurs (NAS, SFTP, WebDAV, FTP)
  fidelisc verify <dossier d'exécution>   Revérifie une copie passée
  fidelisc help

OPTIONS DE COPIE
  --to <dossier>        Destination ; répétez --to pour copier vers plusieurs destinations
  --name <nom>          Nom de la tâche (apparaît dans le journal et l'archive)
  --mode <m>            all | diff | sync | move        (défaut : paramètres)
  --hash <h>            sha256 | sha512 | blake3        (défaut : paramètres)
  --cpu <niveau>        discret | equilibre | maximal
  --threads <n>         Nombre de threads (0 = automatique)
  --exclude <motif>     Exclut un motif, ex. *.tmp (répétable)
  --exclude-list <nom>  Applique une liste d'exclusion enregistrée (répétable)
  --limit <Mo/s>        Limite de débit
  --no-verify           Ne relit pas la destination
  --acl                 Copie les droits NTFS des fichiers et des dossiers
  --open-files          Copie aussi les fichiers ouverts dans un autre programme, depuis un
                        cliché instantané du disque (droits administrateur)
  --no-open-files       Ne copie pas les fichiers verrouillés : ils sont notés en erreur
  --dry-run             Simulation : n'écrit rien
  --no-archive          Ne crée pas l'archive .zip
  --save                Enregistre aussi la tâche sous son nom
  --oui-je-veux-deplacer  Obligatoire avec --mode move (sauf --dry-run) :
                        le déplacement supprime les fichiers de la source

CODES DE RETOUR
  0 succès · 1 terminé avec erreurs · 2 commande invalide · 3 annulé

EXEMPLES
  fidelisc copy \"D:\\Projets\" --to \"\\\\NAS\\Sauvegardes\" --name \"Projets\" --mode diff
  fidelisc run \"Sauvegarde Projets\"
  fidelisc copy \"D:\\Photos\" --to \"distant://NAS Synology/Photos\" --mode sync

DESTINATION SUR UN SERVEUR
  --to \"distant://<connexion>/<dossier>\"  La connexion (adresse, compte, empreinte du
  serveur) se crée dans l'application : Paramètres > Connexions. Le mot de passe reste
  dans le Gestionnaire d'identification de Windows du compte qui lance la copie.
";

pub fn main(args: Vec<String>) -> i32 {
    let Some(cmd) = args.first() else {
        print!("{USAGE}");
        return 2;
    };
    match cmd.to_lowercase().as_str() {
        "help" | "-h" | "--help" | "/?" => {
            print!("{USAGE}");
            0
        }
        "connexions" | "connections" => {
            let all = crate::remote::load_all();
            if all.is_empty() {
                println!("Aucune connexion. Créez-en une dans l'application : Paramètres > Connexions.");
            }
            for c in all {
                let pass = if crate::remote::secrets::get(&c.secret_key()).is_some() { "mot de passe enregistré" } else { "sans mot de passe enregistré" };
                println!("{}  ·  {}  ·  {}", c.name, c.describe(), pass);
            }
            0
        }
        "list" => {
            for t in settings::load_tasks() {
                println!("{}  ·  {}  ·  {} source(s) → {}", t.name, t.mode.label(), t.sources.len(), t.dest_display());
            }
            0
        }
        "history" => {
            for s in settings::history().into_iter().take(20) {
                println!(
                    "{}  {}  {} fichiers  {} erreur(s)  {}",
                    s.started,
                    s.task.name,
                    s.files_ok,
                    s.errors,
                    s.run_dir.display()
                );
            }
            0
        }
        "verify" => {
            let Some(dir) = args.get(1) else {
                eprintln!("Indiquez le dossier d'exécution (voir « fidelisc history »).");
                return 2;
            };
            let p = Progress::new();
            match engine::copy::reverify(&PathBuf::from(dir), p) {
                Ok((ok, bad, problems)) => {
                    for l in &problems {
                        println!("{l}");
                    }
                    println!("Conformes : {ok} · En écart : {bad}");
                    if bad == 0 {
                        0
                    } else {
                        1
                    }
                }
                Err(e) => {
                    eprintln!("Revérification impossible : {e}");
                    2
                }
            }
        }
        "run" => {
            let Some(name) = args.get(1) else {
                eprintln!("Indiquez le nom de la tâche.");
                return 2;
            };
            // Passe de nuit du volet « Migration de serveur », lancée par le Planificateur de tâches.
            if name == crate::migration::TASK && args.iter().any(|a| a == "--planifiee") {
                return crate::migration::nightly();
            }
            let Some(mut t) = settings::find_task(name) else {
                eprintln!("Tâche « {name} » introuvable. Tâches : fidelisc list");
                return 2;
            };
            if args.iter().any(|a| a == "--dry-run") {
                t.dry_run = true;
            }
            t.origin = if args.iter().any(|a| a == "--planifiee") { "planifiee" } else { "commande" }.into();
            execute(t)
        }
        "copy" => match parse_copy(&args[1..]) {
            Ok((t, save)) => {
                if save {
                    if let Err(e) = settings::save_task(&t) {
                        eprintln!("Enregistrement de la tâche impossible : {e}");
                    }
                }
                execute(t)
            }
            Err(e) => {
                eprintln!("{e}\n\nVoir : fidelisc help");
                2
            }
        },
        other => {
            eprintln!("Commande inconnue : {other}\n");
            print!("{USAGE}");
            2
        }
    }
}

fn parse_copy(a: &[String]) -> Result<(engine::TaskSpec, bool), String> {
    let s = settings::load_settings();
    let mut sources = vec![];
    let mut dest: Option<PathBuf> = None;
    let mut more: Vec<PathBuf> = vec![];
    let mut t = settings::task_from_settings(&s, "", vec![], PathBuf::new());
    let mut save = false;
    let mut move_ok = false;
    let mut i = 0;
    let val = |i: &mut usize| -> Result<String, String> {
        *i += 1;
        a.get(*i).cloned().ok_or_else(|| format!("Valeur manquante après {}", a[*i - 1]))
    };
    while i < a.len() {
        match a[i].as_str() {
            "--to" => {
                let d = PathBuf::from(val(&mut i)?);
                if dest.is_none() {
                    dest = Some(d);
                } else {
                    more.push(d);
                }
            }
            "--exclude-list" => t.exclude_lists.push(val(&mut i)?),
            "--name" => t.name = val(&mut i)?,
            "--mode" => t.mode = Mode::parse(&val(&mut i)?).ok_or("Mode inconnu (all, diff, sync, move)")?,
            "--hash" => t.algo = HashAlgo::parse(&val(&mut i)?).ok_or("Algorithme inconnu (sha256, sha512, blake3)")?,
            "--cpu" => t.cpu = CpuLevel::parse(&val(&mut i)?).ok_or("Niveau inconnu (discret, equilibre, maximal)")?,
            "--threads" => t.threads = val(&mut i)?.parse().map_err(|_| "Nombre de threads invalide")?,
            "--exclude" => t.excludes.push(val(&mut i)?),
            "--limit" => t.bandwidth_mbs = val(&mut i)?.parse().map_err(|_| "Limite invalide")?,
            "--no-verify" => t.verify = false,
            "--acl" => t.copy_acl = true,
            "--open-files" => t.open_files = true,
            "--no-open-files" => t.open_files = false,
            "--dry-run" => t.dry_run = true,
            "--no-archive" => t.archive = false,
            "--save" => save = true,
            "--oui-je-veux-deplacer" => move_ok = true,
            "--planifiee" => t.origin = "planifiee".into(),
            x if x.starts_with("--") => return Err(format!("Option inconnue : {x}")),
            x => sources.push(PathBuf::from(x)),
        }
        i += 1;
    }
    if sources.is_empty() {
        return Err("Aucune source indiquée.".into());
    }
    let first = target(dest.ok_or("Destination manquante (--to).")?)?;
    t.dest = first.dest;
    t.remote = first.remote;
    if t.name.is_empty() {
        t.name = format!("Copie du {}", chrono::Local::now().format("%d-%m-%Y %H:%M"));
    }
    t.sources = sources;
    if t.origin.is_empty() {
        t.origin = "commande".into();
    }
    t.more_dests = more.into_iter().map(target).collect::<Result<_, _>>()?;
    if t.mode == Mode::Move && !t.more_dests.is_empty() {
        return Err("Le mode move n'accepte qu'une seule destination (--to).".into());
    }
    if t.mode == Mode::Move && !t.dry_run && !move_ok {
        return Err("Le mode move SUPPRIME les fichiers de la source après copie et vérification.\nAjoutez --oui-je-veux-deplacer pour confirmer, ou --dry-run pour simuler.".into());
    }
    Ok((t, save))
}

/// Valeur de --to : dossier, ou `distant://<connexion>/<dossier>` pour un serveur.
fn target(d: PathBuf) -> Result<engine::DestTarget, String> {
    let s = d.to_string_lossy();
    if !s.starts_with(crate::remote::SCHEME) {
        return Ok(engine::DestTarget { dest: d, remote: String::new() });
    }
    let (conn, path) = crate::remote::parse_display(&s).ok_or("Destination distante incomplète : distant://<connexion>/<dossier>")?;
    if !crate::remote::load_all().iter().any(|c| c.name == conn) {
        return Err(format!("Connexion « {conn} » inconnue (fidelisc connexions donne la liste)."));
    }
    Ok(engine::DestTarget { dest: PathBuf::from(path), remote: conn })
}

#[cfg(test)]
#[test]
fn remote_target_is_never_a_local_folder() {
    assert_eq!(target("D:/Sauvegardes".into()).unwrap().remote, "");
    assert!(target("distant://NAS".into()).is_err());
    assert!(target("distant://connexion inconnue/x".into()).unwrap_err().contains("inconnue"));
}

fn fidelis_mail_after_run(sum: &mut engine::RunSummary) -> Option<String> {
    crate::mail::after_run(sum)
}

fn execute(mut t: engine::TaskSpec) -> i32 {
    let s = settings::load_settings();
    if let Err(e) = settings::Policy::load().apply_task(&mut t) {
        eprintln!("{e}");
        return 2;
    }
    let p = Progress::new();
    let p2 = p.clone();
    let name = t.name.clone();
    println!("Tâche « {name} » : analyse…");
    let h = std::thread::spawn(move || engine::run_all(&t, p2, &settings::data_dir(), &s.archive_dir));
    let mut last = 0u64;
    while !h.is_finished() {
        std::thread::sleep(Duration::from_millis(1000));
        let done = p.copied_bytes.load(Ordering::Relaxed);
        let total = p.total_bytes.load(Ordering::Relaxed).max(1);
        if !p.scanning.load(Ordering::Relaxed) {
            eprint!(
                "\r  {:>3} %  {}/{} fichiers  {}/s        ",
                done * 100 / total,
                p.done_files.load(Ordering::Relaxed),
                p.total_files.load(Ordering::Relaxed),
                report::human_bytes(done.saturating_sub(last))
            );
        }
        last = done;
    }
    eprintln!();
    match h.join() {
        Ok(Ok(sums)) => {
            let several = sums.len() > 1;
            let mut code = 0;
            for (n, mut sum) in sums.into_iter().enumerate() {
                if several {
                    println!("— Destination {} : {}", n + 1, sum.task.dest_display());
                }
                if let Some(st) = fidelis_mail_after_run(&mut sum) {
                    println!("{st}");
                }
                println!(
                    "{} fichiers copiés et vérifiés · {} identiques · {} erreur(s) · {} en {} ({:.0} Mo/s)",
                    sum.files_ok,
                    sum.files_same,
                    sum.errors,
                    report::human_bytes(sum.bytes),
                    report::human_duration(sum.seconds),
                    sum.speed_mbs()
                );
                if sum.files_snapshot > 0 {
                    println!("Dont {} fichier(s) ouvert(s), copié(s) depuis un cliché instantané du disque", sum.files_snapshot);
                }
                if let Some(sp) = &sum.space {
                    println!("{}", sp.line());
                }
                println!("Journal : {}", sum.run_dir.join("journal.log").display());
                if let Some(a) = &sum.archive {
                    println!("Archive : {}", a.display());
                }
                let c = if sum.cancelled {
                    3
                } else if sum.errors > 0 || !sum.space_ok() {
                    1
                } else {
                    0
                };
                code = code.max(c);
            }
            code
        }
        Ok(Err(e)) => {
            eprintln!("Erreur : {e}");
            1
        }
        Err(_) => 1,
    }
}
