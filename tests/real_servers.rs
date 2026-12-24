//! Contra servidores VNC reales. Necesita Xtigervnc, Xtightvnc, x11vnc, Xvfb
//! y xsetroot: `cargo test --test real_servers -- --ignored`.
use rustvnc::session::{Config, Policy, Session, State};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Kill(Vec<Child>);
impl Drop for Kill {
    fn drop(&mut self) {
        for c in &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn sh(cmd: &str) -> Child {
    Command::new("sh")
        .args(["-c", &format!("exec {cmd}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn until(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(20), "tiempo agotado: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn count(s: &Session, rgb: [i32; 3]) -> usize {
    let f = s.framebuffer().lock().unwrap();
    f.data
        .chunks(4)
        .filter(|p| (0..3).all(|i| (p[i] as i32 - rgb[i]).abs() <= 6))
        .count()
}

fn paint(display: u32, color: &str) {
    until("xsetroot", || {
        sh(&format!("xsetroot -display :{display} -solid '{color}'"))
            .wait()
            .unwrap()
            .success()
    });
}

/// Conecta, comprueba la imagen, mata el servidor, lo levanta y repite.
fn restart_cycle(display: u32, port: u16, quality: Option<u8>, up: impl Fn() -> Kill) {
    let first = up();
    let s = Session::start(
        Config {
            host: "127.0.0.1".into(),
            port,
            password: Some("secreto1".into()),
            quality,
            view_only: false,
            auto_reconnect: true,
            policy: Policy::default(),
        },
        || {},
    );
    until("primera conexión", || s.is_connected());
    paint(display, "#c83232");
    until("fondo rojo", || count(&s, [200, 50, 50]) > 640 * 480 * 9 / 10);
    drop(first);
    until("detecta el corte", || matches!(s.state(), State::Waiting { .. }));
    std::thread::sleep(Duration::from_secs(2));
    let _second = up();
    until("reconexión", || s.is_connected());
    paint(display, "#3232c8");
    until("fondo azul", || count(&s, [50, 50, 200]) > 640 * 480 * 9 / 10);
}

fn passwd(file: &str) -> String {
    let p = std::env::temp_dir().join(file);
    let ok = Command::new("x11vnc").args(["-storepasswd", "secreto1"]).arg(&p).output().unwrap();
    assert!(ok.status.success());
    p.display().to_string()
}

#[test]
#[ignore]
fn tigervnc() {
    let pw = passwd("rv-tiger");
    for (d, q) in [(41, Some(8)), (42, None)] {
        restart_cycle(d, 5900 + d as u16, q, || {
            Kill(vec![sh(&format!("Xtigervnc :{d} -geometry 640x480 -SecurityTypes VncAuth -PasswordFile {pw} -ac"))])
        });
    }
}

#[test]
#[ignore]
fn tightvnc() {
    let pw = passwd("rv-tight");
    restart_cycle(43, 5943, Some(6), || {
        Kill(vec![sh(&format!("Xtightvnc :43 -geometry 640x480 -depth 24 -rfbauth {pw} -ac"))])
    });
}

#[test]
#[ignore]
fn x11vnc() {
    let pw = passwd("rv-x11");
    restart_cycle(44, 5944, Some(8), || {
        let x = sh("Xvfb :44 -screen 0 640x480x24 -ac");
        std::thread::sleep(Duration::from_secs(1));
        Kill(vec![x, sh(&format!("x11vnc -display :44 -rfbport 5944 -rfbauth {pw} -forever -shared"))])
    });
}
