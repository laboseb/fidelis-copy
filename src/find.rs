//! Recherche dans l'historique : critères sur les colonnes, reliés par ET dans une ligne et par OU entre les lignes.
use crate::engine::RunSummary;
use chrono::{Datelike, Duration, Local, NaiveDate};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Text,
    Date,
    Number,
    Size,
    Time,
    Choice,
}

pub struct Column {
    pub name: &'static str,
    pub kind: Kind,
    pub hint: &'static str,
    pub choices: &'static [&'static str],
}

const fn col(name: &'static str, kind: Kind, hint: &'static str, choices: &'static [&'static str]) -> Column {
    Column { name, kind, hint, choices }
}

pub const COLUMNS: [Column; 11] = [
    col("Tâche", Kind::Text, "compta", &[]),
    col("Source", Kind::Text, "D:\\Projets", &[]),
    col("Destination", Kind::Text, "NAS", &[]),
    col("Date", Kind::Date, "24/12/2026", &[]),
    col("Fichiers", Kind::Number, "1000", &[]),
    col("Volume", Kind::Size, "2 Go", &[]),
    col("Durée", Kind::Time, "5 min", &[]),
    col("Résultat", Kind::Choice, "", &["Fidèle à 100 %", "Copié (non vérifié)", "Avec erreurs", "Arrêtée", "Simulation"]),
    col("Origine", Kind::Choice, "", &["Manuelle", "File d'attente", "Planifiée", "Commande"]),
    col("Mode", Kind::Choice, "", &["Tout copier", "Différentielle", "Synchroniser", "Déplacer"]),
    col("Empreinte", Kind::Choice, "", &["SHA-256", "SHA-512", "BLAKE3"]),
];

pub fn conditions(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Text => &["contient", "ne contient pas", "est exactement"],
        Kind::Date => &["le", "à partir du", "jusqu'au"],
        Kind::Number | Kind::Size | Kind::Time => &["au moins", "au plus"],
        Kind::Choice => &["est", "n'est pas"],
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Criterion {
    pub column: usize,
    pub condition: usize,
    pub value: String,
}

/// Minuscules sans accents, pour comparer comme on lit.
pub fn fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            '’' => '\'',
            c => c,
        })
        .collect()
}

fn number(s: &str) -> Option<(f64, String)> {
    let t: String = s.chars().filter(|c| !c.is_whitespace()).collect::<String>().replace(',', ".");
    let cut = t.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(t.len());
    Some((t[..cut].parse().ok()?, fold(&t[cut..])))
}

/// Volume en octets. Sans unité : Mo.
fn size(s: &str) -> Option<f64> {
    let (v, u) = number(s)?;
    let p = match u.as_str() {
        "o" | "octet" | "octets" => 0,
        "k" | "ko" => 1,
        "" | "m" | "mo" => 2,
        "g" | "go" => 3,
        "t" | "to" => 4,
        _ => return None,
    };
    Some(v * 1024f64.powi(p))
}

/// Durée en secondes : « 5 min », « 90 s », « 1 h », « 0:05:00 ». Sans unité : minutes.
fn seconds(s: &str) -> Option<f64> {
    if s.contains(':') {
        let p: Vec<f64> = s.split(':').map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
        return (p.len() <= 3).then(|| p.iter().fold(0.0, |a, b| a * 60.0 + b));
    }
    let (v, u) = number(s)?;
    match u.as_str() {
        "s" | "sec" | "secondes" | "seconde" => Some(v),
        "" | "m" | "min" | "mn" | "minutes" | "minute" => Some(v * 60.0),
        "h" | "heure" | "heures" => Some(v * 3600.0),
        _ => None,
    }
}

/// Premier et dernier jour désignés : « 24/12/2026 », « 24/12 », « 12/2026 », « 2026 », « hier », « aujourd'hui ».
fn days(s: &str, today: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
    match fold(s.trim()).as_str() {
        "aujourd'hui" => return Some((today, today)),
        "hier" => return Some((today - Duration::days(1), today - Duration::days(1))),
        _ => {}
    }
    let p: Vec<u32> = s.trim().split('/').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let year = |y: u32| if y < 100 { 2000 + y as i32 } else { y as i32 };
    let one = |d: NaiveDate| (d, d);
    match p[..] {
        [d, m, y] => NaiveDate::from_ymd_opt(year(y), m, d).map(one),
        [m, y] if y >= 1000 => {
            let a = NaiveDate::from_ymd_opt(y as i32, m, 1)?;
            Some((a, a.checked_add_months(chrono::Months::new(1))? - Duration::days(1)))
        }
        [d, m] => NaiveDate::from_ymd_opt(today.year(), m, d).map(one),
        [y] if (1000..10000).contains(&y) => Some((NaiveDate::from_ymd_opt(y as i32, 1, 1)?, NaiveDate::from_ymd_opt(y as i32, 12, 31)?)),
        _ => None,
    }
}

fn text(s: &RunSummary, column: usize) -> String {
    match column {
        0 => s.task.name.clone(),
        1 => s.task.sources.iter().map(|p| crate::engine::fsutil::display(p)).collect::<Vec<_>>().join("\n"),
        2 => s.task.dest_display(),
        _ => String::new(),
    }
}

fn choice(s: &RunSummary, column: usize) -> &'static str {
    match column {
        7 if s.cancelled => "Arrêtée",
        7 if s.task.dry_run => "Simulation",
        7 if s.errors > 0 => "Avec erreurs",
        7 if s.task.verify => "Fidèle à 100 %",
        7 => "Copié (non vérifié)",
        8 => match s.task.origin.as_str() {
            "file" => "File d'attente",
            "planifiee" => "Planifiée",
            "commande" => "Commande",
            _ => "Manuelle",
        },
        9 => s.task.mode.label(),
        _ => s.task.algo.label(),
    }
}

/// None : critère vide ou pas encore compréhensible, donc ignoré.
fn matches(c: &Criterion, s: &RunSummary, today: NaiveDate) -> Option<bool> {
    let v = c.value.trim();
    if v.is_empty() {
        return None;
    }
    let bound = |have: f64, want: f64| if c.condition == 0 { have >= want } else { have <= want };
    Some(match COLUMNS[c.column].kind {
        Kind::Text => {
            let (have, want) = (fold(&text(s, c.column)), fold(v));
            match c.condition {
                0 => have.contains(&want),
                1 => !have.contains(&want),
                _ => have.lines().any(|l| l == want),
            }
        }
        Kind::Date => {
            let (a, b) = days(v, today)?;
            let d = NaiveDate::parse_from_str(s.started.get(..10)?, "%d/%m/%Y").ok()?;
            match c.condition {
                0 => d >= a && d <= b,
                1 => d >= a,
                _ => d <= b,
            }
        }
        Kind::Number => bound((s.files_ok + s.files_same) as f64, number(v).filter(|n| n.1.is_empty())?.0),
        Kind::Size => bound(s.bytes as f64, size(v)?),
        Kind::Time => bound(s.seconds, seconds(v)?),
        Kind::Choice => (choice(s, c.column) == v) == (c.condition == 0),
    })
}

/// Valeur saisie mais incompréhensible (à signaler en rouge).
pub fn invalid(c: &Criterion) -> bool {
    let (v, today) = (c.value.trim(), Local::now().date_naive());
    !v.is_empty()
        && match COLUMNS[c.column].kind {
            Kind::Date => days(v, today).is_none(),
            Kind::Number => number(v).is_none_or(|n| !n.1.is_empty()),
            Kind::Size => size(v).is_none(),
            Kind::Time => seconds(v).is_none(),
            _ => false,
        }
}

/// Texte cherché dans toutes les colonnes affichées : chaque mot doit s'y trouver.
fn quick_match(quick: &str, s: &RunSummary) -> bool {
    let all = [
        text(s, 0),
        text(s, 1),
        text(s, 2),
        s.started.clone(),
        (s.files_ok + s.files_same).to_string(),
        crate::engine::report::human_bytes(s.bytes),
        crate::engine::report::hms(s.seconds),
        choice(s, 7).into(),
        format!("{} erreur(s)", s.errors),
        choice(s, 8).into(),
        choice(s, 9).into(),
        choice(s, 10).into(),
    ];
    let all = fold(&all.join("\n"));
    fold(quick).split_whitespace().all(|w| all.contains(w))
}

/// Vrai si l'exécution correspond au texte rapide et à au moins une ligne de critères (toute la ligne à la fois).
pub fn keep(quick: &str, lines: &[Vec<Criterion>], s: &RunSummary) -> bool {
    let today = Local::now().date_naive();
    if !quick_match(quick, s) {
        return false;
    }
    let mut any_line = false;
    for l in lines {
        let r: Vec<bool> = l.iter().filter_map(|c| matches(c, s, today)).collect();
        if r.is_empty() {
            continue;
        }
        any_line = true;
        if r.iter().all(|x| *x) {
            return true;
        }
    }
    !any_line
}

/// La recherche en toutes lettres.
pub fn sentence(lines: &[Vec<Criterion>]) -> String {
    let l: Vec<String> = lines
        .iter()
        .filter_map(|l| {
            let v: Vec<String> = l
                .iter()
                .filter(|c| !c.value.trim().is_empty() && !invalid(c))
                .map(|c| {
                    let k = &COLUMNS[c.column];
                    let q = if k.kind == Kind::Text { format!("« {} »", c.value.trim()) } else { c.value.trim().to_string() };
                    format!("{} {} {q}", k.name, conditions(k.kind)[c.condition])
                })
                .collect();
            (!v.is_empty()).then(|| v.join(" ET "))
        })
        .collect();
    match l.len() {
        0 => String::new(),
        1 => l[0].clone(),
        _ => l.iter().map(|x| format!("({x})")).collect::<Vec<_>>().join(" OU "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(name: &str, date: &str, bytes: u64, errors: u64) -> RunSummary {
        serde_json::from_value(serde_json::json!({
            "id": name, "task": crate::engine::TaskSpec { name: name.into(), verify: true, ..Default::default() },
            "started": format!("{date} 10:00:00"), "ended": "", "seconds": 400.0, "files_total": 10, "files_ok": 10, "files_same": 0,
            "files_deleted": 0, "errors": errors, "bytes": bytes, "threads": 1, "cancelled": false, "run_dir": "", "archive": null, "log_seal": ""
        }))
        .unwrap()
    }
    fn c(column: usize, condition: usize, value: &str) -> Criterion {
        Criterion { column, condition, value: value.into() }
    }

    #[test]
    fn and_or_and_values() {
        let a = run("Comptabilité", "24/12/2026", 3 << 30, 0);
        let b = run("Photos", "02/11/2026", 5 << 20, 2);
        // ET dans une ligne.
        let l = vec![vec![c(0, 0, "COMPTABILITE"), c(5, 0, "2 Go")]];
        assert!(keep("", &l, &a) && !keep("", &l, &b));
        // OU entre deux lignes.
        let l = vec![vec![c(0, 0, "compta")], vec![c(7, 0, "Avec erreurs")]];
        assert!(keep("", &l, &a) && keep("", &l, &b));
        assert_eq!(sentence(&l), "(Tâche contient « compta ») OU (Résultat est Avec erreurs)");
        // Un critère vide ou incompréhensible ne cache rien.
        assert!(keep("", &[vec![c(0, 0, "")], vec![c(3, 0, "24/")]], &b));
        assert!(invalid(&c(5, 0, "2 pommes")) && !invalid(&c(5, 0, "1,5 Go")));
        // Une ligne vide ne neutralise pas les autres.
        assert!(!keep("", &[vec![c(0, 0, "compta")], vec![c(0, 0, "")]], &b));
        // Dates, durées, négations.
        for v in ["24/12/2026", "12/2026", "2026", "24/12/26"] {
            assert!(keep("", &[vec![c(3, 0, v)]], &a), "{v}");
        }
        assert!(!keep("", &[vec![c(3, 1, "01/12/2026")]], &b) && keep("", &[vec![c(3, 2, "11/2026")]], &b));
        for v in ["5 min", "5", "0:05:00", "300 s"] {
            assert!(keep("", &[vec![c(6, 0, v)]], &a) && !keep("", &[vec![c(6, 1, v)]], &a), "{v}");
        }
        assert!(!keep("", &[vec![c(0, 1, "compta")]], &a) && !keep("", &[vec![c(8, 1, "Manuelle")]], &a));
        // Recherche rapide : tous les mots, dans n'importe quelle colonne.
        assert!(keep("photos erreur", &[], &b) && !keep("photos fidele", &[], &b) && keep("fidele 24/12", &[], &a));
    }
}
