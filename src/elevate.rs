//! Droits administrateur : état du processus et lancement d'un programme avec la confirmation de Windows (UAC).
//! Hors Windows, ces fonctions répondent « indisponible ».

/// Protège un argument de ligne de commande Windows (espaces et guillemets).
pub fn quote_arg(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return a.to_string();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in a.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(slashes * 2 + 1));
                slashes = 0;
                out.push('"');
                continue;
            }
            _ => {
                out.push_str(&"\\".repeat(slashes));
                slashes = 0;
                out.push(c);
                continue;
            }
        }
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

pub const REFUSED: &str = "droits administrateur refusés";

#[cfg(windows)]
pub use win::*;

#[cfg(windows)]
mod win {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
    use windows_sys::Win32::System::Threading::*;
    use windows_sys::Win32::UI::Shell::*;

    fn token() -> Option<HANDLE> {
        let mut t: HANDLE = std::ptr::null_mut();
        (unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t) } != 0).then_some(t)
    }

    /// Vrai si ce processus a déjà les droits administrateur.
    pub fn is_elevated() -> bool {
        let Some(t) = token() else { return false };
        let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut n = 0u32;
        let ok = unsafe { GetTokenInformation(t, TokenElevation, &mut e as *mut _ as *mut _, std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut n) };
        unsafe { CloseHandle(t) };
        ok != 0 && e.TokenIsElevated != 0
    }

    /// Identifiant de sécurité (SID) de l'utilisateur, sous forme de texte.
    pub fn user_sid() -> Option<String> {
        let t = token()?;
        let mut buf = [0u64; 32]; // aligné ; un SID tient largement dans 256 octets
        let mut n = 0u32;
        let ok = unsafe { GetTokenInformation(t, TokenUser, buf.as_mut_ptr() as *mut _, std::mem::size_of_val(&buf) as u32, &mut n) };
        unsafe { CloseHandle(t) };
        if ok == 0 {
            return None;
        }
        let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
        let mut s: *mut u16 = std::ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut s) } == 0 {
            return None;
        }
        let mut len = 0;
        while unsafe { *s.add(len) } != 0 {
            len += 1;
        }
        let out = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(s, len) });
        unsafe { LocalFree(s as _) };
        Some(out)
    }

    /// Programme lancé en administrateur ; la poignée est fermée à la libération.
    pub struct Admin {
        h: HANDLE,
    }
    unsafe impl Send for Admin {}
    impl Admin {
        pub fn pid(&self) -> u32 {
            unsafe { GetProcessId(self.h) }
        }
        /// Code de retour si le programme est terminé.
        pub fn exited(&self, wait_ms: u32) -> Option<u32> {
            if unsafe { WaitForSingleObject(self.h, wait_ms) } != WAIT_OBJECT_0 {
                return None;
            }
            let mut c = 0u32;
            unsafe { GetExitCodeProcess(self.h, &mut c) };
            Some(c)
        }
    }
    impl Drop for Admin {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.h) };
        }
    }

    /// Lance un programme en administrateur, sans fenêtre. Windows demande la confirmation à l'utilisateur
    /// (sauf si ce processus est déjà administrateur).
    pub fn run_as_admin(exe: &Path, args: &[&str]) -> Result<Admin, String> {
        let w = |s: &std::ffi::OsStr| -> Vec<u16> { s.encode_wide().chain(Some(0)).collect() };
        let verb = w(if is_elevated() { "open" } else { "runas" }.as_ref());
        let file = w(exe.as_os_str());
        let line = args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" ");
        let params = w(line.as_ref());
        let mut i: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        i.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        i.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        i.lpVerb = verb.as_ptr();
        i.lpFile = file.as_ptr();
        i.lpParameters = params.as_ptr();
        i.nShow = 0; // SW_HIDE
        let ok = unsafe {
            CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
            ShellExecuteExW(&mut i)
        };
        if ok == 0 {
            let e = std::io::Error::last_os_error();
            return Err(if e.raw_os_error() == Some(ERROR_CANCELLED as i32) { REFUSED.into() } else { format!("droits administrateur impossibles à obtenir : {e}") });
        }
        if i.hProcess.is_null() {
            return Err("le programme administrateur n'a pas démarré".into());
        }
        Ok(Admin { h: i.hProcess })
    }
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}
#[cfg(not(windows))]
pub fn user_sid() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn quoting() {
        use super::quote_arg as q;
        assert_eq!(q("simple"), "simple");
        assert_eq!(q("a b"), "\"a b\"");
        assert_eq!(q(""), "\"\"");
        assert_eq!(q("dit \"oui\""), "\"dit \\\"oui\\\"\"");
        assert_eq!(q("C:\\a b\\"), "\"C:\\a b\\\\\"");
        assert_eq!(q("C:\\a b"), "\"C:\\a b\"");
    }
}
