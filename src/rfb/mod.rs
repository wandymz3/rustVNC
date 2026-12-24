//! Lado cliente del protocolo RFB (RFC 6143) y de las extensiones que usan
//! TightVNC, TigerVNC, UltraVNC y x11vnc.
pub mod conn;
pub mod decode;
pub mod ext;
pub mod framebuffer;
pub mod handshake;
pub mod wire;

use std::fmt;
use std::io;

#[derive(Debug)]
pub enum VncError {
    Io(io::Error),
    /// El servidor pide contraseña y no tenemos ninguna.
    PasswordRequired,
    /// El servidor rechazó la contraseña.
    AuthFailed(String),
    /// El servidor rechazó la conexión antes de autenticar (p. ej. demasiados intentos).
    Refused(String),
    /// El servidor solo ofrece algo que este visor no sabe hablar.
    Unsupported(String),
    Protocol(String),
}

impl From<io::Error> for VncError {
    fn from(e: io::Error) -> Self {
        VncError::Io(e)
    }
}

impl std::error::Error for VncError {}

impl fmt::Display for VncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use io::ErrorKind as K;
        match self {
            VncError::Io(e) => match e.kind() {
                K::ConnectionRefused => {
                    write!(f, "El equipo responde, pero el servidor VNC aún no está activo")
                }
                K::TimedOut | K::WouldBlock => write!(f, "El equipo no responde"),
                K::HostUnreachable | K::NetworkUnreachable => {
                    write!(f, "No se puede llegar al equipo por la red")
                }
                K::UnexpectedEof
                | K::ConnectionReset
                | K::ConnectionAborted
                | K::NotConnected
                | K::BrokenPipe => write!(f, "Se perdió la conexión con el equipo"),
                _ => write!(f, "Error de red: {e}"),
            },
            VncError::PasswordRequired => write!(f, "El servidor pide una contraseña"),
            VncError::AuthFailed(r) if r.is_empty() => write!(f, "Contraseña incorrecta"),
            VncError::AuthFailed(r) => write!(f, "Contraseña rechazada: {r}"),
            VncError::Refused(r) => write!(f, "El servidor rechazó la conexión: {r}"),
            VncError::Unsupported(r) => write!(f, "{r}"),
            VncError::Protocol(r) => write!(f, "Respuesta inesperada del servidor: {r}"),
        }
    }
}

pub type Result<T> = std::result::Result<T, VncError>;

pub fn proto<T>(msg: impl Into<String>) -> Result<T> {
    Err(VncError::Protocol(msg.into()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

pub mod enc {
    pub const RAW: i32 = 0;
    pub const COPY_RECT: i32 = 1;
    pub const HEXTILE: i32 = 5;
    pub const TIGHT: i32 = 7;
    pub const ZRLE: i32 = 16;
    pub const DESKTOP_SIZE: i32 = -223;
    pub const LAST_RECT: i32 = -224;
    pub const CURSOR: i32 = -239;
    pub const EXT_DESKTOP_SIZE: i32 = -308;
    /// UltraVNC: pide que anuncie su transferencia de archivos y sus monitores.
    pub const ULTRA_STATE: i32 = 0xFFFF_8000u32 as i32;
    pub const ULTRA_FILES: i32 = 0xFFFF_8002u32 as i32;
    pub const ULTRA_MONITORS: i32 = 0xFFFF_8005u32 as i32;
    /// Base de los niveles de calidad JPEG 0..=9 de Tight.
    pub const QUALITY_0: i32 = -32;
    /// Base de los niveles de compresión 0..=9 de Tight.
    pub const COMPRESS_0: i32 = -256;
}
