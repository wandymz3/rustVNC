//! Versión, autenticación e inicialización.
use super::wire::Wire;
use super::{Result, VncError, proto};
use des::cipher::{BlockCipherEncrypt, KeyInit};
use std::collections::HashSet;
use std::io::{Read, Write};

pub struct ServerInit {
    pub width: usize,
    pub height: usize,
    pub name: String,
    /// Peticiones extra que TightVNC dice entender.
    pub tight: HashSet<u32>,
}

/// VNC usa DES con los bits de cada byte de la clave invertidos y solo los
/// 8 primeros caracteres de la contraseña.
pub fn vnc_auth_response(password: &str, challenge: [u8; 16]) -> [u8; 16] {
    let mut key = [0u8; 8];
    // Los servidores guardan la contraseña en Latin-1, no en UTF-8.
    for (k, c) in key.iter_mut().zip(password.chars()) {
        *k = u8::try_from(c as u32).unwrap_or(b'?').reverse_bits();
    }
    let des = des::Des::new(&key.into());
    let mut out = [0u8; 16];
    for (src, dst) in challenge.chunks_exact(8).zip(out.chunks_exact_mut(8)) {
        let mut block: [u8; 8] = src.try_into().unwrap();
        des.encrypt_block((&mut block).into());
        dst.copy_from_slice(&block);
    }
    out
}

pub fn handshake<R: Read>(
    r: &mut Wire<R>,
    w: &mut impl Write,
    password: Option<&str>,
) -> Result<ServerInit> {
    let v: [u8; 12] = r.array()?;
    if &v[..4] != b"RFB " {
        return Err(VncError::Unsupported("Ese puerto no es de un servidor VNC".into()));
    }
    let num = |s: &[u8]| std::str::from_utf8(s).ok().and_then(|s| s.parse::<u32>().ok());
    let (Some(major), Some(minor)) = (num(&v[4..7]), num(&v[8..11])) else {
        return proto("versión ilegible");
    };
    let minor = match (major, minor) {
        (3, ..=6) => 3,
        (3, 7) => 7,
        _ => 8,
    };
    w.write_all(format!("RFB 003.{minor:03}\n").as_bytes())?;

    let kind = if minor == 3 {
        match r.u32()? {
            0 => return Err(VncError::Refused(r.text()?)),
            t => u8::try_from(t).unwrap_or(0),
        }
    } else {
        let n = r.u8()? as usize;
        if n == 0 {
            return Err(VncError::Refused(r.text()?));
        }
        let offered = r.vec(n, 255)?;
        // El tipo 16 (Tight) es el que anuncia la transferencia de archivos.
        let t = offered.iter().find(|t| **t == 16);
        let Some(&t) = t.or_else(|| offered.iter().find(|t| matches!(t, 1 | 2))) else {
            return Err(unsupported(&offered));
        };
        w.write_all(&[t])?;
        t
    };
    let tight = kind == 16;
    let kind = if tight { tight_auth(r, w)? } else { kind };
    match kind {
        1 => {}
        2 => {
            let challenge = r.array()?;
            let Some(p) = password else {
                return Err(VncError::PasswordRequired);
            };
            w.write_all(&vnc_auth_response(p, challenge))?;
        }
        t => return Err(unsupported(&[t])),
    }
    if (kind == 2 || minor == 8) && r.u32()? != 0 {
        let why = if minor == 8 { r.text().unwrap_or_default() } else { String::new() };
        let low = why.to_lowercase();
        return Err(if kind != 2 || low.contains("too many") {
            VncError::Refused(why)
        } else {
            VncError::AuthFailed(why)
        });
    }
    // Compartido: entrar no expulsa a otros visores conectados.
    w.write_all(&[1])?;
    let (width, height) = (r.u16()? as usize, r.u16()? as usize);
    r.skip(16)?;
    let name = r.text()?;
    let mut caps = HashSet::new();
    if tight {
        let (server, client, encodings) = (r.u16()?, r.u16()?, r.u16()?);
        r.skip(2 + 16 * server as u64)?;
        for _ in 0..client {
            caps.insert(capability(r)?);
        }
        r.skip(16 * encodings as u64)?;
    }
    Ok(ServerInit { width, height, name, tight: caps })
}

/// Código, fabricante (4 bytes) y nombre (8 bytes).
fn capability<R: Read>(r: &mut Wire<R>) -> Result<u32> {
    let code = r.u32()?;
    r.skip(12)?;
    Ok(code)
}

/// Negocia túnel (ninguno) y método de autenticación dentro del tipo Tight.
fn tight_auth<R: Read>(r: &mut Wire<R>, w: &mut impl Write) -> Result<u8> {
    let mut list = || -> Result<Vec<u32>> {
        let n = r.u32()?;
        if n > 1000 {
            return proto("lista de métodos demasiado larga");
        }
        (0..n).map(|_| capability(r)).collect()
    };
    if !list()?.is_empty() {
        w.write_all(&0u32.to_be_bytes())?;
    }
    let methods = list()?;
    if methods.is_empty() {
        return Ok(1);
    }
    let Some(&m) = methods.iter().find(|m| matches!(m, 1 | 2)) else {
        let known: Vec<u8> = methods.iter().filter_map(|m| u8::try_from(*m).ok()).collect();
        return Err(unsupported(&known));
    };
    w.write_all(&m.to_be_bytes())?;
    Ok(m as u8)
}

fn unsupported(types: &[u8]) -> VncError {
    let real = types.iter().any(|t| matches!(t, 5 | 6 | 13 | 129 | 130 | 133));
    VncError::Unsupported(if real {
        "El servidor solo acepta el cifrado propio de RealVNC. En RealVNC Server, elige \
         «VNC password» como autenticación y permite conexiones sin cifrar."
            .into()
    } else {
        format!("El servidor solo ofrece métodos de seguridad no compatibles: {types:?}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_response_matches_known_vector() {
        // DES estándar: clave 0123456789ABCDEF, texto 4E6F772069732074 -> 3FA40E8A984D4815.
        let pw: String = [0x01u8, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF]
            .iter()
            .map(|b| b.reverse_bits() as char)
            .collect();
        let mut ch = [0; 16];
        ch[..8].copy_from_slice(b"Now is t");
        ch[8..].copy_from_slice(b"Now is t");
        let r = vnc_auth_response(&pw, ch);
        assert_eq!(r[..8], [0x3F, 0xA4, 0x0E, 0x8A, 0x98, 0x4D, 0x48, 0x15]);
        assert_eq!(r[..8], r[8..]);
    }

    #[test]
    fn protocol_33_without_auth() {
        let mut s = b"RFB 003.003\n\0\0\0\x01\0\x10\0\x08".to_vec();
        s.extend([0; 16]);
        s.extend(b"\0\0\0\x02pc");
        let mut out = vec![];
        let i = handshake(&mut Wire::new(&s[..]), &mut out, None).unwrap();
        assert_eq!((i.width, i.height, i.name.as_str()), (16, 8, "pc"));
        assert_eq!(out, b"RFB 003.003\n\x01");
    }

    #[test]
    fn tight_security_reports_capabilities() {
        let cap = |c: u32| [&c.to_be_bytes()[..], b"TGHTxxxxxxxx"].concat();
        let mut s = b"RFB 003.008\n\x02\x02\x10\0\0\0\0\0\0\0\x01".to_vec();
        s.extend(cap(2));
        s.extend([7; 16]); // reto
        s.extend([0; 4]); // correcto
        s.extend(b"\0\x10\0\x08");
        s.extend([0; 16]);
        s.extend(b"\0\0\0\x02pc\0\x01\0\x02\0\x01\0\0");
        for c in [1, 0xFC000102, 0xFC000201, 7] {
            s.extend(cap(c));
        }
        s.push(99); // sigue el protocolo normal
        let mut r = Wire::new(&s[..]);
        let mut out = vec![];
        let i = handshake(&mut r, &mut out, Some("x")).unwrap();
        assert_eq!(i.tight, HashSet::from([0xFC000102, 0xFC000201]));
        assert_eq!(r.u8().unwrap(), 99);
        assert_eq!(out[12..17], [16, 0, 0, 0, 2]);
    }

    #[test]
    fn refusals_are_told_apart() {
        let go = |s: &[u8], p| handshake(&mut Wire::new(s), &mut vec![], p).err().unwrap();
        assert!(matches!(go(b"RFB 003.008\n\0\0\0\0\x02no", None), VncError::Refused(m) if m == "no"));
        assert!(matches!(go(b"RFB 005.000\n\x01\x05", None), VncError::Unsupported(_)));
        assert!(matches!(go(b"HTTP/1.1 400", None), VncError::Unsupported(_)));
        let mut s = b"RFB 003.008\n\x01\x02".to_vec();
        s.extend([7; 16]);
        assert!(matches!(go(&s, None), VncError::PasswordRequired));
        s.extend(b"\0\0\0\x01\0\0\0\x03bad");
        assert!(matches!(go(&s, Some("x")), VncError::AuthFailed(m) if m == "bad"));
    }
}
