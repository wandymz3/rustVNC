//! ¿Algo que hace el visor provoca el «R6025» de TightVNC? Solo en Actions.
#![cfg(windows)]
use rustvnc::rfb::conn::Out;
use rustvnc::session::{Config, Policy, Session, State};
use std::io::Read;
use std::net::{Shutdown, TcpStream};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

const EXE: &str = r"C:\Program Files\TightVNC\tvnserver.exe";
fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}
fn service() -> bool {
    std::env::var("MODO").is_ok_and(|m| m == "servicio")
}
/// Texto de los cuadros de error abiertos.
fn dialogs() -> Vec<String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    unsafe extern "system" fn each(w: *mut std::ffi::c_void, l: isize) -> i32 {
        let mut b = [0u16; 300];
        // SAFETY: `b` admite los caracteres indicados y `l` es el vector de abajo.
        unsafe {
            let n = GetWindowTextW(w, b.as_mut_ptr(), 300).max(0) as usize;
            let t = String::from_utf16_lossy(&b[..n]);
            if t.contains("Runtime") || t.contains("tvnserver") || t.contains("TightVNC") && IsWindowVisible(w) != 0 {
                let mut pid = 0;
                GetWindowThreadProcessId(w, &mut pid);
                (*(l as *mut Vec<String>)).push(format!("{t} (pid {pid})"));
            }
        }
        1
    }
    let mut v: Vec<String> = vec![];
    // SAFETY: `v` vive más que la llamada.
    unsafe { EnumWindows(Some(each), &raw mut v as isize) };
    v
}
fn crash() -> Option<String> {
    dialogs().into_iter().find(|t| t.contains("Runtime"))
}
fn listening() -> bool {
    TcpStream::connect_timeout(&"127.0.0.1:5900".parse().unwrap(), ms(300)).is_ok()
}
fn run(exe: &str, args: &[&str]) {
    let _ = Command::new(exe).args(args).output();
}
fn start() {
    if service() {
        run("net", &["start", "tvnserver"]);
    } else {
        Command::new(EXE).arg("-run").spawn().unwrap();
    }
    let t = Instant::now();
    while !listening() {
        if t.elapsed() > Duration::from_secs(30) {
            println!("  no arranca: {:?}", dialogs());
            run("taskkill", &["/f", "/im", "tvnserver.exe"]);
            return;
        }
        std::thread::sleep(ms(100));
    }
}
fn stop() {
    if service() {
        run("net", &["stop", "tvnserver"]);
    } else {
        run(EXE, &["-controlapp", "-shutdown"]);
    }
}
fn viewer() -> Session {
    Session::start(
        Config {
            host: "127.0.0.1".into(),
            port: 5900,
            password: Some("secreto1".into()),
            quality: Some(8),
            view_only: false,
            auto_reconnect: true,
            policy: Policy::default(),
        },
        || {},
    )
}
fn connected(s: &Session) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(20) {
        match s.state() {
            State::Connected { .. } => return true,
            State::NeedPassword { error } => {
                println!("  contraseña: {error:?}");
                return false;
            }
            _ => std::thread::sleep(ms(5)),
        }
    }
    println!("  sin conexión: {:?}", s.state());
    false
}
/// Repite `f` durante `secs` segundos y cuenta los errores del servidor.
fn phase(name: &str, secs: u64, mut f: impl FnMut(u32)) {
    let (t, mut n, mut bad) = (Instant::now(), 0, 0);
    while t.elapsed() < Duration::from_secs(secs) {
        f(n);
        n += 1;
        std::thread::sleep(ms(20));
        let c = crash();
        if c.is_some() || (n % 10 == 0 && !listening()) {
            bad += 1;
            println!("  !! {name}, vuelta {n}: {c:?}");
            run("powershell", &["-File", "volcado.ps1"]);
            run("taskkill", &["/f", "/im", "tvnserver.exe"]);
            std::thread::sleep(ms(500));
            start();
            if bad == 5 {
                break;
            }
        }
    }
    println!("FASE {name}: {n} vueltas, {bad} errores");
}

#[test]
#[ignore]
fn estres() {
    start();
    println!("ventanas al empezar: {:?}", dialogs());
    phase("búsqueda en la red (leer la versión y cerrar)", 60, |_| {
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    if let Ok(mut c) = TcpStream::connect("127.0.0.1:5900") {
                        let _ = c.set_read_timeout(Some(ms(800)));
                        let _ = c.read_exact(&mut [0; 4]);
                    }
                });
            }
        });
    });
    phase("abrir y cerrar sin leer", 30, |_| drop(TcpStream::connect("127.0.0.1:5900")));
    phase("cancelar durante la conexión", 90, |n| {
        let s = viewer();
        std::thread::sleep(ms((n as u64 * 37) % 400));
        drop(s);
    });
    phase("conectar y cerrar", 120, |n| {
        let s = viewer();
        connected(&s);
        std::thread::sleep(ms((n as u64 * 53) % 700));
    });
    phase("cerrar con ratón y portapapeles en marcha", 120, |n| {
        let s = viewer();
        connected(&s);
        let t = Instant::now();
        let mut i = 0u16;
        while t.elapsed() < ms(300 + (n as u64 * 53) % 500) {
            i = i.wrapping_add(7);
            s.send(Out::Pointer { x: i % 900, y: i % 700, buttons: 0 });
            if i % 70 == 0 {
                s.cut_text(format!("texto {n} {i}"));
            }
            std::thread::sleep(ms(2));
        }
    });
    let dir = std::env::temp_dir().join("estres");
    std::fs::create_dir_all(dir.join("d")).unwrap();
    std::fs::write(dir.join("g.bin"), vec![7u8; 30_000_000]).unwrap();
    let remote = format!("/{}/d", std::fs::canonicalize(&dir).unwrap().display().to_string().trim_start_matches(r"\\?\").replace('\\', "/"));
    phase("cerrar copiando archivos", 90, |n| {
        let s = viewer();
        if connected(&s) {
            s.files.upload(vec![dir.join("g.bin")], Some(remote.clone()));
            std::thread::sleep(ms(50 + (n as u64 * 53) % 600));
        }
    });
    phase("cambiar la resolución", 90, |n| {
        let s = viewer();
        connected(&s);
        let (w, h) = if n % 2 == 0 { ("1280", "720") } else { ("1024", "768") };
        run("powershell", &["-Command", &format!("Set-DisplayResolution -Width {w} -Height {h} -Force")]);
        std::thread::sleep(ms(500));
    });
    phase("parar el servidor sin nadie", 60, |_| {
        stop();
        std::thread::sleep(ms(700));
        if crash().is_none() {
            start();
        }
    });
    phase("parar el servidor con el visor conectado", 180, |_| {
        let s = viewer();
        connected(&s);
        std::thread::sleep(ms(500));
        stop();
        std::thread::sleep(ms(1500));
        if crash().is_none() {
            start();
        }
    });
    // Lo que haría un visor que reintenta sin pausa.
    let (on, tries) = (AtomicBool::new(true), AtomicU32::new(0));
    std::thread::scope(|sc| {
        for _ in 0..3 {
            sc.spawn(|| {
                while on.load(Relaxed) {
                    if let Ok(c) = TcpStream::connect_timeout(&"127.0.0.1:5900".parse().unwrap(), ms(100)) {
                        tries.fetch_add(1, Relaxed);
                        let _ = c.shutdown(Shutdown::Both);
                    }
                }
            });
        }
        phase("parar el servidor con muchas conexiones a la vez", 180, |_| {
            std::thread::sleep(ms(200));
            stop();
            std::thread::sleep(ms(700));
            if crash().is_none() {
                start();
            }
        });
        on.store(false, Relaxed);
    });
    println!("conexiones sueltas: {}", tries.load(Relaxed));
}
