//! Conexiones guardadas, en un JSON dentro de la carpeta de datos del usuario.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    Lossless,
    High,
    Medium,
    Low,
}

impl Quality {
    pub const ALL: [Self; 4] = [Self::Lossless, Self::High, Self::Medium, Self::Low];
    pub fn label(self) -> &'static str {
        match self {
            Self::Lossless => "Sin pérdida",
            Self::High => "Alta",
            Self::Medium => "Media",
            Self::Low => "Baja (red lenta)",
        }
    }
    pub fn jpeg(self) -> Option<u8> {
        match self {
            Self::Lossless => None,
            Self::High => Some(8),
            Self::Medium => Some(5),
            Self::Low => Some(1),
        }
    }
}

/// Qué parte del escritorio remoto se ve.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Screen {
    #[default]
    All,
    /// Monitor, contando desde 0.
    One(u8),
    /// Marcada a mano: x, y, ancho y alto en píxeles remotos.
    Zone(u16, u16, u16, u16),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Zoom {
    /// Todo dentro de la ventana.
    #[default]
    Fit,
    Width,
    Percent(u16),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Connection {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    /// Cifrada para este usuario de Windows; nunca en claro.
    pub password: Option<String>,
    pub quality: Quality,
    pub view_only: bool,
    pub auto_reconnect: bool,
    pub zoom: Zoom,
    pub screen: Screen,
    /// División a mano del escritorio en columnas y filas.
    pub split: Option<(u8, u8)>,
    pub clipboard: bool,
    /// Enviar también Win, Alt+Tab, etc. al equipo remoto.
    pub grab_keys: bool,
    /// Vacío: sin grupo.
    pub group: String,
    /// Dirección física, para encenderlo por la red.
    pub mac: Option<String>,
}

impl Default for Connection {
    fn default() -> Self {
        Self {
            id: new_id(),
            name: String::new(),
            host: String::new(),
            port: 5900,
            password: None,
            quality: Quality::High,
            view_only: false,
            auto_reconnect: true,
            zoom: Zoom::Fit,
            screen: Screen::All,
            split: None,
            clipboard: true,
            grab_keys: true,
            group: String::new(),
            mac: None,
        }
    }
}

fn new_id() -> String {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).expect("sin generador aleatorio");
    hex(&b)
}

impl Connection {
    pub fn address(&self) -> String {
        let host =
            if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        if self.port == 5900 { host } else { format!("{host}:{}", self.port) }
    }
    /// Todas las palabras de `text` están en el nombre, la dirección o el grupo.
    pub fn matches(&self, text: &str) -> bool {
        let me = format!("{} {} {}", self.name, self.address(), self.group).to_lowercase();
        text.to_lowercase().split_whitespace().all(|w| me.contains(w))
    }
    pub fn title(&self) -> String {
        if self.name.trim().is_empty() { self.address() } else { self.name.clone() }
    }
}

/// `equipo`, `equipo:5901`, `equipo:1` (pantalla 1 = puerto 5901),
/// `equipo::5901` o `[ipv6]:puerto`.
pub fn parse_address(s: &str) -> Result<(String, u16), String> {
    let s = s.trim();
    let bad = || "Escribe una dirección como 192.168.1.50 o equipo:5901".to_owned();
    let (host, port) = if s.parse::<std::net::Ipv6Addr>().is_ok() {
        (s, None)
    } else if let Some(r) = s.strip_prefix('[') {
        let (h, r) = r.split_once(']').ok_or_else(bad)?;
        (h, r.strip_prefix(':'))
    } else if let Some((h, p)) = s.split_once("::").filter(|(h, p)| {
        !h.is_empty() && !h.contains(':') && !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())
    }) {
        return Ok((h.into(), p.parse().map_err(|_| "Puerto no válido")?));
    } else {
        s.split_once(':').map_or((s, None), |(h, p)| (h, Some(p)))
    };
    if host.is_empty() || host.contains(char::is_whitespace) {
        return Err(bad());
    }
    let port = match port {
        None => 5900,
        Some(p) => match p.parse::<u16>() {
            Ok(n @ 0..=99) => 5900 + n,
            Ok(n) => n,
            Err(_) => return Err("Puerto no válido".into()),
        },
    };
    Ok((host.into(), port))
}

pub struct Store {
    pub list: Vec<Connection>,
    dir: PathBuf,
}

impl Store {
    /// El segundo valor es un aviso para el usuario, si algo fue mal.
    pub fn load() -> (Self, Option<String>) {
        let dir = std::env::var_os("RUSTVNC_DATA").map(PathBuf::from).unwrap_or_else(|| {
            directories::ProjectDirs::from("", "", "RustVNC")
                .map_or_else(|| "rustvnc-datos".into(), |d| d.data_dir().to_owned())
        });
        Self::load_from(dir)
    }

    pub fn load_from(dir: PathBuf) -> (Self, Option<String>) {
        let file = dir.join("conexiones.json");
        let (list, warn) = match std::fs::read(&file) {
            Err(_) => (vec![], None),
            Ok(b) => match serde_json::from_slice(&b) {
                Ok(l) => (l, None),
                Err(e) => {
                    let bak = dir.join("conexiones.dañado.json");
                    let _ = std::fs::rename(&file, &bak);
                    let w = format!(
                        "No se pudo leer la lista de conexiones ({e}). Hay una copia en {}",
                        bak.display()
                    );
                    (vec![], Some(w))
                }
            },
        };
        (Self { list, dir }, warn)
    }

    /// Grupos en uso, por orden alfabético.
    pub fn groups(&self) -> Vec<String> {
        let mut g: Vec<_> = self.list.iter().map(|c| c.group.clone()).filter(|g| !g.is_empty()).collect();
        g.sort_by_key(|g| g.to_lowercase());
        g.dedup();
        g
    }

    pub fn save(&self) -> Result<(), String> {
        let go = || -> std::io::Result<()> {
            std::fs::create_dir_all(&self.dir)?;
            // Escribir aparte y renombrar: un corte de luz no deja el archivo a medias.
            let tmp = self.dir.join("conexiones.tmp");
            std::fs::write(&tmp, serde_json::to_vec_pretty(&self.list)?)?;
            std::fs::rename(tmp, self.dir.join("conexiones.json"))
        };
        go().map_err(|e| format!("No se pudo guardar la lista de conexiones: {e}"))
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Connection> {
        self.list.iter_mut().find(|c| c.id == id)
    }

    /// Guarda o actualiza. Las más recientes van primero.
    pub fn put_first(&mut self, c: Connection) {
        self.list.retain(|o| o.id != c.id);
        self.list.insert(0, c);
    }

    pub fn remove(&mut self, id: &str) {
        self.list.retain(|c| c.id != id);
        let _ = std::fs::remove_file(self.thumb(id));
    }

    pub fn thumb(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.png"))
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg_attr(not(windows), allow(dead_code))]
fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.is_ascii() || !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// `false` donde no hay almacén seguro: allí las contraseñas no se guardan.
pub const CAN_SAVE_PASSWORDS: bool = cfg!(windows);

#[cfg(windows)]
fn dpapi(input: &[u8], protect: bool) -> Option<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::*;
    let src = CRYPT_INTEGER_BLOB { cbData: input.len() as u32, pbData: input.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
    let ui = CRYPTPROTECT_UI_FORBIDDEN;
    // SAFETY: `src` apunta a `input`, vivo durante la llamada; `out` lo asigna
    // Windows y se copia antes de liberarlo.
    unsafe {
        let ok = if protect {
            CryptProtectData(&src, null(), null(), null(), null(), ui, &mut out)
        } else {
            CryptUnprotectData(&src, null_mut(), null(), null(), null(), ui, &mut out)
        };
        if ok == 0 || out.pbData.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Some(v)
    }
}

#[cfg(windows)]
pub fn protect(p: &str) -> Option<String> {
    dpapi(p.as_bytes(), true).map(|b| hex(&b))
}
#[cfg(windows)]
pub fn unprotect(p: &str) -> Option<String> {
    String::from_utf8(dpapi(&unhex(p)?, false)?).ok()
}
#[cfg(not(windows))]
pub fn protect(_: &str) -> Option<String> {
    None
}
#[cfg(not(windows))]
pub fn unprotect(_: &str) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let ok = |s: &str| parse_address(s).unwrap();
        assert_eq!(ok(" pc "), ("pc".into(), 5900));
        assert_eq!(ok("pc:1"), ("pc".into(), 5901));
        assert_eq!(ok("pc:5905"), ("pc".into(), 5905));
        assert_eq!(ok("pc::80"), ("pc".into(), 80));
        assert_eq!(ok("[fe80::1]:5901"), ("fe80::1".into(), 5901));
        assert_eq!(ok("fe80::1"), ("fe80::1".into(), 5900));
        assert_eq!(ok("::1"), ("::1".into(), 5900));
        for bad in ["", ":5900", "a b", "pc:x", "pc:70000", "[::1"] {
            assert!(parse_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn search_and_groups() {
        let c = |name: &str, group: &str| Connection {
            name: name.into(),
            host: "10.0.0.7".into(),
            group: group.into(),
            ..Default::default()
        };
        let one = c("Recepción", "Oficina");
        for yes in ["", "  ", "recep", "RECEPCIÓN ofi", "0.0.7"] {
            assert!(one.matches(yes), "{yes}");
        }
        assert!(!one.matches("recep casa"));
        let list = vec![one, c("a", ""), c("b", "casa"), c("c", "Oficina")];
        assert_eq!(Store { list, dir: PathBuf::new() }.groups(), ["casa", "Oficina"]);
    }

    #[test]
    fn list_survives_reload_and_damage() {
        let dir = std::env::temp_dir().join(format!("rustvnc-{}", new_id()));
        let (mut s, w) = Store::load_from(dir.clone());
        assert!(w.is_none());
        let c = Connection { host: "pc".into(), ..Default::default() };
        s.put_first(c.clone());
        s.save().unwrap();
        assert_eq!(Store::load_from(dir.clone()).0.list, [c]);
        std::fs::write(dir.join("conexiones.json"), "{roto").unwrap();
        let (s, w) = Store::load_from(dir.clone());
        assert!(s.list.is_empty() && w.is_some());
        assert!(dir.join("conexiones.dañado.json").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn passwords_round_trip_encrypted() {
        let p = protect("contraseña").unwrap();
        assert!(!p.contains(&hex(b"contrase")));
        assert_eq!(unprotect(&p).unwrap(), "contraseña");
    }
}
