//! Rapports de migration, à côté de ses réglages : les mêmes documents que pour une copie ordinaire
//! (journal texte, CSV, page HTML, manifeste et sceau), avec en plus le contrôle des droits.
use super::*;
use crate::engine::hash::hash_file;
use crate::engine::report::{hms, human_bytes, RunLog};
use crate::engine::HashAlgo;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write as _};

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}
fn cell(s: &str) -> String {
    // Un nom de fichier commençant par = + - @ ne doit pas devenir une formule dans Excel.
    let s = if s.starts_with(['=', '+', '-', '@']) { format!("'{s}") } else { s.to_string() };
    format!("\"{}\"", s.replace('"', "\"\""))
}
fn page(cfg: &Config, title: &str, body: &str) -> String {
    format!(
        r#"<!doctype html><html lang="fr"><meta charset="utf-8"><title>{t}</title><style>body{{font:15px Segoe UI,Arial,sans-serif;color:#0E1A3A;background:#F4F2EE;margin:32px auto;max-width:1100px;padding:0 20px}}h1{{font-size:26px}}h2{{font-size:18px;margin-top:28px}}table{{border-collapse:collapse;width:100%;background:#fff}}td,th{{border:1px solid #D8DDE8;padding:7px 10px;text-align:left;vertical-align:top;overflow-wrap:anywhere}}th{{background:#FFF6CC}}.ok{{color:#1C7A4F;font-weight:700}}.ko{{color:#B3261E;font-weight:700}}.d{{font-size:12px}}.d td:first-child,.d th:first-child{{white-space:nowrap}}.s td,.s th{{overflow-wrap:normal}}</style><h1>{t}</h1><p>De <b>{a}</b> vers <b>{b}</b> · Fidelis Copy {v}</p>{body}</html>"#,
        t = esc(title), a = esc(&cfg.source), b = esc(&cfg.target), v = env!("CARGO_PKG_VERSION")
    )
}
fn folder(now: &chrono::DateTime<chrono::Local>, name: &str) -> Result<PathBuf, String> {
    let d = dir().join("rapports").join(format!("{}_{name}", now.format("%Y-%m-%d_%Hh%Mm%S")));
    std::fs::create_dir_all(&d).map_err(|e| format!("Rapport : {e}"))?;
    Ok(d)
}
fn write(p: PathBuf, s: String) -> Result<PathBuf, String> {
    std::fs::write(&p, s).map_err(|e| format!("Rapport {} : {e}", p.display()))?;
    Ok(p)
}
fn list(out: &mut String, title: &str, v: &[String]) {
    if v.is_empty() {
        return;
    }
    let _ = write!(out, "<h2>{} ({})</h2><ul>", esc(title), v.len());
    for x in v.iter().take(5000) {
        let _ = write!(out, "<li>{}</li>", esc(x));
    }
    if v.len() > 5000 {
        let _ = write!(out, "<li>… et {} autres, tous dans le journal.</li>", v.len() - 5000);
    }
    out.push_str("</ul>");
}

/// Lignes montrées dans la page HTML : au-delà, un navigateur ne l'ouvrirait plus. Le journal et le CSV gardent tout.
const HTML_ROWS: usize = 5000;

/// Une ligne du journal : un fichier, un dossier, un partage ou un élément supprimé.
#[derive(Clone, Default)]
pub struct Line {
    pub code: &'static str,
    pub src: String,
    pub dst: String,
    pub size: u64,
    pub hash: String,
    /// Ce qui a été contrôlé sur les droits.
    pub rights: &'static str,
    pub detail: String,
}

/// Au-delà, un nouveau fichier est ouvert : le Bloc-notes et Excel (1 048 576 lignes) ne sauraient plus les afficher.
const PART: u64 = if cfg!(test) { 4 } else { 500_000 };
const CSV_HEAD: &str = "\u{feff}Statut;Source;Destination;Taille (octets);Algorithme;Empreinte;Droits NTFS;Détail\r\n";

struct Files {
    log: RunLog,
    /// Journaux et CSV déjà ouverts, dans l'ordre.
    logs: Vec<String>,
    csvs: Vec<String>,
    csv: BufWriter<File>,
    manifest: BufWriter<File>,
    rows: Vec<Line>,
    lines: u64,
    failed: Option<String>,
}

/// Journal d'une passe, écrit au fil de l'eau : il reste lisible même après une coupure de courant,
/// et des millions de fichiers ne remplissent pas la mémoire.
pub struct Journal {
    dir: PathBuf,
    files: Mutex<Files>,
}
const MANIFEST: &str = "manifeste.sha256";

impl Journal {
    pub fn new(cfg: &Config, now: &chrono::DateTime<chrono::Local>, kind: pass::Kind, shares: &[Share]) -> Result<Journal, String> {
        let d = folder(now, match kind { pass::Kind::Test => "test", pass::Kind::Complete => "copie-complete", pass::Kind::Nuit => "rattrapage", pass::Kind::Finale => "derniere-passe" })?;
        let bad = |e: std::io::Error| format!("Journal : {e}");
        let new = |n: &str| File::create(d.join(n)).map(BufWriter::new).map_err(bad);
        let (mut csv, manifest) = (new("rapport.csv")?, new(MANIFEST)?);
        csv.write_all(CSV_HEAD.as_bytes()).map_err(bad)?;
        let log = RunLog::create(&d.join("journal.log")).map_err(bad)?;
        log.line(&format!("DEBUT   {} · {} → {} · Fidelis Copy {}", kind.label(), cfg.source, cfg.target, env!("CARGO_PKG_VERSION")));
        log.line(&format!("        Le {} · poste {} · empreinte SHA-256, relue sur la cible après chaque copie", now.format("%d/%m/%Y"), sys::computer_name()));
        log.line("        Droits NTFS, propriétaire et audit repris de la source, puis relus sur la cible");
        for s in shares {
            log.line(&format!("        À copier : {}  ({} → {})", s.name, s.path, cfg.map(&s.path).unwrap_or_default()));
        }
        Ok(Journal { dir: d, files: Mutex::new(Files { log, logs: vec!["journal.log".into()], csvs: vec!["rapport.csv".into()], csv, manifest, rows: vec![], lines: 0, failed: None }) })
    }

    pub fn note(&self, s: &str) {
        self.files.lock().unwrap().log.line(&format!("        {s}"));
    }

    /// Ouvre la partie suivante du journal et du CSV.
    fn next_part(&self, f: &mut Files) -> std::io::Result<()> {
        let n = f.logs.len() + 1;
        let (l, c) = (format!("journal-{n}.log"), format!("rapport-{n}.csv"));
        let log = RunLog::create(&self.dir.join(&l))?;
        let mut csv = BufWriter::new(File::create(self.dir.join(&c))?);
        csv.write_all(CSV_HEAD.as_bytes())?;
        f.log.line(&format!("SUITE   dans {l}"));
        f.log.flush();
        f.csv.flush()?;
        (f.log, f.csv) = (log, csv);
        f.logs.push(l);
        f.csvs.push(c);
        Ok(())
    }

    pub fn add(&self, l: Line) {
        let mut s = format!("{:<7} ", l.code);
        if !l.hash.is_empty() {
            s.push_str(&format!("{}  ", l.hash));
        }
        s.push_str(&match (l.src.is_empty(), l.dst.is_empty()) {
            (false, false) => format!("{}  →  {}", l.src, l.dst),
            (true, _) => l.dst.clone(),
            _ => l.src.clone(),
        });
        if l.size > 0 {
            s.push_str(&format!("  ({})", human_bytes(l.size)));
        }
        if !l.rights.is_empty() {
            s.push_str(&format!("  [droits : {}]", l.rights));
        }
        if !l.detail.is_empty() {
            s.push_str(&format!("  : {}", l.detail));
        }
        let mut f = self.files.lock().unwrap();
        if f.lines > 0 && f.lines % PART == 0 {
            if let Err(e) = self.next_part(&mut f) {
                f.failed.get_or_insert(format!("Le journal est incomplet : {e}"));
            }
        }
        f.log.line(&s);
        let algo = if l.hash.is_empty() { "" } else { "SHA-256" };
        let mut r = write!(f.csv, "{};{};{};{};{algo};{};{};{}\r\n", l.code, cell(&l.src), cell(&l.dst), l.size, l.hash, cell(l.rights), cell(&l.detail));
        if r.is_ok() && !l.hash.is_empty() && l.code == "OK" {
            r = write!(f.manifest, "{} *{}\n", l.hash, l.dst);
        }
        if let Err(e) = r {
            f.failed.get_or_insert(format!("Le journal est incomplet : {e}"));
        }
        f.lines += 1;
        if f.rows.len() < HTML_ROWS {
            f.rows.push(l);
        }
    }

    /// Termine le journal, écrit la page HTML et scelle l'ensemble.
    pub fn finish(self, cfg: &Config, r: &mut pass::PassResult) -> Result<PathBuf, String> {
        let mut f = self.files.into_inner().unwrap();
        for e in [f.csv.flush(), f.manifest.flush()].into_iter().filter_map(|x| x.err()) {
            f.failed.get_or_insert(format!("Le journal est incomplet : {e}"));
        }
        r.errors.extend(f.failed.take());
        for (t, v) in [("ERREUR", &r.errors), ("REPRISE", &r.busy), ("LIEN", &r.links)] {
            if !v.is_empty() {
                f.log.line(&format!("BILAN   {} : {}", match t { "ERREUR" => "erreurs", "REPRISE" => "fichiers à reprendre à la prochaine passe", _ => "liens ni suivis ni copiés" }, v.len()));
                v.iter().for_each(|x| f.log.line(&format!("{t:<7} {x}")));
            }
        }
        if r.same > 0 {
            f.log.line(&format!("IDEM    {} fichier(s) déjà identiques sur la cible (contenu, dates et droits) : comptés, non détaillés{}", r.same, if r.skipped > 0 { format!(". {} n'ont pas été rouverts : aucun changement depuis le dernier contrôle", r.skipped) } else { String::new() }));
        }
        f.log.line(&format!("FIN     {} · {} · durée {}", r.summary(), human_bytes(r.bytes), hms(r.seconds as f64)));
        f.log.flush();

        let mut b = format!(
            "<p class={}>{}</p><table class=s><tr><th>Début<th>Durée<th>Copiés et vérifiés<th>Volume<th>Droits ou dates mis à jour<th>Déjà identiques<th>Supprimés de la cible<th>Partages créés ou corrigés<tr><td>{}<td>{}<td>{}<td>{}<td>{}<td>{}<td>{}<td>{}</table><p>Chaque fichier copié est relu sur la cible (SHA-256), et ses droits NTFS y sont relus et comparés à ceux de la source.</p><p>Documents : journal complet {} · tableau pour Excel {} · <a href={MANIFEST}>manifeste SHA-256</a> · <a href=SCEAU.txt>sceau</a></p>",
            if r.clean() { "ok" } else { "ko" },
            if r.clean() { "Copie fidèle, terminée sans erreur." } else if r.cancelled { "Arrêtée avant la fin." } else { "Terminée avec des éléments à reprendre." },
            r.started, hms(r.seconds as f64), r.copied, human_bytes(r.bytes), r.fixed, r.same, r.deleted, r.shares, links(&f.logs), links(&f.csvs)
        );
        if r.no_audit && cfg!(windows) {
            b.push_str("<p class=ko>Les réglages d'audit n'ont pas pu être lus partout.</p>");
        }
        list(&mut b, "Erreurs", &r.errors);
        list(&mut b, "Fichiers ouverts ou modifiés pendant la copie, à reprendre", &r.busy);
        list(&mut b, "Liens non suivis", &r.links);
        if !f.rows.is_empty() {
            let _ = write!(b, "<h2>Détail ({} ligne(s))</h2>", f.lines);
            if f.lines > f.rows.len() as u64 {
                let _ = write!(b, "<p>Les {} premières lignes sont affichées ici. Tout est dans le journal et dans le tableau pour Excel.</p>", f.rows.len());
            }
            b.push_str("<table class=d><tr><th>Résultat<th>Source<th>Destination<th>Taille<th>Droits NTFS<th>Empreinte SHA-256");
            for l in &f.rows {
                let d = if l.detail.is_empty() { String::new() } else { format!("<br><span style=white-space:normal>{}</span>", esc(&l.detail)) };
                let _ = write!(b, "<tr><td class={}>{}{d}<td>{}<td>{}<td>{}<td>{}<td>{}", if ["ERREUR", "REPRISE"].contains(&l.code) { "ko" } else { "ok" }, l.code, esc(&l.src), esc(&l.dst), if l.size > 0 { human_bytes(l.size) } else { String::new() }, esc(l.rights), l.hash);
            }
            b.push_str("</table>");
        }
        let p = write(self.dir.join("rapport.html"), page(cfg, r.kind.label(), &b))?;
        // Fichiers fermés avant de calculer leur empreinte.
        let (mut names, csvs) = (std::mem::take(&mut f.logs), std::mem::take(&mut f.csvs));
        drop(f);
        names.extend(csvs);
        names.extend(["rapport.html".into(), MANIFEST.into()]);
        seal(&self.dir, &names)?;
        Ok(p)
    }
}

fn links(names: &[String]) -> String {
    names.iter().map(|n| format!("<a href={n}>{n}</a>")).collect::<Vec<_>>().join(", ")
}

/// Empreinte de chaque document, pour prouver qu'il n'a pas été modifié ensuite.
fn seal(d: &Path, names: &[impl AsRef<str>]) -> Result<(), String> {
    let mut s = String::from("Fidelis Copy - sceau des documents de cette exécution (SHA-256)\r\n");
    for n in names.iter().map(|n| n.as_ref()) {
        let h = hash_file(HashAlgo::Sha256, &d.join(n)).map_err(|e| format!("Sceau : {e}"))?;
        let _ = write!(s, "{h}  {n}\r\n");
    }
    write(d.join("SCEAU.txt"), s).map(|_| ())
}

pub fn comparison(cfg: &Config, now: &chrono::DateTime<chrono::Local>, r: &compare::Comparison) -> Result<PathBuf, String> {
    let d = folder(now, "comparaison")?;
    let log = RunLog::create(&d.join("journal.log")).map_err(|e| format!("Journal : {e}"))?;
    log.line(&format!("DEBUT   Comparaison · {} et {} · Fidelis Copy {}", cfg.source, cfg.target, env!("CARGO_PKG_VERSION")));
    log.line(&format!("        Le {} · contenu comparé {} · droits NTFS, propriétaire et audit comparés un à un", now.format("%d/%m/%Y à %H:%M:%S"), if r.deep { "octet par octet (SHA-256)" } else { "par la taille et la date exacte" }));
    for s in &r.shares {
        log.line(&format!("PARTAGE {} : {} fichier(s) · écarts : contenu {}, droits NTFS {}, droits du partage {}", s.name, s.files, s.content, s.rights, s.share));
    }
    for x in &r.diffs {
        log.line(&format!("ECART   {:?} · {}  source : {}  cible : {}", x.what, x.path, x.source, x.target));
    }
    if r.skipped > 0 {
        log.line(&format!("IDEM    {} fichier(s) sans aucun changement depuis le dernier contrôle, droits compris : présence, taille et dates vérifiées, droits non relus", r.skipped));
    }
    log.line(&format!("FIN     {} écart(s) sur {} fichier(s) · durée {}{}", r.total, r.files, hms(r.seconds as f64), if r.cancelled { " · ARRÊTÉE" } else { "" }));
    log.flush();
    drop(log);
    let mut c = String::from("\u{feff}Type;Élément;Sur la source;Sur la cible\r\n");
    for x in &r.diffs {
        let _ = write!(c, "{:?};{};{};{}\r\n", x.what, cell(&x.path), cell(&x.source), cell(&x.target));
    }
    write(d.join("ecarts.csv"), c)?;
    let mut b = format!(
        "<p class={}>{} écart(s) sur {} fichiers{}</p><p>Contenu comparé {}. Durée : {} s.</p><table><tr><th>Partage<th>Fichiers<th>Contenu<th>Droits NTFS<th>Droits du partage",
        if r.ok() { "ok" } else { "ko" }, r.total, r.files,
        if r.cancelled { " (comparaison arrêtée avant la fin)" } else { "" },
        if r.deep { "octet par octet (SHA-256)" } else { "par la taille et la date exacte" }, r.seconds
    );
    if r.skipped > 0 {
        let _ = write!(b, "<p>{} fichiers sans aucun changement depuis le dernier contrôle, droits compris, sur les deux serveurs : présence, taille et dates vérifiées, droits non relus.</p>", r.skipped);
    }
    if !r.later.is_empty() {
        let _ = write!(b, "<p>Partages qui existaient déjà sur la cible et ouvriront la nouvelle copie à la bascule : {}.</p>", esc(&r.later.join(", ")));
    }
    let n = |x: u64| if x == 0 { "<span class=ok>identique</span>".to_string() } else { format!("<span class=ko>{x} écart(s)</span>") };
    for s in &r.shares {
        let _ = write!(b, "<tr><td>{}<td>{}<td>{}<td>{}<td>{}", esc(&s.name), s.files, n(s.content), n(s.rights), n(s.share));
    }
    b.push_str("</table>");
    if !r.diffs.is_empty() {
        let _ = write!(b, "<h2>Écarts</h2><p>Liste complète : <a href=ecarts.csv>ecarts.csv</a></p><table><tr><th>Élément<th>Sur la source<th>Sur la cible");
        for x in r.diffs.iter().take(2000) {
            let _ = write!(b, "<tr><td>{}<td>{}<td>{}", esc(&x.path), esc(&x.source), esc(&x.target));
        }
        b.push_str("</table>");
    }
    b.push_str("<p>Documents : <a href=journal.log>journal complet</a> · <a href=ecarts.csv>ecarts.csv</a> · <a href=SCEAU.txt>sceau</a></p>");
    let p = write(d.join("rapport.html"), page(cfg, "Comparaison des deux serveurs", &b))?;
    seal(&d, &["journal.log", "ecarts.csv", "rapport.html"])?;
    Ok(p)
}

pub fn inventory(cfg: &Config, i: &inventory::Inventory) -> Result<PathBuf, String> {
    use inventory::Level;
    let mut b = format!(
        "<p>{} · {} partages, {} fichiers, {}</p><p>Ce rapport ne cite aucun nom de fichier : seulement un total par dossier principal. Il contient des noms de comptes, de partages et de dossiers partagés. Le détail reste dans Fidelis, bouton « Voir ».</p>",
        esc(&i.date), i.shares.len(), i.files, human_bytes(i.bytes)
    );
    for (title, levels, none) in [("Bloquant", &[Level::Bloquant][..], "Rien ne bloque la suite."), ("À décider", &[Level::AVoir][..], "Aucune décision à prendre."), ("Pour information", &[Level::Info, Level::Ok][..], "")] {
        let l: Vec<_> = i.points.iter().filter(|p| levels.contains(&p.level)).collect();
        let _ = write!(b, "<h2>{title} ({})</h2>", l.len());
        if l.is_empty() {
            let _ = write!(b, "<p>{none}</p>");
        }
        for p in l {
            let (why, todo) = p.advice();
            let _ = write!(b, "<p><b class={}>{}</b><br>{}", if p.level == Level::Bloquant { "ko" } else { "" }, esc(&p.text), esc(why));
            if !todo.is_empty() {
                let _ = write!(b, "<br><b>À faire :</b> {}", esc(todo));
            }
            b.push_str("</p>");
            let s = p.summary();
            if !s.is_empty() {
                // Les longues listes restent repliées.
                let _ = write!(b, "<details{}><summary>Détail ({})</summary><ul>", if s.len() <= 10 && p.level != Level::Info { " open" } else { "" }, s.len());
                for x in &s {
                    let _ = write!(b, "<li>{}</li>", esc(x));
                }
                b.push_str("</ul></details>");
            }
        }
    }
    b.push_str("<h2>Partages</h2><table><tr><th>Nom<th>Dossier sur la source<th>Dossier sur la cible<th>Description");
    for s in &i.shares {
        let to = if i.missing.contains(&s.name) { "non repris : dossier absent".into() } else { cfg.map(&s.path).unwrap_or_else(|| "à définir".into()) };
        let _ = write!(b, "<tr><td>{}<td>{}<td>{}<td>{}", esc(&s.name), esc(&s.path), esc(&to), esc(&s.remark));
    }
    b.push_str("</table>");
    let d = dir().join("rapports");
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    write(d.join("inventaire.html"), page(cfg, "Inventaire de la source", &b))
}
