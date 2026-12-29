//! Points de l'inventaire : ce que chacun entraîne, ce qu'il faut faire, et ce que le rapport peut en montrer.
use super::inventory::Point;
use std::collections::BTreeMap;

/// (morceau du texte, conséquence, action attendue). Le texte suffit : les inventaires déjà faits en profitent aussi.
const ADVICE: [(&str, &str, &str); 23] = [
    ("illisibles sur la source", "Ces éléments ne pourraient pas être copiés.", "Donnez-vous l'accès sur la source ou fermez le programme qui les bloque, puis cliquez sur « Vérifier la cible… » : seuls ces éléments seront relus."),
    ("n'a pas de destination sur la cible", "Le contenu de ce disque ne saurait pas où aller.", "Indiquez un dossier d'entrée dans la carte DESTINATION."),
    ("de la cible est introuvable", "Rien ne peut y être copié.", "Choisissez un autre disque pour le dossier d'entrée."),
    ("Place insuffisante", "La copie s'arrêterait avant la fin.", "Libérez de la place ou choisissez un autre disque."),
    ("La cible contient déjà", "Fidelis n'écrase jamais ce qu'il n'a pas créé.", "Choisissez un autre dossier d'entrée, ou déplacez vous-même ces éléments."),
    ("de même nom existent déjà sur la cible", "À la bascule, ces noms ouvriront la nouvelle copie, comme sur la source. D'ici là ils ne changent pas, et leurs anciens dossiers restent en place avec leurs fichiers.", ""),
    ("Aucun partage à reprendre", "Il n'y a rien à migrer.", "Vérifiez le nom du serveur source."),
    ("racine d'un disque", "Ce qui s'y trouve déjà n'est ni modifié ni écrasé. Un sous-dossier serait plus clair : le bouton de la carte DESTINATION le propose.", ""),
    ("local(aux) de la source à recréer", "Ces comptes n'existent que sur l'ancien serveur, souvent pour un appareil ou un logiciel. Sans eux sur la cible, celui qui s'en sert n'ouvrirait plus ses dossiers.", "Cela n'empêche pas la copie. De préférence avant la copie complète, créez sur la cible un compte du même nom : il recevra les droits de l'ancien. Un mot de passe provisoire suffit ; mettez le bon avant la bascule, Windows ne permet pas de le lire. Si le compte ne sert plus, ignorez ce point."),
    ("local(aux) de la source retrouvé(s)", "Un compte du même nom existe sur la cible : Fidelis lui donne les droits de l'ancien, sur les fichiers et les partages.", ""),
    ("local(aux) de la source intégrés", "Leurs droits sont copiés tels quels. La cible a ses propres comptes intégrés ; un compte supprimé ne sert plus à personne.", ""),
    ("visent un dossier qui n'existe plus", "Ces partages ne marchent déjà plus sur la source : ils ne seront pas recréés.", "Confirmez qu'ils sont bien abandonnés."),
    ("vers d'autres dossiers", "Les raccourcis de dossiers (jonctions, liens) n'existeront pas sur la cible.", "Si l'un d'eux sert encore, recréez-le sur la cible après la copie."),
    ("chiffrés par Windows (EFS)", "Fidelis ne peut pas les lire : ils seraient en erreur pendant la copie.", "Demandez à leur propriétaire de les déchiffrer avant la copie."),
    ("Les réglages d'audit", "La surveillance des accès ne serait pas reprise. Les droits et les fichiers ne sont pas concernés.", "Si vous utilisez l'audit, relancez avec un compte administrateur qui peut gérer le journal de sécurité."),
    ("sur plusieurs disques", "La lettre du disque est ajoutée au nom du second dossier. Les partages gardent leur nom.", "Lisez la liste et dites si un autre nom convient mieux."),
    ("de groupes intégrés absent(s) de la cible", "Ils gèrent l'ancien serveur, pas le nouveau : Fidelis ne donne à personne des droits d'administration. À savoir seulement si l'un d'eux fait tourner une sauvegarde, une tâche planifiée ou un logiciel qui devra marcher aussi sur la cible.", ""),
    ("n'est ni la source ni la cible", "L'inventaire convient d'ici, mais la copie passerait deux fois par le réseau.", "Lancez Fidelis sur la cible pour le test et la copie."),
    ("droits hérités différents", "Chaque fichier garde exactement ses droits actuels.", ""),
    ("sur C: ignorés", "Rien n'est repris du disque de Windows.", ""),
    ("droits nominatifs", "Ils sont repris à l'identique.", ""),
    ("supprimés du domaine", "Ces anciens droits ne donnent accès à personne. Ils sont repris à l'identique.", ""),
    ("fermés aux administrateurs", "Fidelis les lit et les copie quand même, en gardant leurs droits.", ""),
];
/// Points dont la liste cite des fichiers.
const FILES: [&str; 5] = ["illisibles sur la source", "vers d'autres dossiers", "chiffrés par Windows (EFS)", "fermés aux administrateurs", "La cible contient déjà"];
const EXAMPLE: &str = ", par exemple ";

impl Point {
    /// Conséquence et action attendue.
    pub fn advice(&self) -> (&'static str, &'static str) {
        ADVICE.iter().find(|a| self.text.contains(a.0)).map_or(("", ""), |a| (a.1, a.2))
    }
    /// Liste pour le rapport : jamais de nom de fichier, seulement un total par dossier principal.
    pub fn summary(&self) -> Vec<String> {
        if !FILES.iter().any(|f| self.text.contains(f)) {
            return self.list.iter().map(|l| match l.rsplit_once(EXAMPLE) {
                Some((a, path)) => format!("{a}, par exemple dans {}", top(path)),
                None => l.clone(),
            }).collect();
        }
        let mut by: BTreeMap<String, u64> = self.by.iter().cloned().collect();
        if by.is_empty() {
            for l in &self.list {
                *by.entry(top(l)).or_default() += 1;
            }
        }
        let total: u64 = self.text.split(' ').find_map(|w| w.parse().ok()).unwrap_or(0);
        let seen: u64 = by.values().sum();
        let mut v: Vec<(String, u64)> = by.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        let mut out: Vec<String> = v.into_iter().map(|(d, n)| format!("{d} : {n} élément(s)")).collect();
        if total > seen {
            out.push(format!("{} autre(s) élément(s), sans détail par dossier", total - seen));
        }
        out
    }
}

/// Dossier principal d'un élément : « E:\Data » pour « \\serveur\E$\Data\RH\x.pdf ». Un élément posé à la racine donne « E:\ ».
pub(super) fn top(shown: &str) -> String {
    let p = shown.split(" : ").next().unwrap_or("");
    let (disk, rest) = match p.strip_prefix("\\\\") {
        Some(r) => {
            let mut it = r.splitn(3, '\\');
            let _host = it.next();
            (it.next().and_then(|s| s.strip_suffix('$')).map(str::to_string), it.next().unwrap_or(""))
        }
        None => (super::letter(p), p.get(3..).unwrap_or("")),
    };
    match (disk, rest.split_once('\\')) {
        (Some(d), Some((first, _))) => format!("{d}:\\{first}"),
        (Some(d), None) => format!("{d}:\\"),
        _ => "autre emplacement".into(),
    }
}

/// Compte de service propre à chaque Windows (IIS, services) : la cible a déjà les siens.
pub(super) fn is_service(sid: &str) -> bool {
    ["S-1-5-17", "S-1-5-18", "S-1-5-19", "S-1-5-20"].contains(&sid) || ["S-1-5-80-", "S-1-5-82-", "S-1-5-83-"].iter().any(|p| sid.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::super::inventory::Level;
    use super::*;
    fn pt(text: &str, list: &[&str]) -> Point {
        Point { level: Level::Info, text: text.into(), list: list.iter().map(|s| s.to_string()).collect(), by: vec![] }
    }
    #[test]
    fn report_never_names_files() {
        assert_eq!(top(r"\\srv-a\E$\Data\RH\dossier.pdf"), r"E:\Data");
        assert_eq!(top(r"E:\Data\RH\dossier.pdf : refus"), r"E:\Data");
        assert_eq!(top(r"\\srv-a\F$\seul.pdf"), r"F:\");
        assert_eq!(top(r"\\srv-a\partage\x\y.pdf"), "autre emplacement");
        assert_eq!(top("/tmp/x/y"), "autre emplacement");
        let p = pt("5 élément(s) fermés aux administrateurs : lus en mode sauvegarde", &[r"E:\Data\a.pdf", r"E:\Data\s\b.pdf", r"F:\c.pdf"]);
        assert_eq!(p.summary(), [r"E:\Data : 2 élément(s)", r"F:\ : 1 élément(s)", "2 autre(s) élément(s), sans détail par dossier"]);
        let p = pt("1 personne(s) ont des droits nominatifs", &[r"DOM\u · 3 élément(s), par exemple E:\Data\RH\a.pdf"]);
        assert_eq!(p.summary(), [r"DOM\u · 3 élément(s), par exemple dans E:\Data"]);
        assert!(is_service("S-1-5-17") && !is_service("S-1-5-11") && !is_service("S-1-5-21-1-2-3-1001"));
    }
}
