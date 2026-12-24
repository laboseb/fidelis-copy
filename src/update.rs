//! Recherche des mises à jour sur GitHub (laboseb/fidelis-copy).
//! La dernière Release est comparée à la version en cours ; l'installeur est téléchargé depuis la Release
//! et son empreinte SHA-256 est contrôlée contre SHA256SUMS.txt (publié avec la Release) avant d'être lancé.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub const REPO: &str = "laboseb/fidelis-copy";

/// Une version disponible sur GitHub.
#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub page: String,
    pub notes: String,
    pub setup_name: String,
    pub setup_url: String,
    pub setup_size: u64,
    pub sums_url: String,
}

fn api_base() -> String {
    std::env::var("FIDELIS_UPDATE_API").unwrap_or_else(|_| format!("https://api.github.com/repos/{REPO}"))
}

fn agent() -> ureq::Agent {
    let mut certs: Vec<ureq::tls::Certificate<'static>> = Vec::new();
    for c in rustls_native_certs::load_native_certs().certs {
        certs.push(ureq::tls::Certificate::from_der(c.as_ref()).to_owned());
    }
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::Specific(Arc::new(certs)))
        .unversioned_rustls_crypto_provider(crate::remote::tls::provider())
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .proxy(ureq::Proxy::try_from_env())
        .timeout_global(Some(Duration::from_secs(30)))
        .user_agent(concat!("FidelisCopy/", env!("CARGO_PKG_VERSION")))
        .build()
        .new_agent()
}

/// « 1.10.2 » > « 1.9.9 » : comparaison numérique, le préfixe « v » est ignoré.
pub fn newer(remote: &str, local: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> { s.trim().trim_start_matches(['v', 'V']).split(['.', '-']).map(|p| p.parse().unwrap_or(0)).take(3).collect() };
    let (mut r, mut l) = (parse(remote), parse(local));
    r.resize(3, 0);
    l.resize(3, 0);
    r > l
}

/// Dernière Release publiée. Some(…) seulement si elle est plus récente que `current`.
pub fn check(current: &str) -> Result<Option<Release>, String> {
    let url = format!("{}/releases/latest", api_base());
    let mut resp = agent()
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("GitHub injoignable : {e}"))?;
    let v: serde_json::Value = resp.body_mut().read_json().map_err(|e| format!("Réponse de GitHub illisible : {e}"))?;
    let tag = v["tag_name"].as_str().unwrap_or_default().to_string();
    if tag.is_empty() {
        return Err("Aucune version publiée trouvée sur GitHub.".into());
    }
    if !newer(&tag, current) {
        return Ok(None);
    }
    let assets = v["assets"].as_array().cloned().unwrap_or_default();
    let find = |pred: &dyn Fn(&str) -> bool| assets.iter().find(|a| pred(a["name"].as_str().unwrap_or_default())).cloned();
    let setup = find(&|n: &str| n.starts_with("FidelisCopy-") && n.ends_with("-setup.exe")).ok_or("La nouvelle version ne contient pas d'installeur.")?;
    let sums = find(&|n: &str| n.eq_ignore_ascii_case("SHA256SUMS.txt")).ok_or("La nouvelle version ne contient pas le fichier d'empreintes SHA256SUMS.txt.")?;
    Ok(Some(Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        page: v["html_url"].as_str().unwrap_or_default().to_string(),
        notes: v["body"].as_str().unwrap_or_default().to_string(),
        setup_name: setup["name"].as_str().unwrap_or_default().to_string(),
        setup_url: setup["browser_download_url"].as_str().unwrap_or_default().to_string(),
        setup_size: setup["size"].as_u64().unwrap_or(0),
        sums_url: sums["browser_download_url"].as_str().unwrap_or_default().to_string(),
    }))
}

/// Empreinte attendue d'un fichier dans un SHA256SUMS.txt (format PowerShell « Hash  Nom » ou sha256sum « hash  nom »).
pub fn expected_hash(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let (a, b) = (it.next()?, it.next()?);
        let file = |s: &str| s.trim_start_matches('*').rsplit(['/', '\\']).next().unwrap_or(s).to_string();
        if a.len() == 64 && a.chars().all(|c| c.is_ascii_hexdigit()) && file(b).eq_ignore_ascii_case(name) {
            Some(a.to_lowercase())
        } else if b.len() == 64 && b.chars().all(|c| c.is_ascii_hexdigit()) && file(a).eq_ignore_ascii_case(name) {
            Some(b.to_lowercase())
        } else {
            None
        }
    })
}

/// Télécharge l'installeur dans `dir`, contrôle son SHA-256 et renvoie son chemin.
/// `progress(reçu, total)` est appelé pendant le téléchargement.
pub fn download(rel: &Release, dir: &Path, progress: &dyn Fn(u64, u64)) -> Result<PathBuf, String> {
    let a = agent();
    let sums = a
        .get(&rel.sums_url)
        .call()
        .map_err(|e| format!("Téléchargement des empreintes impossible : {e}"))?
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Empreintes illisibles : {e}"))?;
    let want = expected_hash(&sums, &rel.setup_name).ok_or("L'empreinte de l'installeur est absente de SHA256SUMS.txt : mise à jour refusée.")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(&rel.setup_name);
    let part = dir.join(format!("{}.part", rel.setup_name));
    let mut resp = a.get(&rel.setup_url).call().map_err(|e| format!("Téléchargement impossible : {e}"))?;
    let total = resp.body().content_length().unwrap_or(rel.setup_size);
    let mut r = resp.body_mut().with_config().limit(1 << 31).reader();
    let mut f = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut h = <sha2::Sha256 as sha2::Digest>::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut got = 0u64;
    loop {
        let n = r.read(&mut buf).map_err(|e| format!("Téléchargement interrompu : {e}"))?;
        if n == 0 {
            break;
        }
        sha2::Digest::update(&mut h, &buf[..n]);
        f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        got += n as u64;
        progress(got, total);
    }
    f.sync_all().map_err(|e| e.to_string())?;
    drop(f);
    let hex: String = sha2::Digest::finalize(h).iter().map(|b| format!("{b:02x}")).collect();
    if hex != want {
        let _ = std::fs::remove_file(&part);
        return Err(format!("Empreinte de l'installeur DIFFÉRENTE de celle publiée (attendue {}…, reçue {}…) : fichier supprimé, rien n'est installé.", &want[..16], &hex[..16]));
    }
    let _ = std::fs::remove_file(&path);
    std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Lance l'installeur (Inno Setup) téléchargé ; l'application doit ensuite se fermer.
pub fn run_installer(setup: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(setup, std::fs::Permissions::from_mode(0o755));
    }
    std::process::Command::new(setup)
        .arg("/SP-")
        .arg("/CLOSEAPPLICATIONS")
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Impossible de lancer l'installeur : {e}"))
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_sums() {
        assert!(newer("v1.6.0", "1.5.0"));
        assert!(newer("1.10.0", "1.9.9"));
        assert!(!newer("v1.5.0", "1.5.0"));
        assert!(!newer("1.4.2", "1.5.0"));
        let lin = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789  FidelisCopy-1.6.0-setup.exe\n0000000000000000000000000000000000000000000000000000000000000000  fidelis.exe\n";
        assert_eq!(expected_hash(lin, "FidelisCopy-1.6.0-setup.exe").as_deref(), Some("abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"));
        assert_eq!(expected_hash(lin, "FidelisCopy-1.5.0-setup.exe"), None);
    }

    /// Recherche réelle sur GitHub (réseau) : FIDELIS_UPDATE_TESTS=1.
    #[test]
    fn live_github_check() {
        if std::env::var("FIDELIS_UPDATE_TESTS").is_err() {
            return;
        }
        let r = check("0.0.1").unwrap().expect("une version publiée");
        assert!(r.setup_name.ends_with("-setup.exe"), "{r:?}");
        let dir = std::env::temp_dir().join(format!("fidelis-test-maj-{}", std::process::id()));
        let p = download(&r, &dir, &|_, _| {}).unwrap();
        assert!(p.metadata().unwrap().len() > 1_000_000);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(check("999.0.0").unwrap().is_none());
    }
}
