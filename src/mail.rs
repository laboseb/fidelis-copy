//! Envoi du rapport d'une exécution par email (SMTP).
//!
//! Les comptes d'envoi sont enregistrés dans mail.json. Leur mot de passe n'y figure jamais :
//! il est rangé dans le Gestionnaire d'identification de Windows (voir `remote::secrets`).
//! Un administrateur peut imposer le serveur d'envoi, les destinataires et le moment de l'envoi
//! par stratégie de groupe (voir `settings::Policy`).
use crate::engine::report::{self, human_bytes, human_duration};
use crate::engine::RunSummary;
use crate::remote::secrets;
use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Certificate, CertificateStore, Tls, TlsParameters};
use lettre::{Message, SmtpTransport, Transport};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

/// Taille maximale des pièces jointes (limite courante des messageries).
pub const MAX_ATTACH: u64 = 20 * 1024 * 1024;
/// Nom du compte imposé par stratégie de groupe.
pub const POLICY_ACCOUNT: &str = "Serveur de l'entreprise (stratégie)";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Security {
    /// Connexion chiffrée dès le départ (port 465).
    #[default]
    SslTls,
    /// Connexion qui passe en chiffré après l'accueil (port 587).
    StartTls,
    /// Aucun chiffrement : relais interne d'entreprise uniquement (port 25).
    None,
}

impl Security {
    pub fn index(self) -> i32 {
        match self {
            Security::SslTls => 0,
            Security::StartTls => 1,
            Security::None => 2,
        }
    }
    pub fn from_index(i: i32) -> Security {
        match i {
            1 => Security::StartTls,
            2 => Security::None,
            _ => Security::SslTls,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Security::SslTls => "SSL/TLS",
            Security::StartTls => "STARTTLS",
            Security::None => "sans chiffrement",
        }
    }
    pub fn parse(s: &str) -> Option<Security> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ssl" | "tls" | "ssl/tls" | "465" => Some(Security::SslTls),
            "starttls" | "587" => Some(Security::StartTls),
            "aucun" | "none" | "non" | "25" => Some(Security::None),
            _ => None,
        }
    }
}

/// Modèle de compte : serveur rempli automatiquement.
pub struct Preset {
    pub label: &'static str,
    pub host: &'static str,
    pub port: u16,
    pub security: Security,
    pub hint: &'static str,
}

pub const PRESETS: [Preset; 7] = [
    Preset {
        label: "Gmail",
        host: "smtp.gmail.com",
        port: 465,
        security: Security::SslTls,
        hint: "Identifiant : votre adresse Gmail. Mot de passe : un « mot de passe d'application » (Compte Google › Sécurité › Validation en deux étapes › Mots de passe des applications), pas votre mot de passe habituel.",
    },
    Preset {
        label: "Infomaniak",
        host: "mail.infomaniak.com",
        port: 465,
        security: Security::SslTls,
        hint: "Identifiant : l'adresse email complète. Mot de passe : celui de l'adresse, ou un mot de passe d'application si la double authentification est active.",
    },
    Preset {
        label: "Orange",
        host: "smtp.orange.fr",
        port: 465,
        security: Security::SslTls,
        hint: "Identifiant : l'adresse @orange.fr ou @wanadoo.fr complète. Mot de passe : celui de la messagerie Orange.",
    },
    Preset {
        label: "Nordnet",
        host: "smtp-auth.nordnet.fr",
        port: 465,
        security: Security::SslTls,
        hint: "Identifiant : l'adresse complète avec @nordnet.fr. Mot de passe : celui de la messagerie Nordnet.",
    },
    Preset {
        label: "Microsoft 365",
        host: "smtp.office365.com",
        port: 587,
        security: Security::StartTls,
        hint: "Microsoft désactive par défaut l'envoi par simple mot de passe (SMTP AUTH) fin 2026. Votre administrateur peut le réactiver pour ce compte, ou vous fournir un relais SMTP d'entreprise.",
    },
    Preset {
        label: "Exchange / relais",
        host: "",
        port: 25,
        security: Security::StartTls,
        hint: "Serveur Exchange de l'entreprise ou relais SMTP : demandez l'adresse et le port à votre service informatique. Laissez l'identifiant vide si le relais n'en demande pas.",
    },
    Preset {
        label: "Autre",
        host: "",
        port: 465,
        security: Security::SslTls,
        hint: "Serveur d'envoi (SMTP) indiqué par votre fournisseur de messagerie.",
    },
];

/// Compte d'envoi.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Account {
    pub name: String,
    /// Modèle choisi (index dans PRESETS), pour l'aide affichée.
    pub preset: usize,
    pub host: String,
    pub port: u16,
    pub security: Security,
    /// Identifiant de connexion (vide = relais sans mot de passe).
    pub user: String,
    /// Adresse d'expédition (vide = l'identifiant).
    pub from: String,
    /// Accepter un certificat non vérifié (serveur interne). Déconseillé.
    pub insecure_tls: bool,
}

impl Account {
    pub fn secret_key(&self) -> String {
        format!("Fidelis Copy/email/{}", self.name)
    }
    pub fn from_address(&self) -> String {
        if self.from.trim().is_empty() {
            self.user.trim().to_string()
        } else {
            self.from.trim().to_string()
        }
    }
    pub fn describe(&self) -> String {
        let who = self.from_address();
        format!(
            "{}{}:{} · {}",
            if who.is_empty() { String::new() } else { format!("{who} · ") },
            self.host,
            self.port,
            self.security.label()
        )
    }
    pub fn is_policy(&self) -> bool {
        self.name == POLICY_ACCOUNT
    }
}

/// Quand envoyer le rapport.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum When {
    #[default]
    Never,
    Always,
    OnError,
}

impl When {
    pub fn index(self) -> i32 {
        match self {
            When::Never => 0,
            When::Always => 1,
            When::OnError => 2,
        }
    }
    pub fn from_index(i: i32) -> When {
        match i {
            1 => When::Always,
            2 => When::OnError,
            _ => When::Never,
        }
    }
    pub fn parse(s: &str) -> Option<When> {
        match s.trim().to_ascii_lowercase().as_str() {
            "jamais" | "never" | "0" => Some(When::Never),
            "toujours" | "always" | "1" => Some(When::Always),
            "erreur" | "erreurs" | "onerror" | "error" | "2" => Some(When::OnError),
            _ => None,
        }
    }
}

/// Réglages d'envoi propres à une tâche.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MailOptions {
    pub when: When,
    /// Compte d'envoi (vide = le premier compte).
    pub account: String,
    /// Destinataires séparés par « ; ».
    pub to: String,
    pub attach_html: bool,
    pub attach_zip: bool,
    /// Autorisation des destinataires hors des domaines autorisés, donnée avec le mot de passe interne.
    pub external_seal: String,
}

impl Default for MailOptions {
    fn default() -> Self {
        MailOptions { when: When::Never, account: String::new(), to: String::new(), attach_html: true, attach_zip: true, external_seal: String::new() }
    }
}

impl MailOptions {
    pub fn summary(&self) -> String {
        if self.when == When::Never {
            return "Aucun email.".into();
        }
        let mut pj = vec![];
        if self.attach_html {
            pj.push("rapport HTML");
        }
        if self.attach_zip {
            pj.push("ZIP scellé");
        }
        let pj = if pj.is_empty() { "sans pièce jointe".to_string() } else { pj.join(" + ") };
        let to = if self.to.trim().is_empty() { "(aucun destinataire)".to_string() } else { self.to.trim().to_string() };
        format!("À {to} · {pj}")
    }
}

// ---------------------------------------------------------------------------------------------
// Comptes enregistrés

fn path() -> PathBuf {
    crate::settings::config_dir().join("mail.json")
}

/// Comptes enregistrés par l'utilisateur (sans le compte imposé par stratégie).
fn test_to_path() -> std::path::PathBuf {
    path().with_file_name("email-essai.json")
}

/// Adresse mémorisée pour l'email d'essai d'un compte (y compris le compte imposé par GPO).
pub fn remembered_test_to(account: &str) -> Option<String> {
    let m: std::collections::BTreeMap<String, String> =
        std::fs::read(test_to_path()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();
    m.get(&account.to_lowercase()).filter(|v| !v.trim().is_empty()).cloned()
}

/// Mémorise l'adresse de l'email d'essai d'un compte.
pub fn remember_test_to(account: &str, addr: &str) {
    let addr = addr.trim();
    if account.trim().is_empty() || addr.is_empty() {
        return;
    }
    let p = test_to_path();
    let mut m: std::collections::BTreeMap<String, String> =
        std::fs::read(&p).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();
    m.insert(account.trim().to_lowercase(), addr.to_string());
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(j) = serde_json::to_vec_pretty(&m) {
        let _ = std::fs::write(&p, j);
    }
}

pub fn load_user_accounts() -> Vec<Account> {
    std::fs::read(path()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()
}

/// Comptes utilisables : le compte imposé par l'administrateur s'il existe, sinon ceux de l'utilisateur.
pub fn accounts() -> Vec<Account> {
    match crate::settings::Policy::load().mail_account() {
        Some(a) => vec![a],
        None => load_user_accounts(),
    }
}

fn save_all(v: &[Account]) -> std::io::Result<()> {
    let p = path();
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(v)?)?;
    std::fs::rename(tmp, p)
}

/// Enregistre un compte. `original` = nom avant modification (vide pour un nouveau compte).
/// `password` : None = garder le mot de passe enregistré.
pub fn save_account(original: &str, a: &Account, password: Option<&str>) -> Result<(), String> {
    let name = a.name.trim();
    if name.is_empty() {
        return Err("Donnez un nom au compte (ex. Gmail perso).".into());
    }
    if a.is_policy() {
        // Compte de l'entreprise : seul le mot de passe se règle ici.
        if let Some(p) = password {
            secrets::set(&a.secret_key(), &a.user, p).map_err(|e| format!("Gestionnaire d'identification : {e}"))?;
        }
        return Ok(());
    }
    if a.host.trim().is_empty() {
        return Err("Indiquez le serveur d'envoi (SMTP).".into());
    }
    if a.port == 0 {
        return Err("Indiquez le port (465, 587 ou 25).".into());
    }
    let from = a.from_address();
    if from.parse::<Mailbox>().is_err() {
        return Err("Indiquez une adresse d'expédition valide (ou un identifiant qui soit une adresse email).".into());
    }
    let mut v = load_user_accounts();
    if v.iter().any(|x| x.name.eq_ignore_ascii_case(name) && !x.name.eq_ignore_ascii_case(original)) {
        return Err(format!("Un compte « {name} » existe déjà."));
    }
    let mut a = a.clone();
    a.name = name.to_string();
    a.host = a.host.trim().to_string();
    a.user = a.user.trim().to_string();
    a.from = a.from.trim().to_string();
    if !original.is_empty() && !original.eq_ignore_ascii_case(name) {
        // Renommage : le mot de passe suit le compte.
        let old = Account { name: original.to_string(), ..Default::default() };
        if password.is_none() {
            if let Some(s) = secrets::get(&old.secret_key()) {
                secrets::set(&a.secret_key(), &a.user, &s).map_err(|e| format!("Gestionnaire d'identification : {e}"))?;
            }
        }
        let _ = secrets::delete(&old.secret_key());
    }
    if let Some(p) = password {
        if p.is_empty() {
            let _ = secrets::delete(&a.secret_key());
        } else {
            secrets::set(&a.secret_key(), &a.user, p).map_err(|e| format!("Gestionnaire d'identification : {e}"))?;
        }
    }
    v.retain(|x| !x.name.eq_ignore_ascii_case(original) && !x.name.eq_ignore_ascii_case(name));
    v.push(a);
    v.sort_by_key(|x| x.name.to_lowercase());
    save_all(&v).map_err(|e| e.to_string())
}

pub fn delete_account(name: &str) -> Result<(), String> {
    let mut v = load_user_accounts();
    v.retain(|x| !x.name.eq_ignore_ascii_case(name));
    save_all(&v).map_err(|e| e.to_string())?;
    let _ = secrets::delete(&Account { name: name.to_string(), ..Default::default() }.secret_key());
    Ok(())
}

pub fn has_password(a: &Account) -> bool {
    secrets::get(&a.secret_key()).map(|s| !s.is_empty()).unwrap_or(false)
}

/// Compte choisi par une tâche (vide ou introuvable = le premier).
pub fn find_account(name: &str) -> Option<Account> {
    let v = accounts();
    v.iter().find(|a| a.name.eq_ignore_ascii_case(name.trim())).cloned().or_else(|| v.into_iter().next())
}

/// Découpe une liste de destinataires (« ; », « , », espaces ou retours à la ligne).
pub fn parse_recipients(s: &str) -> Result<Vec<Mailbox>, String> {
    let mut v = vec![];
    for part in s.split([';', ',', '\n', '\r', ' ', '\t']).map(str::trim).filter(|p| !p.is_empty()) {
        let m: Mailbox = part.parse().map_err(|_| format!("Adresse email invalide : « {part} »."))?;
        v.push(m);
    }
    if v.is_empty() {
        return Err("Indiquez au moins un destinataire.".into());
    }
    Ok(v)
}

// ---------------------------------------------------------------------------------------------
// Sécurité des envois : domaines autorisés et mot de passe interne

/// Mot de passe interne par défaut (à changer dans Paramètres, ou à imposer par stratégie de groupe).
const DEFAULT_INTERNAL: &str = "#fgjh#";

fn sha256_hex(s: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// Empreinte du mot de passe interne en vigueur : stratégie de groupe, sinon Paramètres, sinon défaut.
fn internal_hash() -> String {
    if let Some(h) = crate::settings::Policy::load().mail_internal_sha256 {
        return h.trim().to_lowercase();
    }
    let s = crate::settings::load_settings();
    if s.mail_internal_sha256.trim().is_empty() {
        sha256_hex(DEFAULT_INTERNAL)
    } else {
        s.mail_internal_sha256.trim().to_lowercase()
    }
}

pub fn check_internal(password: &str) -> bool {
    !password.is_empty() && sha256_hex(password) == internal_hash()
}

/// Le mot de passe interne est-il encore celui livré par défaut ?
pub fn internal_is_default() -> bool {
    internal_hash() == sha256_hex(DEFAULT_INTERNAL)
}

/// Change le mot de passe interne (impossible s'il est imposé par stratégie de groupe).
pub fn set_internal(old: &str, new: &str) -> Result<(), String> {
    if crate::settings::Policy::load().mail_internal_sha256.is_some() {
        return Err("Le mot de passe interne est fixé par votre administrateur.".into());
    }
    if !check_internal(old) {
        return Err("Mot de passe interne actuel incorrect.".into());
    }
    if new.chars().count() < 6 {
        return Err("Le nouveau mot de passe interne doit faire au moins 6 caractères.".into());
    }
    crate::settings::save_mail_security(None, Some(sha256_hex(new))).map_err(|e| e.to_string())
}

fn norm_domain(d: &str) -> String {
    d.trim().trim_start_matches('@').trim().to_lowercase()
}

/// Domaines autorisés (vide = pas de restriction). La stratégie de groupe l'emporte.
pub fn allowed_domains() -> Vec<String> {
    let raw = crate::settings::Policy::load().mail_domains.unwrap_or_else(|| crate::settings::load_settings().mail_domains);
    raw.split([';', ',', ' ', '\n']).map(norm_domain).filter(|d| !d.is_empty()).collect()
}

pub fn domains_locked_by_policy() -> bool {
    crate::settings::Policy::load().mail_domains.is_some()
}

/// Modifie les domaines autorisés : demande le mot de passe interne.
pub fn set_domains(password: &str, domains: &str) -> Result<(), String> {
    if domains_locked_by_policy() {
        return Err("Les domaines autorisés sont fixés par votre administrateur.".into());
    }
    if !check_internal(password) {
        return Err("Mot de passe interne incorrect.".into());
    }
    let list: Vec<String> = domains.split([';', ',', ' ', '\n']).map(norm_domain).filter(|d| !d.is_empty()).collect();
    for d in &list {
        if !d.contains('.') || d.contains('@') {
            return Err(format!("Domaine invalide : « {d} » (exemple attendu : toto-entreprise.fr)."));
        }
    }
    crate::settings::save_mail_security(Some(list.join("; ")), None).map_err(|e| e.to_string())
}

/// L'adresse appartient-elle à un domaine autorisé (sous-domaines compris) ?
pub fn in_domains(email: &str, domains: &[String]) -> bool {
    if domains.is_empty() {
        return true;
    }
    let dom = email.rsplit('@').next().unwrap_or("").to_lowercase();
    domains.iter().any(|d| dom == *d || dom.ends_with(&format!(".{d}")))
}

/// Destinataires hors des domaines autorisés.
pub fn outside(to: &str) -> Vec<String> {
    let d = allowed_domains();
    parse_recipients(to)
        .map(|v| v.into_iter().map(|m| m.email.to_string()).filter(|e| !in_domains(e, &d)).collect())
        .unwrap_or_default()
}

fn seal_for(to: &str) -> String {
    let mut v: Vec<String> = parse_recipients(to).map(|v| v.into_iter().map(|m| m.email.to_string().to_lowercase()).collect()).unwrap_or_default();
    v.sort();
    sha256_hex(&format!("Fidelis Copy|{}|{}", internal_hash(), v.join(";")))
}

/// Autorise les destinataires hors domaine d'une tâche, avec le mot de passe interne.
pub fn authorize_external(o: &mut MailOptions, password: &str) -> Result<(), String> {
    if !check_internal(password) {
        return Err("Mot de passe interne incorrect : l'envoi hors des domaines autorisés reste bloqué.".into());
    }
    o.external_seal = seal_for(&o.to);
    Ok(())
}

/// Vérifie qu'une tâche a le droit d'écrire à ses destinataires.
pub fn check_recipients(o: &MailOptions) -> Result<(), String> {
    let out = outside(&o.to);
    if out.is_empty() || o.external_seal == seal_for(&o.to) {
        return Ok(());
    }
    Err(format!(
        "destinataire(s) hors des domaines autorisés ({}) : {}. Envoi bloqué ; l'autorisation se donne avec le mot de passe interne, dans la tâche.",
        allowed_domains().join(", "),
        out.join(", ")
    ))
}

// ---------------------------------------------------------------------------------------------
// Envoi

pub struct OutAttachment {
    pub name: String,
    pub mime: &'static str,
    pub data: Vec<u8>,
}

fn tls_params(a: &Account) -> Result<TlsParameters, String> {
    // Autorités de Mozilla + magasin de certificats de Windows (il peut être incomplet tant
    // que Windows n'a pas encore téléchargé une autorité racine).
    let mut b = TlsParameters::builder(a.host.clone()).certificate_store(CertificateStore::WebpkiRoots);
    let native = rustls_native_certs::load_native_certs();
    for c in native.certs {
        let mut probe = rustls::RootCertStore::empty();
        if probe.add(c.clone()).is_ok() {
            if let Ok(cert) = Certificate::from_der(c.to_vec()) {
                b = b.add_root_certificate(cert);
            }
        }
    }
    if let Ok(p) = std::env::var("FIDELIS_MAIL_TEST_CA") {
        // Essais automatiques uniquement : autorité du serveur SMTP de test.
        if let Ok(pem) = std::fs::read(p) {
            if let Ok(c) = Certificate::from_pem(&pem) {
                b = b.add_root_certificate(c);
            }
        }
    }
    b = b.dangerous_accept_invalid_certs(a.insecure_tls).dangerous_accept_invalid_hostnames(a.insecure_tls);
    b.build_rustls().map_err(|e| format!("TLS : {e}"))
}

fn transport(a: &Account, password: &str) -> Result<SmtpTransport, String> {
    let mut b = SmtpTransport::builder_dangerous(a.host.trim()).port(a.port).timeout(Some(Duration::from_secs(60)));
    b = match a.security {
        Security::SslTls => b.tls(Tls::Wrapper(tls_params(a)?)),
        Security::StartTls => b.tls(Tls::Required(tls_params(a)?)),
        Security::None => b.tls(Tls::None),
    };
    if !a.user.trim().is_empty() {
        b = b.credentials(Credentials::new(a.user.trim().to_string(), password.to_string()));
    }
    Ok(b.build())
}

/// Traduit une erreur SMTP en message compréhensible, avec un conseil adapté au fournisseur.
fn explain(a: &Account, e: &lettre::transport::smtp::Error) -> String {
    let raw = e.to_string();
    let low = raw.to_lowercase();
    let host = a.host.to_lowercase();
    let mut msg = if low.contains("535") || low.contains("authentication") || low.contains("credentials") || low.contains("534") {
        "Identifiant ou mot de passe refusé par le serveur.".to_string()
    } else if e.is_timeout() || low.contains("timed out") {
        "Le serveur ne répond pas (délai dépassé). Vérifiez l'adresse, le port et le pare-feu.".to_string()
    } else if low.contains("certificate") || low.contains("invalidcertificate") || low.contains("unknownissuer") {
        "Le certificat du serveur n'a pas pu être vérifié.".to_string()
    } else if low.contains("connection refused") || low.contains("os error 10061") || low.contains("os error 111") {
        "Connexion refusée : le serveur n'écoute pas sur ce port.".to_string()
    } else if low.contains("dns") || low.contains("lookup") || low.contains("os error 11001") || low.contains("name or service") {
        "Serveur introuvable : vérifiez son adresse.".to_string()
    } else if low.contains("550") || low.contains("553") || low.contains("554") || low.contains("relay") {
        "Le serveur a refusé l'envoi (expéditeur ou destinataire non autorisé).".to_string()
    } else if low.contains("552") || low.contains("size") {
        "Message trop volumineux pour ce serveur.".to_string()
    } else {
        "L'envoi a échoué.".to_string()
    };
    if msg.starts_with("Identifiant") {
        if host.contains("gmail") || host.contains("google") {
            msg.push_str(" Gmail exige un « mot de passe d'application » (Compte Google › Sécurité › Mots de passe des applications).");
        } else if host.contains("office365") || host.contains("outlook") {
            msg.push_str(" Microsoft 365 : l'envoi par mot de passe (SMTP AUTH) est sans doute désactivé ; voyez avec votre administrateur.");
        }
    }
    if msg.starts_with("Le certificat") {
        msg.push_str(" Pour un serveur interne avec un certificat maison, cochez « Accepter un certificat non vérifié ».");
    }
    format!("{msg} (détail : {raw})")
}

/// Envoie un message. Retourne un message d'erreur compréhensible en cas d'échec.
pub fn send(a: &Account, password: &str, to: &[Mailbox], subject: &str, text: &str, html: &str, attachments: Vec<OutAttachment>) -> Result<(), String> {
    let from_addr = a.from_address();
    let from: Mailbox = format!("Fidelis Copy <{from_addr}>").parse().map_err(|_| format!("Adresse d'expédition invalide : « {from_addr} »."))?;
    let mut mb = Message::builder().from(from).subject(subject).user_agent("Fidelis Copy".into());
    for t in to {
        mb = mb.to(t.clone());
    }
    let body = MultiPart::alternative()
        .singlepart(SinglePart::plain(text.to_string()))
        .singlepart(SinglePart::html(html.to_string()));
    let msg = if attachments.is_empty() {
        mb.multipart(body)
    } else {
        let mut mixed = MultiPart::mixed().multipart(body);
        for at in attachments {
            mixed = mixed.singlepart(Attachment::new(at.name).body(at.data, ContentType::parse(at.mime).unwrap_or(ContentType::TEXT_PLAIN)));
        }
        mb.multipart(mixed)
    }
    .map_err(|e| format!("Message invalide : {e}"))?;
    let tr = transport(a, password)?;
    tr.send(&msg).map(|_| ()).map_err(|e| explain(a, &e))
}

/// Email d'essai envoyé depuis l'éditeur de compte.
/// `unlocked` = le mot de passe interne a été saisi (envoi hors domaine permis).
pub fn send_test(a: &Account, password: &str, to_text: &str, unlocked: bool) -> Result<String, String> {
    let to = parse_recipients(to_text)?;
    let out = outside(to_text);
    if !out.is_empty() && !unlocked {
        return Err(format!(
            "{} est hors des domaines autorisés ({}). Déverrouillez d'abord avec le mot de passe interne (Paramètres › Sécurité des envois).",
            out.join(", "),
            allowed_domains().join(", ")
        ));
    }
    let now = chrono::Local::now().format("%d/%m/%Y %H:%M");
    let text = format!(
        "Ceci est un email d'essai envoyé par Fidelis Copy le {now}.\r\n\r\nLe compte « {} » ({}) fonctionne : les rapports de vos copies pourront être envoyés de cette façon.",
        a.name,
        a.describe()
    );
    let html = format!(
        "<div style=\"font-family:Segoe UI,Arial,sans-serif;color:#0A1128\"><h2 style=\"color:#B5521A\">Fidelis Copy · email d'essai</h2><p>Envoyé le {now}.</p><p>Le compte <b>{}</b> ({}) fonctionne : les rapports de vos copies pourront être envoyés de cette façon.</p></div>",
        report::esc(&a.name),
        report::esc(&a.describe())
    );
    send(a, password, &to, "[Fidelis Copy] Email d'essai", &text, &html, vec![])?;
    Ok(format!("Email d'essai envoyé à {}. Vérifiez la boîte de réception (et les indésirables).", to.iter().map(|m| m.email.to_string()).collect::<Vec<_>>().join(", ")))
}

fn subject(s: &RunSummary) -> String {
    let date = chrono::NaiveDateTime::parse_from_str(&s.ended, "%Y-%m-%d %H:%M:%S")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(&s.ended, "%d/%m/%Y %H:%M:%S"))
        .map(|d| d.format("%d/%m/%Y %H:%M").to_string())
        .unwrap_or_else(|_| s.ended.clone());
    let verdict = if s.cancelled {
        "⏹ Copie arrêtée".to_string()
    } else if s.errors > 0 {
        format!("⚠ {} erreur{}", s.errors, if s.errors > 1 { "s" } else { "" })
    } else if s.task.verify {
        "✓ Copie fidèle".to_string()
    } else {
        "✓ Copie terminée".to_string()
    };
    format!("[Fidelis Copy] {verdict} · {} · {date}", s.task.name)
}

fn body(s: &RunSummary, note: &str) -> (String, String) {
    let verdict = if s.cancelled {
        "Tâche arrêtée avant la fin"
    } else if s.errors > 0 {
        "Copie terminée avec des erreurs"
    } else if s.task.verify {
        "Copie fidèle : chaque fichier a été relu et son empreinte comparée à l'original"
    } else {
        "Copie terminée (sans relecture)"
    };
    let rows: Vec<(&str, String)> = vec![
        ("Tâche", s.task.name.clone()),
        ("Sources", s.task.sources.iter().map(|p| crate::engine::fsutil::display(p)).collect::<Vec<_>>().join(" ; ")),
        ("Destination", s.task.dest_display()),
        ("Début", s.started.clone()),
        ("Durée", human_duration(s.seconds)),
        ("Fichiers copiés et vérifiés", s.files_ok.to_string()),
        ("Déjà identiques", s.files_same.to_string()),
        ("Supprimés (synchronisation)", s.files_deleted.to_string()),
        ("Erreurs", s.errors.to_string()),
        ("Volume", human_bytes(s.bytes)),
        ("Débit", format!("{:.0} Mo/s", s.speed_mbs())),
        ("Empreinte", s.task.algo.label().to_string()),
        ("Sceau du journal (SHA-256)", s.log_seal.clone()),
    ];
    let mut text = format!("Fidelis Copy · {verdict}\r\n\r\n");
    for (k, v) in &rows {
        text.push_str(&format!("{k} : {v}\r\n"));
    }
    if !note.is_empty() {
        text.push_str(&format!("\r\n{note}\r\n"));
    }
    text.push_str(&format!("\r\nJournal complet : {}\r\n", s.run_dir.join("journal.log").display()));
    let color = if s.cancelled || s.errors > 0 { "#C0392B" } else { "#1F8A4C" };
    let mut html = format!(
        "<div style=\"font-family:Segoe UI,Arial,sans-serif;color:#0A1128;max-width:720px\">\
<div style=\"background:#0A1128;color:#fff;padding:16px 20px;border-radius:10px 10px 0 0\"><b style=\"font-size:18px\">Fidelis Copy</b> <span style=\"color:#E07A3A\">· rapport de copie</span></div>\
<div style=\"border:1px solid #d9dde8;border-top:0;padding:18px 20px;border-radius:0 0 10px 10px\">\
<p style=\"font-size:16px;font-weight:700;color:{color};margin:0 0 12px\">{}</p><table style=\"border-collapse:collapse;font-size:13px\">",
        report::esc(verdict)
    );
    for (k, v) in &rows {
        html.push_str(&format!(
            "<tr><td style=\"padding:4px 14px 4px 0;color:#5b6478;white-space:nowrap\">{}</td><td style=\"padding:4px 0\">{}</td></tr>",
            report::esc(k),
            report::esc(v)
        ));
    }
    html.push_str("</table>");
    if !note.is_empty() {
        html.push_str(&format!("<p style=\"color:#B5521A\">{}</p>", report::esc(note)));
    }
    html.push_str(&format!(
        "<p style=\"color:#5b6478;font-size:12px\">Journal complet : {}</p></div></div>",
        report::esc(&s.run_dir.join("journal.log").display().to_string())
    ));
    (text, html)
}

/// Prépare les pièces jointes en respectant la limite de 20 Mo. Retourne aussi une note pour le message.
fn attachments(s: &RunSummary, o: &MailOptions) -> (Vec<OutAttachment>, String) {
    let mut out = vec![];
    let mut notes = vec![];
    let safe = report::safe_name(&s.task.name);
    let html = if o.attach_html { std::fs::read(s.run_dir.join("rapport.html")).ok() } else { None };
    let zip = if o.attach_zip {
        match &s.archive {
            Some(p) if p.is_file() => std::fs::read(p).ok(),
            _ => {
                // Pas d'archive pour cette exécution : ZIP scellé fabriqué pour l'envoi.
                let tmp = std::env::temp_dir().join(format!("fidelis-mail-{}.zip", s.id));
                let r = report::write_zip(&tmp, &s.run_dir).ok().and_then(|_| std::fs::read(&tmp).ok());
                let _ = std::fs::remove_file(&tmp);
                r
            }
        }
    } else {
        None
    };
    let zip_ok = zip.is_some();
    let hl = html.as_ref().map(|d| d.len() as u64).unwrap_or(0);
    let zl = zip.as_ref().map(|d| d.len() as u64).unwrap_or(0);
    let mut keep_zip = zip_ok;
    let mut keep_html = html.is_some();
    if hl + zl > MAX_ATTACH && keep_zip {
        keep_zip = false;
        notes.push(format!("Le ZIP scellé ({}) n'est pas joint : les pièces jointes dépasseraient 20 Mo. Il est conservé dans les archives.", human_bytes(zl)));
    }
    if keep_html && hl > MAX_ATTACH {
        keep_html = false;
        notes.push(format!("Le rapport HTML ({}) n'est pas joint : il dépasse 20 Mo. Il est conservé avec le journal.", human_bytes(hl)));
    }
    if keep_html {
        out.push(OutAttachment { name: format!("Rapport - {safe}.html"), mime: "text/html; charset=utf-8", data: html.unwrap() });
    }
    if keep_zip {
        out.push(OutAttachment { name: format!("{}.zip", s.id), mime: "application/zip", data: zip.unwrap() });
    }
    if o.attach_zip && !zip_ok && notes.is_empty() {
        notes.push("Le ZIP scellé n'a pas pu être préparé.".into());
    }
    (out, notes.join(" "))
}

/// À appeler après chaque exécution réelle (interface, planification, ligne de commande).
/// Envoie le rapport si la tâche le demande, inscrit le résultat dans l'exécution et le retourne.
/// Un échec d'envoi n'annule jamais la copie.
pub fn after_run(s: &mut RunSummary) -> Option<String> {
    let policy = crate::settings::Policy::load();
    let mut o = s.task.mail.clone();
    if let Some(w) = policy.mail_when {
        o.when = w;
    }
    if let Some(r) = &policy.mail_recipients {
        o.to = r.clone();
    }
    if o.when == When::Never || s.task.dry_run {
        return None;
    }
    let failed = s.cancelled || s.errors > 0;
    if o.when == When::OnError && !failed {
        let st = "Email : pas d'envoi, aucune erreur".to_string();
        record(s, &st);
        return Some(st);
    }
    let st = match send_report(s, &o) {
        Ok(to) => format!("Email envoyé à {to}"),
        Err(e) => format!("Email NON envoyé : {e}"),
    };
    record(s, &st);
    Some(st)
}

fn send_report(s: &RunSummary, o: &MailOptions) -> Result<String, String> {
    let a = find_account(&o.account).ok_or("aucun compte d'envoi n'est configuré (Paramètres › Comptes d'envoi d'email).")?;
    let to = parse_recipients(&o.to)?;
    check_recipients(o)?;
    let pass = secrets::get(&a.secret_key()).unwrap_or_default();
    if !a.user.trim().is_empty() && pass.is_empty() {
        return Err(format!("aucun mot de passe enregistré pour le compte « {} ».", a.name));
    }
    let (att, note) = attachments(s, o);
    let (text, html) = body(s, &note);
    send(&a, &pass, &to, &subject(s), &text, &html, att)?;
    Ok(to.iter().map(|m| m.email.to_string()).collect::<Vec<_>>().join(", "))
}

/// Inscrit le résultat de l'envoi : resume.json (historique) et envoi-email.txt.
/// Le journal scellé n'est pas modifié, pour que son sceau reste valable.
fn record(s: &mut RunSummary, status: &str) {
    s.mail_status = status.to_string();
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    let _ = std::fs::write(s.run_dir.join("envoi-email.txt"), format!("{now}  {status}\r\n"));
    if let Ok(d) = serde_json::to_vec_pretty(&*s) {
        let _ = std::fs::write(s.run_dir.join("resume.json"), d);
    }
}

#[cfg(test)]
mod tests;
