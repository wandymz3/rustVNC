//! Versiones nuevas: se consultan en los Releases de GitHub y se instalan
//! sustituyendo el propio `.exe`.
use serde::Deserialize;
use std::path::{Path, PathBuf};

const LATEST: &str = "https://api.github.com/repos/wandymz3/rustVNC/releases/latest";
pub const PAGE: &str = "https://github.com/wandymz3/rustVNC/releases/latest";
const OLD: &str = "rustvnc.anterior.exe";
const EXE: &str = "rustvnc.exe";

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    /// Dirección y tamaño del `.exe` o del `.zip` que lo contiene.
    asset: Option<(String, u64)>,
}

#[derive(Deserialize)]
struct Json {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    browser_download_url: String,
}

fn numbers(v: &str) -> Option<[u32; 3]> {
    let mut n = v.trim().trim_start_matches(['v', 'V']).split('.').map(|p| p.parse().ok());
    let v = [n.next()??, n.next().unwrap_or(Some(0))?, n.next().unwrap_or(Some(0))?];
    n.next().is_none().then_some(v)
}

/// La versión publicada, si es posterior a `current`.
fn newer(json: &[u8], current: &str) -> Result<Option<Release>, String> {
    let j: Json = serde_json::from_slice(json).map_err(|_| "Respuesta inesperada de GitHub")?;
    let version = j.tag_name.trim_start_matches(['v', 'V']).to_owned();
    if numbers(&version).ok_or("Respuesta inesperada de GitHub")? <= numbers(current).unwrap() {
        return Ok(None);
    }
    let named = |end: &str| j.assets.iter().find(|a| a.name.to_lowercase().ends_with(end));
    let asset = named(".exe").or_else(|| named(".zip"));
    Ok(Some(Release { version, asset: asset.map(|a| (a.browser_download_url.clone(), a.size)) }))
}

/// `None` si esta versión no debe consultar: al desarrollar, salvo que se
/// indique otro servidor.
fn source() -> Option<String> {
    if cfg!(debug_assertions) { std::env::var("RUSTVNC_UPDATES").ok() } else { Some(LATEST.into()) }
}

/// Pregunta a GitHub. Bloquea: llamar desde otro hilo.
pub fn check() -> Result<Option<Release>, String> {
    let Some(url) = source() else { return Ok(None) };
    let to = scratch("json");
    let r = download(&url, &to)
        .and_then(|()| std::fs::read(&to).map_err(|e| e.to_string()))
        .and_then(|b| newer(&b, env!("CARGO_PKG_VERSION")));
    let _ = std::fs::remove_file(to);
    r
}

fn scratch(ext: &str) -> PathBuf {
    std::env::temp_dir().join(format!("rustvnc-{}.{ext}", std::process::id()))
}

/// Descarga y pone la versión nueva en el lugar de esta. Devuelve el programa
/// que hay que abrir; quien llama debe cerrar este.
pub fn install(r: &Release) -> Result<PathBuf, String> {
    let (url, size) = r.asset.as_ref().ok_or("Esa versión no trae el programa para descargar")?;
    let to = scratch("nuevo");
    let b = download(url, &to).and_then(|()| std::fs::read(&to).map_err(|e| e.to_string()));
    let _ = std::fs::remove_file(to);
    let b = b?;
    if b.len() as u64 != *size {
        return Err("La descarga llegó incompleta".into());
    }
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    replace(&me, &program(b)?)?;
    Ok(me)
}

/// El `.exe`, suelto o dentro de un zip.
fn program(b: Vec<u8>) -> Result<Vec<u8>, String> {
    let bad = || "La descarga no contiene el programa".to_owned();
    let exe = if b.starts_with(b"PK") {
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(b)).map_err(|_| bad())?;
        let inside = |n: &str| n.rsplit(['/', '\\']).next().is_some_and(|n| n.eq_ignore_ascii_case(EXE));
        let n = (0..z.len())
            .find(|&n| z.by_index(n).is_ok_and(|f| f.name().is_ok_and(|n| inside(&n))))
            .ok_or_else(bad)?;
        let mut out = vec![];
        let mut f = z.by_index(n).map_err(|_| bad())?;
        std::io::copy(&mut f, &mut out).map_err(|_| bad())?;
        out
    } else {
        b
    };
    if exe.starts_with(b"MZ") { Ok(exe) } else { Err(bad()) }
}

/// Windows no deja borrar un programa abierto, pero sí cambiarle el nombre.
fn replace(me: &Path, new: &[u8]) -> Result<(), String> {
    let e = |e: std::io::Error| format!("No se pudo sustituir el programa en su carpeta: {e}");
    let (fresh, old) = (me.with_extension("nuevo"), me.with_file_name(OLD));
    std::fs::write(&fresh, new).map_err(e)?;
    let _ = std::fs::remove_file(&old);
    std::fs::rename(me, &old).map_err(e)?;
    std::fs::rename(&fresh, me).map_err(|x| {
        let _ = std::fs::rename(&old, me);
        e(x)
    })
}

/// Borra la versión anterior tras actualizar, cuando ya se haya cerrado.
pub fn clean() {
    if let Ok(me) = std::env::current_exe() {
        let old = me.with_file_name(OLD);
        if old.exists() {
            std::thread::spawn(move || {
                for _ in 0..20 {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    if std::fs::remove_file(&old).is_ok() {
                        return;
                    }
                }
            });
        }
    }
}

#[cfg(windows)]
fn download(url: &str, to: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::System::Com::Urlmon::URLDownloadToFileW;
    use windows_sys::Win32::Networking::WinInet::DeleteUrlCacheEntryW;
    let w = |s: &std::ffi::OsStr| s.encode_wide().chain([0]).collect::<Vec<_>>();
    let (url, to) = (w(url.as_ref()), w(to.as_os_str()));
    // SAFETY: cadenas terminadas en cero, vivas durante las llamadas.
    let r = unsafe {
        DeleteUrlCacheEntryW(url.as_ptr());
        URLDownloadToFileW(null_mut(), url.as_ptr(), to.as_ptr(), 0, null_mut())
    };
    if r == 0 { Ok(()) } else { Err(format!("No se pudo descargar (error {r:#010x})")) }
}

#[cfg(not(windows))]
fn download(url: &str, to: &Path) -> Result<(), String> {
    let r = std::process::Command::new("curl").args(["-fsSL", "-o"]).arg(to).arg(url).status();
    if r.is_ok_and(|s| s.success()) { Ok(()) } else { Err("No se pudo descargar".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn only_later_versions_count() {
        let j = |tag: &str| {
            format!(
                r#"{{"tag_name":"{tag}","assets":[{{"name":"LICENCIAS.txt","size":1,"browser_download_url":"l"}},
                {{"name":"RustVNC-windows.0.4.1.zip","size":7,"browser_download_url":"z"}}]}}"#
            )
        };
        let r = newer(j("v0.4.1").as_bytes(), "0.4.0").unwrap().unwrap();
        assert_eq!(r, Release { version: "0.4.1".into(), asset: Some(("z".into(), 7)) });
        assert!(newer(j("0.10.0").as_bytes(), "0.9.9").unwrap().is_some());
        for same in ["v0.4.0", "0.3.9", "v0.4"] {
            assert_eq!(newer(j(same).as_bytes(), "0.4.0"), Ok(None), "{same}");
        }
        assert!(newer(j("beta").as_bytes(), "0.4.0").is_err());
        assert!(newer(b"<html>", "0.4.0").is_err());
    }

    #[test]
    fn program_comes_from_exe_or_zip() {
        assert_eq!(program(b"MZsuelto".to_vec()).unwrap(), b"MZsuelto");
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
        let o = zip::write::SimpleFileOptions::default();
        z.start_file("README.md", o).unwrap();
        z.start_file("RustVNC/rustvnc.exe", o).unwrap();
        z.write_all(b"MZdentro").unwrap();
        assert_eq!(program(z.finish().unwrap().into_inner()).unwrap(), b"MZdentro");
        assert!(program(b"<html>".to_vec()).is_err());
        assert!(program(b"PKroto".to_vec()).is_err());
    }

    #[test]
    fn replacing_keeps_the_old_one_aside() {
        let d = std::env::temp_dir().join(format!("rustvnc-act-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let me = d.join(EXE);
        for (n, new) in ["uno", "dos", "tres"].iter().enumerate() {
            if n == 0 {
                std::fs::write(&me, new).unwrap();
            } else {
                replace(&me, new.as_bytes()).unwrap();
            }
        }
        assert_eq!(std::fs::read(&me).unwrap(), b"tres");
        assert_eq!(std::fs::read(d.join(OLD)).unwrap(), b"dos");
        std::fs::remove_dir_all(d).unwrap();
    }
}
