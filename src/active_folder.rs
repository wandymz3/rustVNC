//! Averigua qué carpeta tiene abierta el Explorador remoto. VNC no lo dice,
//! así que se hace como lo haría una persona: ir a la barra de direcciones
//! (Alt+D), copiar la ruta y leerla del portapapeles compartido.
use crate::files::KNOWN;
use crate::input::sym;
use crate::rfb::conn::Out;
use crate::session::Session;
use std::time::{Duration, Instant};

const INSERT: u32 = 0xff63;
const LEFT: u32 = 0xff51;
/// El Explorador tarda en enseñar la ruta al enfocar la barra.
const SETTLE: Duration = Duration::from_millis(350);
/// Sin respuesta para entonces, puede ser que el texto sea el de antes.
const REPEAT: Duration = Duration::from_millis(1000);
const GIVE_UP: Duration = Duration::from_millis(1800);
/// Cada cuánto conviene llamar a [`Probe::poll`].
pub const TICK: Duration = Duration::from_millis(30);

pub struct Probe {
    start: Instant,
    copied: bool,
    /// Último texto del servidor. UltraVNC no reenvía uno igual, así que pegar
    /// dos veces en la misma carpeta se quedaría sin respuesta.
    last: Option<String>,
    shortened: bool,
}

fn chord(s: &Session, keys: &[u32]) {
    for (down, sym) in
        keys.iter().map(|k| (true, *k)).chain(keys.iter().rev().map(|k| (false, *k)))
    {
        s.send(Out::Key { down, sym });
    }
}

impl Probe {
    pub fn start(s: &Session) -> Self {
        // El usuario aún tiene pulsado el Ctrl de Ctrl+V.
        for sym in [sym::CTRL_L, sym::CTRL_R] {
            s.send(Out::Key { down: false, sym });
        }
        chord(s, &[sym::ALT_L, 'd' as u32]);
        let last = s.last_remote_text().filter(|_| s.caps().ultra.is_some());
        Self { start: Instant::now(), copied: false, last, shortened: false }
    }

    /// `text`: lo que haya llegado del portapapeles remoto. Al terminar
    /// devuelve la carpeta, o `None` si lo activo no era el Explorador.
    pub fn poll(&mut self, s: &Session, text: Option<String>) -> Option<Option<String>> {
        if !s.is_connected() {
            return Some(None);
        }
        let t = self.start.elapsed();
        if !self.copied {
            if t >= SETTLE {
                self.copied = true;
                // Y no Ctrl+C, que en una consola detendría el programa.
                chord(s, &[sym::CTRL_L, INSERT]);
            }
            return None;
        }
        if t >= REPEAT && !self.shortened && self.last.is_some() && text.is_none() {
            self.shortened = true;
            // Se copia la ruta sin su última letra, que sí es un texto nuevo.
            chord(s, &[sym::SHIFT_L, LEFT]);
            chord(s, &[sym::CTRL_L, INSERT]);
            return None;
        }
        let text = match (text, &self.last) {
            (Some(t), Some(last)) if self.shortened && is_shortened(&t, last) => Some(last.clone()),
            (t, _) => t,
        };
        if let Some(path) = text.as_deref().and_then(folder) {
            chord(s, &[sym::ESCAPE]);
            return Some(Some(path));
        }
        (text.is_some() || t > GIVE_UP).then_some(None)
    }
}

fn is_shortened(t: &str, full: &str) -> bool {
    let mut c = full.chars();
    c.next_back().is_some() && c.as_str() == t
}

/// `C:\Users\ana` como ruta remota `/C:/Users/ana`. De «Documentos» y
/// similares el Explorador solo da el nombre: `~/Documents`.
fn folder(text: &str) -> Option<String> {
    let t = text.trim_matches(|c: char| c.is_whitespace() || c == '"' || c == '\0');
    let low = t.to_lowercase();
    let known = |k: &&(&str, &str)| [k.0, k.1].iter().any(|n| n.to_lowercase() == low);
    if let Some(k) = KNOWN.iter().find(known) {
        return Some(format!("~/{}", k.0));
    }
    let b = t.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    if !drive || (b.len() > 2 && b[2] != b'\\') || t.contains(['\n', '/']) {
        return None;
    }
    Some(format!("/{}", t.replace('\\', "/").trim_end_matches('/')))
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_folders_are_accepted() {
        let f = |s| super::folder(s);
        assert_eq!(f("C:\\Users\\ana\\Mis cosas\r\n").unwrap(), "/C:/Users/ana/Mis cosas");
        assert_eq!((f("D:\\").unwrap(), f("\"e:\\x\"").unwrap()), ("/D:".into(), "/e:/x".into()));
        assert_eq!((f("Documents").unwrap(), f("imágenes").unwrap()), ("~/Documents".into(), "~/Pictures".into()));
        assert!(super::is_shortened("C:\\Año", "C:\\Años") && !super::is_shortened("", ""));
        for bad in ["", "Este equipo", "https://a.b/c", "\\\\nas\\x", "C:x", "C:\\a\nC:\\b"] {
            assert_eq!(f(bad), None, "{bad}");
        }
    }
}
