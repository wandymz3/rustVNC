//! Extensiones de los servidores: transferencia de archivos de TightVNC 2.x
//! (mensajes 0xFC0001xx) y de UltraVNC (mensaje 7), en la parte que lee del
//! servidor y en la que construye peticiones.
use super::wire::Wire;
use super::{Result, proto};
use std::collections::HashSet;
use std::io::Read;

pub mod tight {
    pub const LIST: u32 = 0xFC00_0102;
    pub const UPLOAD_START: u32 = 0xFC00_0106;
    pub const UPLOAD_DATA: u32 = 0xFC00_0108;
    pub const UPLOAD_END: u32 = 0xFC00_010A;
    pub const DOWNLOAD_START: u32 = 0xFC00_010C;
    pub const DOWNLOAD_DATA: u32 = 0xFC00_010E;
    pub const MKDIR: u32 = 0xFC00_0111;
    pub const REMOVE: u32 = 0xFC00_0113;
    pub const RENAME: u32 = 0xFC00_0115;
    pub const FAILED: u32 = 0xFC00_0119;
    pub const CUT_TEXT_UTF8: u32 = 0xFC00_0200;
    pub const ENABLE_CUT_TEXT_UTF8: u32 = 0xFC00_0201;
}

pub mod ultra {
    pub const DIR_REQUEST: u8 = 1;
    pub const DIR_PACKET: u8 = 2;
    pub const FILE_REQUEST: u8 = 3;
    pub const FILE_HEADER: u8 = 4;
    pub const FILE_PACKET: u8 = 5;
    pub const END_OF_FILE: u8 = 6;
    pub const ABORT: u8 = 7;
    pub const OFFER: u8 = 8;
    pub const ACCEPT: u8 = 9;
    pub const COMMAND: u8 = 10;
    pub const COMMAND_RETURN: u8 = 11;
    pub const ACCESS: u8 = 14;
    pub const SESSION_START: u8 = 15;
    pub const SESSION_END: u8 = 16;
    pub const VERSION: u8 = 17;
    /// Marca de `param`: nombres en Unicode (UTF-8 al pedir, UTF-16 al listar).
    pub const UNICODE: u16 = 0x8000;
}

/// Lo que el servidor ha dicho que sabe hacer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Caps {
    pub tight: HashSet<u32>,
    /// Versión de la transferencia de archivos de UltraVNC, si la tiene.
    pub ultra: Option<u16>,
    pub ultra_block: usize,
    /// Monitores que UltraVNC puede mostrar por separado.
    pub monitors: u8,
    /// Si el teclado y el ratón del propio equipo funcionan, cuando UltraVNC lo dice.
    pub local_input: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileProtocol {
    Tight,
    Ultra { unicode: bool, block: usize },
}

impl Caps {
    pub fn files(&self) -> Option<FileProtocol> {
        use tight::*;
        if [LIST, UPLOAD_START, UPLOAD_DATA, UPLOAD_END, DOWNLOAD_START, DOWNLOAD_DATA]
            .iter()
            .all(|c| self.tight.contains(c))
        {
            return Some(FileProtocol::Tight);
        }
        self.ultra.map(|v| FileProtocol::Ultra { unicode: v >= 4, block: self.ultra_block })
    }
    /// Se puede bloquear el teclado y el ratón de quien está ante el equipo.
    pub fn can_block_input(&self) -> bool {
        self.ultra.is_some() || self.monitors > 0
    }
    pub fn utf8_clipboard(&self) -> bool {
        [tight::CUT_TEXT_UTF8, tight::ENABLE_CUT_TEXT_UTF8].iter().all(|c| self.tight.contains(c))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
    /// Milisegundos desde 1970, o 0 si no se sabe.
    pub modified: u64,
}

/// Respuesta del servidor a una petición de archivos.
#[derive(Clone, Debug, PartialEq)]
pub enum FileMsg {
    List(Vec<Entry>),
    /// Petición cumplida; lleva el código de la petición.
    Done(u32),
    Data(Vec<u8>),
    End,
    Failed(String),
    Ultra { kind: u8, param: u16, size: u32, data: Vec<u8>, size_high: u32 },
    /// Se cortó la conexión.
    Lost,
}

const MAX_BLOCK: usize = 1 << 26;

/// Lee un mensaje de TightVNC cuyo código ya se conoce. `None` si no es de archivos.
pub fn read_tight<R: Read>(r: &mut Wire<R>, code: u32) -> Result<FileMsg> {
    Ok(match code {
        0xFC00_0103 => FileMsg::List(tight_list(&block(r)?)?),
        0xFC00_010F => FileMsg::Data(block(r)?),
        0xFC00_0110 => {
            r.skip(9)?;
            FileMsg::End
        }
        0xFC00_0107 | 0xFC00_0109 | 0xFC00_010B | 0xFC00_010D => FileMsg::Done(code - 1),
        0xFC00_0112 | 0xFC00_0114 | 0xFC00_0116 => FileMsg::Done(code - 1),
        tight::FAILED => FileMsg::Failed(r.text()?.trim_end_matches('\0').trim().to_owned()),
        c => return proto(format!("mensaje de TightVNC {c:#x} desconocido")),
    })
}

fn block<R: Read>(r: &mut Wire<R>) -> Result<Vec<u8>> {
    let level = r.u8()?;
    let (packed, size) = (r.u32()? as usize, r.u32()? as usize);
    let d = r.vec(packed, MAX_BLOCK)?;
    // Se pide siempre sin comprimir.
    if level != 0 || packed != size {
        return proto("bloque comprimido no solicitado");
    }
    Ok(d)
}

fn tight_list(d: &[u8]) -> Result<Vec<Entry>> {
    if d.is_empty() {
        return Ok(vec![]);
    }
    let mut r = Wire::new(d);
    let n = r.u32()?;
    let mut out = vec![];
    for _ in 0..n {
        let size = u64::from_be_bytes(r.array()?);
        let modified = u64::from_be_bytes(r.array()?);
        let flags = r.u16()?;
        let len = r.u32()? as usize;
        let name = r.vec(len, 64 * 1024)?;
        let name = String::from_utf8_lossy(&name).trim_end_matches('\0').to_owned();
        out.push(Entry { name, dir: flags & 1 != 0, size, modified });
    }
    Ok(out)
}

/// Lee un mensaje de archivos de UltraVNC, tras su byte de tipo.
pub fn read_ultra<R: Read>(r: &mut Wire<R>) -> Result<FileMsg> {
    let kind = r.u8()?;
    let param = u16::from_le_bytes(r.array()?);
    let size = r.u32()?;
    let len = r.u32()? as usize;
    // Un paquete de tamaño 2 significa «igual que lo que ya tienes» y no trae
    // datos. No enviamos sumas de comprobación, así que no debería llegar.
    if kind == ultra::FILE_PACKET && size == 2 {
        return proto("paquete vacío no solicitado");
    }
    let data = r.vec(len, MAX_BLOCK)?;
    let size_high = if kind == ultra::FILE_HEADER { r.u32()? } else { 0 };
    Ok(FileMsg::Ultra { kind, param, size, data, size_high })
}

pub fn ultra_msg(kind: u8, param: u16, size: u32, data: &[u8]) -> Vec<u8> {
    let mut b = vec![7, kind];
    b.extend(param.to_le_bytes());
    b.extend(size.to_be_bytes());
    b.extend((data.len() as u32).to_be_bytes());
    b.extend(data);
    b
}

/// Interpreta una entrada de directorio de UltraVNC, que es un
/// `WIN32_FIND_DATA` recortado tras el nombre.
pub fn ultra_entry(d: &[u8], unicode: bool) -> Option<Entry> {
    let le = |o: usize| Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?));
    let raw = d.get(44..)?;
    let name = if unicode {
        let u: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|c| *c != 0)
            .collect();
        String::from_utf16_lossy(&u)
    } else {
        raw.iter().take_while(|c| **c != 0).map(|c| *c as char).collect()
    };
    // Décimas de microsegundo desde 1601.
    let time = (le(24)? as u64) << 32 | le(20)? as u64;
    Some(Entry {
        name,
        dir: le(0)? & 0x10 != 0,
        size: (le(28)? as u64) << 32 | le(32)? as u64,
        modified: (time / 10_000).saturating_sub(11_644_473_600_000),
    })
}

/// Petición de TightVNC: código, y campos ya codificados.
pub fn tight_msg(code: u32, parts: &[&[u8]]) -> Vec<u8> {
    let mut b = code.to_be_bytes().to_vec();
    parts.iter().for_each(|p| b.extend(*p));
    b
}

pub fn utf8(s: &str) -> Vec<u8> {
    let mut b = (s.len() as u32).to_be_bytes().to_vec();
    b.extend(s.as_bytes());
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ultra_entries() {
        let mut d = vec![0u8; 44];
        d[0] = 0x10;
        d[20..28].copy_from_slice(&133_485_408_000_000_000u64.to_le_bytes()); // 2024-01-01
        d[28..32].copy_from_slice(&1u32.to_le_bytes());
        d[32..36].copy_from_slice(&5u32.to_le_bytes());
        let mut w = d.clone();
        w.extend("año".encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        let e = ultra_entry(&w, true).unwrap();
        assert_eq!((e.name.as_str(), e.dir, e.size), ("año", true, (1 << 32) + 5));
        assert_eq!(e.modified, 1_704_067_200_000);
        d.extend(b"a\xf1o\0xx");
        assert_eq!(ultra_entry(&d, false).unwrap().name, "año");
        assert!(ultra_entry(&d[..30], false).is_none());
    }

    #[test]
    fn tight_listing() {
        let mut d = 1u32.to_be_bytes().to_vec();
        d.extend(7u64.to_be_bytes());
        d.extend(9u64.to_be_bytes());
        d.extend(1u16.to_be_bytes());
        d.extend(utf8("ñ\0"));
        let e = Entry { name: "ñ".into(), dir: true, size: 7, modified: 9 };
        assert_eq!(tight_list(&d).unwrap(), [e]);
        assert!(tight_list(&d[..20]).is_err());
    }
}
