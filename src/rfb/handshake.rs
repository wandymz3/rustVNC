//! Versión, autenticación e inicialización.
use super::wire::Wire;
use super::{Result, VncError, proto};
use des::cipher::{BlockCipherEncrypt, KeyInit};
use std::io::{Read, Write};

pub struct ServerInit {
    pub width: usize,
    pub height: usize,
    pub name: String,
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
        let Some(&t) = offered.iter().find(|t| matches!(t, 1 | 2)) else {
            return Err(unsupported(&offered));
        };
        w.write_all(&[t])?;
        t
    };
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
    Ok(ServerInit { width, height, name: r.text()? })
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
