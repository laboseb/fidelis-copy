//! Secrets des connexions (mots de passe, phrases de passe).
//!
//! Sous Windows : Gestionnaire d'identification (« Informations d'identification Windows »),
//! chiffré par Windows pour le compte de l'utilisateur. Rien n'est écrit dans les fichiers de Fidelis Copy.
//! Ailleurs (essais et développement uniquement) : un fichier lisible par le seul propriétaire.
use std::io;

#[cfg(windows)]
mod imp {
    use std::io;
    use windows_sys::Win32::Foundation::{GetLastError, FILETIME};
    use windows_sys::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn set(key: &str, user: &str, secret: &str) -> io::Result<()> {
        let target = wide(key);
        let user_w = wide(user);
        let mut blob: Vec<u8> = secret.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let cred = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_ptr() as *mut u16,
            Comment: std::ptr::null_mut(),
            LastWritten: FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: std::ptr::null_mut(),
            TargetAlias: std::ptr::null_mut(),
            UserName: user_w.as_ptr() as *mut u16,
        };
        let ok = unsafe { CredWriteW(&cred, 0) };
        blob.iter_mut().for_each(|b| *b = 0);
        if ok == 0 {
            return Err(io::Error::from_raw_os_error(unsafe { GetLastError() } as i32));
        }
        Ok(())
    }

    pub fn get(key: &str) -> Option<String> {
        let target = wide(key);
        let mut p: *mut CREDENTIALW = std::ptr::null_mut();
        if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut p) } == 0 || p.is_null() {
            return None;
        }
        let s = unsafe {
            let c = &*p;
            let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
            let u16s: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
            String::from_utf16_lossy(&u16s)
        };
        unsafe { CredFree(p as *const _) };
        Some(s)
    }

    pub fn delete(key: &str) -> io::Result<()> {
        let target = wide(key);
        if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
            let code = unsafe { GetLastError() };
            // 1168 = ERROR_NOT_FOUND : rien à effacer.
            if code != 1168 {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use std::collections::BTreeMap;
    use std::io;

    fn path() -> std::path::PathBuf {
        crate::settings::config_dir().join("secrets-dev.json")
    }
    fn load() -> BTreeMap<String, String> {
        std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    fn save(m: &BTreeMap<String, String>) -> io::Result<()> {
        let p = path();
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(&p, serde_json::to_string(m).map_err(io::Error::other)?)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))
    }
    static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
    pub fn set(key: &str, _user: &str, secret: &str) -> io::Result<()> {
        let _g = L.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = load();
        m.insert(key.into(), secret.into());
        save(&m)
    }
    pub fn get(key: &str) -> Option<String> {
        load().get(key).cloned()
    }
    pub fn delete(key: &str) -> io::Result<()> {
        let _g = L.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = load();
        m.remove(key);
        save(&m)
    }
}

pub fn set(key: &str, user: &str, secret: &str) -> io::Result<()> {
    imp::set(key, user, secret)
}
pub fn get(key: &str) -> Option<String> {
    imp::get(key)
}
pub fn delete(key: &str) -> io::Result<()> {
    imp::delete(key)
}

#[cfg(test)]
mod tests {
    /// Aller-retour dans le coffre (Gestionnaire d'identification sous Windows).
    #[test]
    fn roundtrip() {
        let _home = crate::test_home();
        let key = "Fidelis Copy/__essai_automatique__";
        super::set(key, "essai", "Mot de passe é€ 123!").unwrap();
        assert_eq!(super::get(key).as_deref(), Some("Mot de passe é€ 123!"));
        super::set(key, "essai", "autre").unwrap();
        assert_eq!(super::get(key).as_deref(), Some("autre"));
        super::delete(key).unwrap();
        assert_eq!(super::get(key), None);
    }
}
