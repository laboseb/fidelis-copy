//! Descripteurs de sécurité Windows (propriétaire, groupe, droits, audit) : lecture du format binaire
//! et comparaison. Code sans appel système, donc testable partout.
use std::collections::BTreeMap;

pub const DACL_PRESENT: u16 = 0x0004;
pub const SACL_PRESENT: u16 = 0x0010;
const DACL_AI_REQ: u16 = 0x0100;
const SACL_AI_REQ: u16 = 0x0200;
const DACL_AI: u16 = 0x0400;
const SACL_AI: u16 = 0x0800;
pub const DACL_PROTECTED: u16 = 0x1000;
pub const SACL_PROTECTED: u16 = 0x2000;
/// Droit reçu du dossier parent.
pub const INHERITED: u8 = 0x10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ace {
    /// 0 = autoriser, 1 = refuser, 2 = auditer, autre = entrée spéciale (comparée octet par octet).
    pub ty: u8,
    pub flags: u8,
    pub mask: u32,
    pub sid: String,
    raw: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sd {
    pub control: u16,
    pub owner: String,
    pub group: String,
    /// None = pas de liste (accès complet pour tous si DACL_PRESENT, sinon absente).
    pub dacl: Option<Vec<Ace>>,
    pub sacl: Option<Vec<Ace>>,
}

impl Sd {
    /// Ce qu'un dossier transmet à ses sous-dossiers et à ses fichiers.
    pub fn passes_on(&self) -> Vec<(u8, u8, u32, String)> {
        let mut v: Vec<_> = self.dacl.iter().flatten().filter(|a| a.flags & 3 != 0).map(|a| (a.ty, a.flags & 0x0f, a.mask, a.sid.clone())).collect();
        v.sort();
        v.dedup();
        v
    }
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

pub fn sid_string(b: &[u8]) -> Option<String> {
    let n = *b.get(1)? as usize;
    let auth = b.get(2..8)?.iter().fold(0u64, |a, x| (a << 8) | *x as u64);
    let mut s = format!("S-{}-{}", b[0], auth);
    for i in 0..n {
        s.push_str(&format!("-{}", u32_at(b, 8 + i * 4)?));
    }
    Some(s)
}

fn acl(b: &[u8], off: usize) -> Option<Vec<Ace>> {
    let count = u16_at(b, off + 4)?;
    let mut p = off + 8;
    let mut v = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let size = u16_at(b, p + 2)? as usize;
        if size < 8 {
            return None;
        }
        let raw = b.get(p..p + size)?.to_vec();
        let ty = raw[0];
        let sid = if ty <= 2 { sid_string(raw.get(8..)?)? } else { String::new() };
        v.push(Ace { ty, flags: raw[1], mask: u32_at(&raw, 4)?, sid, raw });
        p += size;
    }
    Some(v)
}

/// Lit un descripteur au format « self-relative ». None si le format est inattendu.
pub fn parse(b: &[u8]) -> Option<Sd> {
    let control = u16_at(b, 2)?;
    let (o, g, s, d) = (u32_at(b, 4)? as usize, u32_at(b, 8)? as usize, u32_at(b, 12)? as usize, u32_at(b, 16)? as usize);
    let sid = |o: usize| if o == 0 { Some(String::new()) } else { sid_string(b.get(o..)?) };
    Some(Sd {
        control,
        owner: sid(o)?,
        group: sid(g)?,
        dacl: if control & DACL_PRESENT != 0 && d != 0 { Some(acl(b, d)?) } else { None },
        sacl: if control & SACL_PRESENT != 0 && s != 0 { Some(acl(b, s)?) } else { None },
    })
}

type RawSid = [u8; 28];
/// Compte ordinaire (S-1-5-21-a-b-c-n) au format binaire.
fn raw_sid(s: &str) -> Option<RawSid> {
    let v: Vec<u32> = s.strip_prefix("S-1-5-21-")?.split('-').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let mut b = [0u8; 28];
    b[..12].copy_from_slice(&[1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0]);
    (v.len() == 4).then(|| {
        for (i, x) in v.iter().enumerate() {
            b[12 + i * 4..16 + i * 4].copy_from_slice(&x.to_le_bytes());
        }
        b
    })
}

/// Comptes locaux de la source recréés sur la cible : Windows leur a donné un autre identifiant,
/// les droits lus sur la source sont donc rattachés au nouveau.
#[derive(Clone, Debug, Default)]
pub struct SidMap {
    raw: Vec<(RawSid, RawSid)>,
    /// (identifiant sur la source, identifiant sur la cible, nom).
    pub list: Vec<(String, String, String)>,
}
impl SidMap {
    pub fn new(mut l: Vec<(String, String, String)>) -> SidMap {
        l.retain(|(a, b, _)| a != b && raw_sid(a).is_some() && raw_sid(b).is_some());
        l.sort();
        SidMap { raw: l.iter().filter_map(|(a, b, _)| Some((raw_sid(a)?, raw_sid(b)?))).collect(), list: l }
    }
    /// Remplace les identifiants dans un descripteur : même longueur, donc rien d'autre ne bouge.
    pub fn apply(&self, sd: &mut [u8]) {
        let mut i = 0;
        while !self.raw.is_empty() && i + 28 <= sd.len() {
            match self.raw.iter().find(|(a, _)| sd[i..i + 28] == *a) {
                Some((_, b)) => {
                    sd[i..i + 28].copy_from_slice(b);
                    i += 28;
                }
                None => i += 1,
            }
        }
    }
    pub fn name(&self, sid: &str) -> Option<String> {
        self.list.iter().find(|x| x.1 == sid).map(|x| x.2.clone())
    }
    /// Empreinte : si elle change, tous les droits sont à revoir.
    pub fn key(&self) -> String {
        self.list.iter().map(|(a, b, _)| format!("{a}={b}")).collect::<Vec<_>>().join("|")
    }
}

/// Prépare un descripteur lu sur la source pour l'écrire à l'identique : Windows ne garde le repère
/// « hérité automatiquement » que si on le lui demande explicitement.
pub fn for_apply(b: &[u8]) -> Vec<u8> {
    let mut v = b.to_vec();
    if let Some(mut c) = u16_at(b, 2) {
        if c & DACL_AI != 0 {
            c |= DACL_AI_REQ;
        }
        if c & SACL_AI != 0 {
            c |= SACL_AI_REQ;
        }
        v[2..4].copy_from_slice(&c.to_le_bytes());
    }
    v
}

/// Nom courant d'un ensemble de droits.
pub fn mask_label(m: u32) -> String {
    match m {
        0x001F_01FF | 0x1000_0000 => "Contrôle total".into(),
        0x0013_01BF => "Modification".into(),
        0x0012_01BF => "Lecture et écriture, exécution".into(),
        0x0012_019F => "Lecture et écriture".into(),
        0x0012_00A9 => "Lecture et exécution".into(),
        0x0012_0089 => "Lecture".into(),
        0x0012_0116 => "Écriture".into(),
        _ => format!("droits spéciaux ({m:#x})"),
    }
}

impl Ace {
    /// Droit posé directement (non reçu du parent).
    pub fn explicit(&self) -> bool {
        self.flags & INHERITED == 0
    }
    fn label(&self, name: &dyn Fn(&str) -> String) -> String {
        let k = match self.ty {
            0 => "",
            1 => "refus de ",
            2 => "audit de ",
            _ => return "entrée spéciale".into(),
        };
        format!("{} : {k}{}{}", name(&self.sid), mask_label(self.mask), if self.explicit() { "" } else { " (hérité)" })
    }
}

fn diff_acl(what: &str, a: &[Ace], b: &[Ace], name: &dyn Fn(&str) -> String, out: &mut Vec<(String, String)>) {
    let mut left: BTreeMap<&[u8], i32> = BTreeMap::new();
    for x in b {
        *left.entry(&x.raw).or_default() += 1;
    }
    let mut same = true;
    for x in a {
        match left.get_mut(x.raw.as_slice()) {
            Some(n) if *n > 0 => *n -= 1,
            _ => {
                same = false;
                out.push((x.label(name), format!("{what} absent")));
            }
        }
    }
    for x in b {
        if let Some(n) = left.get_mut(x.raw.as_slice()) {
            if *n > 0 {
                *n -= 1;
                same = false;
                out.push((format!("{what} absent"), x.label(name)));
            }
        }
    }
    if same && a != b {
        out.push((format!("{what} : ordre des entrées"), "ordre différent".into()));
    }
}

/// Écarts entre la source et la cible, en clair : (sur la source, sur la cible). Vide = identique.
pub fn diff(a: &Sd, b: &Sd, with_sacl: bool, name: &dyn Fn(&str) -> String) -> Vec<(String, String)> {
    let mut out = vec![];
    if a.owner != b.owner {
        out.push((format!("Propriétaire : {}", name(&a.owner)), format!("Propriétaire : {}", name(&b.owner))));
    }
    if a.group != b.group {
        out.push((format!("Groupe principal : {}", name(&a.group)), format!("Groupe principal : {}", name(&b.group))));
    }
    let block = |c: u16| if c & DACL_PROTECTED != 0 { "Héritage bloqué".to_string() } else { "Héritage actif".to_string() };
    if (a.control ^ b.control) & DACL_PROTECTED != 0 {
        out.push((block(a.control), block(b.control)));
    }
    match (&a.dacl, &b.dacl) {
        (Some(x), Some(y)) => diff_acl("Droit", x, y, name, &mut out),
        (None, None) => {}
        (None, _) => out.push(("Aucune liste de droits (accès pour tous)".into(), "Liste de droits".into())),
        (_, None) => out.push(("Liste de droits".into(), "Aucune liste de droits (accès pour tous)".into())),
    }
    if with_sacl {
        if (a.control ^ b.control) & SACL_PROTECTED != 0 {
            out.push(("Audit : héritage".into(), "Audit : héritage différent".into()));
        }
        let e: Vec<Ace> = vec![];
        diff_acl("Audit", a.sacl.as_ref().unwrap_or(&e), b.sacl.as_ref().unwrap_or(&e), name, &mut out);
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn sid(sub: &[u32]) -> Vec<u8> {
        let mut v = vec![1, sub.len() as u8, 0, 0, 0, 0, 0, 5];
        for s in sub {
            v.extend(s.to_le_bytes());
        }
        v
    }
    pub fn make(control: u16, owner: &[u32], aces: &[(u8, u8, u32, &[u32])]) -> Vec<u8> {
        let o = sid(owner);
        let mut body = vec![];
        for (t, f, m, s) in aces {
            let s = sid(s);
            body.extend([*t, *f]);
            body.extend(((8 + s.len()) as u16).to_le_bytes());
            body.extend(m.to_le_bytes());
            body.extend(s);
        }
        let mut v = vec![1u8, 0];
        v.extend((control | 0x8000 | DACL_PRESENT).to_le_bytes());
        for x in [20u32, 20, 0, 20 + o.len() as u32] {
            v.extend(x.to_le_bytes());
        }
        v.extend(&o);
        v.extend([2, 0]);
        v.extend(((8 + body.len()) as u16).to_le_bytes());
        v.extend((aces.len() as u16).to_le_bytes());
        v.extend([0, 0]);
        v.extend(body);
        v
    }

    #[test]
    fn local_accounts_are_remapped() {
        let (a, b): (&[u32], &[u32]) = (&[21, 1, 2, 3, 1005], &[21, 7, 8, 9, 1010]);
        let other: &[u32] = &[21, 1, 2, 3, 1006];
        let m = SidMap::new(vec![("S-1-5-21-1-2-3-1005".into(), "S-1-5-21-7-8-9-1010".into(), "medical".into()), ("S-1-5-21-1-2-3-1".into(), "S-1-5-21-1-2-3-1".into(), "x".into())]);
        assert_eq!((m.list.len(), m.name("S-1-5-21-7-8-9-1010").as_deref()), (1, Some("medical")));
        let mut v = make(0, a, &[(0, 3, 0x1F01FF, a), (0, 0, 0x1200A9, other), (0, 0, 0x1200A9, &[32, 544])]);
        m.apply(&mut v);
        assert_eq!(v, make(0, b, &[(0, 3, 0x1F01FF, b), (0, 0, 0x1200A9, other), (0, 0, 0x1200A9, &[32, 544])]));
    }

    #[test]
    fn parse_and_diff() {
        let paie = &[21, 1, 2, 3, 1105][..];
        let a = make(DACL_PROTECTED | DACL_AI, &[32, 544], &[(0, 3, 0x1F01FF, &[32, 544]), (0, 3, 0x1301BF, paie)]);
        let b = make(DACL_AI, &[18], &[(0, 3, 0x1F01FF, &[32, 544])]);
        let (pa, pb) = (parse(&a).unwrap(), parse(&b).unwrap());
        assert_eq!(pa.owner, "S-1-5-32-544");
        assert_eq!(pa.dacl.as_ref().unwrap()[1].sid, "S-1-5-21-1-2-3-1105");
        let id = |s: &str| s.to_string();
        assert!(diff(&pa, &pa, true, &id).is_empty());
        let d = diff(&pa, &pb, true, &id);
        assert_eq!(d.len(), 4, "{d:?}");
        assert_eq!(d[2], ("Héritage bloqué".into(), "Héritage actif".into()));
        assert_eq!(d[3].0, "S-1-5-21-1-2-3-1105 : Modification");
        // Le repère « hérité automatiquement » est redemandé à l'écriture.
        assert_eq!(u16_at(&for_apply(&a), 2).unwrap() & DACL_AI_REQ, DACL_AI_REQ);
        // Un format coupé ne provoque jamais de panique.
        for n in 0..a.len() {
            let _ = parse(&a[..n]);
        }
    }

    #[test]
    fn order_matters() {
        let (x, y) = ((0u8, 0u8, 0x120089u32, &[1u32, 1][..]), (1u8, 0u8, 0x2u32, &[1u32, 2][..]));
        let a = parse(&make(0, &[18], &[x, y])).unwrap();
        let b = parse(&make(0, &[18], &[y, x])).unwrap();
        assert_eq!(diff(&a, &b, false, &|s| s.into()).len(), 1);
    }
}

/// Hors Windows : descripteur factice dont le masque porte les permissions Unix (tests de la logique).
#[cfg(not(windows))]
pub(crate) fn tests_sd(mode: u32) -> Vec<u8> {
    let mut v = vec![1u8, 0, 0x04, 0x80];
    for x in [20u32, 20, 0, 32] {
        v.extend(x.to_le_bytes());
    }
    let sid = [1u8, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
    v.extend(sid);
    v.extend([2, 0, 28, 0, 1, 0, 0, 0, 0, 0, 20, 0]);
    v.extend(mode.to_le_bytes());
    v.extend(sid);
    v
}
