//! Journal, rapports (CSV, HTML, manifeste), sceau et archive .zip.
use super::fsutil::display;
use super::hash::{hash_file, HashAlgo};
use super::{FileRecord, RunSummary, Status};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct RunLog {
    w: Mutex<BufWriter<File>>,
}

impl RunLog {
    pub fn create(p: &Path) -> io::Result<RunLog> {
        let f = File::create(p)?;
        let mut w = BufWriter::new(f);
        w.write_all("\u{feff}".as_bytes())?; // BOM : accents corrects dans le Bloc-notes
        Ok(RunLog { w: Mutex::new(w) })
    }
    pub fn line(&self, s: &str) {
        let t = chrono::Local::now().format("%H:%M:%S");
        if let Ok(mut w) = self.w.lock() {
            let _ = write!(w, "[{t}] {s}\r\n");
        }
    }
    pub fn record(&self, r: &FileRecord) {
        let s = match &r.status {
            Status::Ok | Status::Copied | Status::Moved => format!("{:<7} {}  {}  →  {}  ({})", r.status.code(), r.hash, r.src, r.dst, human_bytes(r.size)),
            Status::Same => format!("{:<7} {}  (déjà identique, ignoré)", "IDEM", r.src),
            Status::Deleted => format!("{:<7} {}  (absent de la source)", "SUPPR", r.dst),
            Status::RolledBack => format!("{:<7} {}  (effacé après l'arrêt d'urgence)", "EFFACE", r.dst),
            Status::Planned(what) => format!("{:<7} {} : {}  →  {}", "SIMUL", what, r.src, r.dst),
            Status::Error(e) => format!("{:<7} {}  →  {}  : {}", "ERREUR", r.src, r.dst, e),
        };
        let s = if r.snapshot.is_empty() { s } else { format!("{s}  [{}]", r.snapshot_note().to_uppercase()) };
        let s = if r.retries > 0 { format!("{s}  [{} nouvelle(s) tentative(s)]", r.retries) } else { s };
        self.line(&s);
    }
    pub fn flush(&self) {
        if let Ok(mut w) = self.w.lock() {
            let _ = w.flush();
        }
    }
}

pub fn safe_name(s: &str) -> String {
    let t: String = s
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    let mut t2 = String::new();
    for c in t.chars() {
        if !(c == '-' && t2.ends_with('-')) {
            t2.push(c);
        }
    }
    let t = t2.trim_matches('-').to_string();
    let t: String = t.chars().take(60).collect();
    if t.is_empty() {
        "copie".into()
    } else {
        t
    }
}

pub fn human_bytes(b: u64) -> String {
    let units = ["o", "Ko", "Mo", "Go", "To"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} o")
    } else {
        format!("{:.1} {}", v, units[i]).replace('.', ",")
    }
}

pub fn human_duration(s: f64) -> String {
    if s < 10.0 {
        return format!("{:.1} s", s.max(0.0)).replace('.', ",");
    }
    let s = s.round() as u64;
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min {:02} s", s / 60, s % 60)
    } else {
        format!("{} h {:02} min", s / 3600, (s % 3600) / 60)
    }
}

/// Durée au format h:mm:ss.
pub fn hms(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn csv_field(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn status_text(s: &Status) -> String {
    match s {
        Status::Ok => "Copié et vérifié".into(),
        Status::Copied => "Copié (non vérifié)".into(),
        Status::Same => "Identique, ignoré".into(),
        Status::Moved => "Déplacé et vérifié".into(),
        Status::Deleted => "Supprimé de la destination".into(),
        Status::RolledBack => "Effacé après l'arrêt d'urgence".into(),
        Status::Planned(w) => format!("Simulation : {w}"),
        Status::Error(e) => format!("Erreur : {e}"),
    }
}

/// Écrit les rapports, scelle le journal et crée l'archive si demandé.
pub fn finalize(summary: &mut RunSummary, records: &[FileRecord], log: &RunLog, archive_dir: &Path) -> io::Result<()> {
    let dir = summary.run_dir.clone();
    let algo = summary.task.algo;
    log.line(&format!(
        "FIN    {} fichiers copiés{} · {} identiques · {} supprimés · {} erreur(s) · {} · durée {} · {:.0} Mo/s{}",
        summary.files_ok,
        if summary.files_snapshot > 0 { format!(" (dont {} ouvert(s), depuis un cliché)", summary.files_snapshot) } else { String::new() },
        summary.files_same,
        summary.files_deleted,
        summary.errors,
        human_bytes(summary.bytes),
        hms(summary.seconds),
        summary.speed_mbs(),
        if summary.cancelled { " · ANNULÉE" } else { "" }
    ));
    log.flush();

    // Manifeste au format standard (vérifiable avec sha256sum, b3sum…).
    let manifest = dir.join(format!("manifeste.{}", algo.ext()));
    let mut m = BufWriter::new(File::create(&manifest)?);
    for r in records.iter().filter(|r| !r.hash.is_empty()) {
        write!(m, "{} *{}\n", r.hash, r.dst)?;
    }
    m.flush()?;

    let csv = dir.join("rapport.csv");
    let mut c = BufWriter::new(File::create(&csv)?);
    c.write_all("\u{feff}".as_bytes())?;
    write!(c, "Statut;Source;Destination;Taille (octets);Algorithme;Empreinte;Détail\r\n")?;
    for r in records {
        let detail = match &r.status {
            Status::Error(e) => e.clone(),
            Status::Planned(w) => w.clone(),
            _ if !r.snapshot.is_empty() => r.snapshot_note(),
            _ if r.retries > 0 => format!("{} nouvelle(s) tentative(s)", r.retries),
            _ => String::new(),
        };
        write!(c, "{};{};{};{};{};{};{}\r\n", r.status.code(), csv_field(&r.src), csv_field(&r.dst), r.size, algo.label(), r.hash, csv_field(&detail))?;
    }
    c.flush()?;

    std::fs::write(dir.join("fichiers.json"), serde_json::to_vec(records)?)?;
    std::fs::write(dir.join("rapport.html"), html_report(summary, records))?;

    // Sceau : empreinte SHA-256 de chaque document produit.
    let mut seal = String::from("Fidelis Copy - sceau des documents de cette exécution (SHA-256)\r\n");
    for name in ["journal.log", "rapport.csv", "rapport.html", "fichiers.json"] {
        let h = hash_file(HashAlgo::Sha256, &dir.join(name))?;
        if name == "journal.log" {
            summary.log_seal = h.clone();
        }
        seal.push_str(&format!("{h}  {name}\r\n"));
    }
    let mh = hash_file(HashAlgo::Sha256, &manifest)?;
    seal.push_str(&format!("{mh}  {}\r\n", manifest.file_name().unwrap().to_string_lossy()));
    std::fs::write(dir.join("SCEAU.txt"), seal)?;

    if summary.task.archive && !summary.task.dry_run {
        std::fs::create_dir_all(archive_dir)?;
        let zp = archive_dir.join(format!("{}.zip", summary.id));
        write_zip(&zp, &dir)?;
        summary.archive = Some(zp);
    }
    std::fs::write(dir.join("resume.json"), serde_json::to_vec_pretty(summary)?)?;
    Ok(())
}

pub fn write_zip(zp: &Path, dir: &Path) -> io::Result<()> {
    let f = File::create(zp)?;
    let mut z = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut names: Vec<PathBuf> = std::fs::read_dir(dir)?.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
    names.sort();
    for p in names {
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        z.start_file(name, opts).map_err(io::Error::other)?;
        let data = std::fs::read(&p)?;
        z.write_all(&data)?;
    }
    z.finish().map_err(io::Error::other)?;
    Ok(())
}

pub fn load_records(run_dir: &Path) -> io::Result<Vec<FileRecord>> {
    let d = std::fs::read(run_dir.join("fichiers.json"))?;
    serde_json::from_slice(&d).map_err(io::Error::other)
}

pub fn load_summary(run_dir: &Path) -> io::Result<RunSummary> {
    let d = std::fs::read(run_dir.join("resume.json"))?;
    serde_json::from_slice(&d).map_err(io::Error::other)
}

/// Archive a posteriori une exécution (bouton « Archiver le rapport »).
pub fn archive_run(run_dir: &Path, archive_dir: &Path) -> io::Result<PathBuf> {
    let mut s = load_summary(run_dir)?;
    std::fs::create_dir_all(archive_dir)?;
    let zp = archive_dir.join(format!("{}.zip", s.id));
    s.archive = Some(zp.clone());
    std::fs::write(run_dir.join("resume.json"), serde_json::to_vec_pretty(&s)?)?;
    write_zip(&zp, run_dir)?;
    Ok(zp)
}

fn html_report(s: &RunSummary, records: &[FileRecord]) -> String {
    let ok = s.success();
    let verdict = if !s.space_ok() && !s.task.dry_run {
        "Copie non lancée : place insuffisante sur la destination"
    } else if !s.space_ok() {
        "Simulation : la copie ne tiendrait pas sur la destination"
    } else if s.cancelled && s.rolled_back > 0 {
        "Arrêt d'urgence : copie partielle effacée de la destination"
    } else if s.cancelled {
        "Tâche arrêtée avant la fin"
    } else if s.task.dry_run {
        "Simulation terminée"
    } else if ok {
        "Copie fidèle"
    } else {
        "Copie terminée avec erreurs"
    };
    let color = if ok { "#1C7A4F" } else { "#A3461A" };
    let mut rows = String::new();
    for r in records {
        let cls = if r.status.is_error() { " class=\"err\"" } else { "" };
        rows.push_str(&format!(
            "<tr{cls}><td>{}</td><td class=\"p\">{}</td><td class=\"p\">{}</td><td class=\"n\">{}</td><td class=\"h\">{}</td></tr>\n",
            {
                let n = r.snapshot_note();
                let t = esc(&status_text(&r.status));
                if n.is_empty() || r.status.is_error() { t } else { format!("{t}<br><small>{n}</small>") }
            },
            esc(&r.src),
            esc(&r.dst),
            esc(&human_bytes(r.size)),
            esc(&r.hash)
        ));
    }
    let sources: Vec<String> = s.task.sources.iter().map(|p| esc(&display(p))).collect();
    format!(
        r#"<!doctype html><html lang="fr"><head><meta charset="utf-8"><title>Rapport - {name}</title>
<style>
body{{font-family:"Segoe UI",Arial,sans-serif;margin:0;background:#F4F2EE;color:#0E1A3A}}
header{{background:#0A1128;color:#E9EDF7;padding:28px 40px}} header h1{{margin:0;font-size:26px}}
header .s{{color:#F2924F;font-weight:600;letter-spacing:.08em;text-transform:uppercase;font-size:12px}}
main{{padding:28px 40px}} .v{{font-size:22px;font-weight:700;color:{color}}}
.k{{display:grid;grid-template-columns:repeat(5,1fr);gap:12px;margin:18px 0}} .k div{{background:#fff;border:1px solid #D8DDE8;border-radius:10px;padding:12px}}
.k b{{display:block;font-size:20px}} table{{width:100%;border-collapse:collapse;background:#fff;font-size:12px}}
th,td{{text-align:left;padding:6px 8px;border-bottom:1px solid #D8DDE8;vertical-align:top}} th{{background:#0E1A3A;color:#fff}}
.p{{word-break:break-all}} .h{{font-family:Consolas,monospace;word-break:break-all;font-size:11px}} .n{{white-space:nowrap}}
tr.err td{{background:#FBEDE5}} footer{{padding:16px 40px;color:#4C5875;font-size:12px}}
</style></head><body>
<header><div class="s">Fidelis Copy · rapport de tâche</div><h1>{name}</h1></header>
<main><div class="v">{verdict}</div>
<p>Du {start} au {end} · mode {mode} · empreinte {algo} · {threads} threads · processeur {cpu}</p>
<p><b>Sources :</b> {sources}<br><b>Destination :</b> {dest}</p>{snap}{estimate}
<div class="k"><div>Fichiers copiés<b>{fok}</b></div><div>Identiques ignorés<b>{fsame}</b></div><div>Erreurs<b>{err}</b></div><div>Volume · débit<b>{vol} · {speed:.0} Mo/s</b></div><div>Durée de la tâche<b>{hms}</b></div></div>
<table><thead><tr><th>Résultat</th><th>Source</th><th>Destination</th><th>Taille</th><th>Empreinte {algo}</th></tr></thead><tbody>
{rows}</tbody></table></main>
<footer>Durée {dur}. Le fichier SCEAU.txt contient l'empreinte SHA-256 du journal et des rapports, pour prouver qu'ils n'ont pas été modifiés.</footer>
</body></html>"#,
        name = esc(&s.task.name),
        verdict = verdict,
        color = color,
        start = s.started,
        end = s.ended,
        mode = s.task.mode.label(),
        algo = s.task.algo.label(),
        threads = s.threads,
        cpu = s.task.cpu.label(),
        sources = sources.join(" ; "),
        dest = esc(&s.task.dest_display()),
        fok = s.files_ok,
        fsame = s.files_same,
        err = s.errors,
        vol = human_bytes(s.bytes),
        speed = s.speed_mbs(),
        rows = rows,
        dur = human_duration(s.seconds),
        hms = hms(s.seconds),
        snap = if s.files_snapshot > 0 {
            format!("<p>{} fichier(s) ouvert(s) dans un autre programme : copié(s) depuis un cliché instantané du disque, dans leur état à l'heure indiquée.</p>", s.files_snapshot)
        } else {
            String::new()
        },
        estimate = s.estimate.as_ref().map(|e| format!(
            "<p style=\"background:#FFF1B0;border:1px solid #E8D27A;border-radius:10px;padding:12px 16px\"><b>Durée estimée de la vraie copie : {}</b> pour {} fichier(s), {}{}.<br>{}</p>",
            esc(&human_duration(e.seconds)),
            e.files,
            esc(&human_bytes(e.bytes)),
            if e.verify { ", vérification comprise" } else { "" },
            esc(&e.detail())
        )).unwrap_or_default(),
    )
}
