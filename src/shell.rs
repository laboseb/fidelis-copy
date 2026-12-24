//! Intégration Windows : presse-papiers de l'Explorateur, ouverture de dossiers et du Planificateur.
use std::path::PathBuf;

/// Fichiers copiés (Ctrl+C) ou coupés (Ctrl+X) dans l'Explorateur.
/// Renvoie (chemins, coupé ?).
#[cfg(windows)]
pub fn clipboard_files() -> Option<(Vec<PathBuf>, bool)> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::DataExchange::*;
    use windows_sys::Win32::System::Memory::*;
    use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};
    const CF_HDROP: u32 = 15;
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let mut files = vec![];
        let h = GetClipboardData(CF_HDROP);
        if !h.is_null() {
            let hdrop = h as HDROP;
            let n = DragQueryFileW(hdrop, 0xFFFF_FFFF, std::ptr::null_mut(), 0);
            for i in 0..n {
                let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
                let mut buf = vec![0u16; len as usize + 1];
                DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
                buf.truncate(len as usize);
                files.push(PathBuf::from(std::ffi::OsString::from_wide(&buf)));
            }
        }
        let mut cut = false;
        let name: Vec<u16> = "Preferred DropEffect".encode_utf16().chain(Some(0)).collect();
        let fmt = RegisterClipboardFormatW(name.as_ptr());
        let hd = GetClipboardData(fmt);
        if !hd.is_null() {
            let p = GlobalLock(hd as _) as *const u32;
            if !p.is_null() {
                cut = (*p & 2) != 0; // DROPEFFECT_MOVE
                GlobalUnlock(hd as _);
            }
        }
        CloseClipboard();
        if files.is_empty() {
            None
        } else {
            Some((files, cut))
        }
    }
}

#[cfg(not(windows))]
pub fn clipboard_files() -> Option<(Vec<PathBuf>, bool)> {
    None
}

/// schtasks écrit dans la page de code OEM de la console (850 en français) : décodage des accents usuels.
pub fn oem_to_string(b: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(b) {
        return s.to_string();
    }
    b.iter()
        .map(|&c| match c {
            0x00..=0x7F => c as char,
            0x80 => 'Ç', 0x81 => 'ü', 0x82 => 'é', 0x83 => 'â', 0x84 => 'ä', 0x85 => 'à', 0x87 => 'ç',
            0x88 => 'ê', 0x89 => 'ë', 0x8A => 'è', 0x8B => 'ï', 0x8C => 'î', 0x90 => 'É', 0x93 => 'ô',
            0x94 => 'ö', 0x96 => 'û', 0x97 => 'ù', 0xB7 => 'À', 0xD2 => 'Ê', 0xD4 => 'È', 0xFF => ' ',
            _ => '?',
        })
        .collect()
}

/// Ouvre le Planificateur de tâches Windows.
pub fn open_scheduler() {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("mmc.exe").arg("taskschd.msc").spawn();
    }
}

/// Ouvre une adresse web dans le navigateur par défaut.
pub fn open_url(url: &str) {
    if !url.starts_with("https://") {
        return;
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("rundll32.exe").args(["url.dll,FileProtocolHandler", url]).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

pub fn open_path(p: &std::path::Path) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer.exe").arg(p).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(p).spawn();
    }
}
