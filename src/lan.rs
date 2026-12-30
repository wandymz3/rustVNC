//! La red local: encender equipos (Wake-on-LAN) y buscar los que tienen VNC.
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// `aa:bb:cc:dd:ee:ff`, también con guiones, puntos o sin separar.
pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let hex: String = s.trim().chars().filter(|c| !matches!(c, ':' | '-' | '.' | ' ')).collect();
    if hex.len() != 12 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u64::from_str_radix(&hex, 16).ok()?;
    v.to_be_bytes()[2..].try_into().ok()
}

pub fn show_mac(m: [u8; 6]) -> String {
    m.map(|b| format!("{b:02X}")).join(":")
}

/// Redes de este equipo: dirección propia y máscara.
fn networks() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let all = if_addrs::get_if_addrs().unwrap_or_default();
    let v4 = all.into_iter().filter_map(|i| match i.addr {
        if_addrs::IfAddr::V4(a) if !a.ip.is_loopback() && !a.ip.is_link_local() => {
            Some((a.ip, a.netmask))
        }
        _ => None,
    });
    v4.collect()
}

fn broadcast(ip: Ipv4Addr, mask: Ipv4Addr) -> Ipv4Addr {
    (u32::from(ip) | !u32::from(mask)).into()
}

/// 6 bytes a 255 y la dirección física repetida 16 veces.
fn magic(mac: [u8; 6]) -> Vec<u8> {
    let mut p = vec![0xff; 6];
    (0..16).for_each(|_| p.extend_from_slice(&mac));
    p
}

/// Envía la orden de encendido por todas las redes de este equipo.
pub fn wake(mac: [u8; 6]) -> Result<(), String> {
    let p = magic(mac);
    let mut sent = false;
    for (ip, mask) in networks() {
        // Desde cada red: Windows solo usa una para 255.255.255.255.
        let Ok(s) = UdpSocket::bind((ip, 0)) else { continue };
        let _ = s.set_broadcast(true);
        for to in [Ipv4Addr::BROADCAST, broadcast(ip, mask)] {
            for port in [9, 7] {
                sent |= s.send_to(&p, (to, port)).is_ok();
            }
        }
    }
    if sent { Ok(()) } else { Err("Este equipo no está conectado a ninguna red local".into()) }
}

/// Dirección física de un equipo de la misma red. Puede tardar unos segundos.
pub fn mac_of(ip: IpAddr) -> Option<[u8; 6]> {
    let IpAddr::V4(ip) = ip.to_canonical() else { return None };
    // Solo de la propia red: más allá respondería el router.
    let near = |(own, mask): (Ipv4Addr, Ipv4Addr)| {
        let m = u32::from(mask);
        own != ip && u32::from(own) & m == u32::from(ip) & m
    };
    if !networks().into_iter().any(near) {
        return None;
    }
    arp(ip).filter(|m| *m != [0; 6])
}

#[cfg(windows)]
fn arp(ip: Ipv4Addr) -> Option<[u8; 6]> {
    use windows_sys::Win32::NetworkManagement::IpHelper::SendARP;
    let mut mac = [0u8; 8];
    let mut n = 6u32;
    // SAFETY: `mac` tiene más sitio del que dice `n`.
    let r = unsafe { SendARP(u32::from_ne_bytes(ip.octets()), 0, mac.as_mut_ptr().cast(), &mut n) };
    (r == 0 && n == 6).then(|| mac[..6].try_into().unwrap())
}

#[cfg(not(windows))]
fn arp(ip: Ipv4Addr) -> Option<[u8; 6]> {
    let t = std::fs::read_to_string("/proc/net/arp").ok()?;
    let row = t.lines().find(|l| l.split_whitespace().next() == Some(&ip.to_string()))?;
    parse_mac(row.split_whitespace().nth(3)?)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub ip: Ipv4Addr,
    pub port: u16,
    pub name: Option<String>,
}

#[derive(Default)]
struct Progress {
    found: Mutex<Vec<Found>>,
    total: usize,
    next: AtomicUsize,
    done: AtomicUsize,
    stop: AtomicBool,
}

/// Búsqueda en marcha. Se detiene al soltarla.
pub struct Scan(Arc<Progress>);

const PORTS: [u16; 2] = [5900, 5901];
const WORKERS: usize = 64;

impl Scan {
    pub fn start(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let mut hosts: Vec<Ipv4Addr> = networks().into_iter().flat_map(|(ip, m)| hosts(ip, m)).collect();
        hosts.sort();
        hosts.dedup();
        let targets = PORTS.iter().flat_map(|&p| hosts.iter().map(move |&h| (h, p))).collect();
        Self::over(targets, wake)
    }

    fn over(targets: Vec<(Ipv4Addr, u16)>, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let p = Arc::new(Progress { total: targets.len(), ..Default::default() });
        let targets = Arc::new(targets);
        let wake = Arc::new(wake);
        for _ in 0..WORKERS.min(targets.len()) {
            let (p, targets, wake) = (p.clone(), targets.clone(), wake.clone());
            std::thread::spawn(move || {
                while let Some(&(ip, port)) = targets.get(p.next.fetch_add(1, Relaxed)) {
                    if p.stop.load(Relaxed) {
                        return;
                    }
                    if speaks_vnc(ip, port) {
                        p.found.lock().unwrap().push(Found { ip, port, name: None });
                        wake();
                        // El nombre puede tardar: se añade cuando llegue.
                        if let Some(n) = name_of(ip) {
                            let mut all = p.found.lock().unwrap();
                            all.iter_mut().filter(|f| f.ip == ip).for_each(|f| f.name = Some(n.clone()));
                        }
                    }
                    p.done.fetch_add(1, Relaxed);
                    wake();
                }
            });
        }
        Self(p)
    }

    /// Lo encontrado hasta ahora, por orden de dirección.
    pub fn found(&self) -> Vec<Found> {
        let mut v = self.0.found.lock().unwrap().clone();
        v.sort_by_key(|f| (f.ip, f.port));
        v
    }

    /// De 0 a 1.
    pub fn progress(&self) -> f32 {
        self.0.done.load(Relaxed) as f32 / self.0.total.max(1) as f32
    }
    pub fn finished(&self) -> bool {
        self.0.done.load(Relaxed) >= self.0.total
    }
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.0.stop.store(true, Relaxed);
    }
}

/// Vecinos de `ip`. En redes enormes, solo los 254 más cercanos.
fn hosts(ip: Ipv4Addr, mask: Ipv4Addr) -> Vec<Ipv4Addr> {
    let mask = u32::from(mask) | 0xffff_ff00;
    let net = u32::from(ip) & mask;
    (net + 1..net | !mask).map(Ipv4Addr::from).filter(|h| *h != ip).collect()
}

fn speaks_vnc(ip: Ipv4Addr, port: u16) -> bool {
    let to = SocketAddr::V4(SocketAddrV4::new(ip, port));
    let Ok(mut s) = TcpStream::connect_timeout(&to, Duration::from_millis(700)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let mut b = [0; 4];
    s.read_exact(&mut b).is_ok() && &b == b"RFB "
}

#[cfg(windows)]
fn name_of(ip: Ipv4Addr) -> Option<String> {
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, GetNameInfoW, IN_ADDR, IN_ADDR_0, NI_NAMEREQD, SOCKADDR_IN,
    };
    let a = SOCKADDR_IN {
        sin_family: AF_INET,
        sin_port: 0,
        sin_addr: IN_ADDR { S_un: IN_ADDR_0 { S_addr: u32::from_ne_bytes(ip.octets()) } },
        sin_zero: [0; 8],
    };
    let mut b = [0u16; 256];
    // SAFETY: tamaños reales de la dirección y del búfer. Winsock ya está
    // iniciado: antes se abrió una conexión.
    let r = unsafe {
        GetNameInfoW(
            (&raw const a).cast(),
            size_of::<SOCKADDR_IN>() as _,
            b.as_mut_ptr(),
            b.len() as u32,
            std::ptr::null_mut(),
            0,
            NI_NAMEREQD as i32,
        )
    };
    let n = b.iter().position(|&c| c == 0)?;
    // Sin el dominio local: «pc.lan» es «pc».
    let name = String::from_utf16_lossy(&b[..n]);
    (r == 0).then(|| name.split('.').next().unwrap_or_default().to_owned()).filter(|n| !n.is_empty())
}

#[cfg(not(windows))]
fn name_of(_: Ipv4Addr) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    #[test]
    fn macs() {
        let m = [0xaa, 0xbb, 0xcc, 0, 1, 2];
        for s in ["aa:bb:cc:00:01:02", " AA-BB-CC-00-01-02 ", "aabb.cc00.0102", "aabbcc000102"] {
            assert_eq!(parse_mac(s), Some(m), "{s}");
        }
        for s in ["", "aa:bb", "gg:bb:cc:00:01:02", "aabbcc00010203", "ñabbcc00010"] {
            assert_eq!(parse_mac(s), None, "{s}");
        }
        assert_eq!(show_mac(m), "AA:BB:CC:00:01:02");
        let p = magic(m);
        assert_eq!((p.len(), &p[..6], &p[96..]), (102, &[0xff; 6][..], &m[..]));
    }

    #[test]
    fn neighbours() {
        let ip = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        let h = hosts(ip("192.168.1.50"), ip("255.255.255.0"));
        assert_eq!((h.len(), h[0], h[252]), (253, ip("192.168.1.1"), ip("192.168.1.254")));
        assert_eq!(hosts(ip("10.1.2.3"), ip("255.0.0.0")).len(), 253);
        assert_eq!(hosts(ip("10.0.0.1"), ip("255.255.255.252")), [ip("10.0.0.2")]);
        assert!(hosts(ip("10.0.0.1"), ip("255.255.255.255")).is_empty());
        assert_eq!(broadcast(ip("192.168.4.9"), ip("255.255.252.0")), ip("192.168.7.255"));
    }

    #[test]
    fn scan_tells_vnc_from_other_servers() {
        let serve = |hello: &'static [u8]| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            std::thread::spawn(move || {
                for c in l.incoming() {
                    let _ = c.unwrap().write_all(hello);
                }
            });
            port
        };
        let (vnc, other) = (serve(b"RFB 003.008\n"), serve(b"SSH-2.0-x\r\n"));
        let here = Ipv4Addr::LOCALHOST;
        let s = Scan::over(vec![(here, other), (here, vnc), (here, 1)], || {});
        while !s.finished() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let f = s.found();
        assert_eq!((f.len(), f[0].ip, f[0].port), (1, here, vnc));
    }
}
