//! Portapapeles local: textos y archivos.
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub struct Clipboard {
    dev: Option<arboard::Clipboard>,
    text: Option<String>,
    files: Vec<PathBuf>,
    /// Los archivos copiados aquí son más recientes que lo último que se
    /// copió en el equipo remoto.
    fresh: bool,
    stamp: u64,
    checked: Option<Instant>,
}

impl Clipboard {
    pub fn new() -> Self {
        let dev = arboard::Clipboard::new().ok();
        Self { dev, text: None, files: vec![], fresh: false, stamp: 0, checked: None }
    }

    /// Cambia cuando cambia el contenido.
    fn stamp(&mut self) -> u64 {
        #[cfg(windows)]
        // SAFETY: función sin parámetros.
        return unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() }.into();
        #[cfg(not(windows))]
        {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut h = DefaultHasher::new();
            if let Some(d) = &mut self.dev {
                d.get_text().ok().hash(&mut h);
                d.get().file_list().ok().hash(&mut h);
            }
            h.finish()
        }
    }

    /// Lee el portapapeles si cambió. Devuelve el texto nuevo, si lo hay.
    fn refresh(&mut self) -> Option<String> {
        let stamp = self.stamp();
        if stamp == self.stamp && self.checked.is_some() {
            return None;
        }
        let d = self.dev.as_mut()?;
        self.files = match d.get().file_list() {
            Ok(f) => f,
            // Otro programa lo tiene abierto: se reintenta en la próxima.
            Err(arboard::Error::ClipboardOccupied) => return None,
            Err(_) => vec![],
        };
        self.fresh = !self.files.is_empty();
        let text = if self.fresh {
            None
        } else {
            match d.get_text() {
                Err(arboard::Error::ClipboardOccupied) => return None,
                t => t.ok().filter(|t| !t.is_empty()),
            }
        };
        self.stamp = stamp;
        self.checked = Some(Instant::now());
        if text.is_none() || text == self.text {
            return None;
        }
        self.text = text.clone();
        text
    }

    /// Texto copiado en este equipo desde la última consulta.
    pub fn poll(&mut self) -> Option<String> {
        if self.checked.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return None;
        }
        let t = self.refresh();
        self.checked = Some(Instant::now());
        t
    }

    pub fn set(&mut self, t: String) {
        #[cfg(windows)]
        let t = t.replace("\r\n", "\n").replace('\n', "\r\n");
        if let Some(d) = &mut self.dev {
            let _ = d.set_text(t.clone());
        }
        self.text = Some(t);
        self.files.clear();
        self.fresh = false;
        self.stamp = self.stamp();
    }

    pub fn set_image(&mut self, s: &crate::capture::Shot) -> bool {
        let image = arboard::ImageData { width: s.w, height: s.h, bytes: (&s.rgba[..]).into() };
        self.dev.as_mut().is_some_and(|d| d.set_image(image).is_ok())
    }

    pub fn set_files(&mut self, f: Vec<PathBuf>) -> bool {
        let ok = self.dev.as_mut().is_some_and(|d| d.set().file_list(&f).is_ok());
        if ok {
            self.files = f;
            self.fresh = true;
            self.stamp = self.stamp();
        }
        ok
    }

    /// Se copió algo en el equipo remoto: su portapapeles manda.
    pub fn copied_remotely(&mut self) {
        self.fresh = false;
    }

    /// Archivos que un Ctrl+V en el equipo remoto debe llevar allí. El texto
    /// que aparezca al mirar se devuelve aparte, para enviarlo antes.
    pub fn files_to_paste(&mut self) -> (Vec<PathBuf>, Option<String>) {
        let text = self.refresh();
        (if self.fresh { self.files.clone() } else { vec![] }, text)
    }

    pub fn files(&mut self) -> Vec<PathBuf> {
        self.refresh();
        self.files.clone()
    }
}
