//! Boîtes de dialogue « Ouvrir » de Windows, sans figer l'application.
//!
//! Une boîte de dialogue modale ouverte directement depuis un clic tourne une boucle de messages
//! imbriquée dans celle de l'interface, ce qui peut bloquer l'application sous Windows.
//! Ici, la boîte s'ouvre dans un thread à part (rfd asynchrone), rattachée à la fenêtre principale :
//! elle reste au premier plan, la fenêtre principale est désactivée pendant ce temps, et
//! le résultat revient dans la boucle de l'interface.
use crate::AppWindow;
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle, WindowHandle,
};
use rfd::AsyncFileDialog;
use slint::ComponentHandle;
use std::cell::Cell;
use std::path::PathBuf;

thread_local! {
    static OPEN: Cell<bool> = const { Cell::new(false) };
}

/// Fenêtre parente, transmissible au thread de la boîte de dialogue.
#[derive(Clone, Copy)]
struct Parent(RawWindowHandle);
unsafe impl Send for Parent {}
unsafe impl Sync for Parent {}

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // La fenêtre principale vit aussi longtemps que l'application.
        Ok(unsafe { WindowHandle::borrow_raw(self.0) })
    }
}
impl HasDisplayHandle for Parent {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        #[cfg(windows)]
        {
            Ok(DisplayHandle::windows())
        }
        #[cfg(not(windows))]
        {
            Err(HandleError::NotSupported)
        }
    }
}

fn dialog(ui: &AppWindow, title: &str, start: Option<&std::path::Path>) -> AsyncFileDialog {
    let mut d = AsyncFileDialog::new().set_title(title);
    if let Some(p) = start {
        d = d.set_directory(p);
    }
    let raw = ui.window().window_handle().window_handle().ok().map(|h| h.as_raw());
    match raw {
        Some(r @ RawWindowHandle::Win32(_)) => d.set_parent(&Parent(r)),
        _ => d,
    }
}

/// Une seule boîte à la fois ; `done` reçoit les chemins choisis (rien si annulé).
fn run(ui: &AppWindow, title: &str, kind: Kind, start: Option<PathBuf>, done: impl FnOnce(&AppWindow, Vec<PathBuf>) + 'static) {
    if OPEN.with(|o| o.replace(true)) {
        return;
    }
    let d = dialog(ui, title, start.as_deref());
    let w = ui.as_weak();
    let fut = async move {
        let picked: Vec<PathBuf> = match kind {
            Kind::Files => d.pick_files().await.unwrap_or_default().into_iter().map(|h| h.path().to_path_buf()).collect(),
            Kind::Folders => d.pick_folders().await.unwrap_or_default().into_iter().map(|h| h.path().to_path_buf()).collect(),
            Kind::Folder => d.pick_folder().await.map(|h| vec![h.path().to_path_buf()]).unwrap_or_default(),
        };
        OPEN.with(|o| o.set(false));
        if let Some(ui) = w.upgrade() {
            if !picked.is_empty() {
                done(&ui, picked);
            }
        }
    };
    if slint::spawn_local(fut).is_err() {
        OPEN.with(|o| o.set(false));
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Files,
    Folders,
    Folder,
}

pub fn pick_files(ui: &AppWindow, title: &str, done: impl FnOnce(&AppWindow, Vec<PathBuf>) + 'static) {
    run(ui, title, Kind::Files, None, done)
}
pub fn pick_folders(ui: &AppWindow, title: &str, done: impl FnOnce(&AppWindow, Vec<PathBuf>) + 'static) {
    run(ui, title, Kind::Folders, None, done)
}
pub fn pick_folder(ui: &AppWindow, title: &str, start: Option<PathBuf>, done: impl FnOnce(&AppWindow, PathBuf) + 'static) {
    run(ui, title, Kind::Folder, start, move |ui, mut v| done(ui, v.remove(0)))
}

#[cfg(windows)]
pub fn is_open() -> bool {
    OPEN.with(|o| o.get())
}

/// Auto-test (FIDELIS_SELFTEST_DIALOGS=1, utilisé par la compilation GitHub sous Windows) :
/// ouvre chaque boîte de dialogue, vérifie que l'interface continue de tourner pendant
/// qu'elle est ouverte, la ferme, puis quitte avec le code 0 (succès) ou 1 (échec).
#[cfg(windows)]
pub fn selftest(ui: &AppWindow) -> slint::Timer {
    use std::rc::Rc;
    use std::time::Instant;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_CLOSE};
    const STEPS: [&str; 3] = ["Fichiers à copier", "Dossiers à copier", "Dossier de destination"];
    struct St {
        step: usize,
        opened_at: Option<Instant>,
        ticks: u32,
        closed: bool,
        log: String,
        ok: bool,
    }
    let st = Rc::new(std::cell::RefCell::new(St { step: 0, opened_at: None, ticks: 0, closed: false, log: String::new(), ok: true }));
    let start = Instant::now();
    let w = ui.as_weak();
    let finish = |code: i32, log: &str| {
        if let Ok(p) = std::env::var("FIDELIS_SELFTEST_OUT") {
            let _ = std::fs::write(p, log);
        }
        std::process::exit(code);
    };
    let t = slint::Timer::default();
    t.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(100), move || {
        let Some(ui) = w.upgrade() else { return };
        let mut s = st.borrow_mut();
        if start.elapsed().as_secs() > 60 {
            let l = format!("{}ÉCHEC : délai dépassé\n", s.log);
            finish(2, &l);
        }
        if s.step >= STEPS.len() {
            let l = s.log.clone();
            finish(if s.ok { 0 } else { 1 }, &l);
        }
        let title = STEPS[s.step];
        match s.opened_at {
            None => {
                s.ticks = 0;
                s.closed = false;
                s.opened_at = Some(Instant::now());
                drop(s);
                match title {
                    "Fichiers à copier" => ui.invoke_add_files(),
                    "Dossiers à copier" => ui.invoke_add_folder(),
                    _ => ui.invoke_browse_dest(),
                }
            }
            Some(at) => {
                if is_open() {
                    s.ticks += 1;
                    if at.elapsed().as_millis() > 2500 && !s.closed {
                        let wt: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
                        let h = unsafe { FindWindowW(std::ptr::null(), wt.as_ptr()) };
                        if !h.is_null() {
                            unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
                            s.closed = true;
                        }
                    }
                } else if at.elapsed().as_millis() > 300 {
                    // Fermée : l'interface a-t-elle continué à tourner pendant l'ouverture ?
                    let good = s.closed && s.ticks >= 15;
                    s.ok &= good;
                    let line = format!("{} « {} » : boîte trouvée et fermée = {}, interface active pendant l'ouverture = {} battements\n", if good { "OK    " } else { "ÉCHEC " }, title, s.closed, s.ticks);
                    s.log.push_str(&line);
                    s.step += 1;
                    s.opened_at = None;
                }
            }
        }
    });
    t
}
