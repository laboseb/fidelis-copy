//! Rapports de migration : une page HTML lisible et un détail CSV, à côté des réglages de la migration.
use super::*;
use crate::engine::report::human_bytes;
use std::fmt::Write;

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
        r#"<!doctype html><html lang="fr"><meta charset="utf-8"><title>{t}</title><style>body{{font:15px Segoe UI,Arial,sans-serif;color:#0E1A3A;background:#F4F2EE;margin:32px auto;max-width:1100px;padding:0 20px}}h1{{font-size:26px}}h2{{font-size:18px;margin-top:28px}}table{{border-collapse:collapse;width:100%;background:#fff}}td,th{{border:1px solid #D8DDE8;padding:7px 10px;text-align:left;vertical-align:top;overflow-wrap:anywhere}}th{{background:#FFF6CC}}.ok{{color:#1C7A4F;font-weight:700}}.ko{{color:#B3261E;font-weight:700}}</style><h1>{t}</h1><p>De <b>{a}</b> vers <b>{b}</b> · Fidelis Copy {v}</p>{body}</html>"#,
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
    out.push_str("</ul>");
}

pub fn pass(cfg: &Config, now: &chrono::DateTime<chrono::Local>, r: &pass::PassResult, csv: &[(String, u64, String, &'static str)]) -> Result<PathBuf, String> {
    let d = folder(now, match r.kind { pass::Kind::Test => "test", pass::Kind::Complete => "copie-complete", pass::Kind::Nuit => "rattrapage", pass::Kind::Finale => "derniere-passe" })?;
    let mut c = String::from("\u{feff}Fichier;Taille;SHA-256;Résultat\r\n");
    for (p, n, h, s) in csv {
        let _ = write!(c, "{};{n};{h};{}\r\n", cell(p), cell(s));
    }
    write(d.join("fichiers.csv"), c)?;
    let mut b = format!(
        "<p class={}>{}</p><table><tr><th>Début<th>Durée<th>Copiés et vérifiés<th>Volume<th>Droits ou dates mis à jour<th>Déjà identiques<th>Supprimés de la cible<th>Partages créés ou corrigés<tr><td>{}<td>{} s<td>{}<td>{}<td>{}<td>{}<td>{}<td>{}</table><p>Le détail par fichier est dans <a href=fichiers.csv>fichiers.csv</a>.</p>",
        if r.clean() { "ok" } else { "ko" },
        if r.clean() { "Terminée sans erreur." } else if r.cancelled { "Arrêtée avant la fin." } else { "Terminée avec des éléments à reprendre." },
        r.started, r.seconds, r.copied, human_bytes(r.bytes), r.fixed, r.same, r.deleted, r.shares
    );
    if r.no_audit && cfg!(windows) {
        b.push_str("<p class=ko>Les réglages d'audit n'ont pas pu être lus partout.</p>");
    }
    list(&mut b, "Erreurs", &r.errors);
    list(&mut b, "Fichiers ouverts ou modifiés pendant la copie, à reprendre", &r.busy);
    list(&mut b, "Liens non suivis", &r.links);
    write(d.join("rapport.html"), page(cfg, r.kind.label(), &b))
}

pub fn comparison(cfg: &Config, now: &chrono::DateTime<chrono::Local>, r: &compare::Comparison) -> Result<PathBuf, String> {
    let d = folder(now, "comparaison")?;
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
    write(d.join("rapport.html"), page(cfg, "Comparaison des deux serveurs", &b))
}

pub fn inventory(cfg: &Config, i: &inventory::Inventory) -> Result<PathBuf, String> {
    let mut b = format!("<p>{} · {} partages, {} fichiers, {}</p><h2>Points à traiter</h2>", esc(&i.date), i.shares.len(), i.files, human_bytes(i.bytes));
    for p in &i.points {
        let _ = write!(b, "<p class={}>{}</p>", if p.level == inventory::Level::Bloquant { "ko" } else { "ok" }, esc(&p.text));
        if !p.list.is_empty() {
            b.push_str("<ul>");
            for x in &p.list {
                let _ = write!(b, "<li>{}</li>", esc(x));
            }
            b.push_str("</ul>");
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
